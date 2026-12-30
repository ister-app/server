package app.ister.core.repository;

import java.util.stream.Collectors;
import app.ister.core.enums.PathFileType;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.ChapterEntity;
import app.ister.core.entity.ContinueWatchingEntity;
import app.ister.core.entity.CreditEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.EpisodeEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileSegmentEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.SeasonEntity;
import app.ister.core.entity.SeriesEntity;
import app.ister.core.entity.ShowEntity;
import app.ister.core.entity.TrackCreditEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.entity.WatchStatusEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.enums.CreditType;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.MediaType;
import app.ister.core.enums.SegmentType;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.TrackCreditType;
import jakarta.persistence.PersistenceException;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.data.domain.Limit;
import org.springframework.data.domain.Page;
import org.springframework.data.domain.PageRequest;
import org.springframework.data.domain.Pageable;
import org.springframework.data.domain.Sort;
import org.springframework.boot.data.jpa.test.autoconfigure.DataJpaTest;
import org.springframework.boot.jdbc.test.autoconfigure.AutoConfigureTestDatabase;
import org.springframework.boot.jpa.test.autoconfigure.TestEntityManager;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.testcontainers.containers.PostgreSQLContainer;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;

import java.time.Duration;
import java.time.Instant;
import java.time.LocalDate;
import java.time.temporal.ChronoUnit;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Comparator;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.stream.IntStream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * Runs the Flyway migrations against a real PostgreSQL and exercises the repository
 * methods that H2/mocks can never validate: schema-entity match (ddl-auto=validate)
 * and the PostgreSQL-specific native queries. Skipped when no container runtime
 * (docker/podman socket) is available.
 */
@DataJpaTest(properties = {
        "spring.jpa.hibernate.ddl-auto=validate",
        "spring.flyway.enabled=true"
})
// Flyway is not part of the @DataJpaTest slice in Spring Boot 4, import it explicitly
@org.springframework.boot.autoconfigure.ImportAutoConfiguration(org.springframework.boot.flyway.autoconfigure.FlywayAutoConfiguration.class)
@AutoConfigureTestDatabase(replace = AutoConfigureTestDatabase.Replace.NONE)
// PersistenceConfig (@EnableJpaAuditing) is filtered out of the slice; needed for dateCreated/dateUpdated
@org.springframework.context.annotation.Import(app.ister.core.config.PersistenceConfig.class)
@Testcontainers(disabledWithoutDocker = true)
class PostgresRepositoryIntegrationTest {

    @Container
    @ServiceConnection
    static final PostgreSQLContainer<?> POSTGRES = new PostgreSQLContainer<>("postgres:19-alpine");

    @Autowired
    private TestEntityManager em;

    @Autowired
    private WatchStatusRepository watchStatusRepository;

    @Autowired
    private ContinueWatchingRepository continueWatchingRepository;

    @Autowired
    private ScheduledJobRunRepository scheduledJobRunRepository;

    @Autowired
    private MediaFileKeyframeGridRepository keyframeGridRepository;

    @Autowired
    private MediaFileStreamRepository mediaFileStreamRepository;

    @Autowired
    private MediaFileSegmentRepository mediaFileSegmentRepository;

    @Autowired
    private MediaFileRepository mediaFileRepository;

    @Autowired
    private OtherPathFileRepository otherPathFileRepository;

    @Autowired
    private MovieRepository movieRepository;

    @Autowired
    private TrackRepository trackRepository;

    @Autowired
    private PersonRepository personRepository;

    @Autowired
    private EpisodeRepository episodeRepository;

    @Autowired
    private SeasonRepository seasonRepository;

    @Autowired
    private ImageRepository imageRepository;

    @Autowired
    private RatingRepository ratingRepository;

    @Autowired
    private SeriesRepository seriesRepository;

    @Autowired
    private BookRepository bookRepository;

    @Autowired
    private CreditRepository creditRepository;

    @Autowired
    private ShowRepository showRepository;

    @Autowired
    private AlbumRepository albumRepository;

    @Autowired
    private PodcastRepository podcastRepository;

    /**
     * The blur-hash sweep walks a directory in chunks, resuming from the last id of the previous
     * chunk. Note that PostgreSQL orders {@code uuid} as unsigned bytes while
     * {@link UUID#compareTo} compares signed longs, so the two disagree: both the {@code ORDER BY}
     * and the {@code id >} of the cursor must be evaluated by the database. Never compare the
     * cursor in Java.
     */
    @Test
    void blurHashSweepChunksResumeAfterCursorAndSkipUnhashableImages() {
        DirectoryEntity directory = persistDirectory("blur-sweep");
        DirectoryEntity otherDirectory = persistDirectory("blur-sweep-other");

        // Six images without a blur-hash, one with. Ids are random UUIDs, so the id ordering
        // the sweep relies on is not the insertion order -- exactly as in production.
        IntStream.range(0, 6).forEach(i -> persistImage(directory, "/cache/no-hash-" + i + ".jpg", null));
        persistImage(directory, "/cache/hashed.jpg", "LEHV6nWB2yk8pyo0adR*");
        persistImage(otherDirectory, "/cache/other-directory.jpg", null);
        em.flush();

        List<ImageEntity> first = imageRepository
                .findByDirectoryEntityIdAndBlurHashIsNullOrderById(directory.getId(), Limit.of(4));
        assertEquals(4, first.size());
        assertTrue(first.stream().allMatch(i -> i.getDirectoryEntityId().equals(directory.getId())),
                "sweep must not leak images from another directory");
        assertEquals(first, imageRepository.findByDirectoryEntityIdAndBlurHashIsNullOrderById(
                directory.getId(), Limit.of(4)), "chunk order must be deterministic across calls");

        // Resuming after the last id of the previous chunk yields the remainder, without overlap.
        List<ImageEntity> second = imageRepository.findByDirectoryEntityIdAndBlurHashIsNullAndIdGreaterThanOrderById(
                directory.getId(), first.getLast().getId(), Limit.of(4));
        assertEquals(2, second.size());
        assertTrue(second.stream().noneMatch(first::contains), "chunks must not overlap");

        // Together the chunks cover every unhashed image in the directory exactly once, and the
        // already-hashed one is never revisited.
        assertEquals(6, new HashSet<>(concat(first, second)).size());
        assertTrue(concat(first, second).stream().noneMatch(i -> i.getPath().equals("/cache/hashed.jpg")));

        // Cursor past the final id terminates the sweep, even though the images it skipped are
        // still blur-hash-less (the CMYK case): an empty chunk is what stops the chain.
        assertTrue(imageRepository.findByDirectoryEntityIdAndBlurHashIsNullAndIdGreaterThanOrderById(
                directory.getId(), second.getLast().getId(), Limit.of(4)).isEmpty());
    }

    /**
     * A message published before the sweep became chunked carries no directory, so it deserialises
     * with a null id. Such a message must consume itself into an empty chunk rather than blow up or
     * sweep every directory at once.
     */
    @Test
    void chunkForAnUnknownDirectoryIsEmpty() {
        persistImage(persistDirectory("blur-sweep-legacy"), "/cache/legacy.jpg", null);
        em.flush();

        assertTrue(imageRepository.findByDirectoryEntityIdAndBlurHashIsNullOrderById(null, Limit.of(500)).isEmpty());
    }

    /**
     * Image lookups must return a parent's images in one fixed order whichever path fetches
     * them: the player merges every GraphQL query into one normalized entity, and two orders
     * of the same list made a tile swap its artwork for a frame.
     */
    @Test
    void imagesOfAParentComeBackInIdOrderOnEveryLookupPath() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Ordered").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Ordered").releaseYear(2020).build());
        ShowEntity other = em.persist(ShowEntity.builder().libraryEntity(library).name("Other").releaseYear(2021).build());
        DirectoryEntity directory = persistDirectory("ordered-images");
        // Random UUIDs: insertion order and id order disagree, as in production.
        IntStream.range(0, 6).forEach(i -> persistShowImage(directory, show, "/cache/show-" + i + ".jpg"));
        persistShowImage(directory, other, "/cache/other.jpg");
        em.flush();
        em.clear();

        List<UUID> expected = imageRepository.findByShowEntityId(show.getId()).stream()
                // Postgres orders uuids bytewise, i.e. as their text form; UUID.compareTo does not.
                .map(ImageEntity::getId).sorted(Comparator.comparing(UUID::toString)).toList();
        assertEquals(6, expected.size());
        assertEquals(expected, ids(imageRepository.findByShowEntityId(show.getId())),
                "single lookup must be sorted by id");
        assertEquals(expected, ids(imageRepository.findByShowEntityIdIn(List.of(other.getId(), show.getId())).stream()
                        .filter(i -> i.getShowEntityId().equals(show.getId())).toList()),
                "batch lookup must be sorted by id within a parent");
        assertEquals(expected, ids(showRepository.findById(show.getId()).orElseThrow().getImageEntities()),
                "the lazy collection must agree with the repository lookups");
    }

    private static List<UUID> ids(List<ImageEntity> images) {
        return images.stream().map(ImageEntity::getId).toList();
    }

    private void persistShowImage(DirectoryEntity directory, ShowEntity show, String path) {
        ImageEntity image = ImageEntity.builder().type(ImageType.BACKGROUND).path(path).build();
        image.setDirectoryEntity(directory);
        image.setShowEntity(show);
        em.persist(image);
    }

    private static List<ImageEntity> concat(List<ImageEntity> a, List<ImageEntity> b) {
        List<ImageEntity> all = new ArrayList<>(a);
        all.addAll(b);
        return all;
    }

    private DirectoryEntity persistDirectory(String name) {
        NodeEntity node = em.persist(NodeEntity.builder().name("node-" + name).url("http://localhost").build());
        return em.persist(DirectoryEntity.builder()
                .nodeEntity(node).name(name).path("/data/" + name).directoryType(DirectoryType.CACHE).build());
    }

    private void persistImage(DirectoryEntity directory, String path, String blurHash) {
        ImageEntity image = ImageEntity.builder().type(ImageType.COVER).path(path).blurHash(blurHash).build();
        image.setDirectoryEntity(directory);
        em.persist(image);
    }

    /**
     * The comic insert-ignore upserts target the partial unique indexes of V23
     * ({@code ... WHERE person_entity_id IS NULL}) — syntax only a real PostgreSQL can validate.
     * First insert reports 1 (created), the racing duplicate reports 0 and leaves the row alone.
     */
    @Test
    void comicInsertIgnoreUpsertsReportInsertedVersusLostRace() {
        LibraryEntity library = em.persist(LibraryEntity.builder()
                .name("comics").libraryType(LibraryType.COMIC).build());
        em.flush();

        UUID seriesId = UUID.randomUUID();
        assertEquals(1, seriesRepository.insertComicSeriesIfAbsent(seriesId, library.getId(), "Attack on Titan", 2009));
        assertEquals(0, seriesRepository.insertComicSeriesIfAbsent(
                UUID.randomUUID(), library.getId(), "Attack on Titan", 2009), "duplicate must be a no-op");
        assertEquals(seriesId, seriesRepository
                .findByLibraryEntityAndNameAndStartYear(library, "Attack on Titan", 2009)
                .orElseThrow().getId(), "the first insert's row must survive the lost race");

        SeriesEntity series = seriesRepository.findById(seriesId).orElseThrow();
        UUID volumeId = UUID.randomUUID();
        assertEquals(1, bookRepository.insertComicVolumeIfAbsent(
                volumeId, library.getId(), seriesId, "aot_vol27", "Volume 27", 27.0, 0, 0));
        assertEquals(0, bookRepository.insertComicVolumeIfAbsent(
                UUID.randomUUID(), library.getId(), seriesId, "aot_vol27", "Volume 27", 27.0, 0, 0));
        assertEquals(volumeId, bookRepository
                .findBySeriesEntityAndNameAndPathYear(series, "aot_vol27", 0)
                .orElseThrow().getId());
    }

    /**
     * The show/season/episode insert-ignore upserts the scanner's parallel consumers race on:
     * the first insert reports 1, the duplicate 0 and leaves the winner's row alone.
     */
    @Test
    void showSeasonEpisodeInsertIgnoreUpsertsReportInsertedVersusLostRace() {
        LibraryEntity library = em.persist(LibraryEntity.builder()
                .name("shows").libraryType(LibraryType.SHOW).build());
        em.flush();

        UUID showId = UUID.randomUUID();
        assertEquals(1, showRepository.insertShowIfAbsent(showId, library.getId(), "Cicada", 2021));
        assertEquals(0, showRepository.insertShowIfAbsent(UUID.randomUUID(), library.getId(), "Cicada", 2021),
                "duplicate must be a no-op");
        ShowEntity show = showRepository.findByLibraryEntityAndNameAndReleaseYear(library, "Cicada", 2021).orElseThrow();
        assertEquals(showId, show.getId(), "the first insert's row must survive the lost race");

        UUID seasonId = UUID.randomUUID();
        assertEquals(1, seasonRepository.insertSeasonIfAbsent(seasonId, showId, 1));
        assertEquals(0, seasonRepository.insertSeasonIfAbsent(UUID.randomUUID(), showId, 1));
        SeasonEntity season = seasonRepository.findByShowEntityAndNumber(show, 1).orElseThrow();
        assertEquals(seasonId, season.getId());

        UUID episodeId = UUID.randomUUID();
        assertEquals(1, episodeRepository.insertEpisodeIfAbsent(episodeId, showId, seasonId, 1));
        assertEquals(0, episodeRepository.insertEpisodeIfAbsent(UUID.randomUUID(), showId, seasonId, 1));
        assertEquals(episodeId, episodeRepository
                .findByShowEntityAndSeasonEntityAndNumber(show, season, 1).orElseThrow().getId());
    }

    @Test
    void flywayMigrationsMatchEntityMappings() {
        // Context startup already ran Flyway V1..Vn and validated the JPA mappings
        // against the migrated schema (ddl-auto=validate). Querying a migrated table
        // proves the schema is reachable and the mapping resolves against it.
        assertEquals(0, mediaFileStreamRepository.count());
    }

    @Test
    void findRecentEpisodeEntriesReturnsTheLastPlayedEpisodePerShow() {
        UserEntity user = em.persist(UserEntity.builder().externalId("user-1").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show").releaseYear(2020).build());
        SeasonEntity season = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        EpisodeEntity episode1 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(1).build());
        EpisodeEntity episode2 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(2).build());
        em.persist(watchStatus(user, episode1, null));
        WatchStatusEntity latest = em.persist(watchStatus(user, episode2, null));
        // make episode2 the most recently updated watch status
        latest.setProgressInMilliseconds(1000);
        em.persistAndFlush(latest);

        List<WatchStatusRepository.RecentEntry> result =
                watchStatusRepository.findRecentEpisodeEntries(user.getId(), Instant.now().minus(Duration.ofDays(150)));

        assertEquals(1, result.size(), "one entry per show, not per watch status");
        assertEquals(episode2.getId(), result.get(0).getItemId());
        assertEquals(show.getId(), result.get(0).getGroupId());
        assertTrue(result.get(0).getWatched());
        assertNotNull(result.get(0).getLastWatched());
    }

    @Test
    void findRecentEpisodeEntriesIgnoresHistoryOlderThanTheCutoff() {
        UserEntity user = em.persist(UserEntity.builder().externalId("user-2").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows2").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show2").releaseYear(2021).build());
        SeasonEntity season = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        EpisodeEntity episode = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(1).build());
        em.persistAndFlush(watchStatus(user, episode, null));

        assertTrue(watchStatusRepository.findRecentEpisodeEntries(user.getId(), Instant.now().plusSeconds(60)).isEmpty());
    }

    @Test
    void findNextUnwatchedEpisodeIdCrossesSeasonsAndSkipsWhatIsWatched() {
        UserEntity user = em.persist(UserEntity.builder().externalId("user-3").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows3").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show3").releaseYear(2020).build());
        SeasonEntity season1 = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        SeasonEntity season2 = em.persist(SeasonEntity.builder().showEntity(show).number(2).build());
        EpisodeEntity s1e2 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season1).number(2).build());
        EpisodeEntity s2e1 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season2).number(1).build());
        EpisodeEntity s2e2 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season2).number(2).build());
        // The user finished the first episode of season 2 out of order; it must be skipped.
        em.persistAndFlush(watchStatus(user, s2e1, null));

        assertEquals(List.of(s2e2.getId()),
                episodeRepository.findNextUnwatchedEpisodeId(show.getId(), user.getId(), 1, 2),
                "the next unwatched episode after s1e2 is s2e2, not the finished s2e1");
        assertEquals(List.of(s1e2.getId()),
                episodeRepository.findNextUnwatchedEpisodeId(show.getId(), user.getId(), -1, -1),
                "from before the first episode, the first unwatched one");
        assertTrue(episodeRepository.findNextUnwatchedEpisodeId(show.getId(), user.getId(), 2, 2).isEmpty(),
                "nothing after the last episode");
    }

    @Test
    void continueWatchingUpsertInsertsThenUpdatesAndOnlyMovesLastWatchedForward() {
        UserEntity user = em.persist(UserEntity.builder().externalId("user-4").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows4").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show4").releaseYear(2020).build());
        SeasonEntity season = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        EpisodeEntity episode1 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(1).build());
        EpisodeEntity episode2 = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(2).build());
        em.flush();
        // The column is TIMESTAMP(6); comparing against a nanosecond-precision Instant would read the
        // stored value back as fractionally older than what was written.
        Instant now = Instant.now().truncatedTo(ChronoUnit.MICROS);

        continueWatchingRepository.upsert(user.getId(), MediaType.EPISODE.name(), show.getId(),
                episode1.getId(), null, null, null, null, now);
        continueWatchingRepository.upsert(user.getId(), MediaType.EPISODE.name(), show.getId(),
                episode2.getId(), null, null, null, null, now.minus(Duration.ofDays(1)));
        em.clear();

        List<ContinueWatchingEntity> entries =
                continueWatchingRepository.findEntries(user.getId(), now.minus(Duration.ofDays(150)));

        assertEquals(1, entries.size(), "the second upsert must update the entry, not add one");
        assertEquals(episode2.getId(), entries.get(0).getEpisodeEntity().getId());
        assertFalse(entries.get(0).getLastWatched().isBefore(now), "an out-of-order write cannot pull the entry back");
    }

    @Test
    void findEntriesLeavesOutEntriesWithNothingLeftToResume() {
        UserEntity user = em.persist(UserEntity.builder().externalId("user-5").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows5").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show5").releaseYear(2020).build());
        em.flush();

        continueWatchingRepository.upsert(user.getId(), MediaType.EPISODE.name(), show.getId(),
                null, null, null, null, null, Instant.now());
        em.clear();

        assertTrue(continueWatchingRepository
                .findEntries(user.getId(), Instant.now().minus(Duration.ofDays(150))).isEmpty());
    }

    @Test
    void mediaFileStreamUpsertInsertsThenUpdatesOnConflict() {
        MediaFileEntity mediaFile = persistMediaFile("media/file.mkv");

        mediaFileStreamRepository.upsert(new MediaFileStreamRepository.StreamUpsert(
                "h264", StreamCodecType.VIDEO.name(), 1080, "en",
                mediaFile.getId(), "file.mkv", 0, "title", 1920));
        mediaFileStreamRepository.upsert(new MediaFileStreamRepository.StreamUpsert(
                "hevc", StreamCodecType.VIDEO.name(), 1080, "en",
                mediaFile.getId(), "file.mkv", 0, "title", 1920));

        var streams = mediaFileStreamRepository.findByMediaFileEntity_IdAndCodecType(mediaFile.getId(), StreamCodecType.VIDEO);
        assertEquals(1, streams.size(), "second upsert should update, not insert");
        assertEquals("hevc", streams.get(0).getCodecName());
    }

    @Test
    void deleteAllByMediaFileEntityIdRemovesStreams() {
        MediaFileEntity mediaFile = persistMediaFile("media/other.mkv");
        mediaFileStreamRepository.upsert(new MediaFileStreamRepository.StreamUpsert(
                "aac", StreamCodecType.AUDIO.name(), 0, "nl",
                mediaFile.getId(), "other.mkv", 1, "audio", 0));

        mediaFileStreamRepository.deleteAllByMediaFileEntityId(mediaFile.getId());

        assertEquals(0, mediaFileStreamRepository
                .findByMediaFileEntity_IdAndCodecType(mediaFile.getId(), StreamCodecType.AUDIO).size());
    }

    @Test
    void personWithoutLibraryAndCreditCanBePersisted() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-p").build());
        MovieEntity movie = em.persist(MovieEntity.builder().libraryEntity(library).name("Movie-p").releaseYear(2020).build());
        // A TMDB cast person has no music library but does have a tmdbId and birth year.
        PersonEntity person = em.persist(PersonEntity.builder().name("Lady Gaga").tmdbId(90633L).birthYear(1986).build());
        CreditEntity credit = CreditEntity.builder()
                .personEntity(person).characterName("Ally").creditType(CreditType.CAST).castOrder(0).tmdbCreditId("c1").build();
        credit.setMovieEntity(movie);
        em.persistAndFlush(credit);
        em.clear();

        CreditEntity found = em.find(CreditEntity.class, credit.getId());
        assertEquals("Ally", found.getCharacterName());
        assertEquals(CreditType.CAST, found.getCreditType());
        assertEquals(movie.getId(), found.getMovieEntityId());
        assertEquals("Lady Gaga", found.getPersonEntity().getName());
        assertEquals(1986, found.getPersonEntity().getBirthYear());
    }

    @Test
    void creditLibraryQueriesFilterOnMovieShowAndEpisodeLibraries() {
        LibraryEntity movieLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-cl").build());
        LibraryEntity showLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-cl").build());
        MovieEntity movie = em.persist(MovieEntity.builder().libraryEntity(movieLibrary).name("Movie-cl").releaseYear(2020).build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(showLibrary).name("Show-cl").releaseYear(2021).build());
        SeasonEntity season = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        EpisodeEntity episode = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(1).build());
        PersonEntity person = em.persist(PersonEntity.builder().name("Cast Only").tmdbId(4242L).build());

        CreditEntity movieCredit = CreditEntity.builder()
                .personEntity(person).creditType(CreditType.CAST).castOrder(2).tmdbCreditId("cl-m").build();
        movieCredit.setMovieEntity(movie);
        em.persist(movieCredit);
        CreditEntity showCredit = CreditEntity.builder()
                .personEntity(person).creditType(CreditType.CAST).castOrder(0).tmdbCreditId("cl-s").build();
        showCredit.setShowEntity(show);
        em.persist(showCredit);
        CreditEntity episodeCredit = CreditEntity.builder()
                .personEntity(person).creditType(CreditType.GUEST_STAR).castOrder(1).tmdbCreditId("cl-e").build();
        episodeCredit.setEpisodeEntity(episode);
        em.persist(episodeCredit);
        em.flush();

        assertTrue(creditRepository.hasCreditInLibraries(person.getId(), List.of(movieLibrary.getId())));
        assertTrue(creditRepository.hasCreditInLibraries(person.getId(), List.of(showLibrary.getId())));
        assertFalse(creditRepository.hasCreditInLibraries(person.getId(), List.of(UUID.randomUUID())));

        // Movie library only: just the movie credit.
        assertEquals(List.of(movieCredit.getId()),
                creditRepository.findByPersonEntityIdInLibraries(person.getId(), List.of(movieLibrary.getId())).stream()
                        .map(CreditEntity::getId).toList());
        // Show library: show credit and episode credit (episode reaches its library via its show), castOrder ascending.
        assertEquals(List.of(showCredit.getId(), episodeCredit.getId()),
                creditRepository.findByPersonEntityIdInLibraries(person.getId(), List.of(showLibrary.getId())).stream()
                        .map(CreditEntity::getId).toList());
        // Both libraries: all three, castOrder ascending across parents.
        assertEquals(List.of(showCredit.getId(), episodeCredit.getId(), movieCredit.getId()),
                creditRepository.findByPersonEntityIdInLibraries(person.getId(),
                                List.of(movieLibrary.getId(), showLibrary.getId())).stream()
                        .map(CreditEntity::getId).toList());
    }

    /**
     * The related-shows scoring is one big native query, so nothing but a real PostgreSQL can
     * verify it: array overlap on the comma-space joined keyword/network/country strings, the
     * per-language genre comparison, and the cast self-join.
     */
    @Test
    void relatedShowsScoreOnSharedMetadataAndStayInsideTheLibrary() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-related").build());
        LibraryEntity otherLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-related-other").build());

        ShowEntity source = em.persist(ShowEntity.builder().libraryEntity(library).name("Source").releaseYear(2015).build());
        source.setKeywords("time travel, dystopia, rebellion");
        source.setNetworks("HBO");
        source.setOriginCountry("US");

        // Two shared keywords, a shared genre, a shared cast member: the strongest match.
        ShowEntity best = em.persist(ShowEntity.builder().libraryEntity(library).name("Best").releaseYear(2016).build());
        best.setKeywords("time travel, dystopia, robots");
        best.setNetworks("HBO");
        best.setOriginCountry("US");

        // Genre overlap only: still related, but well below the keyword matches.
        ShowEntity weak = em.persist(ShowEntity.builder().libraryEntity(library).name("Weak").releaseYear(1975).build());
        weak.setKeywords("cooking");

        // Shares nothing but the release year with Weak: a broadcast year is not a relation.
        ShowEntity unrelated = em.persist(ShowEntity.builder().libraryEntity(library).name("Unrelated").releaseYear(1975).build());

        // Same metadata as the best match, but in another library: out of scope.
        ShowEntity foreign = em.persist(ShowEntity.builder().libraryEntity(otherLibrary).name("Foreign").releaseYear(2016).build());
        foreign.setKeywords("time travel, dystopia, robots");

        persistShowGenre(source, "eng", "Science Fiction, Drama");
        persistShowGenre(source, "nld", "Sciencefiction, Drama");
        persistShowGenre(best, "eng", "Science Fiction, Comedy");
        // Only a Dutch row; the language join lines it up with the source's Dutch metadata.
        persistShowGenre(weak, "nld", "Drama");
        persistShowGenre(unrelated, "eng", "Documentary");
        persistShowGenre(foreign, "eng", "Science Fiction");

        PersonEntity actor = em.persist(PersonEntity.builder().name("Shared Actor").tmdbId(9911L).build());
        persistShowCredit(source, actor, "rel-source");
        persistShowCredit(best, actor, "rel-best");
        em.flush();

        assertEquals(List.of(best.getId(), weak.getId()),
                showRepository.findRelatedShowIds(source.getId(), 10));
        // The limit is applied after the ranking, so it keeps the best match.
        assertEquals(List.of(best.getId()), showRepository.findRelatedShowIds(source.getId(), 1));
        // Unrelated only shares a release year with Weak, which never qualifies on its own.
        assertTrue(showRepository.findRelatedShowIds(unrelated.getId(), 10).isEmpty());
    }

    private void persistShowGenre(ShowEntity show, String language, String genre) {
        em.persist(MetadataEntity.builder().showEntity(show).language(language).genre(genre).build());
    }

    private void persistShowCredit(ShowEntity show, PersonEntity person, String tmdbCreditId) {
        CreditEntity credit = CreditEntity.builder()
                .personEntity(person).creditType(CreditType.CAST).castOrder(0).tmdbCreditId(tmdbCreditId).build();
        credit.setShowEntity(show);
        em.persist(credit);
    }

    // --- play queue chunk queries (seeded shuffle + natural order pagination) ---

    @Test
    void movieLibraryShufflePagesAreDeterministicAndFreeOfDuplicates() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-shuffle").build());
        List<UUID> movieIds = IntStream.range(0, 20)
                .mapToObj(i -> em.persist(MovieEntity.builder().libraryEntity(library).name("Movie-" + i).releaseYear(2000 + i).build()).getId())
                .toList();
        em.flush();
        String seed = UUID.randomUUID().toString();
        UUID noExclusion = new UUID(0, 0);

        List<UUID> paged = new ArrayList<>();
        paged.addAll(movieRepository.findMovieIdsForLibraryShuffled(library.getId(), seed, noExclusion, 7, 0));
        paged.addAll(movieRepository.findMovieIdsForLibraryShuffled(library.getId(), seed, noExclusion, 7, 7));
        paged.addAll(movieRepository.findMovieIdsForLibraryShuffled(library.getId(), seed, noExclusion, 7, 14));

        List<UUID> allAtOnce = movieRepository.findMovieIdsForLibraryShuffled(library.getId(), seed, noExclusion, 20, 0);
        assertEquals(allAtOnce, paged, "chunked pages must continue the same permutation");
        assertEquals(20, new HashSet<>(paged).size(), "no duplicates across pages");
        assertEquals(new HashSet<>(movieIds), new HashSet<>(paged), "every movie appears exactly once");

        List<UUID> otherSeed = movieRepository.findMovieIdsForLibraryShuffled(library.getId(), UUID.randomUUID().toString(), noExclusion, 20, 0);
        assertNotEquals(allAtOnce, otherSeed, "a different seed should give a different order");
    }

    @Test
    void movieLibraryShuffleExcludesTheStartItem() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-exclude").build());
        List<UUID> movieIds = IntStream.range(0, 5)
                .mapToObj(i -> em.persist(MovieEntity.builder().libraryEntity(library).name("MovieX-" + i).releaseYear(2000 + i).build()).getId())
                .toList();
        em.flush();
        UUID excluded = movieIds.getFirst();

        List<UUID> result = movieRepository.findMovieIdsForLibraryShuffled(library.getId(), "seed", excluded, 10, 0);

        assertEquals(4, result.size());
        assertFalse(result.contains(excluded));
    }

    @Test
    void trackLibraryShufflePagesAreDeterministicAndFreeOfDuplicates() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-shuffle").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2020).build());
        List<UUID> trackIds = IntStream.range(0, 10)
                .mapToObj(i -> em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(i + 1).discNumber(1).build()).getId())
                .toList();
        em.flush();
        String seed = "track-seed";
        UUID noExclusion = new UUID(0, 0);

        List<UUID> paged = new ArrayList<>();
        paged.addAll(trackRepository.findTrackIdsForLibraryShuffled(library.getId(), seed, noExclusion, 4, 0));
        paged.addAll(trackRepository.findTrackIdsForLibraryShuffled(library.getId(), seed, noExclusion, 4, 4));
        paged.addAll(trackRepository.findTrackIdsForLibraryShuffled(library.getId(), seed, noExclusion, 4, 8));

        assertEquals(trackRepository.findTrackIdsForLibraryShuffled(library.getId(), seed, noExclusion, 10, 0), paged);
        assertEquals(new HashSet<>(trackIds), new HashSet<>(paged));
    }

    /** The source of a shuffled LIBRARY play queue of series: the episodes of all its shows, and of no other library. */
    @Test
    void episodeLibraryShuffleSpansShowsAndPagesDeterministically() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-shuffle").build());
        LibraryEntity other = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-other").build());
        Set<UUID> expected = new HashSet<>();
        for (LibraryEntity owner : List.of(library, library, other)) {
            ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(owner).name("Show-" + UUID.randomUUID()).releaseYear(2020).build());
            SeasonEntity season = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
            for (int number = 1; number <= 5; number++) {
                EpisodeEntity episode = em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season).number(number).build());
                if (owner == library) {
                    expected.add(episode.getId());
                }
            }
        }
        em.flush();

        String seed = "show-seed";
        UUID noExclusion = new UUID(0, 0);
        List<UUID> paged = new ArrayList<>();
        paged.addAll(episodeRepository.findEpisodeIdsForLibraryShuffled(library.getId(), seed, noExclusion, 6, 0));
        paged.addAll(episodeRepository.findEpisodeIdsForLibraryShuffled(library.getId(), seed, noExclusion, 6, 6));

        assertEquals(episodeRepository.findEpisodeIdsForLibraryShuffled(library.getId(), seed, noExclusion, 20, 0), paged);
        assertEquals(10, paged.size());
        assertEquals(expected, new HashSet<>(paged));
        UUID excluded = paged.getFirst();
        assertFalse(episodeRepository.findEpisodeIdsForLibraryShuffled(library.getId(), seed, excluded, 20, 0).contains(excluded));
    }

    /**
     * The source of a shuffled ARTIST play queue: everything the artist is on — their own albums,
     * an album they only own, and a guest credit on someone else's track — in a stable seeded
     * order, frozen at the queue's creation time.
     */
    @Test
    void artistShuffleSpansOwnAndGuestTracksAndPagesDeterministically() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-artist-shuffle").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-shuffle").build());
        PersonEntity other = em.persist(PersonEntity.builder().name("Other-shuffle").build());
        AlbumEntity own = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Own").releaseYear(2020).build());
        AlbumEntity someoneElses = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(other).name("Theirs").releaseYear(2021).build());
        List<UUID> expected = new ArrayList<>(IntStream.range(0, 8)
                .mapToObj(i -> em.persist(TrackEntity.builder().albumEntity(own).personEntity(artist).number(i + 1).discNumber(1).build()).getId())
                .toList());
        // On someone else's album with only a featured credit: still the artist's track.
        TrackEntity featured = em.persist(TrackEntity.builder().albumEntity(someoneElses).personEntity(other).number(1).discNumber(1).build());
        em.persist(TrackCreditEntity.builder().trackEntity(featured).personEntity(artist)
                .creditType(TrackCreditType.FEATURED).position(1).build());
        expected.add(featured.getId());
        // A track of a different artist entirely never joins the shuffle.
        em.persist(TrackEntity.builder().albumEntity(someoneElses).personEntity(other).number(2).discNumber(1).build());
        em.flush();

        String seed = "artist-seed";
        UUID noExclusion = new UUID(0, 0);
        Instant asOf = Instant.now().plusSeconds(60);

        List<UUID> paged = new ArrayList<>();
        paged.addAll(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), asOf, seed, noExclusion, 4, 0));
        paged.addAll(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), asOf, seed, noExclusion, 4, 4));
        paged.addAll(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), asOf, seed, noExclusion, 4, 8));

        assertEquals(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), asOf, seed, noExclusion, 20, 0), paged,
                "paging returns the same permutation as one big page");
        assertEquals(new HashSet<>(expected), new HashSet<>(paged),
                "own tracks and the guest credit, and nothing else");

        UUID excluded = expected.getFirst();
        assertFalse(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), asOf, seed, excluded, 20, 0).contains(excluded),
                "the pinned start item is left out of the shuffled remainder");
        assertTrue(trackRepository.findShuffledTrackIdsForPerson(artist.getId(), Instant.now().minusSeconds(60), seed, noExclusion, 20, 0).isEmpty(),
                "tracks added after the queue's creation time stay out");
        assertEquals(paged,
                trackRepository.findShuffledTrackIdsForPersonInLibraries(artist.getId(), List.of(library.getId()), asOf, seed, noExclusion, 20, 0),
                "the allowed-library variant yields the same permutation");
        assertTrue(trackRepository.findShuffledTrackIdsForPersonInLibraries(artist.getId(), List.of(UUID.randomUUID()), asOf, seed, noExclusion, 20, 0).isEmpty(),
                "a library the caller may not see contributes nothing");
    }

    @Test
    void episodesForShowOrderedFollowsSeasonAndEpisodeNumberAcrossPages() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-ordered").build());
        ShowEntity show = em.persist(ShowEntity.builder().libraryEntity(library).name("Show-ordered").releaseYear(2020).build());
        SeasonEntity season1 = em.persist(SeasonEntity.builder().showEntity(show).number(1).build());
        SeasonEntity season2 = em.persist(SeasonEntity.builder().showEntity(show).number(2).build());
        List<UUID> expectedOrder = new ArrayList<>();
        // Persist season 2 episodes first to prove ordering comes from the query, not insertion.
        List<EpisodeEntity> season2Episodes = IntStream.range(1, 4)
                .mapToObj(i -> em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season2).number(i).build()))
                .toList();
        IntStream.range(1, 4).forEach(i ->
                expectedOrder.add(em.persist(EpisodeEntity.builder().showEntity(show).seasonEntity(season1).number(i).build()).getId()));
        season2Episodes.forEach(e -> expectedOrder.add(e.getId()));
        em.flush();

        List<UUID> paged = new ArrayList<>();
        paged.addAll(episodeRepository.findEpisodeIdsForShowOrdered(show.getId(), 4, 0));
        paged.addAll(episodeRepository.findEpisodeIdsForShowOrdered(show.getId(), 4, 4));

        assertEquals(expectedOrder, paged);
    }

    @Test
    void trackPlayStatsCountOneRowPerPlayedQueueItem() {
        UserEntity user = em.persist(UserEntity.builder().externalId("listener-1").build());
        UserEntity other = em.persist(UserEntity.builder().externalId("listener-2").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-stats").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-stats").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2020).build());
        TrackEntity trackA = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(1).discNumber(1).build());
        TrackEntity trackB = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(2).discNumber(1).build());
        // Two plays of A (two queue items), one of B, and someone else's play that must not count.
        em.persist(trackPlay(user, trackA));
        em.persist(trackPlay(user, trackA));
        em.persist(trackPlay(user, trackB));
        em.persist(trackPlay(other, trackA));
        em.flush();

        var stats = watchStatusRepository.findTrackPlayStats("listener-1", List.of(trackA.getId(), trackB.getId()));

        assertEquals(2, stats.size());
        var byId = stats.stream().collect(java.util.stream.Collectors.toMap(
                WatchStatusRepository.TrackPlayStats::getTrackId, s -> s));
        assertEquals(2, byId.get(trackA.getId()).getPlays());
        assertEquals(1, byId.get(trackB.getId()).getPlays());
        assertNotNull(byId.get(trackA.getId()).getLastPlayedAt());
    }

    /** Feeds whole-book listening progress: every chapter, its duration, and this user's position. */
    @Test
    void chapterProgressReturnsEveryChapterWithItsDurationAndThisUsersPosition() {
        UserEntity user = em.persist(UserEntity.builder().externalId("listener-book").build());
        UserEntity other = em.persist(UserEntity.builder().externalId("listener-book-2").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books-progress").build());
        PersonEntity author = em.persist(PersonEntity.builder().name("Author-progress").build());
        BookEntity book = em.persist(BookEntity.builder()
                .libraryEntity(library).personEntity(author).name("Book-progress").releaseYear(2021).build());
        ChapterEntity chapter1 = em.persist(ChapterEntity.builder().bookEntity(book).personEntity(author).number(1).build());
        ChapterEntity chapter2 = em.persist(ChapterEntity.builder().bookEntity(book).personEntity(author).number(2).build());
        // Chapter 3 has no media file at all: it must still come back, without a duration.
        em.persist(ChapterEntity.builder().bookEntity(book).personEntity(author).number(3).build());
        MediaFileEntity file1 = persistMediaFile("chapter-1.m4b");
        file1.setChapterEntity(chapter1);
        file1.setDurationInMilliseconds(3_600_000L);
        MediaFileEntity file2 = persistMediaFile("chapter-2.m4b");
        file2.setChapterEntity(chapter2);
        file2.setDurationInMilliseconds(1_800_000L);
        em.persist(WatchStatusEntity.builder().userEntity(user).playQueueItemId(chapter1.getId())
                .chapterEntity(chapter1).watched(true).progressInMilliseconds(3_600_000L).build());
        em.persist(WatchStatusEntity.builder().userEntity(user).playQueueItemId(chapter2.getId())
                .chapterEntity(chapter2).watched(false).progressInMilliseconds(600_000L).build());
        // Someone else's position must not leak into this user's rows.
        em.persist(WatchStatusEntity.builder().userEntity(other).playQueueItemId(chapter2.getId())
                .chapterEntity(chapter2).watched(true).progressInMilliseconds(1_800_000L).build());
        em.flush();

        var rows = watchStatusRepository.findChapterProgress(user.getId(), List.of(book.getId()));

        assertEquals(3, rows.size());
        var byChapterId = rows.stream().collect(java.util.stream.Collectors.toMap(
                WatchStatusRepository.ChapterProgressRow::getChapterId, r -> r));
        assertEquals(book.getId(), byChapterId.get(chapter1.getId()).getBookId());
        assertEquals(3_600_000L, byChapterId.get(chapter1.getId()).getDurationInMilliseconds());
        assertTrue(byChapterId.get(chapter1.getId()).getWatched());
        assertEquals(600_000L, byChapterId.get(chapter2.getId()).getProgressInMilliseconds());
        assertFalse(byChapterId.get(chapter2.getId()).getWatched());
        assertNotNull(byChapterId.get(chapter2.getId()).getUpdatedAt());
        var unanalysed = rows.stream().filter(r -> r.getDurationInMilliseconds() == null).toList();
        assertEquals(1, unanalysed.size());
        assertNull(unanalysed.get(0).getWatched());
    }

    @Test
    void topTrackQueriesRankByPlaysRecencyAndRating() {
        UserEntity user = em.persist(UserEntity.builder().externalId("listener-top").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-top").build());
        LibraryEntity hidden = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-hidden").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-top").build());
        PersonEntity albumArtist = em.persist(PersonEntity.builder().name("Album-artist").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(albumArtist).name("Album").releaseYear(2020).build());
        AlbumEntity hiddenAlbum = em.persist(AlbumEntity.builder().libraryEntity(hidden).personEntity(artist).name("Hidden").releaseYear(2020).build());
        // The album artist differs from the track artist: both must see these tracks.
        TrackEntity trackA = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(1).discNumber(1).build());
        TrackEntity trackB = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(2).discNumber(1).build());
        TrackEntity hiddenTrack = em.persist(TrackEntity.builder().albumEntity(hiddenAlbum).personEntity(artist).number(1).discNumber(1).build());
        em.persist(trackPlay(user, trackA));
        em.persistAndFlush(trackPlay(user, trackA));
        // Later plays, but fewer: recency ranks them first, play count ranks them behind A.
        em.persistAndFlush(trackPlay(user, trackB));
        em.persistAndFlush(trackPlay(user, hiddenTrack));
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).trackEntity(trackA).value(6).build());
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).trackEntity(trackB).value(9).build());
        em.flush();

        assertEquals(List.of(trackA.getId(), hiddenTrack.getId(), trackB.getId()),
                trackRepository.findTopPlayedTrackIdsForPerson(artist.getId(), "listener-top", Instant.now(), 10, 0));
        assertEquals(List.of(trackA.getId(), trackB.getId()),
                trackRepository.findTopPlayedTrackIdsForPersonInLibraries(artist.getId(), "listener-top", List.of(library.getId()), Instant.now(), 10, 0));
        assertEquals(List.of(hiddenTrack.getId(), trackB.getId(), trackA.getId()),
                trackRepository.findRecentlyPlayedTrackIdsForPerson(artist.getId(), "listener-top", Instant.now(), 10, 0));
        assertEquals(List.of(trackB.getId(), trackA.getId()),
                trackRepository.findTopRatedTrackIdsForPerson(artist.getId(), "listener-top", 10, 0));
        // Album-artist match: the album's artist sees the album's tracks too.
        assertEquals(List.of(trackA.getId(), trackB.getId()),
                trackRepository.findTopPlayedTrackIdsForPersonInLibraries(albumArtist.getId(), "listener-top", List.of(library.getId()), Instant.now(), 10, 0));
        assertEquals(2, trackRepository.findTopPlayedTrackIdsForPerson(artist.getId(), "listener-top", Instant.now(), 2, 0).size(),
                "limit is applied");

        // The ranking is frozen at asOf: plays recorded later don't count, so an ARTIST play
        // queue paging with its creation time keeps a deterministic order while it is played.
        Instant asOf = Instant.now();
        em.persistAndFlush(trackPlay(user, trackB));
        em.persistAndFlush(trackPlay(user, trackB));
        assertEquals(List.of(trackB.getId(), trackA.getId(), hiddenTrack.getId()),
                trackRepository.findTopPlayedTrackIdsForPerson(artist.getId(), "listener-top", Instant.now(), 10, 0),
                "a fresh asOf sees the new plays");
        assertEquals(List.of(trackA.getId(), hiddenTrack.getId(), trackB.getId()),
                trackRepository.findTopPlayedTrackIdsForPerson(artist.getId(), "listener-top", asOf, 10, 0),
                "the frozen asOf does not");
        assertEquals(List.of(hiddenTrack.getId(), trackB.getId()),
                trackRepository.findTopPlayedTrackIdsForPerson(artist.getId(), "listener-top", asOf, 10, 1),
                "offset pages the frozen ranking");

        // Recently added: newest row first, not per user, same artist predicate and library scope.
        assertEquals(List.of(hiddenTrack.getId(), trackB.getId(), trackA.getId()),
                trackRepository.findRecentlyAddedTrackIdsForPerson(artist.getId(), Instant.now(), 10, 0));
        assertEquals(List.of(trackB.getId(), trackA.getId()),
                trackRepository.findRecentlyAddedTrackIdsForPersonInLibraries(artist.getId(), List.of(library.getId()), Instant.now(), 10, 0));
        assertEquals(List.of(trackB.getId(), trackA.getId()),
                trackRepository.findRecentlyAddedTrackIdsForPerson(albumArtist.getId(), Instant.now(), 10, 0),
                "the album artist sees the album's tracks");
        Instant beforeNew = Instant.now();
        TrackEntity trackC = em.persistAndFlush(TrackEntity.builder().albumEntity(album).personEntity(artist).number(3).discNumber(1).build());
        assertEquals(trackC.getId(),
                trackRepository.findRecentlyAddedTrackIdsForPerson(artist.getId(), Instant.now(), 10, 0).getFirst(),
                "a fresh asOf sees the new track");
        assertEquals(List.of(hiddenTrack.getId(), trackB.getId(), trackA.getId()),
                trackRepository.findRecentlyAddedTrackIdsForPerson(artist.getId(), beforeNew, 10, 0),
                "the frozen asOf does not");
    }

    /**
     * The container playback histories: every play of an album's tracks, and of the tracks an
     * artist is credited on (track artist, album artist or a featured credit), newest first and
     * scoped to the caller's libraries.
     */
    @Test
    void trackHistoryQueriesReturnEveryPlayOfAnAlbumAndOfAnArtist() {
        UserEntity user = em.persist(UserEntity.builder().externalId("listener-hist").build());
        UserEntity other = em.persist(UserEntity.builder().externalId("listener-other").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-hist").build());
        LibraryEntity hidden = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-hist-hidden").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-hist").build());
        PersonEntity guest = em.persist(PersonEntity.builder().name("Guest-hist").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2020).build());
        AlbumEntity hiddenAlbum = em.persist(AlbumEntity.builder().libraryEntity(hidden).personEntity(artist).name("Hidden").releaseYear(2020).build());
        TrackEntity trackA = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(1).discNumber(1).build());
        TrackEntity trackB = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(2).discNumber(1).build());
        // Only a featured credit on this one: the artist history must still include it.
        TrackEntity featured = em.persist(TrackEntity.builder().albumEntity(album).personEntity(guest).number(3).discNumber(1).build());
        em.persist(TrackCreditEntity.builder().trackEntity(featured).personEntity(guest)
                .creditType(TrackCreditType.PRIMARY).position(0).build());
        em.persist(TrackCreditEntity.builder().trackEntity(featured).personEntity(artist)
                .creditType(TrackCreditType.FEATURED).position(1).build());
        TrackEntity hiddenTrack = em.persist(TrackEntity.builder().albumEntity(hiddenAlbum).personEntity(artist).number(1).discNumber(1).build());

        WatchStatusEntity firstPlayOfA = em.persistAndFlush(trackPlay(user, trackA));
        WatchStatusEntity secondPlayOfA = em.persistAndFlush(trackPlay(user, trackA));
        WatchStatusEntity playOfB = em.persistAndFlush(trackPlay(user, trackB));
        WatchStatusEntity playOfFeatured = em.persistAndFlush(trackPlay(user, featured));
        WatchStatusEntity playInHiddenLibrary = em.persistAndFlush(trackPlay(user, hiddenTrack));
        // Someone else's play of the same album never shows up.
        em.persistAndFlush(trackPlay(other, trackA));
        em.flush();

        Pageable newestFirst = PageRequest.of(0, 10, Sort.by("dateUpdated").descending());
        assertEquals(List.of(playOfFeatured.getId(), playOfB.getId(), secondPlayOfA.getId(), firstPlayOfA.getId()),
                watchStatusRepository.findByUserEntityExternalIdAndTrackEntityAlbumEntityId(
                                "listener-hist", album.getId(), newestFirst)
                        .stream().map(WatchStatusEntity::getId).toList(),
                "one row per play of the album's tracks, newest first");
        assertEquals(2, watchStatusRepository.findByUserEntityExternalIdAndTrackEntityAlbumEntityId(
                "listener-hist", album.getId(), PageRequest.of(0, 2, Sort.by("dateUpdated").descending())).size(),
                "the page size limits the history");

        assertEquals(List.of(playInHiddenLibrary.getId(), playOfFeatured.getId(), playOfB.getId(),
                        secondPlayOfA.getId(), firstPlayOfA.getId()),
                watchStatusRepository.findTrackHistoryForPerson(artist.getId(), "listener-hist", 10)
                        .stream().map(WatchStatusEntity::getId).toList(),
                "the artist history spans albums and includes the featured credit");
        assertEquals(List.of(playOfFeatured.getId(), playOfB.getId(), secondPlayOfA.getId(), firstPlayOfA.getId()),
                watchStatusRepository.findTrackHistoryForPersonInLibraries(
                                artist.getId(), "listener-hist", List.of(library.getId()), 10)
                        .stream().map(WatchStatusEntity::getId).toList(),
                "a library filter drops the play in the library the caller may not see");
        assertEquals(2, watchStatusRepository.findTrackHistoryForPerson(artist.getId(), "listener-hist", 2).size(),
                "limit is applied");
        assertTrue(watchStatusRepository.findTrackHistoryForPerson(artist.getId(), "nobody", 10).isEmpty(),
                "another user's history is empty");
    }

    // --- library-wide browse (tracks/episodes) ---

    /**
     * The library-wide track browse sorts on metadata columns via a left join with MIN aggregates:
     * a track with several metadata rows must appear once (under its alphabetically first title),
     * tracks without metadata must sort last in both directions, and other libraries stay out.
     */
    @Test
    void trackBrowseSortsOnMetadataWithoutDuplicatingMultiMetadataTracks() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-browse").build());
        LibraryEntity otherLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-browse-other").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-browse").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Album").releaseYear(2020).build());
        AlbumEntity otherAlbum = em.persist(AlbumEntity.builder().libraryEntity(otherLibrary).personEntity(artist).name("Other").releaseYear(2020).build());
        TrackEntity apple = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(1).discNumber(1).build());
        TrackEntity banana = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(2).discNumber(1).build());
        TrackEntity untitled = em.persist(TrackEntity.builder().albumEntity(album).personEntity(artist).number(3).discNumber(1).build());
        TrackEntity elsewhere = em.persist(TrackEntity.builder().albumEntity(otherAlbum).personEntity(artist).number(1).discNumber(1).build());
        em.persist(MetadataEntity.builder().trackEntity(apple).title("Apple").released(LocalDate.of(2021, 1, 1)).build());
        em.persist(MetadataEntity.builder().trackEntity(banana).title("Banana").released(LocalDate.of(2019, 1, 1)).build());
        em.persist(MetadataEntity.builder().trackEntity(banana).title("Cherry").released(LocalDate.of(2022, 1, 1)).build());
        em.persist(MetadataEntity.builder().trackEntity(elsewhere).title("Aardvark").build());
        em.flush();

        Page<TrackEntity> byNameAsc = trackRepository.findInLibraries(List.of(library.getId()),
                SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(0, 10));
        assertEquals(3, byNameAsc.getTotalElements(), "multi-metadata tracks count once, other libraries not at all");
        assertEquals(List.of(apple.getId(), banana.getId(), untitled.getId()), ids(byNameAsc));

        assertEquals(List.of(banana.getId(), apple.getId(), untitled.getId()),
                ids(trackRepository.findInLibraries(List.of(library.getId()),
                        SortingEnum.NAME, SortingOrder.DESCENDING, PageRequest.of(0, 10))),
                "untitled tracks sort last in both directions");

        assertEquals(List.of(banana.getId(), apple.getId(), untitled.getId()),
                ids(trackRepository.findInLibraries(List.of(library.getId()),
                        SortingEnum.RELEASE_YEAR, SortingOrder.ASCENDING, PageRequest.of(0, 10))),
                "release sorts on the earliest metadata date");

        Page<TrackEntity> firstPage = trackRepository.findInLibraries(List.of(library.getId()),
                SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(0, 2));
        assertEquals(List.of(apple.getId(), banana.getId()), ids(firstPage));
        assertEquals(3, firstPage.getTotalElements(), "the count query totals the same filter");
        assertEquals(List.of(untitled.getId()),
                ids(trackRepository.findInLibraries(List.of(library.getId()),
                        SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(1, 2))));

        Page<TrackEntity> newestAdded = trackRepository.findInLibraries(List.of(library.getId()),
                SortingEnum.DATE_CREATED, SortingOrder.DESCENDING, PageRequest.of(0, 10));
        assertEquals(3, newestAdded.getTotalElements());
    }

    /**
     * Person identity: the generated {@code name_normalized} column is what makes "ABBA" and "Abba"
     * one artist, and {@link app.ister.core.entity.PersonNames#normalize} must produce exactly the
     * same string — the scanner looks persons up with the Java version and the database enforces
     * uniqueness on the SQL one.
     */
    @Test
    void personNameNormalizationMatchesTheJavaImplementation() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-normalize").build());
        List<String> names = List.of("ABBA", "  Abba   Gold ", "Alice  DeeJay", "2 BROTHERS ON THE 4TH FLOOR",
                "Mumford & Sons", "Sinéad O'Connor", "IZZY");

        for (String name : names) {
            PersonEntity person = em.persistFlushFind(PersonEntity.builder().libraryEntity(library).name(name).build());
            em.refresh(person);
            assertEquals(app.ister.core.entity.PersonNames.normalize(name), person.getNameNormalized(),
                    "SQL and Java normalization disagree on: " + name);
        }

        assertTrue(personRepository.findFirstByLibraryEntityAndNameNormalizedOrderByDateCreatedAsc(
                library, app.ister.core.entity.PersonNames.normalize(" abba ")).isPresent(),
                "a differently spelled name finds the existing person");
    }

    /**
     * The artist page: every track credited to the artist, including the ones sitting on a
     * compilation or on another artist's album, plus the albums those tracks live on.
     */
    @Test
    void artistTrackBrowseIncludesGuestAppearances() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-artist").build());
        LibraryEntity hidden = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-artist-hidden").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-credited").build());
        PersonEntity other = em.persist(PersonEntity.builder().name("Various Artists-credited").build());
        AlbumEntity own = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(artist).name("Own").releaseYear(2020).build());
        AlbumEntity compilation = em.persist(AlbumEntity.builder().libraryEntity(library).personEntity(other).name("Compilation").releaseYear(2021).build());
        AlbumEntity elsewhere = em.persist(AlbumEntity.builder().libraryEntity(hidden).personEntity(other).name("Elsewhere").releaseYear(2021).build());

        TrackEntity ownTrack = em.persist(TrackEntity.builder().albumEntity(own).personEntity(artist).number(1).discNumber(1).build());
        // On someone else's album, as the track artist.
        TrackEntity guestTrack = em.persist(TrackEntity.builder().albumEntity(compilation).personEntity(artist).number(1).discNumber(1).build());
        // On someone else's album, only as a featured guest.
        TrackEntity featuredTrack = em.persist(TrackEntity.builder().albumEntity(compilation).personEntity(other).number(2).discNumber(1).build());
        em.persist(TrackCreditEntity.builder().trackEntity(featuredTrack).personEntity(other)
                .creditType(TrackCreditType.PRIMARY).position(0).build());
        em.persist(TrackCreditEntity.builder().trackEntity(featuredTrack).personEntity(artist)
                .creditType(TrackCreditType.FEATURED).position(1).build());
        // Nothing to do with the artist, and in a library the caller may not see.
        TrackEntity strangerTrack = em.persist(TrackEntity.builder().albumEntity(elsewhere).personEntity(other).number(1).discNumber(1).build());
        em.persist(MetadataEntity.builder().trackEntity(ownTrack).title("Alpha").released(LocalDate.of(2020, 1, 1)).build());
        em.persist(MetadataEntity.builder().trackEntity(guestTrack).title("Beta").released(LocalDate.of(2021, 1, 1)).build());
        em.persist(MetadataEntity.builder().trackEntity(strangerTrack).title("Gamma").build());
        em.flush();

        Page<TrackEntity> byName = trackRepository.findForPersonInLibraries(artist.getId(), List.of(library.getId()),
                SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(0, 10));
        assertEquals(List.of(ownTrack.getId(), guestTrack.getId(), featuredTrack.getId()), ids(byName),
                "own, guest and featured tracks; the untitled featured one sorts last");
        assertEquals(3, byName.getTotalElements(), "the count query totals the same filter");
        assertFalse(ids(byName).contains(strangerTrack.getId()), "other libraries stay out");

        assertEquals(List.of(guestTrack.getId(), ownTrack.getId(), featuredTrack.getId()),
                ids(trackRepository.findForPersonInLibraries(artist.getId(), List.of(library.getId()),
                        SortingEnum.NAME, SortingOrder.DESCENDING, PageRequest.of(0, 10))),
                "untitled tracks sort last in both directions");

        Page<TrackEntity> firstPage = trackRepository.findForPersonInLibraries(artist.getId(), List.of(library.getId()),
                SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(0, 2));
        assertEquals(List.of(ownTrack.getId(), guestTrack.getId()), ids(firstPage));
        assertEquals(List.of(featuredTrack.getId()),
                ids(trackRepository.findForPersonInLibraries(artist.getId(), List.of(library.getId()),
                        SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(1, 2))),
                "the id tie-break keeps paging stable");
        assertEquals(3, trackRepository.findForPersonInLibraries(artist.getId(), List.of(library.getId()),
                SortingEnum.DATE_CREATED, SortingOrder.DESCENDING, PageRequest.of(0, 10)).getTotalElements());

        // The albums the artist appears on: the compilation once, never an album they own.
        Page<AlbumEntity> appearsOn = albumRepository.findAppearsOnForPerson(artist.getId(),
                List.of(library.getId()), PageRequest.of(0, 10));
        assertEquals(List.of(compilation.getId()), ids(appearsOn),
                "two credited tracks on one album stay one row");
        assertEquals(1, appearsOn.getTotalElements());
        assertTrue(albumRepository.findAppearsOnForPerson(other.getId(), List.of(library.getId()),
                PageRequest.of(0, 10)).isEmpty(), "the compilation's own artist does not appear on it");
    }

    @Test
    void unusedMusicArtistsAreTheOnesNothingRefersTo() {
        LibraryEntity music = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-unused").build());
        LibraryEntity books = em.persist(LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books-unused").build());
        PersonEntity albumArtist = em.persist(PersonEntity.builder().libraryEntity(music).name("Victorious Cast-unused").build());
        PersonEntity trackArtist = em.persist(PersonEntity.builder().libraryEntity(music).name("Victoria Justice-unused").build());
        PersonEntity guest = em.persist(PersonEntity.builder().libraryEntity(music).name("Elizabeth Gillies-unused").build());
        PersonEntity leftover = em.persist(PersonEntity.builder().libraryEntity(music)
                .name("Victoria Justice & Elizabeth Gillies-unused").build());
        em.persist(PersonEntity.builder().libraryEntity(books).name("Author without books-unused").build());
        em.persist(PersonEntity.builder().name("TMDB actor-unused").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(music).personEntity(albumArtist)
                .name("VICTORiOUS 2.0").releaseYear(2012).build());
        TrackEntity track = em.persist(TrackEntity.builder().albumEntity(album).personEntity(trackArtist).number(1).discNumber(1).build());
        em.persist(TrackCreditEntity.builder().trackEntity(track).personEntity(trackArtist)
                .creditType(TrackCreditType.PRIMARY).position(0).build());
        em.persist(TrackCreditEntity.builder().trackEntity(track).personEntity(guest)
                .creditType(TrackCreditType.FEATURED).position(1).build());
        em.flush();

        assertEquals(List.of(leftover.getId()), personRepository.findUnusedInMusicLibrary(music.getId()).stream()
                        .map(PersonEntity::getId).toList(),
                "album, track and featured-only artists stay; only the music library's leftover goes");
        assertTrue(personRepository.findUnusedInMusicLibrary(books.getId()).isEmpty(),
                "a book library's authors are never swept");
    }

    /** The artist overview: a music library lists only the persons that own an album. */
    @Test
    void personBrowseLeavesOutMusicPersonsWithoutAnAlbum() {
        LibraryEntity music = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-pbrowse").build());
        LibraryEntity books = em.persist(LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books-pbrowse").build());
        PersonEntity albumArtist = em.persist(PersonEntity.builder().libraryEntity(music).name("B owner-pbrowse").build());
        PersonEntity secondOwner = em.persist(PersonEntity.builder().libraryEntity(music).name("A owner-pbrowse").build());
        PersonEntity guest = em.persist(PersonEntity.builder().libraryEntity(music).name("Guest-pbrowse").build());
        PersonEntity author = em.persist(PersonEntity.builder().libraryEntity(books).name("Author-pbrowse").build());
        PersonEntity actor = em.persist(PersonEntity.builder().name("Actor-pbrowse").build());
        AlbumEntity album = em.persist(AlbumEntity.builder().libraryEntity(music).personEntity(albumArtist)
                .name("Album-pbrowse").releaseYear(2012).build());
        em.persist(AlbumEntity.builder().libraryEntity(music).personEntity(albumArtist)
                .name("Album-pbrowse-2").releaseYear(2013).build());
        em.persist(AlbumEntity.builder().libraryEntity(music).personEntity(secondOwner)
                .name("Album-pbrowse-3").releaseYear(2014).build());
        TrackEntity track = em.persist(TrackEntity.builder().albumEntity(album).personEntity(guest).number(1).discNumber(1).build());
        em.persist(TrackCreditEntity.builder().trackEntity(track).personEntity(guest)
                .creditType(TrackCreditType.FEATURED).position(1).build());
        em.flush();
        Pageable byName = PageRequest.of(0, 10, Sort.by("name").ascending().and(Sort.by("id")));

        Page<PersonEntity> inMusic = personRepository.browseByLibrary(music, byName);
        assertEquals(List.of(secondOwner.getId(), albumArtist.getId()), ids(inMusic),
                "only the album owners, sorted, each once however many albums they own");
        assertEquals(2, inMusic.getTotalElements());
        assertEquals(1, personRepository.browseByLibrary(music, PageRequest.of(0, 1, Sort.by("name"))).getContent().size());
        assertEquals(2, personRepository.browseByLibrary(music, PageRequest.of(0, 1, Sort.by("name"))).getTotalElements(),
                "the count query applies the same rule");

        assertEquals(List.of(author.getId()), ids(personRepository.browseByLibrary(books, byName)),
                "an author needs no album");
        assertEquals(List.of(secondOwner.getId(), author.getId(), albumArtist.getId()),
                ids(personRepository.browseByLibraryIds(List.of(music.getId(), books.getId()), byName)));

        List<UUID> all = ids(personRepository.browseAll(PageRequest.of(0, 200, Sort.by("name"))));
        assertTrue(all.containsAll(List.of(albumArtist.getId(), secondOwner.getId(), author.getId(), actor.getId())),
                "persons without a library are kept");
        assertFalse(all.contains(guest.getId()));
    }

    /** Same shape for episodes: metadata title/air date across every show of the library. */
    @Test
    void episodeBrowseSortsOnMetadataAcrossShows() {
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-browse").build());
        ShowEntity show1 = em.persist(ShowEntity.builder().libraryEntity(library).name("Show-b1").releaseYear(2020).build());
        ShowEntity show2 = em.persist(ShowEntity.builder().libraryEntity(library).name("Show-b2").releaseYear(2021).build());
        SeasonEntity season1 = em.persist(SeasonEntity.builder().showEntity(show1).number(1).build());
        SeasonEntity season2 = em.persist(SeasonEntity.builder().showEntity(show2).number(1).build());
        EpisodeEntity pilot = em.persist(EpisodeEntity.builder().showEntity(show1).seasonEntity(season1).number(1).build());
        EpisodeEntity finale = em.persist(EpisodeEntity.builder().showEntity(show2).seasonEntity(season2).number(1).build());
        EpisodeEntity unnamed = em.persist(EpisodeEntity.builder().showEntity(show1).seasonEntity(season1).number(2).build());
        em.persist(MetadataEntity.builder().episodeEntity(pilot).title("Pilot").released(LocalDate.of(2020, 1, 1)).build());
        em.persist(MetadataEntity.builder().episodeEntity(finale).title("Finale").released(LocalDate.of(2020, 6, 1)).build());
        em.flush();

        assertEquals(List.of(finale.getId(), pilot.getId(), unnamed.getId()),
                ids(episodeRepository.findInLibraries(List.of(library.getId()),
                        SortingEnum.NAME, SortingOrder.ASCENDING, PageRequest.of(0, 10))),
                "episodes sort across shows on the metadata title");

        assertEquals(List.of(finale.getId(), pilot.getId(), unnamed.getId()),
                ids(episodeRepository.findInLibraries(List.of(library.getId()),
                        SortingEnum.RELEASE_YEAR, SortingOrder.DESCENDING, PageRequest.of(0, 10))),
                "air-date sort, undated episodes last");

        assertEquals(3, episodeRepository.findInLibraries(List.of(library.getId()),
                SortingEnum.DATE_CREATED, SortingOrder.DESCENDING, PageRequest.of(0, 10)).getTotalElements());
    }

    private static List<UUID> ids(Page<? extends app.ister.core.entity.BaseEntity> page) {
        return page.getContent().stream().map(app.ister.core.entity.BaseEntity::getId).toList();
    }

    // --- library Discover top-lists ---

    /**
     * Movie plays only count once watched or past two minutes: a movie's watch row is created
     * the moment playback starts, and an abandoned start must not surface in Discover.
     */
    @Test
    void discoverMovieQueriesApplyThePlayedThresholdAndRankByPlaysRecencyAndRating() {
        UserEntity user = em.persist(UserEntity.builder().externalId("viewer-d1").build());
        UserEntity other = em.persist(UserEntity.builder().externalId("viewer-d2").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-d").build());
        LibraryEntity otherLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-d2").build());
        MovieEntity twicePlayed = em.persist(MovieEntity.builder().libraryEntity(library).name("Twice").releaseYear(2020).build());
        MovieEntity oncePlayed = em.persist(MovieEntity.builder().libraryEntity(library).name("Once").releaseYear(2021).build());
        MovieEntity abandoned = em.persist(MovieEntity.builder().libraryEntity(library).name("Abandoned").releaseYear(2022).build());
        MovieEntity elsewhere = em.persist(MovieEntity.builder().libraryEntity(otherLibrary).name("Elsewhere").releaseYear(2023).build());
        em.persist(moviePlay(user, twicePlayed, true, 0));
        em.persistAndFlush(moviePlay(user, twicePlayed, true, 0));
        // Later play, but fewer: recency ranks it first, play count ranks it behind.
        em.persistAndFlush(moviePlay(user, oncePlayed, false, 600_000));
        em.persist(moviePlay(user, abandoned, false, 30_000));
        em.persist(moviePlay(user, elsewhere, true, 0));
        em.persist(moviePlay(other, abandoned, true, 0));
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).movieEntity(oncePlayed).value(7).build());
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).movieEntity(abandoned).value(9).build());
        em.flush();

        assertEquals(List.of(oncePlayed.getId(), twicePlayed.getId()),
                movieRepository.findRecentlyPlayedMovieIdsForLibrary(library.getId(), "viewer-d1", 10, 0),
                "abandoned start and other library/user must not appear");
        assertEquals(List.of(twicePlayed.getId(), oncePlayed.getId()),
                movieRepository.findMostPlayedMovieIdsForLibrary(library.getId(), "viewer-d1", 10, 0));
        assertEquals(List.of(abandoned.getId(), oncePlayed.getId()),
                movieRepository.findHighestRatedMovieIdsForLibrary(library.getId(), "viewer-d1", 10, 0),
                "ratings rank regardless of plays");
        assertEquals(1, movieRepository.findMostPlayedMovieIdsForLibrary(library.getId(), "viewer-d1", 1, 0).size(),
                "limit is applied");
    }

    /** The "show all" grids page the ranked lists: offset slices, count totals the same filter. */
    @Test
    void discoverMovieQueriesPageWithOffsetAndCountTheirTotals() {
        UserEntity user = em.persist(UserEntity.builder().externalId("viewer-d4").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-d4").build());
        MovieEntity newest = em.persist(MovieEntity.builder().libraryEntity(library).name("Newest").releaseYear(2020).build());
        MovieEntity middle = em.persist(MovieEntity.builder().libraryEntity(library).name("Middle").releaseYear(2021).build());
        MovieEntity oldest = em.persist(MovieEntity.builder().libraryEntity(library).name("Oldest").releaseYear(2022).build());
        MovieEntity abandoned = em.persist(MovieEntity.builder().libraryEntity(library).name("Abandoned").releaseYear(2023).build());
        em.persistAndFlush(moviePlay(user, oldest, true, 0));
        em.persistAndFlush(moviePlay(user, middle, true, 0));
        em.persistAndFlush(moviePlay(user, newest, true, 0));
        em.persist(moviePlay(user, abandoned, false, 30_000));
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).movieEntity(newest).value(9).build());
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).movieEntity(oldest).value(7).build());
        em.flush();

        assertEquals(List.of(newest.getId(), middle.getId()),
                movieRepository.findRecentlyPlayedMovieIdsForLibrary(library.getId(), "viewer-d4", 2, 0));
        assertEquals(List.of(oldest.getId()),
                movieRepository.findRecentlyPlayedMovieIdsForLibrary(library.getId(), "viewer-d4", 2, 2),
                "the second page continues where the first ended");
        assertEquals(3, movieRepository.countPlayedMoviesForLibrary(library.getId(), "viewer-d4"),
                "the abandoned start counts for neither the pages nor the total");
        assertEquals(List.of(oldest.getId()),
                movieRepository.findHighestRatedMovieIdsForLibrary(library.getId(), "viewer-d4", 5, 1));
        assertEquals(2, movieRepository.countRatedMoviesForLibrary(library.getId(), "viewer-d4"));
    }

    /** Show lists aggregate episode plays; album lists aggregate track plays. */
    @Test
    void discoverShowAndAlbumQueriesAggregateOverEpisodesAndTracks() {
        UserEntity user = em.persist(UserEntity.builder().externalId("viewer-d3").build());
        LibraryEntity showLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.SHOW).name("Shows-d").build());
        ShowEntity bingeShow = em.persist(ShowEntity.builder().libraryEntity(showLibrary).name("Binge").releaseYear(2020).build());
        ShowEntity casualShow = em.persist(ShowEntity.builder().libraryEntity(showLibrary).name("Casual").releaseYear(2021).build());
        SeasonEntity bingeSeason = em.persist(SeasonEntity.builder().showEntity(bingeShow).number(1).build());
        SeasonEntity casualSeason = em.persist(SeasonEntity.builder().showEntity(casualShow).number(1).build());
        EpisodeEntity binge1 = em.persist(EpisodeEntity.builder().showEntity(bingeShow).seasonEntity(bingeSeason).number(1).build());
        EpisodeEntity binge2 = em.persist(EpisodeEntity.builder().showEntity(bingeShow).seasonEntity(bingeSeason).number(2).build());
        EpisodeEntity casual1 = em.persist(EpisodeEntity.builder().showEntity(casualShow).seasonEntity(casualSeason).number(1).build());
        em.persist(watchStatus(user, binge1, null));
        em.persistAndFlush(watchStatus(user, binge2, null));
        em.persistAndFlush(watchStatus(user, casual1, null));
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).showEntity(casualShow).value(8).build());

        LibraryEntity musicLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.MUSIC).name("Music-d").build());
        PersonEntity artist = em.persist(PersonEntity.builder().name("Artist-d").build());
        AlbumEntity heavyAlbum = em.persist(AlbumEntity.builder().libraryEntity(musicLibrary).personEntity(artist).name("Heavy").releaseYear(2020).build());
        AlbumEntity lightAlbum = em.persist(AlbumEntity.builder().libraryEntity(musicLibrary).personEntity(artist).name("Light").releaseYear(2021).build());
        TrackEntity heavyTrack = em.persist(TrackEntity.builder().albumEntity(heavyAlbum).personEntity(artist).number(1).discNumber(1).build());
        TrackEntity lightTrack = em.persist(TrackEntity.builder().albumEntity(lightAlbum).personEntity(artist).number(1).discNumber(1).build());
        em.persist(trackPlay(user, heavyTrack));
        em.persistAndFlush(trackPlay(user, heavyTrack));
        em.persistAndFlush(trackPlay(user, lightTrack));
        em.flush();

        assertEquals(List.of(casualShow.getId(), bingeShow.getId()),
                showRepository.findRecentlyPlayedShowIdsForLibrary(showLibrary.getId(), "viewer-d3", 10, 0));
        assertEquals(List.of(bingeShow.getId(), casualShow.getId()),
                showRepository.findMostPlayedShowIdsForLibrary(showLibrary.getId(), "viewer-d3", 10, 0),
                "two episode plays outrank one");
        assertEquals(List.of(casualShow.getId()),
                showRepository.findHighestRatedShowIdsForLibrary(showLibrary.getId(), "viewer-d3", 10, 0));
        assertEquals(List.of(lightAlbum.getId(), heavyAlbum.getId()),
                albumRepository.findRecentlyPlayedAlbumIdsForLibrary(musicLibrary.getId(), "viewer-d3", 10, 0));
        assertEquals(List.of(heavyAlbum.getId(), lightAlbum.getId()),
                albumRepository.findMostPlayedAlbumIdsForLibrary(musicLibrary.getId(), "viewer-d3", 10, 0));
    }

    /**
     * A book's reading progress lives on its own watch row (epub) and on its chapters' rows
     * (audiobook); both must surface the book. Comic series aggregate their volumes' reading rows.
     */
    @Test
    void discoverBookAndSeriesQueriesCoverReadingAndListeningRows() {
        UserEntity user = em.persist(UserEntity.builder().externalId("reader-d1").build());
        LibraryEntity bookLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.BOOK).name("Books-d").build());
        PersonEntity author = em.persist(PersonEntity.builder().name("Author-d").build());
        app.ister.core.entity.BookEntity epub = em.persist(app.ister.core.entity.BookEntity.builder()
                .libraryEntity(bookLibrary).personEntity(author).name("Epub").build());
        app.ister.core.entity.BookEntity audiobook = em.persist(app.ister.core.entity.BookEntity.builder()
                .libraryEntity(bookLibrary).personEntity(author).name("Audio").build());
        app.ister.core.entity.ChapterEntity chapter = em.persist(app.ister.core.entity.ChapterEntity.builder()
                .personEntity(author).bookEntity(audiobook).number(1).build());
        em.persistAndFlush(WatchStatusEntity.builder()
                .playQueueItemId(epub.getId()).userEntity(user).bookEntity(epub)
                .readingProgress(0.4).build());
        em.persistAndFlush(WatchStatusEntity.builder()
                .playQueueItemId(chapter.getId()).userEntity(user).chapterEntity(chapter)
                .progressInMilliseconds(90_000).build());

        LibraryEntity comicLibrary = em.persist(LibraryEntity.builder().libraryType(LibraryType.COMIC).name("Comics-d").build());
        SeriesEntity series = em.persist(SeriesEntity.builder().libraryEntity(comicLibrary).name("Series-d").startYear(2009).build());
        app.ister.core.entity.BookEntity volume = em.persist(app.ister.core.entity.BookEntity.builder()
                .libraryEntity(comicLibrary).seriesEntity(series).name("Vol 1").build());
        em.persistAndFlush(WatchStatusEntity.builder()
                .playQueueItemId(volume.getId()).userEntity(user).bookEntity(volume)
                .readingProgress(0.2).build());
        em.flush();

        assertEquals(List.of(audiobook.getId(), epub.getId()),
                bookRepository.findRecentlyReadBookIdsForLibrary(bookLibrary.getId(), "reader-d1", 10, 0),
                "the chapter listen is newer than the epub read");
        assertEquals(List.of(series.getId()),
                seriesRepository.findRecentlyReadSeriesIdsForLibrary(comicLibrary.getId(), "reader-d1", 10, 0));
    }

    /** Podcast lists aggregate episode plays with the same threshold, and skip inactive feeds. */
    @Test
    void discoverPodcastQueriesSkipInactiveFeedsAndAbandonedStarts() {
        UserEntity user = em.persist(UserEntity.builder().externalId("listener-d1").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.PODCAST).name("Podcasts-d").build());
        app.ister.core.entity.PodcastEntity active = em.persist(app.ister.core.entity.PodcastEntity.builder()
                .libraryEntity(library).feedUrl("https://feed/active").title("Active").active(true).build());
        app.ister.core.entity.PodcastEntity unsubscribed = em.persist(app.ister.core.entity.PodcastEntity.builder()
                .libraryEntity(library).feedUrl("https://feed/old").title("Old").active(false).build());
        app.ister.core.entity.PodcastEpisodeEntity activeEpisode = em.persist(app.ister.core.entity.PodcastEpisodeEntity.builder()
                .podcastEntity(active).guid("g1").enclosureUrl("https://feed/e1.mp3").build());
        app.ister.core.entity.PodcastEpisodeEntity abandonedEpisode = em.persist(app.ister.core.entity.PodcastEpisodeEntity.builder()
                .podcastEntity(active).guid("g2").enclosureUrl("https://feed/e2.mp3").build());
        app.ister.core.entity.PodcastEpisodeEntity unsubscribedEpisode = em.persist(app.ister.core.entity.PodcastEpisodeEntity.builder()
                .podcastEntity(unsubscribed).guid("g3").enclosureUrl("https://feed/e3.mp3").build());
        em.persist(WatchStatusEntity.builder().playQueueItemId(UUID.randomUUID()).userEntity(user)
                .podcastEpisodeEntity(activeEpisode).progressInMilliseconds(300_000).build());
        em.persist(WatchStatusEntity.builder().playQueueItemId(UUID.randomUUID()).userEntity(user)
                .podcastEpisodeEntity(abandonedEpisode).progressInMilliseconds(10_000).build());
        em.persist(WatchStatusEntity.builder().playQueueItemId(UUID.randomUUID()).userEntity(user)
                .podcastEpisodeEntity(unsubscribedEpisode).watched(true).build());
        em.persist(app.ister.core.entity.RatingEntity.builder().userEntity(user).podcastEntity(active).value(8).build());
        em.flush();

        assertEquals(List.of(active.getId()),
                podcastRepository.findRecentlyPlayedPodcastIdsForLibrary(library.getId(), "listener-d1", 10, 0));
        assertEquals(List.of(active.getId()),
                podcastRepository.findMostPlayedPodcastIdsForLibrary(library.getId(), "listener-d1", 10, 0));
        assertEquals(List.of(active.getId()),
                podcastRepository.findHighestRatedPodcastIdsForLibrary(library.getId(), "listener-d1", 10, 0));
    }

    private static WatchStatusEntity moviePlay(UserEntity user, MovieEntity movie, boolean watched, long progressMs) {
        return WatchStatusEntity.builder()
                .playQueueItemId(UUID.randomUUID())
                .userEntity(user)
                .movieEntity(movie)
                .watched(watched)
                .progressInMilliseconds(progressMs)
                .build();
    }

    private static WatchStatusEntity trackPlay(UserEntity user, TrackEntity track) {
        return WatchStatusEntity.builder()
                .playQueueItemId(UUID.randomUUID())
                .userEntity(user)
                .trackEntity(track)
                .watched(true)
                .build();
    }

    @Test
    void ratingCanBeStoredAndReadBackPerUserAndItem() {
        UserEntity user = em.persist(UserEntity.builder().externalId("rater-1").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-rating").build());
        MovieEntity movie = em.persist(MovieEntity.builder().libraryEntity(library).name("Rated").releaseYear(2020).build());
        em.persistAndFlush(app.ister.core.entity.RatingEntity.builder().userEntity(user).movieEntity(movie).value(8).build());
        em.clear();

        assertEquals(8, ratingRepository.findByUserEntityAndMovieEntity(user, movie).orElseThrow().getValue());
        var batch = ratingRepository.findByUserEntityExternalIdAndMovieEntityIn("rater-1", List.of(movie));
        assertEquals(1, batch.size());
        assertEquals(8, batch.get(0).getValue());
    }

    /**
     * The movie heartbeat lookup must find the row written by the previous heartbeat, and it
     * must be unambiguous: the movie-scoped query matches on the movie itself, instead of
     * relying on the episode-scoped query treating its null episode as IS NULL.
     */
    @Test
    void movieWatchStatusLookupFindsTheExistingRow() {
        UserEntity user = em.persist(UserEntity.builder().externalId("movie-watcher-1").build());
        LibraryEntity library = em.persist(LibraryEntity.builder().libraryType(LibraryType.MOVIE).name("Movies-ws").build());
        MovieEntity movie = em.persist(MovieEntity.builder().libraryEntity(library).name("Movie-ws").releaseYear(2020).build());
        WatchStatusEntity existing = em.persistAndFlush(watchStatus(user, null, movie));
        em.clear();

        var found = watchStatusRepository.findByUserEntityAndPlayQueueItemIdAndMovieEntity(
                user, existing.getPlayQueueItemId(), movie);

        assertEquals(existing.getId(), found.orElseThrow().getId());
    }

    /**
     * The season claim is a native PostgreSQL call with a UUID bound into hashtext, which only a
     * real database can prove: a mock would happily accept SQL Hibernate cannot bind.
     */
    @Test
    void aSeasonCanBeClaimedForSegmentDetection() {
        assertTrue(mediaFileSegmentRepository.tryLockSeason(
                MediaFileSegmentRepository.SEGMENT_DETECTION_LOCK_NAMESPACE, UUID.randomUUID()));
    }

    /**
     * The cluster-wide job claim (V52) is one upsert whose WHERE decides who runs: the first
     * caller inserts, a second inside the interval updates nothing, and once the interval has
     * passed the row is claimable again. make_interval and the conditional ON CONFLICT need a
     * real PostgreSQL to prove.
     */
    @Test
    void aScheduledJobIsClaimedOncePerInterval() {
        String job = "claim-test-" + UUID.randomUUID();

        assertTrue(scheduledJobRunRepository.tryClaim(job, Duration.ofHours(1)), "first claim inserts the row");
        assertFalse(scheduledJobRunRepository.tryClaim(job, Duration.ofHours(1)), "second claim inside the interval loses");
        assertTrue(scheduledJobRunRepository.tryClaim(job, Duration.ZERO), "an expired interval frees the claim");
    }

    /**
     * V39: two detectors racing on one season used to store the same segment once per consumer.
     * The index has to catch that even for single-episode files, where the disambiguating column
     * is null on both rows — hence NULLS NOT DISTINCT.
     */
    @Test
    void theSameSegmentCannotBeStoredTwiceForAFile() {
        MediaFileEntity mediaFile = persistMediaFile("segment-dupes.mkv");
        mediaFileSegmentRepository.save(segment(mediaFile, 0, 30_000));
        em.flush();

        mediaFileSegmentRepository.save(segment(mediaFile, 0, 30_000));

        assertThrows(PersistenceException.class, em::flush);
    }

    /**
     * Re-detection replaces a file's segments with delete-then-insert in one transaction.
     * Hibernate flushes inserts before entity deletes, so with a derived delete the new row
     * used to collide with the old one on the (file, type, episode) unique index — the delete
     * has to be a bulk statement that runs immediately. Only a real database with the index
     * in place can prove the ordering.
     */
    @Test
    void reDetectionCanReplaceAnExistingSegment() {
        MediaFileEntity mediaFile = persistMediaFile("segment-replace.mkv");
        mediaFileSegmentRepository.save(segment(mediaFile, 0, 30_000));
        em.flush();

        mediaFileSegmentRepository.deleteAllByMediaFileEntityId(mediaFile.getId());
        mediaFileSegmentRepository.save(segment(mediaFile, 500, 31_000));
        em.flush();

        List<MediaFileSegmentEntity> segments = mediaFileSegmentRepository.findByMediaFileEntityId(mediaFile.getId());
        assertEquals(1, segments.size());
        assertEquals(500, segments.getFirst().getStartInMilliseconds());
    }

    private static MediaFileSegmentEntity segment(MediaFileEntity mediaFile, long startMs, long endMs) {
        return MediaFileSegmentEntity.builder()
                .mediaFileEntityId(mediaFile.getId())
                .type(SegmentType.INTRO)
                .startInMilliseconds(startMs)
                .endInMilliseconds(endMs)
                .build();
    }

    // ===== media_file_keyframe_grid (V56) =====

    @Test
    void aKeyframeGridIsStoredAndReplacedPerMediaFile() {
        MediaFileEntity mediaFile = persistMediaFile("/films/grid.mkv");
        em.flush();

        keyframeGridRepository.upsert(mediaFile.getId(), 1L, "0.0,2.0,4.083333", 4.083333, 6.0);
        em.clear();
        var stored = keyframeGridRepository.findById(mediaFile.getId()).orElseThrow();
        assertEquals("0.0,2.0,4.083333", stored.getCutCandidates());
        assertEquals(4.083333, stored.getLastKeyframe());
        assertEquals(6.0, stored.getLastPacketEnd());
        assertEquals(1L, stored.getFileSize());
        assertNotNull(stored.getDateCreated());

        // The file was replaced and scanned again: one row, the new scan.
        keyframeGridRepository.upsert(mediaFile.getId(), 2L, "0.0,3.0", 3.0, 5.0);
        em.clear();
        stored = keyframeGridRepository.findById(mediaFile.getId()).orElseThrow();
        assertEquals("0.0,3.0", stored.getCutCandidates());
        assertEquals(2L, stored.getFileSize());
        assertEquals(1, keyframeGridRepository.count());
    }

    @Test
    void aKeyframeGridForAMediaFileThatIsGoneIsNotStored() {
        // A scan can take minutes; the file may have been removed from the library meanwhile.
        UUID gone = UUID.randomUUID();

        keyframeGridRepository.upsert(gone, 1L, "0.0,2.0", 2.0, 4.0);

        assertTrue(keyframeGridRepository.findById(gone).isEmpty());
    }

    @Test
    void theKeyframeGridGoesWithItsMediaFile() {
        MediaFileEntity mediaFile = persistMediaFile("/films/removed.mkv");
        em.flush();
        keyframeGridRepository.upsert(mediaFile.getId(), 1L, "0.0,2.0", 2.0, 4.0);

        em.getEntityManager().createNativeQuery("DELETE FROM media_file_entity WHERE id = :id")
                .setParameter("id", mediaFile.getId()).executeUpdate();
        em.clear();

        assertTrue(keyframeGridRepository.findById(mediaFile.getId()).isEmpty());
    }

    /** A scan asks again for what nobody analyzed; a row that has its result, or is recent, must stay out. */
    @Test
    void findsTheFilesThatWereNeverAnalyzed() {
        DirectoryEntity directory = persistDirectory("unfinished");
        LibraryEntity library = em.persist(LibraryEntity.builder().name("unfinished").libraryType(LibraryType.MOVIE).build());
        MovieEntity movie = em.persist(MovieEntity.builder().libraryEntity(library).name("Movie").releaseYear(2020).build());
        PersonEntity author = em.persist(PersonEntity.builder().libraryEntity(library).name("Author").build());
        BookEntity book = em.persist(BookEntity.builder().libraryEntity(library).personEntity(author).name("Book").releaseYear(0).build());
        MediaFileEntity analyzed = em.persist(file(directory, "analyzed.mkv").movieEntity(movie).build());
        em.persist(stream(analyzed, StreamCodecType.VIDEO, "analyzed.mkv"));
        MediaFileEntity onlySubtitle = em.persist(file(directory, "only-subtitle.mkv").movieEntity(movie).build());
        em.persist(stream(onlySubtitle, StreamCodecType.EXTERNAL_SUBTITLE, "linked.srt"));
        em.persist(file(directory, "never.mkv").movieEntity(movie).build());
        em.persist(file(directory, "read.epub").bookEntity(book).mediaOverlays(false).build());
        em.persist(file(directory, "pages.cbz").bookEntity(book).pageCount(12).build());
        em.persist(file(directory, "never.epub").bookEntity(book).build());
        em.persist(file(directory, "nobodys.bin").build());
        MetadataEntity metadata = em.persist(MetadataEntity.builder().movieEntity(movie).title("Movie").build());
        em.persist(other(directory, "read.nfo", PathFileType.NFO).metadataEntity(metadata).build());
        em.persist(other(directory, "never.nfo", PathFileType.NFO).build());
        em.persist(other(directory, "linked.srt", PathFileType.SUBTITLE).build());
        em.persist(other(directory, "never.srt", PathFileType.SUBTITLE).build());
        em.flush();

        Instant later = Instant.now().plusSeconds(60);
        assertEquals(Set.of("only-subtitle.mkv", "never.mkv", "never.epub"),
                mediaFileRepository.findNeverAnalyzed(directory.getId(), later).stream()
                        .map(MediaFileEntity::getPath).collect(Collectors.toSet()));
        assertEquals(Set.of("never.nfo", "never.srt"),
                otherPathFileRepository.findNeverRead(directory.getId(), later).stream()
                        .map(OtherPathFileEntity::getPath).collect(Collectors.toSet()));
        Instant earlier = Instant.now().minusSeconds(60);
        assertTrue(mediaFileRepository.findNeverAnalyzed(directory.getId(), earlier).isEmpty());
        assertTrue(otherPathFileRepository.findNeverRead(directory.getId(), earlier).isEmpty());
    }

    private static MediaFileEntity.MediaFileEntityBuilder<?, ?> file(DirectoryEntity directory, String path) {
        return MediaFileEntity.builder().directoryEntityId(directory.getId()).path(path).size(1);
    }

    private static OtherPathFileEntity.OtherPathFileEntityBuilder<?, ?> other(DirectoryEntity directory, String path, PathFileType type) {
        return OtherPathFileEntity.builder().directoryEntityId(directory.getId()).path(path).pathFileType(type);
    }

    private static MediaFileStreamEntity stream(MediaFileEntity file, StreamCodecType type, String path) {
        return MediaFileStreamEntity.builder().mediaFileEntity(file).codecType(type).codecName("codec").path(path).build();
    }

    private MediaFileEntity persistMediaFile(String path) {
        NodeEntity node = em.persist(NodeEntity.builder().name("node-" + path).url("http://localhost").build());
        DirectoryEntity directory = em.persist(DirectoryEntity.builder()
                .nodeEntity(node).name("dir-" + path).path("/data/" + path).directoryType(DirectoryType.LIBRARY).build());
        MediaFileEntity mediaFile = MediaFileEntity.builder().size(1).path(path).build();
        mediaFile.setDirectoryEntity(directory);
        return em.persistAndFlush(mediaFile);
    }

    private static WatchStatusEntity watchStatus(UserEntity user, EpisodeEntity episode, MovieEntity movie) {
        return WatchStatusEntity.builder()
                .playQueueItemId(UUID.randomUUID())
                .userEntity(user)
                .episodeEntity(episode)
                .movieEntity(movie)
                .watched(true)
                .build();
    }
}
