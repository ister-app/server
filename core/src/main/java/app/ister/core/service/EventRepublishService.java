package app.ister.core.service;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.EpisodeEntity;
import app.ister.core.entity.GameEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.SeasonEntity;
import app.ister.core.entity.SeriesEntity;
import app.ister.core.entity.ShowEntity;
import app.ister.core.enums.EventType;
import app.ister.core.eventdata.DetectSegmentsData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.utils.AfterCommitPublisher;
import jakarta.persistence.EntityManager;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.UUID;
import java.util.function.Consumer;

/**
 * Publishes one event again for the items an admin names, for the cases a scan or a refresh does
 * not reach: a scan skips what already has its row, and a refresh first throws away what is
 * there. This throws nothing away; the handler runs as it does for a newly found item.
 *
 * <p>Only events whose handler can be run again on an existing row are offered. An id without a
 * row is reported back and not published: its handler could only fail, three times, and
 * dead-letter.
 */
@Service
@Slf4j
@RequiredArgsConstructor
// Sonar FP: Lombok @SuperBuilder declares builder() on the subclass itself
@SuppressWarnings("java:S3252")
public class EventRepublishService {

    /** More than this in one call is a job for {@code refreshMetadata} or a scan. */
    public static final int MAX_IDS = 1000;

    /** What can be published again, and what its ids are the ids of. */
    public enum Kind {
        /** Movie ids. */
        MOVIE_FOUND(MovieEntity.class),
        /** Show ids. */
        SHOW_FOUND(ShowEntity.class),
        /** Episode ids. */
        EPISODE_FOUND(EpisodeEntity.class),
        /** Person ids. */
        PERSON_FOUND(PersonEntity.class),
        /** Album ids. */
        ALBUM_FOUND(AlbumEntity.class),
        /** Book ids. */
        BOOK_FOUND(BookEntity.class),
        /** Comic series ids. */
        COMIC_SERIES_FOUND(SeriesEntity.class),
        /** Game ids. */
        GAME_FOUND(GameEntity.class),
        /** Media file ids: the file's analysis event, whichever its kind (video, audio, epub, comic archive). */
        MEDIA_FILE_FOUND(MediaFileEntity.class),
        /** Season ids: intro/outro detection, once per directory that holds episodes of the season. */
        DETECT_SEGMENTS(SeasonEntity.class);

        private final Class<?> entity;

        Kind(Class<?> entity) {
            this.entity = entity;
        }
    }

    /**
     * @param published   how many events were published
     * @param notFound    ids without a row
     * @param unsupported ids whose row has no such event: a game's file, a podcast download, a
     *                    season without files
     */
    public record Result(int published, List<UUID> notFound, List<UUID> unsupported) {
    }

    private final EntityManager entityManager;
    private final ServerEventService serverEventService;
    private final MediaFileAnalysisEvents mediaFileAnalysisEvents;
    private final DirectoryRepository directoryRepository;
    private final MessageSender messageSender;

    /** @throws IllegalArgumentException for more than {@link #MAX_IDS} ids */
    @Transactional(readOnly = true)
    public Result republish(Kind kind, List<UUID> ids) {
        List<UUID> wanted = ids == null ? List.of() : new ArrayList<>(new LinkedHashSet<>(ids));
        if (wanted.size() > MAX_IDS) {
            throw new IllegalArgumentException("At most " + MAX_IDS + " ids per call, got " + wanted.size());
        }
        int published = 0;
        List<UUID> notFound = new ArrayList<>();
        List<UUID> unsupported = new ArrayList<>();
        for (UUID id : wanted) {
            Object row = entityManager.find(kind.entity, id);
            if (row == null) {
                notFound.add(id);
                continue;
            }
            int sent = publish(kind, id, row);
            if (sent == 0) {
                unsupported.add(id);
            }
            published += sent;
        }
        log.info("Republished {} {} event(s); {} not found, {} unsupported", published, kind, notFound.size(), unsupported.size());
        return new Result(published, notFound, unsupported);
    }

    /** @return the number of events published for this id */
    private int publish(Kind kind, UUID id, Object row) {
        return switch (kind) {
            case MOVIE_FOUND -> item(serverEventService::createMovieFoundEvent, id);
            case SHOW_FOUND -> item(serverEventService::createShowFoundEvent, id);
            case EPISODE_FOUND -> item(serverEventService::createEpisodeFoundEvent, id);
            case PERSON_FOUND -> item(serverEventService::createPersonFoundEvent, id);
            case ALBUM_FOUND -> item(serverEventService::createAlbumFoundEvent, id);
            case BOOK_FOUND -> item(serverEventService::createBookFoundEvent, id);
            case COMIC_SERIES_FOUND -> item(serverEventService::createComicSeriesFoundEvent, id);
            case GAME_FOUND -> item(serverEventService::createGameFoundEvent, id);
            case MEDIA_FILE_FOUND -> mediaFile((MediaFileEntity) row);
            case DETECT_SEGMENTS -> detectSegments(id);
        };
    }

    private static int item(Consumer<UUID> publisher, UUID id) {
        publisher.accept(id);
        return 1;
    }

    private int mediaFile(MediaFileEntity mediaFile) {
        if (!MediaFileAnalysisEvents.supports(mediaFile)) {
            return 0;
        }
        DirectoryEntity directory = directoryRepository.findById(mediaFile.getDirectoryEntityId()).orElse(null);
        if (directory == null) {
            return 0;
        }
        AfterCommitPublisher.publishAfterCommit(mediaFileAnalysisEvents.analysisEvent(directory, mediaFile));
        return 1;
    }

    /** The detection reads the season's files, so the event goes to each directory that has some. */
    private int detectSegments(UUID seasonId) {
        List<UUID> directoryIds = entityManager.createQuery("select distinct m.directoryEntityId from MediaFileEntity m"
                        + " where m.episodeEntity.seasonEntity.id = :seasonId", UUID.class)
                .setParameter("seasonId", seasonId).getResultList();
        int published = 0;
        for (UUID directoryId : directoryIds) {
            DirectoryEntity directory = directoryRepository.findById(directoryId).orElse(null);
            if (directory == null) {
                continue;
            }
            DetectSegmentsData data = DetectSegmentsData.builder().eventType(EventType.DETECT_SEGMENTS)
                    .seasonEntityUUID(seasonId).directoryEntityUUID(directoryId).build();
            String directoryName = directory.getName();
            AfterCommitPublisher.publishAfterCommit(() -> messageSender.sendDetectSegments(data, directoryName));
            published++;
        }
        return published;
    }
}
