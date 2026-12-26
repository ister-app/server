package app.ister.disk.events.mediafilefound;

import app.ister.core.entity.*;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.EventType;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.UploadSessionStatus;
import app.ister.core.eventdata.DetectSegmentsData;
import app.ister.core.eventdata.ImageFoundData;
import app.ister.core.eventdata.MediaFileFoundData;
import app.ister.core.eventdata.SubtitleExtractRequestedData;
import app.ister.disk.events.subtitleextract.SubtitleExtractor;
import app.ister.core.repository.*;
import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.service.MessageSender;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.CacheStore;
import app.ister.core.storage.SourceUris;
import app.ister.core.status.ActivityContext;
import app.ister.core.status.ActivitySubjects;
import app.ister.core.utils.AfterCommitPublisher;
import app.ister.disk.events.subtitlefilefound.SidecarSubtitleLinker;
import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.core.Handle;
import com.github.kokorin.jaffree.process.JaffreeAbnormalExitException;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Optional;

@Slf4j
@Service
public class HandleMediaFileFound implements Handle<MediaFileFoundData> {
    private final DirectoryRepository directoryRepository;
    private final MediaFileRepository mediaFileRepository;
    private final EpisodeRepository episodeRepository;
    private final MovieRepository movieRepository;
    private final MediaFileStreamRepository mediaFileStreamRepository;
    private final ImageRepository imageRepository;
    private final MediaFileEpisodeRepository mediaFileEpisodeRepository;
    private final UploadSessionRepository uploadSessionRepository;

    private final MediaFileFoundCheckForStreams mediaFileFoundCheckForStreams;
    private final MediaFileFoundCreateBackground mediaFileFoundCreateBackground;
    private final MediaFileFoundGetDuration mediaFileFoundGetDuration;
    private final MediaFileFoundEpisodeBoundaries mediaFileFoundEpisodeBoundaries;
    private final MediaFileFoundDetectCrop mediaFileFoundDetectCrop;
    private final MessageSender messageSender;
    private final MediaFileInputResolver inputResolver;
    private final SidecarSubtitleLinker sidecarSubtitleLinker;
    private final CacheDirectoryResolver cacheDirectoryResolver;
    private final TransactionTemplate transactionTemplate;

    /** The nice-wrapped ffmpeg/ffprobe directory: analysis is background work. */
    private final String dirOfFFmpeg;

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;

    public HandleMediaFileFound(DirectoryRepository directoryRepository,
                                MediaFileRepository mediaFileRepository,
                                EpisodeRepository episodeRepository,
                                MovieRepository movieRepository,
                                MediaFileStreamRepository mediaFileStreamRepository,
                                ImageRepository imageRepository,
                                MediaFileEpisodeRepository mediaFileEpisodeRepository,
                                UploadSessionRepository uploadSessionRepository,
                                MediaFileFoundCheckForStreams mediaFileFoundCheckForStreams,
                                MediaFileFoundCreateBackground mediaFileFoundCreateBackground,
                                MediaFileFoundGetDuration mediaFileFoundGetDuration,
                                MediaFileFoundEpisodeBoundaries mediaFileFoundEpisodeBoundaries,
                                MediaFileFoundDetectCrop mediaFileFoundDetectCrop,
                                MessageSender messageSender,
                                MediaFileInputResolver inputResolver,
                                SidecarSubtitleLinker sidecarSubtitleLinker,
                                CacheDirectoryResolver cacheDirectoryResolver,
                                BackgroundFfmpeg backgroundFfmpeg,
                                PlatformTransactionManager transactionManager) {
        this.directoryRepository = directoryRepository;
        this.dirOfFFmpeg = backgroundFfmpeg.dir();
        this.mediaFileRepository = mediaFileRepository;
        this.episodeRepository = episodeRepository;
        this.movieRepository = movieRepository;
        this.mediaFileStreamRepository = mediaFileStreamRepository;
        this.imageRepository = imageRepository;
        this.mediaFileEpisodeRepository = mediaFileEpisodeRepository;
        this.uploadSessionRepository = uploadSessionRepository;
        this.mediaFileFoundCheckForStreams = mediaFileFoundCheckForStreams;
        this.mediaFileFoundCreateBackground = mediaFileFoundCreateBackground;
        this.mediaFileFoundGetDuration = mediaFileFoundGetDuration;
        this.mediaFileFoundEpisodeBoundaries = mediaFileFoundEpisodeBoundaries;
        this.mediaFileFoundDetectCrop = mediaFileFoundDetectCrop;
        this.messageSender = messageSender;
        this.inputResolver = inputResolver;
        this.sidecarSubtitleLinker = sidecarSubtitleLinker;
        this.cacheDirectoryResolver = cacheDirectoryResolver;
        this.transactionTemplate = new TransactionTemplate(transactionManager);
    }

    private static String getPathString(Optional<EpisodeEntity> episodeEntity, Optional<MovieEntity> movieEntity) {
        String id = null;
        if (episodeEntity.isPresent()) {
            id = episodeEntity.get().getId().toString();
        } else if (movieEntity.isPresent()) {
            id = movieEntity.get().getId().toString();
        }
        return id + ".jpg";
    }

    @Override
    public EventType handles() {
        return EventType.MEDIA_FILE_FOUND;
    }

    @RabbitListener(queues = "#{@diskQueueNamingConfig.getMediaFileFoundQueues()}")
    @Override
    public void listener(app.ister.core.eventdata.MediaFileFoundData mediaFileFoundData) {
        Handle.super.listener(mediaFileFoundData);
    }

    /**
     * When the scanner finds a media file it only saves the row; analysing the file (duration,
     * streams, crop, episode boundaries, a background still) is this handler's job.
     * <p>
     * All of that shells out to ffprobe/ffmpeg and on a slow disk takes minutes per file, so it
     * runs <em>outside</em> any transaction: holding a connection "idle in transaction" that
     * long starved the pool for every other handler and bloated postgres. Only the persisting of
     * the result is one short transaction; the events that need those rows go out after commit.
     */
    @Override
    public void handle(app.ister.core.eventdata.MediaFileFoundData mediaFileFoundData) {
        String fileName = ActivitySubjects.fileName(mediaFileFoundData.getPath());
        ActivityContext.subject(fileName);
        DirectoryEntity directoryEntity = directoryRepository.findById(mediaFileFoundData.getDirectoryEntityUUID())
                .orElseThrow(() -> new IllegalStateException("Directory not found: " + mediaFileFoundData.getDirectoryEntityUUID()));
        Optional<EpisodeEntity> episodeEntity = mediaFileFoundData.getEpisodeEntityUUID() != null ? episodeRepository.findById(mediaFileFoundData.getEpisodeEntityUUID()) : Optional.empty();
        Optional<MovieEntity> movieEntity = mediaFileFoundData.getMovieEntityUUID() != null ? movieRepository.findById(mediaFileFoundData.getMovieEntityUUID()) : Optional.empty();
        ActivitySubjects.Subject subject = ActivitySubjects.describe(directoryEntity).withTitle(fileName);
        if (episodeEntity.isPresent()) {
            subject = ActivitySubjects.describe(episodeEntity.get(), subject)
                    .withTitle(ActivitySubjects.episodeCode(episodeEntity.get()) + " · " + fileName);
        } else if (movieEntity.isPresent()) {
            subject = ActivitySubjects.describe(movieEntity.get(), subject);
        }
        ActivityContext.report(subject);
        // The lookup and the input resolution need a session: the file's directory is a lazy
        // proxy, and resolving an S3 or remote file reads its storage kind and owning node.
        Loaded loaded = transactionTemplate.execute(status ->
                mediaFileRepository.findByDirectoryEntityAndPath(directoryEntity, mediaFileFoundData.getPath())
                        .map(entity -> new Loaded(entity, inputResolver.resolve(entity)))
                        .orElse(null));
        Optional.ofNullable(loaded).ifPresent(l -> {
            MediaFileEntity mediaFileEntity = l.mediaFile();
            String input = l.input();
            if (mediaFileFoundData.isVideoFormatOnly()) {
                readVideoFormat(mediaFileEntity, input);
                return;
            }
            Analysis analysis = analyze(mediaFileEntity, input);
            transactionTemplate.executeWithoutResult(status -> persist(directoryEntity, mediaFileEntity, analysis));
            ActivityContext.step("still");
            if (analysis.parts().size() >= 2) {
                // Multi-episode file: every contained episode gets its own background still,
                // taken at the midpoint of its own slice of the file.
                for (MediaFileEpisodeEntity part : analysis.parts()) {
                    episodeRepository.findById(part.getEpisodeEntityId()).ifPresent(partEpisode ->
                            createBackgroundImage(Optional.of(partEpisode), Optional.empty(), mediaFileEntity, input,
                                    part.getStartInMilliseconds() + part.getDurationInMilliseconds() / 2));
                }
            } else {
                createBackgroundImage(episodeEntity, movieEntity, mediaFileEntity, input, mediaFileEntity.getDurationInMilliseconds() / 2);
            }
            // Intro/outro detection is season-wide (it compares sibling episodes) and must see the
            // committed duration/detector version, hence after the persist. Idempotent on the
            // handler side, so firing once per analyzed episode is fine. Not while an upload into
            // this directory is still running: detection would compete with the transfer for CPU
            // and, worse, compare the first episodes against the one or two siblings that have
            // landed, find nothing and stamp them as done. UploadSessionService fires one event per
            // season when the session finishes; an episode analyzed after that fires its own here.
            episodeEntity.ifPresent(episode -> {
                if (uploadSessionRepository.existsByDirectoryEntityAndStatus(directoryEntity, UploadSessionStatus.ACTIVE)) {
                    log.debug("Upload into {} still active, leaving segment detection of {} to the session end",
                            directoryEntity.getName(), mediaFileEntity.getPath());
                    return;
                }
                DetectSegmentsData detectSegmentsData = DetectSegmentsData.builder()
                        .eventType(EventType.DETECT_SEGMENTS)
                        .seasonEntityUUID(episode.getSeasonEntity().getId())
                        .directoryEntityUUID(directoryEntity.getId())
                        .build();
                messageSender.sendDetectSegments(detectSegmentsData, directoryEntity.getName());
            });
        });
    }

    /**
     * The backfill for a file analyzed before the format of a video stream was stored: reads
     * the streams anew and puts the format on the video rows there are. Everything else the
     * analysis found (crop, extracted subtitles, episode boundaries) stands.
     */
    private void readVideoFormat(MediaFileEntity mediaFileEntity, String input) {
        ActivityContext.step("probe");
        List<MediaFileStreamEntity> probed = mediaFileFoundCheckForStreams
                .checkForStreams(mediaFileEntity, input, dirOfFFmpeg).streams();
        transactionTemplate.executeWithoutResult(status -> {
            List<MediaFileStreamEntity> rows = mediaFileStreamRepository
                    .findByMediaFileEntity_IdAndCodecType(mediaFileEntity.getId(), StreamCodecType.VIDEO);
            for (MediaFileStreamEntity row : rows) {
                probed.stream()
                        .filter(found -> found.getCodecType() == StreamCodecType.VIDEO
                                && found.getStreamIndex() == row.getStreamIndex())
                        .findFirst()
                        .ifPresentOrElse(found -> MediaFileFoundCheckForStreams.copyVideoFormat(found, row),
                                // Gone from the file: marked as read, so the backfill does not return.
                                () -> row.setPixFmt(MediaFileFoundCheckForStreams.UNKNOWN_PIX_FMT));
            }
            mediaFileStreamRepository.saveAll(rows);
        });
    }

    /** The media file row plus what ffmpeg should open for it (a path, or a URL for S3/remote files). */
    record Loaded(MediaFileEntity mediaFile, String input) {
    }

    /** What the ffprobe/ffmpeg passes found; nothing here has touched the database yet. */
    record Analysis(List<MediaFileStreamEntity> streams, List<MediaFileEpisodeEntity> parts) {
    }

    /** The slow part: probe the streams and duration, detect the crop, locate episode boundaries. */
    private Analysis analyze(MediaFileEntity mediaFileEntity, String input) {
        ActivityContext.step("probe");
        var checkResult = mediaFileFoundCheckForStreams.checkForStreams(mediaFileEntity, input, dirOfFFmpeg);
        long duration = checkResult.durationInMilliseconds() > 0
                ? checkResult.durationInMilliseconds()
                : mediaFileFoundGetDuration.getDurationByDecodingFile(input);
        mediaFileEntity.setDurationInMilliseconds(duration);

        var streams = checkResult.streams();
        ActivityContext.step("crop");
        detectAndSetCrop(input, streams, duration);

        return new Analysis(streams, locateEpisodeBoundaries(mediaFileEntity, input, duration));
    }

    /** The short transaction: replace the stream rows, store duration, crop and boundaries. */
    private void persist(DirectoryEntity directoryEntity, MediaFileEntity mediaFileEntity, Analysis analysis) {
        // Clear existing stream metadata so re-analysis on retry doesn't hit duplicate-key errors.
        mediaFileStreamRepository.deleteAllByMediaFileEntityId(mediaFileEntity.getId());
        mediaFileStreamRepository.flush();
        mediaFileRepository.save(mediaFileEntity);
        mediaFileStreamRepository.saveAll(analysis.streams());
        // The delete above also took the sidecar subtitles (s01e01.nl.srt) that were linked while
        // the analysis ran, and one scanned before this file's row existed was never linked at all.
        sidecarSubtitleLinker.linkAllFor(directoryEntity, mediaFileEntity);
        if (analysis.parts().size() >= 2) {
            mediaFileEpisodeRepository.saveAll(analysis.parts());
        }
        // Embedded text subtitles become SRTs in their own event, one per stream: the remux
        // reads the whole container and a helper node may do it. After commit, or the handler would
        // not find the rows.
        analysis.streams().stream()
                .filter(SubtitleExtractor::isExtractable)
                .forEach(stream -> {
                    SubtitleExtractRequestedData data = SubtitleExtractRequestedData.builder()
                            .eventType(EventType.SUBTITLE_EXTRACT_REQUESTED)
                            .mediaFileEntityUUID(mediaFileEntity.getId())
                            .directoryEntityUUID(directoryEntity.getId())
                            .subtitleStreamEntityUUID(stream.getId())
                            .build();
                    AfterCommitPublisher.publishAfterCommit(() ->
                            messageSender.sendSubtitleExtractRequested(data, directoryEntity.getName()));
                });
    }

    /**
     * For a multi-episode file (s04e06-e07.mkv): compute where each episode starts, preferring the
     * MKV chapter markers, and put the slices on the link rows (saved by {@link #persist}).
     * Idempotent on re-analysis.
     */
    private List<MediaFileEpisodeEntity> locateEpisodeBoundaries(MediaFileEntity mediaFileEntity, String input, long duration) {
        List<MediaFileEpisodeEntity> parts = mediaFileEpisodeRepository.findByMediaFileEntityIdOrderByPartNumber(mediaFileEntity.getId());
        if (parts.size() < 2 || duration <= 0) {
            return parts;
        }
        ActivityContext.step("boundaries");
        List<Long> starts = mediaFileFoundEpisodeBoundaries.boundaryStarts(input, dirOfFFmpeg, duration, parts.size());
        for (int i = 0; i < parts.size(); i++) {
            long end = i + 1 < parts.size() ? starts.get(i + 1) : duration;
            parts.get(i).setStartInMilliseconds(starts.get(i));
            parts.get(i).setDurationInMilliseconds(end - starts.get(i));
        }
        return parts;
    }

    /**
     * Detects baked-in black bars on the primary video stream and stores the
     * crop rect on the stream row (full frame = detected, no bars). Failure
     * leaves the columns null so the scanner's backfill retries later.
     */
    private void detectAndSetCrop(String input, List<MediaFileStreamEntity> streams, long duration) {
        streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.VIDEO && s.getWidth() > 0 && s.getHeight() > 0)
                .findFirst()
                .ifPresent(video -> mediaFileFoundDetectCrop
                        .detectCrop(input, dirOfFFmpeg, duration,
                                video.getWidth(), video.getHeight())
                        .ifPresent(crop -> {
                            video.setCropX(crop.x());
                            video.setCropY(crop.y());
                            video.setCropWidth(crop.w());
                            video.setCropHeight(crop.h());
                        }));
    }

    /**
     * Check if the given {@link EpisodeEntity} or {@link MovieEntity} has image entities if not:
     * Create background image for media file and save a reference to it in the database.
     */
    private void createBackgroundImage(Optional<EpisodeEntity> episodeEntity, Optional<MovieEntity> movieEntity, MediaFileEntity mediaFileEntity,
                                       String input, long stillAtMilliseconds) {
        String mediaFilePath = mediaFileEntity.getPath();
        // Query the image repository directly instead of navigating the entities' LAZY
        // imagesEntities collection: this handler runs on a RabbitMQ listener thread with no
        // open-session-in-view, so lazy navigation would throw LazyInitializationException.
        boolean episodeNeedsBackground = episodeEntity.isPresent() && !imageRepository.existsByEpisodeEntityId(episodeEntity.get().getId());
        boolean movieNeedsBackground = movieEntity.isPresent() && !imageRepository.existsByMovieEntityId(movieEntity.get().getId());
        if (episodeNeedsBackground || movieNeedsBackground) {
            CacheStore cacheStore = cacheDirectoryResolver.store();
            DirectoryEntity cacheDisk = cacheStore.directory();
            String relativeKey = getPathString(episodeEntity, movieEntity);
            String toPath;
            try {
                // ffmpeg writes a local file; the store moves it into place (or uploads it).
                Path still = Files.createTempFile(Path.of(tmpDir), "still-", ".jpg");
                mediaFileFoundCreateBackground.createBackground(still, input, dirOfFFmpeg, stillAtMilliseconds);
                toPath = cacheStore.write(relativeKey, still, "image/jpeg");
            } catch (JaffreeAbnormalExitException | IOException e) {
                log.error("Failed to create background image for {}: {}", mediaFilePath, e.getMessage());
                return;
            }

            ImageEntity imageEntity = ImageEntity.builder()
                    .directoryEntityId(cacheDisk.getId())
                    .path(toPath)
                    .sourceUri(SourceUris.of(mediaFilePath))
                    .type(ImageType.BACKGROUND)
                    .episodeEntityId(episodeEntity.map(EpisodeEntity::getId).orElse(null))
                    .movieEntityId(movieEntity.map(MovieEntity::getId).orElse(null))
                    .build();
            messageSender.sendImageFound(ImageFoundData.fromImageEntity(imageEntity), cacheDisk.getName());
        }
    }
}
