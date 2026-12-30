package app.ister.transcoder;

import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.node.RemoteNodeClient;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.storage.ObjectRef;
import app.ister.core.storage.ObjectStore;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.core.storage.TmpStore;
import app.ister.core.storage.TmpStoreProvider;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.attribute.FileTime;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.Consumer;

/**
 * The subtitles of a file that is being played, in each form a player can ask for: WebVTT
 * segments, one SRT, the sprite sheets of bitmap subtitles, and burned into the picture. Finds
 * the text wherever it is (inside the file, beside it, on another node or in a bucket). Split out
 * of {@link HlsService}, which decides what is played and hands every subtitle request on.
 */
@Service
@Slf4j
public class PlaybackSubtitles {

    private final HlsSubtitleService subtitleService;
    private final HlsBitmapSubtitleService bitmapSubtitleService;
    private final HlsTranscodeService transcodeService;
    private final MediaFileRepository mediaFileRepository;
    private final MediaFileStreamRepository mediaFileStreamRepository;
    private final RemoteNodeClient remoteNodeClient;
    private final MediaFileInputResolver inputResolver;
    private final ObjectStoreRegistry objectStoreRegistry;
    private final TmpStoreProvider tmpStoreProvider;
    private final SharedTmpReadThrough sharedTmp;

    /** Short read-only transactions, for the reason given at the one of {@link HlsService}. */
    private final TransactionTemplate readOnlyTransaction;

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;

    /** Per-subtitle locks to prevent duplicate segment generation for the same subtitle stream. */
    private final ConcurrentHashMap<String, Object> subtitleLocks = new ConcurrentHashMap<>();

    private BurnInSupport burnInSupport;

    /** Optional: without it a burn-in request is not checked against what FFmpeg can do. */
    @org.springframework.beans.factory.annotation.Autowired(required = false)
    public void setBurnInSupport(BurnInSupport burnInSupport) {
        this.burnInSupport = burnInSupport;
    }

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public PlaybackSubtitles(HlsSubtitleService subtitleService, HlsBitmapSubtitleService bitmapSubtitleService,
                             HlsTranscodeService transcodeService, MediaFileRepository mediaFileRepository,
                             MediaFileStreamRepository mediaFileStreamRepository, RemoteNodeClient remoteNodeClient,
                             MediaFileInputResolver inputResolver, ObjectStoreRegistry objectStoreRegistry,
                             TmpStoreProvider tmpStoreProvider, SharedTmpReadThrough sharedTmp,
                             PlatformTransactionManager transactionManager) {
        this.subtitleService = subtitleService;
        this.bitmapSubtitleService = bitmapSubtitleService;
        this.transcodeService = transcodeService;
        this.mediaFileRepository = mediaFileRepository;
        this.mediaFileStreamRepository = mediaFileStreamRepository;
        this.remoteNodeClient = remoteNodeClient;
        this.inputResolver = inputResolver;
        this.objectStoreRegistry = objectStoreRegistry;
        this.tmpStoreProvider = tmpStoreProvider;
        this.sharedTmp = sharedTmp;
        this.readOnlyTransaction = new TransactionTemplate(transactionManager);
        this.readOnlyTransaction.setReadOnly(true);
    }

    /**
     * Returns (cached) WebVTT subtitle segment content.
     * Filename format: {@code seg_sub_{subtitleStreamEntityId}_{%05d}.vtt}
     */
    public String segment(UUID mediaFileId, String segmentFilename) throws IOException {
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
    public Path srt(UUID mediaFileId, String filename) throws IOException {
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
    public Path bitmapFile(UUID mediaFileId, String fileName) throws IOException {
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
    void warmBitmap(UUID mediaFileId, List<MediaFileStreamEntity> streams) {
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

    /**
     * Refuses a burn-in request that cannot be served, while the caller can still be told why:
     * a stream that is no subtitle of this file, or a text subtitle on a server whose FFmpeg
     * was built without libass.
     */
    void requireBurnable(MediaFileEntity mediaFile, UUID burnSubtitle) {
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

    /**
     * The start of a pass that draws a subtitle on the picture. Called inside the read
     * transaction; the subtitle file is fetched or copied out when the pass is run, on its own
     * thread, because a transaction must not wait for a download or an FFmpeg run.
     */
    Runnable burnInPass(MediaFileEntity mediaFile, UUID burnSubtitle, Consumer<HlsTranscodeService.BurnInRequest> pass) {
        BurnInContext burnIn = burnInContext(mediaFile, burnSubtitle);
        UUID mediaFileId = mediaFile.getId();
        return () -> pass.accept(new HlsTranscodeService.BurnInRequest(burnIn.source(), burnInSrt(burnIn, mediaFileId)));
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

    /** Inside the read transaction: the store of a sidecar .srt in an S3 directory this node is attached to, else null. */
    private ObjectStore externalSrtStore(MediaFileStreamEntity stream, MediaFileEntity mediaFile) {
        if (stream.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE || !ObjectRef.isS3Uri(stream.getPath())
                || inputResolver.isRemote(mediaFile)) {
            return null;
        }
        return objectStoreRegistry.forUri(stream.getPath()).orElse(null);
    }

    /** Inside the read transaction: the owner's download URL for a remote external subtitle, else null. */
    private String externalSrtUrl(MediaFileStreamEntity stream, MediaFileEntity mediaFile) {
        if (stream.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE || !inputResolver.isRemote(mediaFile)) {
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

    private String resolveInputPath(MediaFileEntity mediaFile) {
        String path = inputResolver.resolve(mediaFile);
        transcodeService.registerSource(path, mediaFile.getId(), mediaFile.getSize());
        return path;
    }

    private Path cacheDir(UUID mediaFileId) {
        return Paths.get(tmpDir, mediaFileId.toString());
    }

    private record BitmapSubtitleContext(String mediaFilePath, List<MediaFileStreamEntity> streams) {
    }

    private record BurnInContext(BurnIn.Source source, SubtitleContext subtitle) {
    }

    /**
     * @param externalSrtUrl tokenized download URL of an {@code EXTERNAL_SUBTITLE} stream when the
     *                       media file lives on another node; null when local or not external.
     */
    private record SubtitleContext(MediaFileStreamEntity subtitleStream, String mediaFilePath, String externalSrtUrl,
                                   ObjectStore externalSrtStore) {
    }
}
