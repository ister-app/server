package app.ister.transcoder;

import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.node.RemoteNodeClient;
import app.ister.core.storage.ObjectRef;
import app.ister.core.storage.ObjectStore;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.core.storage.TmpStore;
import app.ister.core.storage.TmpStoreProvider;
import app.ister.core.config.LanguageMatcher;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;
import app.ister.core.eventdata.TranscodePassRequestedData;
import app.ister.core.eventdata.TranscodeRequestedData;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.service.MessageSender;
import jakarta.annotation.PostConstruct;
import lombok.extern.slf4j.Slf4j;
import org.hibernate.Hibernate;
import org.springframework.amqp.core.AmqpAdmin;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.FileTime;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.stream.Stream;

import static app.ister.core.MessageQueue.APP_ISTER_SERVER_TRANSCODE_REQUESTED;

/**
 * HLS service — coordinates playlist building, transcoding, and subtitle handling.
 * <p>
 * Playlist generation is triggered by a {@code TRANSCODE_REQUESTED} RabbitMQ event.
 * Individual FFmpeg passes are started lazily: the first {@code .ts} segment request for a
 * quality level sends a {@code TRANSCODE_PASS_REQUESTED} event; the pass handler calls
 * {@link #startPass} which delegates to {@link HlsTranscodeService#ensurePassStarted}.
 * All generated files are cached under {@code tmpDir/{mediaFileId}/}.
 */
@Service
@Slf4j
public class HlsService {

    private static final String EXT_M3U8 = ".m3u8";
    private static final String EXT_X_MEDIA = "#EXT-X-MEDIA";
    private static final String EXT_X_STREAM_INF = "#EXT-X-STREAM-INF";
    private static final String STREAM_VIDEO_PREFIX = "stream_video_";
    private static final String STREAM_AUDIO_PREFIX = "stream_audio_";
    private static final String SEG_VIDEO_PREFIX = "seg_video_";
    private static final String SEG_AUDIO_PREFIX = "seg_audio_";
    private static final String PASS_CATEGORY_VIDEO = "video";
    private static final String PASS_CATEGORY_AUDIO = "audio";

    private final HlsPlaylistBuilder playlistBuilder;
    private final HlsSubtitleService subtitleService;
    private final HlsBitmapSubtitleService bitmapSubtitleService;
    private final HlsTranscodeService transcodeService;
    private final MediaFileRepository mediaFileRepository;
    private final MediaFileStreamRepository mediaFileStreamRepository;
    private final MessageSender messageSender;
    private final RemoteNodeClient remoteNodeClient;
    private final MediaFileInputResolver inputResolver;
    private final ObjectStoreRegistry objectStoreRegistry;
    private final TmpStoreProvider tmpStoreProvider;
    private final AmqpAdmin amqpAdmin;
    private final SegmentUploadCoordinator uploads;
    private final SharedTmpReadThrough sharedTmp;

    /**
     * Short read-only transactions for the HTTP request paths. The HLS endpoints poll for
     * files for up to two minutes; an @Transactional spanning such a method pins a Hikari
     * connection for the whole wait, which exhausted the pool under a handful of concurrent
     * players. All entity reads happen inside this template and return plain values; the
     * RabbitMQ sends, ffmpeg/ffprobe work and poll loops run without an active transaction.
     */
    private final TransactionTemplate readOnlyTransaction;

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public HlsService(HlsPlaylistBuilder playlistBuilder, HlsSubtitleService subtitleService,
                      HlsBitmapSubtitleService bitmapSubtitleService,
                      HlsTranscodeService transcodeService, MediaFileRepository mediaFileRepository,
                      MediaFileStreamRepository mediaFileStreamRepository, MessageSender messageSender,
                      RemoteNodeClient remoteNodeClient, MediaFileInputResolver inputResolver,
                      ObjectStoreRegistry objectStoreRegistry, TmpStoreProvider tmpStoreProvider,
                      AmqpAdmin amqpAdmin, PlatformTransactionManager transactionManager,
                      SegmentUploadCoordinator uploads, SharedTmpReadThrough sharedTmp) {
        this.amqpAdmin = amqpAdmin;
        this.uploads = uploads;
        this.sharedTmp = sharedTmp;
        this.playlistBuilder = playlistBuilder;
        this.subtitleService = subtitleService;
        this.bitmapSubtitleService = bitmapSubtitleService;
        this.transcodeService = transcodeService;
        this.mediaFileRepository = mediaFileRepository;
        this.mediaFileStreamRepository = mediaFileStreamRepository;
        this.messageSender = messageSender;
        this.remoteNodeClient = remoteNodeClient;
        this.inputResolver = inputResolver;
        this.objectStoreRegistry = objectStoreRegistry;
        this.tmpStoreProvider = tmpStoreProvider;
        this.readOnlyTransaction = new TransactionTemplate(transactionManager);
        this.readOnlyTransaction.setReadOnly(true);
    }

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;

    /** How long a viewer waits for a running pass to reach their segment before one is started right there. */
    @Value("${app.ister.transcoder.hls.seek-wait-seconds:8}")
    private long seekWaitSeconds = 8;

    @Value("${app.ister.server.hls.segment-timeout-ms:60000}")
    private long segmentTimeoutMs = 60000;

    /** One planner per rendition: which passes this node asked for, and how fast their segments arrive. */
    private final java.util.concurrent.ConcurrentHashMap<String, RangePlanner> planners =
            new java.util.concurrent.ConcurrentHashMap<>();

    private static final long SEGMENT_POLL_MS = 100;
    private static final long DECISION_INTERVAL_MS = 2000;

    /** How often, per rendition, a served segment makes this node look at what lies ahead of it. */
    private static final long LOOK_AHEAD_INTERVAL_MS = 5000;

    private final ConcurrentHashMap<String, Long> nextLookAhead = new ConcurrentHashMap<>();

    private ViewerDemand viewerDemand;

    /** Optional: without it passes are never held back, and there is nothing to look ahead for. */
    @org.springframework.beans.factory.annotation.Autowired(required = false)
    public void setViewerDemand(ViewerDemand viewerDemand) {
        this.viewerDemand = viewerDemand;
    }
    private static final long SHARED_SYNC_INTERVAL_MS = 500;

    private BurnInSupport burnInSupport;

    /** Optional: without it a burn-in request is not checked against what FFmpeg can do. */
    @org.springframework.beans.factory.annotation.Autowired(required = false)
    public void setBurnInSupport(BurnInSupport burnInSupport) {
        this.burnInSupport = burnInSupport;
    }

    @Value("${app.ister.server.hls.master-playlist-timeout-ms:120000}")
    private long masterPlaylistTimeoutMs;

    /** Per-subtitle locks to prevent duplicate segment generation for the same subtitle stream. */
    private final ConcurrentHashMap<String, Object> subtitleLocks = new ConcurrentHashMap<>();

    /** Per-file locks for on-demand binary generation — see {@link #getCachedOrGenerateBinary}. */
    private final ConcurrentHashMap<Path, Object> binaryGenerationLocks = new ConcurrentHashMap<>();

    /**
     * The master playlists being generated right now. A viewer that waits re-sends its
     * TRANSCODE_REQUESTED after half the timeout, so while one generation is slow (the first
     * keyframe scan of a big file takes minutes) its duplicates would occupy every other
     * consumer of the transcode queues — and with them every other file's playback start.
     */
    private final Set<Path> mastersInGeneration = ConcurrentHashMap.newKeySet();

    /** One lock per media file for replacing a stream playlist, see {@link #publishStreamPlaylist}. */
    private final ConcurrentHashMap<UUID, Object> playlistPublishLocks = new ConcurrentHashMap<>();

    /** What a pre-transcode of one media file asked for, so its remaining passes can be resumed. */
    private record PreTranscodeRequest(boolean direct, boolean transcode, PassFilter filter, Long resumeMilliseconds) {
    }

    /** The pre-transcode request per file being warmed up; removed once every pass is done. */
    private final ConcurrentHashMap<UUID, PreTranscodeRequest> preTranscodeRequests = new ConcurrentHashMap<>();

    @PostConstruct
    void registerBackgroundPassResume() {
        transcodeService.setBackgroundPassFinishedListener(this::startNextPendingPass);
        transcodeService.setPlaylistRewrittenListener(this::reuploadPlaylistIfRemote);
    }

    /**
     * A playlist that was corrected after its pass must reach the source node too,
     * or that node keeps serving the version promising a segment nobody has.
     */
    private void reuploadPlaylistIfRemote(Path playlist) {
        try {
            UUID mediaFileId = UUID.fromString(playlist.getParent().getFileName().toString());
            MediaFileEntity mediaFile = readOnlyTransaction.execute(_ ->
                    mediaFileRepository.findById(mediaFileId).orElse(null));
            if (mediaFile == null) return;
            Optional<SegmentUploadCoordinator.UploadTarget> target = uploads.uploadTarget(mediaFile);
            if (target.isEmpty()) return;
            target.get().upload(mediaFileId, playlist);
        } catch (Exception e) {
            log.warn("Could not re-upload corrected playlist {}: {}", playlist, e.toString());
        }
    }

    // ========== Public API ==========

    /**
     * Returns (cached) master.m3u8 content.
     * On cache miss, sends a {@code TRANSCODE_REQUESTED} RabbitMQ event and polls until
     * the event handler has written the file to cache.
     *
     * @param direct    include the stream-copy (direct) video + audio-copy quality variant
     * @param transcode include the re-encoded (720p + 480p) video quality variants
     */
    public String getMasterPlaylist(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat) throws IOException {
        return getMasterPlaylist(mediaFileId, direct, transcode, subtitleFormat, false);
    }

    /** @param copyAudio see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean)} */
    public String getMasterPlaylist(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                    boolean copyAudio) throws IOException {
        return getMasterPlaylist(mediaFileId, direct, transcode, subtitleFormat, copyAudio, false);
    }

    /**
     * @param convertAudio see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean, boolean)}
     */
    public String getMasterPlaylist(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                    boolean copyAudio, boolean convertAudio) throws IOException {
        return getMasterPlaylist(mediaFileId, direct, transcode, subtitleFormat, copyAudio, convertAudio, false);
    }

    /**
     * @param fmp4 see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean, boolean, boolean)}
     */
    @SuppressWarnings("java:S107") // one request, described once
    public String getMasterPlaylist(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                    boolean copyAudio, boolean convertAudio, boolean fmp4) throws IOException {
        return getMasterPlaylist(mediaFileId, direct, transcode, subtitleFormat, copyAudio, convertAudio, fmp4, null);
    }

    /**
     * @param burnSubtitle the subtitle stream to draw into the picture, or null; see
     *                     {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean, boolean, boolean, UUID)}
     * @throws IllegalArgumentException when that stream is not a subtitle of this media file
     * @throws BurnInUnavailableException when this server's FFmpeg cannot draw that subtitle
     */
    @SuppressWarnings("java:S107") // one request, described once
    public String getMasterPlaylist(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                    boolean copyAudio, boolean convertAudio, boolean fmp4, UUID burnSubtitle)
            throws IOException {
        return getMasterPlaylist(mediaFileId, MasterRequest.builder().direct(direct).transcode(transcode)
                .subtitleFormat(subtitleFormat).copyAudio(copyAudio).convertAudio(convertAudio).fmp4(fmp4)
                .burnSubtitle(burnSubtitle).build());
    }

    /**
     * The master playlist a player asked for, from the cache or generated.
     *
     * @throws IllegalArgumentException when the subtitle to burn in is not one of this media file
     * @throws BurnInUnavailableException when this server's FFmpeg cannot draw that subtitle
     */
    public String getMasterPlaylist(UUID mediaFileId, MasterRequest wanted) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(wanted.cacheFilename());

        sharedTmp.syncFromShared(mediaFileId, cacheFile);
        if (Files.exists(cacheFile)) {
            String cached = Files.readString(cacheFile);
            if (isCurrentMaster(cached)) {
                Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
                return cached;
            }
            log.warn("Stale master playlist cache for {} (no stream entries or old generation), deleting and regenerating", mediaFileId);
            Files.delete(cacheFile);
        }

        MasterContext context = readOnlyTransaction.execute(status -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            if (mediaFile.getMediaFileStreamEntity() == null || mediaFile.getMediaFileStreamEntity().isEmpty()) {
                return null;
            }
            requireBurnable(mediaFile, wanted.burnSubtitle());
            return new MasterContext(mediaFile.getDirectoryEntity().getName(),
                    hasAudioStream(mediaFile, wanted.defaultAudio()));
        });
        if (context == null) {
            throw new IOException("Media file not yet analyzed, no stream entries for: " + mediaFileId);
        }
        if (!context.knowsDefaultAudio()) {
            // An id from before the file was analyzed again: it plays, from its first track.
            log.debug("Stream {} is not an audio stream of {}, the first one is the default", wanted.defaultAudio(), mediaFileId);
            return getMasterPlaylist(mediaFileId, wanted.toBuilder().defaultAudio(null).build());
        }
        String directoryName = context.directoryName();
        requireTranscodeQueue(directoryName, mediaFileId);
        log.debug("Master playlist cache miss for {}, sending TRANSCODE_REQUESTED to directory queue {}", mediaFileId, directoryName);

        TranscodeRequestedData request = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(mediaFileId)
                .direct(wanted.direct())
                .transcode(wanted.transcode())
                .subtitleFormat(wanted.subtitleFormat())
                .copyAudio(wanted.copyAudio())
                .convertAudio(wanted.convertAudio())
                .convertAudioTo(wanted.convertToAc3() ? MasterRequest.AC3 : null)
                .fmp4(wanted.fmp4())
                .fmp4Audio(wanted.fmp4Audio())
                .maxHeight(wanted.fullHd() ? VideoQuality.Q1080P.getHeight() : null)
                .burnSubtitleStreamId(wanted.burnSubtitle())
                .defaultAudioStreamId(wanted.defaultAudio())
                .requestingNodeUrl(uploads.ownUrl())
                .build();
        messageSender.sendTranscodeRequested(request, directoryName);

        try {
            return sharedTmp.waitForMasterPlaylist(mediaFileId, cacheFile, masterPlaylistTimeoutMs / 2);
        } catch (IOException _) {
            // The event may have been lost or dead-lettered; re-issue it once before giving up.
            log.warn("Master playlist for {} not produced in time, re-sending TRANSCODE_REQUESTED once", mediaFileId);
            messageSender.sendTranscodeRequested(request, directoryName);
            return sharedTmp.waitForMasterPlaylist(mediaFileId, cacheFile, masterPlaylistTimeoutMs / 2);
        }
    }

    private record MasterContext(String directoryName, boolean knowsDefaultAudio) {
    }

    private static boolean hasAudioStream(MediaFileEntity mediaFile, UUID streamId) {
        return streamId == null || mediaFile.getMediaFileStreamEntity().stream()
                .anyMatch(s -> s.getCodecType() == StreamCodecType.AUDIO && streamId.equals(s.getId()));
    }

    /**
     * Generates master.m3u8 and all stream playlists and writes them to cache.
     * Called by the {@code HandleTranscodeRequested} event handler.
     * If the media file is on a remote node, all generated playlists are uploaded to that node.
     * <p>
     * Deliberately NOT @Transactional: the keyframe ffprobe can scan a whole video over the
     * mount for minutes, and a transaction spanning it pins a Hikari connection per busy
     * listener thread. The entity (with its streams initialized) is loaded in a short
     * transaction; everything after runs detached and only reads basic fields.
     */
    public void generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat) throws IOException {
        generateAllPlaylists(mediaFileId, direct, transcode, subtitleFormat, null);
    }

    /** @param requestingNodeUrl see {@link TranscodeRequestedData#getRequestingNodeUrl()} */
    public void generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                     String requestingNodeUrl) throws IOException {
        generateAllPlaylists(mediaFileId, direct, transcode, subtitleFormat, requestingNodeUrl, false);
    }

    /**
     * @param copyAudio see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean)}
     * @return false when nothing was generated because another thread is generating this very
     *         master playlist: the playlists are then not there yet when this returns
     */
    public boolean generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                        String requestingNodeUrl, boolean copyAudio) throws IOException {
        return generateAllPlaylists(mediaFileId, direct, transcode, subtitleFormat, requestingNodeUrl, copyAudio, false);
    }

    /**
     * @param convertAudio see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean, boolean)}
     * @return false when nothing was generated because another thread is generating this very
     *         master playlist: the playlists are then not there yet when this returns
     */
    public boolean generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                        String requestingNodeUrl, boolean copyAudio, boolean convertAudio)
            throws IOException {
        return generateAllPlaylists(mediaFileId, direct, transcode, subtitleFormat, requestingNodeUrl, copyAudio,
                convertAudio, false);
    }

    /**
     * @param fmp4 see {@link HlsPlaylistBuilder#buildMasterPlaylist(MediaFileEntity, boolean, boolean, SubtitleFormat, boolean, boolean, boolean)}
     * @return false when nothing was generated because another thread is generating this very
     *         master playlist: the playlists are then not there yet when this returns
     */
    @SuppressWarnings("java:S107") // one request, described once
    public boolean generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                        String requestingNodeUrl, boolean copyAudio, boolean convertAudio,
                                        boolean fmp4)
            throws IOException {
        return generateAllPlaylists(mediaFileId, direct, transcode, subtitleFormat, requestingNodeUrl, copyAudio,
                convertAudio, fmp4, null);
    }

    /**
     * @param burnSubtitle the subtitle stream to draw into the picture, or null; see {@link BurnIn}
     * @return false when nothing was generated because another thread is generating this very
     *         master playlist: the playlists are then not there yet when this returns
     */
    @SuppressWarnings("java:S107") // one request, described once
    public boolean generateAllPlaylists(UUID mediaFileId, boolean direct, boolean transcode, SubtitleFormat subtitleFormat,
                                        String requestingNodeUrl, boolean copyAudio, boolean convertAudio,
                                        boolean fmp4, UUID burnSubtitle)
            throws IOException {
        return generateAllPlaylists(mediaFileId, MasterRequest.builder().direct(direct).transcode(transcode)
                .subtitleFormat(subtitleFormat).copyAudio(copyAudio).convertAudio(convertAudio).fmp4(fmp4)
                .burnSubtitle(burnSubtitle).build(), requestingNodeUrl);
    }

    /**
     * @param requestingNodeUrl see {@link TranscodeRequestedData#getRequestingNodeUrl()}
     * @return false when nothing was generated because another thread is generating this very
     *         master playlist: the playlists are then not there yet when this returns
     */
    public boolean generateAllPlaylists(UUID mediaFileId, MasterRequest wanted, String requestingNodeUrl)
            throws IOException {
        uploads.rememberUploadTarget(mediaFileId, requestingNodeUrl);
        Path cacheFile = cacheDir(mediaFileId).resolve(wanted.cacheFilename());

        // Duplicate TRANSCODE_REQUESTED events are common (poll-timeout re-sends,
        // scan-time pre-generation); keep that path DB-free.
        if (Files.exists(cacheFile) && isCurrentMaster(Files.readString(cacheFile))) {
            log.debug("Playlists already cached for {}, skipping generation", mediaFileId);
            uploadCachedPlaylists(mediaFileId, cacheFile, requestingNodeUrl);
            return true;
        }
        if (!mastersInGeneration.add(cacheFile)) {
            log.debug("Playlists for {} are already being generated, dropping the duplicate request", mediaFileId);
            return false;
        }
        try {
            generatePlaylists(mediaFileId, cacheFile, wanted.effective());
            return true;
        } finally {
            mastersInGeneration.remove(cacheFile);
        }
    }

    private void generatePlaylists(UUID mediaFileId, Path cacheFile, MasterRequest wanted) throws IOException {

        MediaFileEntity mediaFile = readOnlyTransaction.execute(status -> {
            MediaFileEntity entity = mediaFileRepository.findById(mediaFileId).orElseThrow();
            // Initialize every association the detached path navigates while the session is
            // open; the RabbitMQ listener thread has no OSIV. Bytecode enhancement makes even
            // EAGER-annotated to-ones throw outside the session, so the directory→node chain
            // (isRemote/resolveInputPath) needs explicit touching just like the streams.
            Hibernate.initialize(entity.getMediaFileStreamEntity());
            if (entity.getDirectoryEntity() != null) {
                inputResolver.remoteNodeUrl(entity);
            }
            return entity;
        });

        Files.createDirectories(cacheFile.getParent());
        // Fragmented MP4 only for a file whose passes sit on the timeline of the file itself:
        // that is what the video in MP4 and the sound in MPEG-TS have in common.
        // The same goes for sound in it.
        boolean fmp4Video = wanted.fmp4() && wanted.direct() && fmp4TagOf(mediaFile) != null;
        boolean fmp4Audio = wanted.fmp4Audio()
                && mediaFile.getMediaFileStreamEntity().stream().anyMatch(HlsCodecs::fmp4Audio);
        if ((fmp4Video || fmp4Audio)
                && !transcodeService.mayStartHalfway(resolveInputPath(mediaFile), cacheFile.getParent(), false)) {
            fmp4Video = false;
            fmp4Audio = false;
        }
        MasterRequest request = wanted.toBuilder().fmp4(fmp4Video).fmp4Audio(fmp4Audio).build();
        UUID burnSubtitle = request.burnSubtitle();
        if (burnSubtitle != null && BurnIn.resolve(mediaFile.getMediaFileStreamEntity(), burnSubtitle) == null) {
            log.warn("Stream {} is not a subtitle of {}, no burned-in playlists written", burnSubtitle, mediaFileId);
            return;
        }
        String masterContent = playlistBuilder.buildMasterPlaylist(mediaFile, request);
        if (!masterContent.contains(EXT_X_MEDIA) && !masterContent.contains(EXT_X_STREAM_INF)) {
            log.warn("Master playlist for {} has no stream entries (streams not yet analyzed?), skipping cache write", mediaFileId);
            return;
        }
        preGenerateStreamPlaylists(mediaFile, mediaFileId, request);
        if (fmp4Video) {
            String filePath = resolveInputPath(mediaFile);
            writeStreamPlaylistIfAbsent(mediaFileId, filePath, FMP4_PLAYLIST,
                    transcodeService.gridFor(filePath, StreamRole.videoCopy()));
        }
        // Write master playlist last so that getMasterPlaylist's poll only fires after all stream playlists exist
        Files.writeString(cacheFile, masterContent);
        writeAllMasterVariantsForAudioOnly(mediaFile, mediaFileId);
        log.debug("Generated all playlists for {}", mediaFileId);

        uploads.uploadTarget(mediaFile).ifPresent(target -> uploadPlaylists(mediaFileId, cacheFile, target));
    }

    /** Sends every playlist of the file, the master that was asked for last: once that is there the others are too. */
    private void uploadPlaylists(UUID mediaFileId, Path master, SegmentUploadCoordinator.UploadTarget target) {
        try (Stream<Path> files = Files.list(cacheDir(mediaFileId))) {
            Stream.concat(files.filter(p -> p.toString().endsWith(EXT_M3U8) && !p.equals(master)).toList().stream(), Stream.of(master))
                    .forEach(p -> {
                        try {
                            target.upload(mediaFileId, p);
                        } catch (IOException e) {
                            log.warn("Playlist upload failed: {}", p, e);
                        }
                    });
        } catch (IOException e) {
            log.warn("Could not list the playlists of {}", mediaFileId, e);
        }
    }

    /**
     * The playlists were made for another viewer, at this node or before this one asked: the node
     * that asks now has none of them, and would wait for them until it gives up.
     */
    private void uploadCachedPlaylists(UUID mediaFileId, Path master, String requestingNodeUrl) {
        if (requestingNodeUrl == null || uploads.requesterOf(mediaFileId) == null) {
            return; // asked for by this node itself, or by nobody in particular (a scan)
        }
        MediaFileEntity mediaFile = readOnlyTransaction.execute(_ -> mediaFileRepository.findById(mediaFileId).orElse(null));
        if (mediaFile != null) {
            uploads.uploadTarget(mediaFile).ifPresent(target -> uploadPlaylists(mediaFileId, master, target));
        }
    }

    /**
     * Starts the FFmpeg pass described by the given event data.
     * Called by the {@code HandleTranscodePassRequested} event handler.
     * For remote media files, a watcher thread uploads each stable segment to the source node.
     */
    public void startPass(TranscodePassRequestedData data) {
        warmKeyframeGrid(data.getMediaFileId());
        readOnlyTransaction.executeWithoutResult(_ -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(data.getMediaFileId()).orElseThrow();
            doStartPass(data, mediaFile);
        });
    }

    /**
     * Has the keyframe grid of the file read (from the database, or by scanning the file) before
     * a transaction is opened to start passes in. The scan of a large film takes minutes: inside
     * the transaction it would hold a database connection all that time, and the pass start
     * needs the grid on its first line.
     */
    private void warmKeyframeGrid(UUID mediaFileId) {
        try {
            String path = readOnlyTransaction.execute(_ ->
                    mediaFileRepository.findById(mediaFileId).map(this::resolveInputPath).orElse(null));
            if (path != null) {
                transcodeService.getCachedKeyframes(path);
            }
        } catch (RuntimeException e) {
            // Whatever is wrong with the file, the pass start runs into it too and reports it.
            log.debug("Could not read the keyframe grid of {} ahead of its passes: {}", mediaFileId, e.toString());
        }
    }

    private void doStartPass(TranscodePassRequestedData data, MediaFileEntity mediaFile) {
        uploads.rememberUploadTarget(data.getMediaFileId(), data.getRequestingNodeUrl());
        Optional<SegmentUploadCoordinator.UploadTarget> target = uploads.uploadTarget(mediaFile);
        boolean background = Boolean.TRUE.equals(data.getBackground());
        String mediaFilePath = resolveInputPath(mediaFile);

        Path cacheDirPath = cacheDir(data.getMediaFileId());
        String segmentPrefix;
        Runnable passStarter;
        boolean video = PASS_CATEGORY_VIDEO.equals(data.getPassCategory());
        // Whoever asked could not know for sure whether this file can be entered halfway; a
        // pass that will start at zero anyway must also be registered as the pass from zero,
        // or two viewers at different positions would each get their own.
        HlsTranscodeService.PassRange range =
                transcodeService.mayStartHalfway(mediaFilePath, cacheDirPath, !video)
                        ? HlsTranscodeService.PassRange.of(data.getStartSegment(), data.getEndSegment())
                        : HlsTranscodeService.PassRange.whole();
        String passKey = HlsTranscodeService.passKeyFor(
                HlsTranscodeService.renditionOf(data.getPassKey()), range.start());

        if (video && HlsPlaylistBuilder.FMP4_LABEL.equals(data.getQualityLabel())) {
            String tag = fmp4TagOf(mediaFile);
            if (tag == null) {
                throw new IllegalStateException("No fragmented MP4 for the video of " + data.getMediaFileId());
            }
            segmentPrefix = PassWorkDir.FMP4_PREFIX;
            passStarter = () -> transcodeService.startFmp4VideoPass(mediaFilePath, cacheDirPath, tag, background, range);
        } else if (video && BurnIn.isBurnLabel(data.getQualityLabel())) {
            VideoQuality vq = BurnIn.qualityOf(data.getQualityLabel());
            segmentPrefix = SEG_VIDEO_PREFIX + data.getQualityLabel() + "_";
            BurnInContext burnIn = burnInContext(mediaFile, BurnIn.streamIdOf(data.getQualityLabel()));
            UUID mediaFileId = data.getMediaFileId();
            // The subtitle file is fetched or copied out on the pass's own thread: here a
            // transaction is open, and that must not wait for a download or an FFmpeg run.
            passStarter = () -> transcodeService.startBurnInVideoPass(mediaFilePath, cacheDirPath, vq,
                    new HlsTranscodeService.BurnInRequest(burnIn.source(), burnInSrt(burnIn, mediaFileId)),
                    background, range);
        } else if (video) {
            VideoQuality vq = VideoQuality.fromLabel(data.getQualityLabel());
            segmentPrefix = SEG_VIDEO_PREFIX + data.getQualityLabel() + "_";
            passStarter = () -> transcodeService.startVideoPass(mediaFilePath, cacheDirPath, vq, background, range);
        } else {
            AudioQuality aq = AudioQuality.fromLabel(data.getQualityLabel());
            int audioStreamIndex = data.getAudioStreamIndex();
            segmentPrefix = SEG_AUDIO_PREFIX + audioStreamIndex + "_" + aq.getLabel() + "_";
            String sourceCodec = mediaFile.getMediaFileStreamEntity().stream()
                    .filter(s -> s.getStreamIndex() == audioStreamIndex)
                    .map(MediaFileStreamEntity::getCodecName)
                    .findFirst()
                    .orElse("");
            passStarter = () -> transcodeService.startAudioPass(mediaFilePath, cacheDirPath,
                    audioStreamIndex, aq, sourceCodec, background, range);
        }

        transcodeService.ensurePassStarted(passKey, passStarter, background);

        if (target.isPresent()) {
            SegmentUploadCoordinator.UploadTarget uploadTarget = target.get();
            UUID mediaFileId = data.getMediaFileId();
            CompletableFuture<Void> passFuture = transcodeService.getActiveFuture(passKey);
            uploads.watch(cacheDirPath, segmentPrefix, uploadTarget, mediaFileId, passFuture);
        }
    }

    /**
     * Starts FFmpeg passes for all quality variants of the given media file.
     * Called after playlist generation so that .ts segments are produced eagerly.
     * Already-running or completed passes are skipped.
     *
     * @param direct    whether the stream-copy (direct) quality is included
     * @param transcode whether the re-encoded (720p + 480p) qualities are included
     */
    public void startAllPasses(UUID mediaFileId, boolean direct, boolean transcode) {
        startAllPasses(mediaFileId, direct, transcode, PassFilter.none(), null);
    }

    /**
     * @param filter which passes are worth producing — see {@link PassFilter}
     */
    public void startAllPasses(UUID mediaFileId, boolean direct, boolean transcode, PassFilter filter) {
        startAllPasses(mediaFileId, direct, transcode, filter, null);
    }

    /**
     * @param resumeMilliseconds where the viewer will pick the file up, or null. The passes begin at
     *                           that segment; what lies before it is filled in once they are through.
     */
    public void startAllPasses(UUID mediaFileId, boolean direct, boolean transcode, PassFilter filter,
                               Long resumeMilliseconds) {
        warmKeyframeGrid(mediaFileId);
        readOnlyTransaction.executeWithoutResult(_ ->
                startPasses(mediaFileId, direct, transcode, filter, resumeMilliseconds));
    }

    private void startPasses(UUID mediaFileId, boolean direct, boolean transcode, PassFilter filter,
                             Long resumeMilliseconds) {
        MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
        PreTranscodeRequest request = new PreTranscodeRequest(direct, transcode, filter, resumeMilliseconds);
        preTranscodeRequests.put(mediaFileId, request);
        pendingPasses(mediaFileId, mediaFile, request).forEach(pass -> doStartPass(pass, mediaFile));
    }

    /**
     * Starts the next pass of a pre-transcoded file that is not transcoded yet; called by
     * {@link HlsTranscodeService} whenever a background pass frees its budget. Passes that find
     * no budget at request time are dropped rather than queued, so without this a file gains only
     * as many passes per pre-transcode cycle as the background budget allows — a file with many
     * audio streams would need days to finish.
     */
    private void startNextPendingPass(UUID mediaFileId) {
        PreTranscodeRequest request = preTranscodeRequests.get(mediaFileId);
        if (request == null) {
            return;
        }
        readOnlyTransaction.executeWithoutResult(status ->
                mediaFileRepository.findById(mediaFileId).ifPresentOrElse(mediaFile -> {
                    List<TranscodePassRequestedData> pending = pendingPasses(mediaFileId, mediaFile, request);
                    if (pending.isEmpty()) {
                        // A pass that is registered but still queued (waiting for a pool thread) counts
                        // as active, not pending — so an empty list can mean "all remaining passes are
                        // momentarily in flight", not "all done". Only retire the resume request once no
                        // pass for the file is still active; otherwise a queued pass that later drops for
                        // lack of budget would never be pulled back in and the file would stall.
                        if (!transcodeService.hasActivePassForFile(mediaFileId)) {
                            preTranscodeRequests.remove(mediaFileId);
                            log.debug("All pre-transcode passes finished for {}", mediaFileId);
                        }
                        return;
                    }
                    log.debug("Starting next pre-transcode pass for {} ({} pending)", mediaFileId, pending.size());
                    doStartPass(pending.getFirst(), mediaFile);
                }, () -> preTranscodeRequests.remove(mediaFileId)));
    }

    /** The passes of this media file that are neither running nor already completed on disk. */
    private List<TranscodePassRequestedData> pendingPasses(UUID mediaFileId, MediaFileEntity mediaFile,
                                                           PreTranscodeRequest request) {
        String inputPath = resolveInputPath(mediaFile);
        PassFilter filter = request.filter();
        List<TranscodePassRequestedData> pending = new ArrayList<>();

        boolean[] includeQuality = {request.direct(), request.transcode(), request.transcode()};
        List<VideoQuality> videoQualities = VideoQuality.ORDINARY;
        List<AudioQuality> audioQualities = AudioQuality.BESIDE_VIDEO;

        List<MediaFileStreamEntity> audioStreams = audioStreamsToTranscode(mediaFile, filter);

        // Never start video passes for a file without a real video stream: FFmpeg's
        // -map 0:v:0 would grab embedded cover art and fail (or transcode a JPEG).
        boolean hasVideo = mediaFile.getMediaFileStreamEntity().stream()
                .anyMatch(HlsPlaylistBuilder::isRealVideoStream);
        for (int i = 0; hasVideo && i < videoQualities.size(); i++) {
            if (includeQuality[i] && !exceedsQualityCap(videoQualities.get(i), filter)) {
                pendingVideoPass(mediaFileId, inputPath, videoQualities.get(i), request.resumeMilliseconds()).ifPresent(pending::add);
            }
        }

        for (int qi = 0; qi < audioQualities.size(); qi++) {
            AudioQuality aq = audioQualities.get(qi);
            if (includeQuality[qi] && producesAudioPass(aq, filter)) {
                String qualityLabel = aq.getLabel();
                for (MediaFileStreamEntity audioStream : audioStreams) {
                    pendingAudioPass(mediaFileId, inputPath, qualityLabel, audioStream.getStreamIndex(),
                            request.resumeMilliseconds()).ifPresent(pending::add);
                }
            }
        }
        return pending;
    }

    /**
     * No master playlist ever points at the 64k group — the builder folds it into 192k — so producing
     * it in the background is wasted work. Interactive requests still get it on demand.
     * COPY audio is a real segmented pass (it used to be a single on-demand whole-file segment),
     * so it warms up in the background alongside the copy video pass whenever direct is requested.
     */
    private static boolean producesAudioPass(AudioQuality quality, PassFilter filter) {
        return !(filter.preTranscode() && quality == AudioQuality.Q64K);
    }

    private static boolean exceedsQualityCap(VideoQuality quality, PassFilter filter) {
        return filter.maxVideoHeight() != null
                && quality.getHeight() != null
                && quality.getHeight() > filter.maxVideoHeight();
    }

    /**
     * The audio streams worth transcoding: the ones in a preferred language, or all of them when no
     * preference was given. A file whose streams match no preference still gets its first stream, so
     * a pre-transcoded file is never warm but mute.
     */
    private static List<MediaFileStreamEntity> audioStreamsToTranscode(MediaFileEntity mediaFile, PassFilter filter) {
        List<MediaFileStreamEntity> audioStreams = mediaFile.getMediaFileStreamEntity().stream()
                .filter(s -> s.getCodecType() == StreamCodecType.AUDIO)
                .toList();
        if (filter.audioLanguages().isEmpty() || audioStreams.isEmpty()) {
            return audioStreams;
        }
        List<MediaFileStreamEntity> preferred = audioStreams.stream()
                .filter(s -> LanguageMatcher.matches(s.getLanguage(), filter.audioLanguages()))
                .toList();
        return preferred.isEmpty() ? List.of(audioStreams.getFirst()) : preferred;
    }

    private Optional<TranscodePassRequestedData> pendingVideoPass(UUID mediaFileId, String inputPath, VideoQuality vq,
                                                                  Long resumeMilliseconds) {
        String qualityLabel = vq.getLabel();
        Integer startSegment = resumeSegment(mediaFileId, inputPath,
                vq == VideoQuality.COPY ? StreamRole.videoCopy() : StreamRole.videoEncode(),
                SEG_VIDEO_PREFIX + qualityLabel + "_", resumeMilliseconds);
        String passKey = HlsTranscodeService.passKeyFor(mediaFileId + "_video_" + qualityLabel,
                startSegment == null ? 0 : startSegment);
        if (transcodeService.isPassActive(passKey) || transcodeService.hasCompletedPass(passKey)) return Optional.empty();
        if (transcodeService.hasDoneMarker(cacheDir(mediaFileId), SEG_VIDEO_PREFIX + qualityLabel + "_")) {
            log.debug("Skipping video pass for {} quality={} — pass already completed on disk", mediaFileId, qualityLabel);
            return Optional.empty();
        }
        return Optional.of(TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(mediaFileId)
                .passKey(passKey)
                .mediaFilePath(inputPath)
                .passCategory(PASS_CATEGORY_VIDEO)
                .qualityLabel(qualityLabel)
                .startSegment(startSegment)
                .background(true)
                .requestingNodeUrl(uploads.requesterOf(mediaFileId))
                .build());
    }

    private Optional<TranscodePassRequestedData> pendingAudioPass(UUID mediaFileId, String inputPath,
                                                                  String qualityLabel, int streamIdx,
                                                                  Long resumeMilliseconds) {
        Integer startSegment = resumeSegment(mediaFileId, inputPath, StreamRole.audio(streamIdx),
                SEG_AUDIO_PREFIX + streamIdx + "_" + qualityLabel + "_", resumeMilliseconds);
        String passKey = HlsTranscodeService.passKeyFor(mediaFileId + "_audio_" + streamIdx + "_" + qualityLabel,
                startSegment == null ? 0 : startSegment);
        if (transcodeService.isPassActive(passKey) || transcodeService.hasCompletedPass(passKey)) return Optional.empty();
        if (transcodeService.hasDoneMarker(cacheDir(mediaFileId), SEG_AUDIO_PREFIX + streamIdx + "_" + qualityLabel + "_")) {
            log.debug("Skipping audio pass for {} streamIdx={} quality={} — pass already completed on disk", mediaFileId, streamIdx, qualityLabel);
            return Optional.empty();
        }
        return Optional.of(TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(mediaFileId)
                .passKey(passKey)
                .mediaFilePath(inputPath)
                .passCategory(PASS_CATEGORY_AUDIO)
                .qualityLabel(qualityLabel)
                .audioStreamIndex(streamIdx)
                .startSegment(startSegment)
                .background(true)
                .requestingNodeUrl(uploads.requesterOf(mediaFileId))
                .build());
    }

    /**
     * Returns (cached) stream playlist content.
     * Filename determines the type: stream_video_*, stream_audio_*, or stream_sub_*.
     */
    public String getStreamPlaylist(UUID mediaFileId, String streamFilename) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(streamFilename);
        sharedTmp.syncFromShared(mediaFileId, cacheFile);
        if (isCurrentPlaylist(cacheFile)) {
            Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
            return Files.readString(cacheFile);
        }
        StreamPlaylistContext ctx = readOnlyTransaction.execute(status -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            return new StreamPlaylistContext(resolveInputPath(mediaFile), isAudioOnly(mediaFile),
                    mediaFile.getDurationInMilliseconds());
        });
        seedProbeCachesForAudioOnly(ctx);
        // The grid is trimmed to where this particular stream ends, and the pass is
        // started from the very same call — so the playlist can only advertise
        // segments FFmpeg will write. Audio-only files have no keyframes; the grid
        // falls back to a synthetic one that the pass uses too.
        SegmentGrid grid = transcodeService.gridFor(ctx.filePath(),
                HlsPlaylistBuilder.roleOf(streamFilename));
        Files.createDirectories(cacheFile.getParent());
        String content = seekTagged(ctx.filePath(), cacheFile,
                playlistBuilder.buildStreamPlaylist(streamFilename, grid.starts(), grid.end()));
        publishStreamPlaylist(mediaFileId, cacheFile, content);
        return content;
    }

    /**
     * The segment a pre-transcode pass should begin at so that the part the viewer is about to
     * watch comes first: the one holding the resume position, as long as something from there on
     * is still missing. Null — begin at the first missing segment — once that part is complete,
     * which is how the stretch before the resume position gets its turn.
     */
    private Integer resumeSegment(UUID mediaFileId, String inputPath, StreamRole role, String segmentPrefix,
                                  Long resumeMilliseconds) {
        if (resumeMilliseconds == null || resumeMilliseconds <= 0) {
            return null;
        }
        Path cacheDir = cacheDir(mediaFileId);
        if (!transcodeService.mayStartHalfway(inputPath, cacheDir, role.kind() == StreamRole.Kind.AUDIO)) {
            return null;
        }
        List<Double> starts = transcodeService.gridFor(inputPath, role).starts();
        double resumeSeconds = resumeMilliseconds / 1000.0;
        int segment = 0;
        while (segment + 1 < starts.size() && starts.get(segment + 1) <= resumeSeconds) {
            segment++;
        }
        if (segment == 0) {
            return null;
        }
        Set<Integer> existing = transcodeService.existingSegments(cacheDir, segmentPrefix);
        for (int i = segment; i < starts.size(); i++) {
            if (!existing.contains(i)) {
                return segment;
            }
        }
        return null;
    }

    /**
     * Returns path to (cached) video-only .ts segment.
     * <p>
     * On first request for a quality level, sends a {@code TRANSCODE_PASS_REQUESTED} event
     * to start the background FFmpeg pass, then polls until the segment appears.
     */
    public Path getVideoSegment(UUID mediaFileId, String segmentFilename) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(segmentFilename);
        String[] parts = segmentFilename.replace(".ts", "").replace(PassWorkDir.FMP4_SUFFIX, "").split("_");
        String qualityLabel = parts[2];
        String segmentPrefix = SEG_VIDEO_PREFIX + qualityLabel + "_";
        return segmentOrWait(mediaFileId, cacheFile, mediaFileId + "_video_" + qualityLabel, segmentPrefix,
                segmentIndex(parts), PASS_CATEGORY_VIDEO, qualityLabel, null);
    }

    /**
     * Returns the path to the initialization segment of the copied video in fragmented MP4. It is
     * made on the spot when it is not there: a player asks for it before any segment, and it
     * must not have to wait for a pass that begins where the player does not want to be.
     */
    public Path getFmp4Init(UUID mediaFileId) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(HlsPlaylistBuilder.FMP4_INIT);
        sharedTmp.syncFromShared(mediaFileId, cacheFile);
        if (Files.exists(cacheFile)) {
            Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
            return cacheFile;
        }
        CopyAudioContext ctx = readOnlyTransaction.execute(status -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            return new CopyAudioContext(resolveInputPath(mediaFile), fmp4TagOf(mediaFile));
        });
        if (ctx.codecName() == null) {
            throw new SegmentUnavailableException("No fragmented MP4 for the video of " + mediaFileId);
        }
        return getCachedOrGenerateBinary(cacheFile,
                out -> transcodeService.generateFmp4Init(ctx.filePath(), out, ctx.codecName()));
    }

    /** The initialization segment of an audio stream in fragmented MP4, made on the spot like that of the video. */
    public Path getFmp4AudioInit(UUID mediaFileId, int streamIdx) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(SEG_AUDIO_PREFIX + streamIdx + "_"
                + HlsPlaylistBuilder.FMP4_LABEL + "_" + HlsPlaylistBuilder.FMP4_INIT_SUFFIX);
        sharedTmp.syncFromShared(mediaFileId, cacheFile);
        if (Files.exists(cacheFile)) {
            Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
            return cacheFile;
        }
        String filePath = readOnlyTransaction.execute(status -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            return mediaFile.getMediaFileStreamEntity().stream()
                    .anyMatch(s -> s.getStreamIndex() == streamIdx && HlsCodecs.fmp4Audio(s))
                    ? resolveInputPath(mediaFile) : null;
        });
        if (filePath == null) {
            throw new SegmentUnavailableException("No fragmented MP4 for audio stream " + streamIdx + " of " + mediaFileId);
        }
        return getCachedOrGenerateBinary(cacheFile,
                out -> transcodeService.generateFmp4AudioInit(filePath, out, streamIdx));
    }

    /**
     * Returns path to (cached) audio-only segment.
     * <p>
     * All qualities (including {@code copy}) use {@code seg_audio_{streamIdx}_{bitrate}_%05d.ts}
     * ({@code .m4s} for the copy in fragmented MP4), produced by a background FFmpeg pass; the first request for a quality sends a
     * {@code TRANSCODE_PASS_REQUESTED} event.
     * Legacy format {@code seg_audio_{start}_{duration}_{streamIdx}_copy.ts} (one segment spanning
     * the whole file) is still generated on demand for playlists cached before copy audio became
     * segmented; the cache retention window retires those.
     */
    public Path getAudioSegment(UUID mediaFileId, String segmentFilename) throws IOException {
        String[] parts = segmentFilename.replace(".ts", "").replace(PassWorkDir.FMP4_SUFFIX, "").split("_");
        Path cacheFile = cacheDir(mediaFileId).resolve(segmentFilename);

        if ("copy".equals(parts[parts.length - 1])) {
            if (Files.exists(cacheFile)) {
                // Cache hits stay DB-free: repeat segment requests are the common case
                // and must not compete for pool connections during playback.
                Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
                return cacheFile;
            }
            int audioIdx = Integer.parseInt(parts[4]);
            // Resolve everything from the DB up front: the generator below runs a synchronous
            // FFmpeg invocation and must not hold entities or a connection while it does.
            CopyAudioContext ctx = readOnlyTransaction.execute(status -> {
                MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
                String codecName = mediaFile.getMediaFileStreamEntity().stream()
                        .filter(s -> s.getStreamIndex() == audioIdx)
                        .map(MediaFileStreamEntity::getCodecName)
                        .findFirst()
                        .orElse("aac");
                return new CopyAudioContext(resolveInputPath(mediaFile), codecName);
            });
            return getCachedOrGenerateBinary(cacheFile, out -> {
                double start = Double.parseDouble(parts[2]);
                double duration = Double.parseDouble(parts[3]);
                transcodeService.generateAudioSegment(ctx.filePath(), out, start, duration, audioIdx, AudioQuality.COPY, ctx.codecName());
            });
        }

        // Transcoded: seg_audio_{streamIdx}_{bitrate}_{%05d}.ts
        int streamIdx = Integer.parseInt(parts[2]);
        String bitrateLabel = parts[3];
        String segmentPrefix = SEG_AUDIO_PREFIX + streamIdx + "_" + bitrateLabel + "_";
        return segmentOrWait(mediaFileId, cacheFile, mediaFileId + "_audio_" + streamIdx + "_" + bitrateLabel,
                segmentPrefix, segmentIndex(parts), PASS_CATEGORY_AUDIO, bitrateLabel, streamIdx);
    }

    private static int segmentIndex(String[] nameParts) {
        try {
            return Integer.parseInt(nameParts[nameParts.length - 1]);
        } catch (NumberFormatException _) {
            return 0;
        }
    }

    /**
     * Serves a segment, or waits for it — and decides what it waits <i>for</i>.
     * <p>
     * A segment in the cache directory is whole (it only gets there by an atomic move), so a
     * hit is served at once. On a miss {@link RangePlanner} either finds a pass that will be at
     * this segment within {@code seek-wait-seconds}, or a pass that begins at this segment is
     * requested: that is what lets a viewer resume at minute sixty without waiting for the
     * first hour to be encoded. The decision is taken again every couple of seconds, so a pass
     * that died, or that was stopped because its range ended just short of here, is replaced.
     *
     * @param rendition        {@code <mediaFileId>_video_<label>} / {@code <mediaFileId>_audio_<idx>_<label>}
     * @param audioStreamIndex audio stream index, or {@code null} for video
     */
    @SuppressWarnings("java:S107") // one request, described once
    private Path segmentOrWait(UUID mediaFileId, Path cacheFile, String rendition, String segmentPrefix, int index,
                               String passCategory, String qualityLabel, Integer audioStreamIndex) throws IOException {
        Path cacheDir = cacheDir(mediaFileId);
        transcodeService.touchDemand(cacheDir, segmentPrefix, index);
        if (viewerDemand != null) viewerDemand.requested(cacheDir, segmentPrefix, index);
        SegmentRequest request = new SegmentRequest(mediaFileId, cacheFile, rendition, segmentPrefix, index,
                passCategory, qualityLabel, audioStreamIndex);
        Path stable = transcodeService.stableSegmentOrNull(cacheFile);
        if (stable != null) {
            lookAhead(request, cacheDir);
            return stable;
        }
        Files.createDirectories(cacheDir);

        SegmentWait wait = new SegmentWait(request, cacheDir);
        while (true) {
            long now = System.currentTimeMillis();
            stable = wait.poll(now);
            if (stable != null) return stable;
            try {
                Thread.sleep(Math.clamp(wait.deadline - now, 10, SEGMENT_POLL_MS));
            } catch (InterruptedException _) {
                Thread.currentThread().interrupt();
                throw new IOException("Interrupted while waiting for segment");
            }
        }
    }

    /**
     * Keeps the stretch right ahead of a viewer on its way. A pass that got far enough ahead of
     * its viewer was stopped (see {@link ViewerDemand}); without this the viewer would run into
     * the end of what it wrote and wait there for a new pass to start up. So with every segment
     * that is served, the first missing one within the look-ahead is planned as if it had been
     * asked for — except that it is not needed for as long as the viewer takes to get there,
     * which is the time a running pass gets to reach it before another one is started.
     */
    private void lookAhead(SegmentRequest served, Path cacheDir) {
        if (viewerDemand == null || viewerDemand.lookAheadSeconds() <= 0) return;
        long now = System.currentTimeMillis();
        Long next = nextLookAhead.get(served.rendition());
        if (next != null && now < next) return;
        nextLookAhead.put(served.rendition(), now + LOOK_AHEAD_INTERVAL_MS);
        try {
            double[] starts = viewerDemand.starts(cacheDir, served.segmentPrefix());
            if (served.index() >= starts.length
                    || transcodeService.hasDoneMarker(cacheDir, served.segmentPrefix())
                    || !transcodeService.playlistAllowsSeek(cacheDir, served.segmentPrefix())) {
                return;
            }
            java.util.TreeSet<Integer> existing =
                    new java.util.TreeSet<>(transcodeService.existingSegments(cacheDir, served.segmentPrefix()));
            double horizon = starts[served.index()] + viewerDemand.lookAheadSeconds();
            for (int i = served.index() + 1; i < starts.length && starts[i] <= horizon; i++) {
                if (existing.contains(i)) continue;
                long playsInMs = (long) ((starts[i] - starts[served.index()]) * 1000);
                SegmentRequest ahead = new SegmentRequest(served.mediaFileId(),
                        PassWorkDir.segmentPath(cacheDir, served.segmentPrefix(), i), served.rendition(),
                        served.segmentPrefix(), i, served.passCategory(), served.qualityLabel(), served.audioStreamIndex());
                new SegmentWait(ahead, cacheDir).planAhead(now, existing, playsInMs);
                return;
            }
        } catch (RuntimeException e) {
            // Looking ahead is a courtesy: the segment that was asked for is there and is served.
            log.debug("Could not look ahead of segment {} of {}: {}", served.index(), served.rendition(), e.toString());
        }
    }

    /** One segment request, as {@link #segmentOrWait} got it. */
    private record SegmentRequest(UUID mediaFileId, Path cacheFile, String rendition, String segmentPrefix, int index,
                                  String passCategory, String qualityLabel, Integer audioStreamIndex) {
    }

    /**
     * The state of one HTTP thread waiting for one segment; {@link #poll} is one round of the
     * loop in {@link #segmentOrWait} and returns the segment as soon as it is there.
     */
    private final class SegmentWait {
        private final SegmentRequest request;
        private final Path cacheDir;
        private final RangePlanner planner;
        private final long deadline = System.currentTimeMillis() + segmentTimeoutMs;
        private long nextDecision = 0;
        private long nextSync = 0;
        private String waitingOn = null;

        SegmentWait(SegmentRequest request, Path cacheDir) {
            this.request = request;
            this.cacheDir = cacheDir;
            this.planner = planners.computeIfAbsent(request.rendition(), _ -> new RangePlanner());
        }

        /** @return the segment, or null when it is not there yet */
        Path poll(long now) throws IOException {
            if (now >= nextSync) {
                sharedTmp.syncSegmentFromShared(request.mediaFileId(), request.cacheFile(), request.segmentPrefix());
                nextSync = now + SHARED_SYNC_INTERVAL_MS;
            }
            Path stable = transcodeService.stableSegmentOrNull(request.cacheFile());
            if (stable != null) return stable;
            stable = checkDoneMarker();
            if (stable != null) return stable;
            if (waitingOn != null && transcodeService.hasFailedPass(waitingOn)) {
                throw new IOException("FFmpeg pass failed for: " + waitingOn);
            }
            if (now >= deadline) {
                throw new IOException("Timeout waiting for HLS segment: " + request.cacheFile());
            }
            return now >= nextDecision ? decide(now) : null;
        }

        /** What a {@code done_} marker means for a segment that is not there. */
        private Path checkDoneMarker() throws IOException {
            if (!transcodeService.hasDoneMarker(cacheDir, request.segmentPrefix())) {
                return null;
            }
            // A pass may have delivered the segment and finished between the caller's check
            // and this one: look again before concluding anything from the marker.
            Path stable = transcodeService.stableSegmentOrNull(request.cacheFile());
            if (stable != null) return stable;
            if (!transcodeService.advertises(cacheDir, request.segmentPrefix(), request.index())) {
                // The rendition is complete and this segment is not part of it: the stream
                // ended earlier than the playlist the player holds (an older copy) says.
                throw new SegmentUnavailableException("Segment not produced by FFmpeg pass: " + request.cacheFile());
            }
            // Marked complete, yet a segment of it is gone: it has to be produced again.
            transcodeService.withdrawDoneMarker(cacheDir, request.segmentPrefix());
            return null;
        }

        /**
         * Plans a segment nobody waits for yet: a pass is requested unless one is on its way that
         * will be there within {@code neededInMs}.
         */
        void planAhead(long now, java.util.NavigableSet<Integer> existing, long neededInMs) {
            RangePlanner.Decision decision = planner.decide(request.index(), existing, now, true,
                    Math.max(neededInMs, seekWaitSeconds * 1000L), transcodeService.activeStarts(request.rendition()));
            String passKey = HlsTranscodeService.passKeyFor(request.rendition(), decision.start());
            if (decision.request() && !transcodeService.hasFailedPass(passKey)) {
                log.debug("Requesting {} ahead of its viewer", passKey);
                requestPass(request.mediaFileId(), passKey, request.passCategory(), request.qualityLabel(),
                        request.audioStreamIndex(), decision);
            }
        }

        /** Asks the planner whether to keep waiting for a running pass or to request one. */
        private Path decide(long now) throws IOException {
            nextDecision = now + DECISION_INTERVAL_MS;
            RangePlanner.Decision decision = planner.decide(request.index(),
                    new java.util.TreeSet<>(transcodeService.existingSegments(cacheDir, request.segmentPrefix())), now,
                    transcodeService.playlistAllowsSeek(cacheDir, request.segmentPrefix()), seekWaitSeconds * 1000L,
                    transcodeService.activeStarts(request.rendition()));
            waitingOn = HlsTranscodeService.passKeyFor(request.rendition(), decision.start());
            if (transcodeService.hasFailedPass(waitingOn)) {
                // A pass that failed here is not retried on every request of every viewer.
                throw new IOException("FFmpeg pass failed for: " + waitingOn);
            }
            if (decision.request()) {
                // The pass that was on its way may just have delivered it and ended, which
                // to the planner looks like nobody working on it.
                Path stable = transcodeService.stableSegmentOrNull(request.cacheFile());
                if (stable != null) return stable;
                requestPass(request.mediaFileId(), waitingOn, request.passCategory(), request.qualityLabel(),
                        request.audioStreamIndex(), decision);
            }
            return null;
        }

        /**
         * Sends a {@code TRANSCODE_PASS_REQUESTED} event for the stretch the planner asked for. The
         * media file is only loaded here, when an event actually needs to be sent.
         */
        private void requestPass(UUID mediaFileId, String passKey, String passCategory, String qualityLabel,
                                 Integer audioStreamIndex, RangePlanner.Decision range) {
            PassRequestContext ctx = readOnlyTransaction.execute(status -> {
                MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
                return new PassRequestContext(resolveInputPath(mediaFile), mediaFile.getDirectoryEntity().getName());
            });
            messageSender.sendTranscodePassRequested(
                    TranscodePassRequestedData.builder()
                            .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                            .mediaFileId(mediaFileId)
                            .passKey(passKey)
                            .mediaFilePath(ctx.inputPath())
                            .passCategory(passCategory)
                            .qualityLabel(qualityLabel)
                            .audioStreamIndex(audioStreamIndex)
                            .startSegment(range.start() > 0 ? range.start() : null)
                            .endSegment(range.endExclusive())
                            .requestingNodeUrl(uploads.requesterOf(mediaFileId))
                            .build(),
                    ctx.directoryName());
        }
    }

    /**
     * Returns (cached) WebVTT subtitle segment content.
     * Filename format: {@code seg_sub_{subtitleStreamEntityId}_{%05d}.vtt}
     */
    public String getSubtitleSegment(UUID mediaFileId, String segmentFilename) throws IOException {
        // Parse: seg_sub_{uuid}_{%05d}.vtt
        String withoutExt = segmentFilename.replace(".vtt", "");
        int lastUnderscore = withoutExt.lastIndexOf('_');
        UUID subtitleId = UUID.fromString(withoutExt.substring("seg_sub_".length(), lastUnderscore));

        Path cacheFile = cacheDir(mediaFileId).resolve(segmentFilename);
        // Serve the cache only when it was written by the current generation:
        // older generations lacked the cue-duration sanitizing and their
        // segments make players pile up eleven-minute cues.
        if (Files.exists(cacheFile) && subtitleService.isGenerationCurrent(cacheDir(mediaFileId), subtitleId)) {
            Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
            return Files.readString(cacheFile, StandardCharsets.UTF_8);
        }
        Files.createDirectories(cacheFile.getParent());

        // The subtitle stream entity is fully loaded here; generation below only reads its
        // basic fields (id, codecType, path, streamIndex), never lazy associations.
        SubtitleContext ctx = readOnlyTransaction.execute(status -> {
            MediaFileStreamEntity subtitleStream = mediaFileStreamRepository.findById(subtitleId).orElseThrow();
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            return new SubtitleContext(subtitleStream, resolveInputPath(mediaFile), externalSrtUrl(subtitleStream, mediaFile),
                    externalSrtStore(subtitleStream, mediaFile));
        });
        MediaFileStreamEntity subtitleStream = ctx.subtitleStream();
        String mediaFilePath = ctx.mediaFilePath();
        String externalSrtPath = externalSrtLocal(ctx, mediaFileId);
        String generationKey = mediaFileId + "_sub_" + subtitleId;
        Object lock = subtitleLocks.computeIfAbsent(generationKey, k -> new Object());
        synchronized (lock) {
            if (!Files.exists(cacheFile)
                    || !subtitleService.isGenerationCurrent(cacheDir(mediaFileId), subtitleId)) {
                subtitleService.generateSubtitleSegments(subtitleStream, mediaFilePath, externalSrtPath, mediaFileId,
                        cacheDir(mediaFileId), transcodeService.gridFor(mediaFilePath, StreamRole.subtitle()));
            }
        }
        return Files.readString(cacheFile, StandardCharsets.UTF_8);
    }

    /**
     * Returns path to (cached) SRT subtitle file.
     * Filename format: {@code sub_{subtitleStreamEntityId}.srt}
     * <p>
     * For external subtitles the original file is returned directly.
     * For embedded subtitles the stream is extracted to SRT and cached.
     */
    public Path getSrtSubtitle(UUID mediaFileId, String filename) throws IOException {
        UUID subtitleId = UUID.fromString(filename.replace("sub_", "").replace(".srt", ""));
        SubtitleContext ctx = readOnlyTransaction.execute(status -> {
            MediaFileStreamEntity stream = mediaFileStreamRepository.findById(subtitleId).orElseThrow();
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            String mediaFilePath = stream.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE ? null
                    : resolveInputPath(mediaFile);
            return new SubtitleContext(stream, mediaFilePath, externalSrtUrl(stream, mediaFile), externalSrtStore(stream, mediaFile));
        });
        MediaFileStreamEntity stream = ctx.subtitleStream();

        String sourceSrtPath;
        if (stream.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE) {
            sourceSrtPath = externalSrtLocal(ctx, mediaFileId);
        } else {
            Files.createDirectories(cacheDir(mediaFileId));
            sourceSrtPath = subtitleService.extractEmbeddedSubtitleToSrt(stream, ctx.mediaFilePath(), cacheDir(mediaFileId));
        }

        // Generation-stamped name: pre-sanitizing offset files must not be
        // served from cache forever (see HlsSubtitleService.SUBTITLE_GENERATION).
        Path offsetPath = cacheDir(mediaFileId).resolve(
                "sub_" + subtitleId + "_offset_g" + HlsSubtitleService.SUBTITLE_GENERATION + ".srt");
        subtitleService.writeSrtWithOffset(sourceSrtPath, offsetPath);
        return offsetPath;
    }

    /**
     * Returns a (cached) bitmap subtitle artifact: the cue index {@code bsub_{streamId}.json}
     * or one of its sprite sheets {@code bsub_{streamId}_{NN}.png}. The first miss generates
     * the artifacts of <em>every</em> bitmap stream of the file — reading the container once
     * is the whole cost, so the next language is free.
     */
    public Path getBitmapSubtitleFile(UUID mediaFileId, String fileName) throws IOException {
        UUID streamId = HlsBitmapSubtitleService.streamIdOf(fileName);
        Path file = cacheDir(mediaFileId).resolve(fileName);
        if (!bitmapSubtitleReady(mediaFileId, streamId, file)) {
            generateBitmapSubtitles(mediaFileId);
        }
        if (!Files.exists(file)) {
            throw new NoSuchElementException("No bitmap subtitle file " + fileName);
        }
        Files.setLastModifiedTime(file, FileTime.fromMillis(System.currentTimeMillis()));
        return file;
    }

    /** Local first, then the shared tmp store: another node may have generated them already. */
    private boolean bitmapSubtitleReady(UUID mediaFileId, UUID streamId, Path file) {
        Path dir = cacheDir(mediaFileId);
        sharedTmp.syncFromShared(mediaFileId, HlsBitmapSubtitleService.generationMarker(dir, streamId));
        return bitmapSubtitleService.isGenerationCurrent(dir, streamId) && sharedTmp.syncFromShared(mediaFileId, file);
    }

    private void generateBitmapSubtitles(UUID mediaFileId) throws IOException {
        // Streams are fully loaded here; generation only reads their basic fields.
        BitmapSubtitleContext ctx = readOnlyTransaction.execute(status -> {
            MediaFileEntity mediaFile = mediaFileRepository.findById(mediaFileId).orElseThrow();
            List<MediaFileStreamEntity> streams = mediaFile.getMediaFileStreamEntity().stream()
                    .filter(HlsBitmapSubtitleService::isSupported)
                    .toList();
            return new BitmapSubtitleContext(resolveInputPath(mediaFile), streams);
        });
        if (ctx.streams().isEmpty()) {
            return;
        }
        Path dir = cacheDir(mediaFileId);
        Object lock = subtitleLocks.computeIfAbsent(mediaFileId + "_bsub", k -> new Object());
        synchronized (lock) {
            List<MediaFileStreamEntity> missing = ctx.streams().stream()
                    .filter(s -> {
                        sharedTmp.syncFromShared(mediaFileId, HlsBitmapSubtitleService.generationMarker(dir, s.getId()));
                        return !bitmapSubtitleService.isGenerationCurrent(dir, s.getId());
                    })
                    .toList();
            if (missing.isEmpty()) {
                return;
            }
            List<Path> written = bitmapSubtitleService.generate(ctx.mediaFilePath(), missing, dir);
            Optional<TmpStore> shared = tmpStoreProvider.shared();
            if (shared.isPresent()) {
                // markers come after their files in the list, so a reader never sees a marker without them
                for (Path file : written) {
                    shared.get().put(mediaFileId, file);
                }
            }
        }
    }

    /**
     * Starts the bitmap subtitle generation in the background while playback is being set up,
     * so the index is usually there by the time a viewer picks the track. On a virtual thread,
     * not the transcode executor: it is I/O bound and must not cost a transcode slot.
     */
    private void warmBitmapSubtitles(UUID mediaFileId, List<MediaFileStreamEntity> streams) {
        if (streams.stream().noneMatch(HlsBitmapSubtitleService::isSupported)) {
            return;
        }
        Thread.ofVirtual().name("bsub-warm-" + mediaFileId).start(() -> {
            try {
                generateBitmapSubtitles(mediaFileId);
            } catch (IOException | RuntimeException e) {
                log.warn("Could not pre-generate bitmap subtitles for {}: {}", mediaFileId, e.toString());
            }
        });
    }

    // ========== Stream playlist pre-generation ==========

    private void preGenerateStreamPlaylists(MediaFileEntity mediaFile, UUID mediaFileId, MasterRequest request)
            throws IOException {
        boolean direct = request.direct();
        boolean transcode = request.transcode();
        SubtitleFormat subtitleFormat = request.subtitleFormat();
        UUID burnSubtitle = request.burnSubtitle();
        String filePath = resolveInputPath(mediaFile);
        boolean audioOnly = isAudioOnly(mediaFile);
        seedProbeCachesForAudioOnly(new StreamPlaylistContext(filePath, audioOnly,
                mediaFile.getDurationInMilliseconds()));
        double totalDuration = transcodeService.getTotalDuration(filePath);

        List<MediaFileStreamEntity> streams = mediaFile.getMediaFileStreamEntity();
        List<MediaFileStreamEntity> audioStreams = streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.AUDIO)
                .toList();
        // Same filter as HlsPlaylistBuilder: image subtitles never get a
        // rendition in the master, so pre-writing their playlists only
        // produces orphans.
        List<MediaFileStreamEntity> subtitleStreams = streams.stream()
                .filter(s -> (s.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE
                        || s.getCodecType() == StreamCodecType.SUBTITLE)
                        && !HlsPlaylistBuilder.isImageSubtitle(s))
                .toList();

        // Audio-only files get every stream playlist regardless of the requested stream
        // settings: they are a few hundred bytes each, and it makes every master variant
        // (see writeAllMasterVariantsForAudioOnly) a complete cache hit.
        boolean[] includeVideo = audioOnly
                ? new boolean[]{true, true, true}
                : new boolean[]{direct, transcode, transcode};

        boolean hasVideoStream = streams.stream().anyMatch(HlsPlaylistBuilder::isRealVideoStream);
        if (transcodeService.getCachedKeyframes(filePath).isEmpty() && !audioOnly) {
            log.warn("No keyframes found for {}, falling back to a synthetic grid", filePath);
        }

        if (hasVideoStream && burnSubtitle != null) {
            preGenerateBurnInPlaylists(mediaFileId, filePath, burnSubtitle);
        } else if (hasVideoStream) {
            preGenerateVideoPlaylists(mediaFileId, filePath, includeVideo);
            if (HlsPlaylistBuilder.offersFullHd(request, streams)) {
                preGenerateVideoPlaylist(mediaFileId, filePath, VideoQuality.Q1080P);
            }
        }

        // Every rendition the master names, and beside them the copy, 192k and 64k ones that go
        // with the video qualities asked for: a player that still holds an older master asks for those.
        for (int i = 0; i < includeVideo.length; i++) {
            if (!includeVideo[i]) continue;
            AudioQuality quality = AudioQuality.BESIDE_VIDEO.get(i);
            preGenerateAudioPlaylists(mediaFileId, filePath, audioStreams, _ -> quality);
        }
        for (HlsPlaylistBuilder.AudioGroup group : HlsPlaylistBuilder.groupsOf(request)) {
            preGenerateAudioPlaylists(mediaFileId, filePath, audioStreams,
                    stream -> group.qualityOf(stream, request.fmp4Audio()));
        }
        if (burnSubtitle != null) {
            // The one subtitle is in the picture: no renditions, and no sprite sheets to warm up.
            return;
        }
        preGenerateSubtitlePlaylists(mediaFileId, filePath, subtitleStreams, subtitleFormat, totalDuration);
        warmBitmapSubtitles(mediaFileId, streams);
    }

    /** The playlists of the re-encoded variants with a subtitle burned in; they share the grid of the ordinary ones. */
    private void preGenerateBurnInPlaylists(UUID mediaFileId, String filePath, UUID burnSubtitle) throws IOException {
        SegmentGrid grid = transcodeService.gridFor(filePath, StreamRole.videoEncode());
        for (VideoQuality vq : VideoQuality.ORDINARY) {
            if (vq == VideoQuality.COPY) continue;
            String label = BurnIn.label(vq, burnSubtitle);
            writeStreamPlaylistIfAbsent(mediaFileId, filePath, STREAM_VIDEO_PREFIX + label + EXT_M3U8, grid,
                    (start, dur, idx) -> String.format(Locale.ROOT, "seg_video_%s_%05d.ts", label, idx));
        }
    }

    // ========== Burned-in subtitles ==========

    /**
     * Refuses a burn-in request that cannot be served, while the caller can still be told why:
     * a stream that is no subtitle of this file, or a text subtitle on a server whose FFmpeg
     * was built without libass.
     */
    private void requireBurnable(MediaFileEntity mediaFile, UUID burnSubtitle) {
        if (burnSubtitle == null) {
            return;
        }
        MediaFileStreamEntity stream = BurnIn.resolve(mediaFile.getMediaFileStreamEntity(), burnSubtitle);
        if (stream == null) {
            throw new IllegalArgumentException("Stream " + burnSubtitle + " is not a subtitle of media file "
                    + mediaFile.getId());
        }
        boolean bitmap = HlsPlaylistBuilder.isImageSubtitle(stream);
        if (burnInSupport != null && !(bitmap ? burnInSupport.bitmap() : burnInSupport.text())) {
            throw new BurnInUnavailableException("This server's FFmpeg cannot burn in "
                    + (bitmap ? "bitmap" : "text") + " subtitles");
        }
    }

    /** Inside the read transaction: everything a burned-in pass needs of the database. */
    private BurnInContext burnInContext(MediaFileEntity mediaFile, UUID burnSubtitle) {
        MediaFileStreamEntity stream = BurnIn.resolve(mediaFile.getMediaFileStreamEntity(), burnSubtitle);
        if (stream == null) {
            throw new IllegalStateException("Stream " + burnSubtitle + " is not a subtitle of media file "
                    + mediaFile.getId());
        }
        Integer videoWidth = mediaFile.getMediaFileStreamEntity().stream()
                .filter(HlsPlaylistBuilder::isRealVideoStream)
                .findFirst()
                .map(MediaFileStreamEntity::getWidth)
                .orElse(null);
        BurnIn.Source source = new BurnIn.Source(burnSubtitle, HlsPlaylistBuilder.isImageSubtitle(stream),
                stream.getStreamIndex(), videoWidth);
        return new BurnInContext(source, new SubtitleContext(stream, resolveInputPath(mediaFile),
                externalSrtUrl(stream, mediaFile), externalSrtStore(stream, mediaFile)));
    }

    /** The SRT of an external subtitle, readable on this node; null for an embedded stream. */
    private String burnInSrt(BurnInContext burnIn, UUID mediaFileId) {
        try {
            return externalSrtLocal(burnIn.subtitle(), mediaFileId);
        } catch (IOException e) {
            throw new java.io.UncheckedIOException("Could not fetch subtitle " + burnIn.source().streamId()
                    + " of " + mediaFileId + " for burning in", e);
        }
    }

    private void preGenerateVideoPlaylists(UUID mediaFileId, String filePath, boolean[] includeVideo) throws IOException {
        for (int i = 0; i < includeVideo.length; i++) {
            if (includeVideo[i]) preGenerateVideoPlaylist(mediaFileId, filePath, VideoQuality.ORDINARY.get(i));
        }
    }

    private void preGenerateVideoPlaylist(UUID mediaFileId, String filePath, VideoQuality vq) throws IOException {
        String qualityLabel = vq.getLabel();
        SegmentGrid grid = transcodeService.gridFor(filePath,
                vq == VideoQuality.COPY ? StreamRole.videoCopy() : StreamRole.videoEncode());
        writeStreamPlaylistIfAbsent(mediaFileId, filePath, STREAM_VIDEO_PREFIX + qualityLabel + EXT_M3U8, grid,
                (start, dur, idx) -> String.format(Locale.ROOT, "seg_video_%s_%05d.ts", qualityLabel, idx));
    }

    private void preGenerateAudioPlaylists(UUID mediaFileId, String filePath, List<MediaFileStreamEntity> audioStreams,
                                           Function<MediaFileStreamEntity, AudioQuality> servedAs) throws IOException {
        for (MediaFileStreamEntity as : audioStreams) {
            writeStreamPlaylistIfAbsent(mediaFileId, filePath, HlsPlaylistBuilder.audioPlaylistName(as, servedAs.apply(as)),
                    transcodeService.gridFor(filePath, StreamRole.audio(as.getStreamIndex())));
        }
    }

    private void preGenerateSubtitlePlaylists(UUID mediaFileId, String filePath,
                                               List<MediaFileStreamEntity> subtitleStreams,
                                               SubtitleFormat subtitleFormat, double totalDuration) throws IOException {
        String formatLabel = subtitleFormat.name().toLowerCase();
        for (MediaFileStreamEntity ss : subtitleStreams) {
            String filename = "stream_sub_" + ss.getId() + "_" + formatLabel + EXT_M3U8;
            if (subtitleFormat == SubtitleFormat.SRT) {
                writePlaylistIfAbsent(mediaFileId, filename,
                        playlistBuilder.buildSingleSegmentPlaylist(totalDuration, "sub_" + ss.getId() + ".srt"));
            } else {
                UUID ssId = ss.getId();
                // Subtitle segments are written by HlsSubtitleService itself, so they
                // always exist: this grid is deliberately untrimmed.
                SegmentGrid grid = transcodeService.gridFor(filePath, StreamRole.subtitle());
                writeStreamPlaylistIfAbsent(mediaFileId, filePath, filename, grid,
                        (start, dur, idx) -> String.format(Locale.ROOT, "seg_sub_%s_%05d.vtt", ssId, idx));
            }
        }
    }

    /**
     * For audio-only files, also writes the master playlists for every other stream-settings
     * combination the client can request. All stream playlists exist for audio-only files
     * (see preGenerateStreamPlaylists), so each variant is a handful of string writes and any
     * later stream-settings choice is an instant cache hit instead of a queue round-trip.
     */
    private void writeAllMasterVariantsForAudioOnly(MediaFileEntity mediaFile, UUID mediaFileId) throws IOException {
        if (!isAudioOnly(mediaFile)) {
            return;
        }
        boolean[][] directTranscodeCombos = {{true, false}, {false, true}, {true, true}};
        for (boolean[] combo : directTranscodeCombos) {
            for (SubtitleFormat format : SubtitleFormat.values()) {
                Path variantFile = cacheDir(mediaFileId).resolve(MasterRequest.builder()
                        .direct(combo[0]).transcode(combo[1]).subtitleFormat(format).build().cacheFilename());
                if (Files.exists(variantFile)) {
                    continue;
                }
                String content = playlistBuilder.buildMasterPlaylist(mediaFile, combo[0], combo[1], format);
                if (content.contains(EXT_X_MEDIA) || content.contains(EXT_X_STREAM_INF)) {
                    Files.writeString(variantFile, content);
                }
            }
        }
    }

    /**
     * A file counts as audio-only when it has been analyzed (stream rows exist) and none of
     * the streams is video. An un-analyzed file (no stream rows) is NOT audio-only: its
     * probes must still run.
     */
    private static boolean isAudioOnly(MediaFileEntity mediaFile) {
        List<MediaFileStreamEntity> streams = mediaFile.getMediaFileStreamEntity();
        return streams != null && !streams.isEmpty()
                && streams.stream().noneMatch(HlsPlaylistBuilder::isRealVideoStream);
    }

    /**
     * Audio-only files need no ffprobe at all: the keyframe probe scans the whole file over
     * the mount only to find no video packets, and the duration is already in the database
     * from analysis. Seeding both caches here also keeps the later FFmpeg passes
     * (startAudioPass reads the same caches) probe-free.
     */
    private void seedProbeCachesForAudioOnly(StreamPlaylistContext ctx) {
        if (!ctx.audioOnly()) {
            return;
        }
        transcodeService.seedAudioOnlyKeyframes(ctx.filePath());
        if (ctx.durationInMilliseconds() > 0) {
            transcodeService.seedDuration(ctx.filePath(), ctx.durationInMilliseconds() / 1000.0);
        }
    }

    /** The playlist of the copied video in fragmented MP4. */
    private static final String FMP4_PLAYLIST = STREAM_VIDEO_PREFIX + HlsPlaylistBuilder.FMP4_LABEL + EXT_M3U8;

    /** The sample entry the video of a file gets in fragmented MP4, or null when it cannot be served that way. */
    private static String fmp4TagOf(MediaFileEntity mediaFile) {
        return mediaFile.getMediaFileStreamEntity().stream()
                .filter(HlsPlaylistBuilder::isRealVideoStream)
                .findFirst()
                .map(HlsCodecs::fmp4Tag)
                .orElse(null);
    }

    private void writeStreamPlaylistIfAbsent(UUID mediaFileId, String filePath, String filename, SegmentGrid grid)
            throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(filename);
        if (!isCurrentPlaylist(cacheFile)) {
            String content = seekTagged(filePath, cacheFile,
                    playlistBuilder.buildStreamPlaylist(filename, grid.starts(), grid.end()));
            publishStreamPlaylist(mediaFileId, cacheFile, content);
        }
    }

    private void writeStreamPlaylistIfAbsent(UUID mediaFileId, String filePath, String filename, SegmentGrid grid,
                                              HlsPlaylistBuilder.SegmentNamer namer) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(filename);
        if (!isCurrentPlaylist(cacheFile)) {
            String content = seekTagged(filePath, cacheFile,
                    playlistBuilder.buildVodPlaylist(grid.starts(), grid.end(), namer));
            publishStreamPlaylist(mediaFileId, cacheFile, content);
        }
    }

    /**
     * Puts a freshly built stream playlist in place of an absent or older-generation one.
     * <p>
     * Building it can take long (the probes behind the grid), and a second thread — another
     * consumer on a duplicate event, or a player asking for this playlist directly — may have
     * built and written the same one in the meantime. Whoever comes second must find a current
     * playlist and leave it alone: without the second look it would take the fresh playlist for
     * an old one and delete the segments its passes are writing.
     */
    private void publishStreamPlaylist(UUID mediaFileId, Path cacheFile, String content) throws IOException {
        synchronized (playlistPublishLocks.computeIfAbsent(mediaFileId, _ -> new Object())) {
            if (isCurrentPlaylist(cacheFile)) {
                return;
            }
            retireOlderGeneration(mediaFileId, cacheFile);
            writePlaylistAtomically(cacheFile, content);
        }
    }

    /**
     * Marks the playlist of a rendition whose passes may begin halfway. The node that serves a
     * viewer reads it from there — it has the playlist, but not necessarily the probe results.
     */
    private String seekTagged(String filePath, Path playlist, String content) {
        String name = playlist.getFileName().toString();
        boolean audio = name.startsWith(STREAM_AUDIO_PREFIX);
        if (!audio && !name.startsWith(STREAM_VIDEO_PREFIX)) {
            return content;
        }
        return transcodeService.mayStartHalfway(filePath, playlist.getParent(), audio)
                ? HlsPlaylistBuilder.withSeekTag(content)
                : content;
    }

    /**
     * A playlist of an older generation is about to be replaced: the segments written for it sit
     * on that generation's timeline (generation 3 stopped shifting each pass's timestamps), and
     * a rendition must not be assembled from both. They go before the new playlist appears, so
     * no player that reads the new one can be handed an old segment.
     */
    private void retireOlderGeneration(UUID mediaFileId, Path playlist) {
        String name = playlist.getFileName().toString();
        if (!Files.exists(playlist) || !(name.startsWith(STREAM_VIDEO_PREFIX) || name.startsWith(STREAM_AUDIO_PREFIX))) {
            return;
        }
        String segmentPrefix = "seg_" + name.substring("stream_".length(), name.length() - EXT_M3U8.length()) + "_";
        log.info("Removing the segments of {} for {}: written by an older generation", segmentPrefix, mediaFileId);
        transcodeService.deleteSegments(playlist.getParent(), file -> file.startsWith(segmentPrefix)
                || file.equals(HlsTranscodeService.DONE_MARKER_PREFIX + segmentPrefix));
        sharedTmp.retire(mediaFileId);
    }

    /**
     * Whether a cached playlist was written with the current grid generation. One
     * from before is treated as absent and regenerated — otherwise a directory
     * cached while playlists could over-promise keeps serving that promise.
     */
    private static boolean isCurrentPlaylist(Path cacheFile) throws IOException {
        return Files.exists(cacheFile) && Files.readString(cacheFile).contains(HlsPlaylistBuilder.GRID_TAG);
    }

    /**
     * Writes a playlist through a temporary file: readers do a plain readString,
     * and must see either the whole old file or the whole new one.
     */
    static void writePlaylistAtomically(Path target, String content) throws IOException {
        // A name of its own: two writers of one playlist must not move each other's temp file away.
        Path tmp = target.resolveSibling(target.getFileName() + "." + UUID.randomUUID() + ".tmp");
        try {
            Files.writeString(tmp, content);
            try {
                Files.move(tmp, target, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } catch (IOException _) {
                Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING);
            }
        } finally {
            Files.deleteIfExists(tmp);
        }
    }

    private void writePlaylistIfAbsent(UUID mediaFileId, String filename, String content) throws IOException {
        Path cacheFile = cacheDir(mediaFileId).resolve(filename);
        if (!Files.exists(cacheFile)) {
            Files.writeString(cacheFile, content);
        }
    }

    // ========== Remote node helpers (push targets live in SegmentUploadCoordinator) ==========

    private boolean isRemote(MediaFileEntity mediaFile) {
        return inputResolver.isRemote(mediaFile);
    }

    private String resolveInputPath(MediaFileEntity mediaFile) {
        String path = inputResolver.resolve(mediaFile);
        transcodeService.registerSource(path, mediaFile.getId(), mediaFile.getSize());
        return path;
    }

    /** Inside the read transaction: the store of a sidecar .srt in an S3 directory this node is attached to, else null. */
    private ObjectStore externalSrtStore(MediaFileStreamEntity stream, MediaFileEntity mediaFile) {
        if (stream.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE || !ObjectRef.isS3Uri(stream.getPath())
                || isRemote(mediaFile)) {
            return null;
        }
        return objectStoreRegistry.forUri(stream.getPath()).orElse(null);
    }

    /** Inside the read transaction: the owner's download URL for a remote external subtitle, else null. */
    private String externalSrtUrl(MediaFileStreamEntity stream, MediaFileEntity mediaFile) {
        if (stream.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE || !isRemote(mediaFile)) {
            return null;
        }
        return inputResolver.subtitleDownloadUrl(mediaFile, stream);
    }

    /**
     * Where the SRT of an external subtitle stream can be read on this node. Its {@code path}
     * is local to the owning node (cache directory or a sidecar next to the media), so when the
     * file is remote it is fetched once into this file's transcode cache dir; the tmp cleanup
     * removes it together with the segments.
     */
    private String externalSrtLocal(SubtitleContext ctx, UUID mediaFileId) throws IOException {
        MediaFileStreamEntity stream = ctx.subtitleStream();
        if (stream.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE) {
            return null;
        }
        if (ctx.externalSrtUrl() == null && ctx.externalSrtStore() == null) {
            return stream.getPath();
        }
        Path local = cacheDir(mediaFileId).resolve("ext_" + stream.getId() + ".srt");
        if (!Files.exists(local)) {
            Files.createDirectories(local.getParent());
            if (ctx.externalSrtUrl() != null) {
                remoteNodeClient.downloadToFile(ctx.externalSrtUrl(), local);
            } else {
                // a sidecar .srt in the S3 library directory this node is attached to
                ctx.externalSrtStore().copyToLocal(ObjectRef.parse(stream.getPath()).key(), local);
            }
        }
        return local.toString();
    }

    // ========== Polling ==========

    /**
     * Transcode events are published to the default exchange with the queue name as routing key,
     * so a message for a queue no node declared is discarded by the broker without a trace. Rather
     * than pinning a request thread for the full master-playlist timeout waiting for a playlist
     * that can never arrive, fail immediately when the target queue does not exist.
     */
    private void requireTranscodeQueue(String directoryName, UUID mediaFileId) throws IOException {
        String queue = APP_ISTER_SERVER_TRANSCODE_REQUESTED + "." + directoryName;
        if (amqpAdmin.getQueueProperties(queue) == null) {
            throw new IOException("No transcoder is listening on queue " + queue
                    + " for media file " + mediaFileId + "; its directory is not served by any node");
        }
    }

    // ========== Cache helpers ==========

    private Path cacheDir(UUID mediaFileId) {
        return Paths.get(tmpDir, mediaFileId.toString());
    }

    /**
     * A cached master is only served when it has stream entries and carries the
     * current {@link HlsPlaylistBuilder#MASTER_TAG}; anything older is regenerated,
     * so a bump of that tag repairs every cache directory on its next request.
     */
    private static boolean isCurrentMaster(String cached) {
        return (cached.contains(EXT_X_MEDIA) || cached.contains(EXT_X_STREAM_INF))
                && cached.contains(HlsPlaylistBuilder.MASTER_TAG);
    }

    /**
     * Returns the cached file, generating it first when absent. The generator writes to a
     * {@code .part} sibling that is atomically moved into place on success: the cache file
     * either does not exist or is complete, so a request arriving mid-generation can never
     * be served a half-written file (the client would see it as a corrupt segment and, for
     * ffmpeg-based players, retry from byte 0 in a loop). Concurrent requests for the same
     * file share one generation via a per-file lock instead of racing a second FFmpeg run.
     */
    private Path getCachedOrGenerateBinary(Path cacheFile, Consumer<Path> generator) throws IOException {
        if (Files.exists(cacheFile)) {
            Files.setLastModifiedTime(cacheFile, FileTime.fromMillis(System.currentTimeMillis()));
            return cacheFile;
        }
        Files.createDirectories(cacheFile.getParent());
        Object lock = binaryGenerationLocks.computeIfAbsent(cacheFile, k -> new Object());
        try {
            synchronized (lock) {
                if (!Files.exists(cacheFile)) {
                    Path partFile = cacheFile.resolveSibling(cacheFile.getFileName() + ".part");
                    generator.accept(partFile);
                    Files.move(partFile, cacheFile,
                            StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
                }
            }
        } finally {
            binaryGenerationLocks.remove(cacheFile);
        }
        return cacheFile;
    }

    // ========== Plain-value carriers for the short read-only transactions ==========

    private record StreamPlaylistContext(String filePath, boolean audioOnly, long durationInMilliseconds) {
    }

    private record CopyAudioContext(String filePath, String codecName) {
    }

    private record PassRequestContext(String inputPath, String directoryName) {
    }

    /**
     * @param externalSrtUrl tokenized download URL of an {@code EXTERNAL_SUBTITLE} stream when the
     *                       media file lives on another node; null when local or not external.
     */
    private record BitmapSubtitleContext(String mediaFilePath, List<MediaFileStreamEntity> streams) {
    }

    private record BurnInContext(BurnIn.Source source, SubtitleContext subtitle) {
    }

    private record SubtitleContext(MediaFileStreamEntity subtitleStream, String mediaFilePath, String externalSrtUrl,
                                   ObjectStore externalSrtStore) {
    }
}
