package app.ister.core.service;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.ChapterEntity;
import app.ister.core.entity.EpisodeEntity;
import app.ister.core.entity.GameEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.PodcastEntity;
import app.ister.core.entity.PodcastEpisodeEntity;
import app.ister.core.entity.ShowEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.entity.WatchStatusEntity;
import app.ister.core.enums.MediaType;
import app.ister.core.enums.TrackHistoryScope;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.BookRepository;
import app.ister.core.repository.ChapterRepository;
import app.ister.core.repository.EpisodeRepository;
import app.ister.core.repository.GameRepository;
import app.ister.core.repository.MovieRepository;
import app.ister.core.repository.PodcastEpisodeRepository;
import app.ister.core.repository.TrackRepository;
import app.ister.core.repository.WatchStatusRepository;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.data.domain.Pageable;
import org.springframework.data.domain.Sort;
import org.springframework.security.core.Authentication;

import java.time.Instant;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PlaybackHistoryServiceTest {

    @InjectMocks
    private PlaybackHistoryService subject;

    @Mock
    private WatchStatusService watchStatusService;
    @Mock
    private WatchStatusRepository watchStatusRepository;
    @Mock
    private ContinueWatchingService continueWatchingService;
    @Mock
    private AlbumRepository albumRepository;
    @Mock
    private MovieRepository movieRepository;
    @Mock
    private EpisodeRepository episodeRepository;
    @Mock
    private TrackRepository trackRepository;
    @Mock
    private ChapterRepository chapterRepository;
    @Mock
    private BookRepository bookRepository;
    @Mock
    private PodcastEpisodeRepository podcastEpisodeRepository;
    @Mock
    private GameRepository gameRepository;
    @Mock
    private Authentication authentication;

    private UUID mediaId;
    private UserEntity user;

    @BeforeEach
    void setUp() {
        mediaId = UUID.randomUUID();
        user = UserEntity.builder().id(UUID.randomUUID()).externalId("user-1").build();
        lenient().when(authentication.getName()).thenReturn("user-1");
    }

    private static WatchStatusEntity statusUpdatedAt(Instant updatedAt) {
        WatchStatusEntity status = WatchStatusEntity.builder().build();
        status.setDateUpdated(updatedAt);
        return status;
    }

    // --- history ---

    @Test
    void movieHistoryComesBackNewestFirst() {
        MovieEntity movie = MovieEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().movieEntity(movie).build());
        when(movieRepository.findById(mediaId)).thenReturn(Optional.of(movie));
        when(watchStatusRepository.findByUserEntityExternalIdAndMovieEntity(
                eq("user-1"), eq(movie), any(Sort.class))).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.MOVIE, mediaId));
    }

    @Test
    void bookHistoryMergesChapterListensSortedNewestFirst() {
        BookEntity book = BookEntity.builder().id(mediaId).build();
        WatchStatusEntity older = statusUpdatedAt(Instant.parse("2026-08-01T10:00:00Z"));
        WatchStatusEntity newer = statusUpdatedAt(Instant.parse("2026-08-20T10:00:00Z"));
        when(bookRepository.findById(mediaId)).thenReturn(Optional.of(book));
        when(watchStatusRepository.findByUserEntityExternalIdAndBookEntity(
                eq("user-1"), eq(book), any(Sort.class))).thenReturn(List.of(older));
        when(watchStatusRepository.findByUserEntityExternalIdAndChapterEntityBookEntity(
                eq("user-1"), eq(book), any(Sort.class))).thenReturn(List.of(newer));

        assertEquals(List.of(newer, older), subject.history(authentication, MediaType.BOOK, mediaId));
    }

    @Test
    void anUnknownMovieThrows() {
        when(movieRepository.findById(mediaId)).thenReturn(Optional.empty());

        assertThrows(NoSuchElementException.class,
                () -> subject.history(authentication, MediaType.MOVIE, mediaId));
    }

    // --- trackHistory ---

    @Test
    void albumHistoryAsksForTheAlbumsTracksNewestFirst() {
        List<WatchStatusEntity> rows = List.of(statusUpdatedAt(Instant.parse("2026-08-20T10:00:00Z")));
        ArgumentCaptor<Pageable> pageable = ArgumentCaptor.forClass(Pageable.class);
        when(watchStatusRepository.findByUserEntityExternalIdAndTrackEntityAlbumEntityId(
                eq("user-1"), eq(mediaId), pageable.capture())).thenReturn(rows);

        assertEquals(rows, subject.trackHistory(authentication, TrackHistoryScope.ALBUM, mediaId, null, Optional.empty()));
        assertEquals(100, pageable.getValue().getPageSize());
        assertEquals(Sort.by("dateUpdated").descending(), pageable.getValue().getSort());
    }

    @Test
    void aTooLargeLimitIsClamped() {
        ArgumentCaptor<Pageable> pageable = ArgumentCaptor.forClass(Pageable.class);
        when(watchStatusRepository.findByUserEntityExternalIdAndTrackEntityAlbumEntityId(
                eq("user-1"), eq(mediaId), pageable.capture())).thenReturn(List.of());

        subject.trackHistory(authentication, TrackHistoryScope.ALBUM, mediaId, 10_000, Optional.empty());

        assertEquals(500, pageable.getValue().getPageSize());
    }

    @Test
    void anUnrestrictedCallerGetsTheArtistHistoryWithoutALibraryFilter() {
        List<WatchStatusEntity> rows = List.of(statusUpdatedAt(Instant.parse("2026-08-20T10:00:00Z")));
        when(watchStatusRepository.findTrackHistoryForPerson(mediaId, "user-1", 100)).thenReturn(rows);

        assertEquals(rows, subject.trackHistory(authentication, TrackHistoryScope.ARTIST, mediaId, null, Optional.empty()));
        verify(watchStatusRepository, never()).findTrackHistoryForPersonInLibraries(any(), any(), any(), anyInt());
    }

    @Test
    void aRestrictedCallerGetsTheArtistHistoryOfTheirOwnLibrariesOnly() {
        UUID libraryId = UUID.randomUUID();
        List<WatchStatusEntity> rows = List.of(statusUpdatedAt(Instant.parse("2026-08-20T10:00:00Z")));
        when(watchStatusRepository.findTrackHistoryForPersonInLibraries(
                mediaId, "user-1", Set.of(libraryId), 100)).thenReturn(rows);

        assertEquals(rows, subject.trackHistory(
                authentication, TrackHistoryScope.ARTIST, mediaId, null, Optional.of(Set.of(libraryId))));
    }

    @Test
    void aCallerWithoutAnyLibraryGetsAnEmptyArtistHistory() {
        assertTrue(subject.trackHistory(
                authentication, TrackHistoryScope.ARTIST, mediaId, null, Optional.of(Set.of())).isEmpty());
        verify(watchStatusRepository, never()).findTrackHistoryForPerson(any(), any(), anyInt());
        verify(watchStatusRepository, never()).findTrackHistoryForPersonInLibraries(any(), any(), any(), anyInt());
    }

    // --- markPlayed ---

    @Test
    void markPlayedMovieCreatesAFreshWatchedRow() {
        MovieEntity movie = MovieEntity.builder().id(mediaId).build();
        WatchStatusEntity created = WatchStatusEntity.builder().movieEntity(movie).watched(false).build();
        when(movieRepository.findById(mediaId)).thenReturn(Optional.of(movie));
        when(watchStatusService.getOrCreate(eq(authentication), any(UUID.class), eq(null), eq(movie)))
                .thenReturn(created);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.MOVIE, mediaId);

        assertTrue(result.isWatched());
        verify(watchStatusRepository).save(created);
        verify(continueWatchingService).onWatchStatusChanged(created);
    }

    @Test
    void markPlayedTrackUsesAFreshPlayQueueItemId() {
        TrackEntity track = TrackEntity.builder().id(mediaId).build();
        WatchStatusEntity created = WatchStatusEntity.builder().trackEntity(track).build();
        when(trackRepository.findById(mediaId)).thenReturn(Optional.of(track));
        ArgumentCaptor<UUID> queueItemId = ArgumentCaptor.forClass(UUID.class);
        when(watchStatusService.getOrCreateForTrack(eq(authentication), queueItemId.capture(), eq(track)))
                .thenReturn(created);

        subject.markPlayed(authentication, MediaType.TRACK, mediaId);

        // Reusing the media id would collide with itself on a second manual mark.
        assertNotEquals(mediaId, queueItemId.getValue());
    }

    @Test
    void markPlayedBookMarksTheSingleRowFinished() {
        BookEntity book = BookEntity.builder().id(mediaId).build();
        WatchStatusEntity row = WatchStatusEntity.builder().bookEntity(book).watched(false).build();
        when(bookRepository.findById(mediaId)).thenReturn(Optional.of(book));
        when(watchStatusService.getOrCreateForBook(authentication, book)).thenReturn(row);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.BOOK, mediaId);

        assertTrue(result.isWatched());
        assertEquals(1.0, result.getReadingProgress());
        verify(watchStatusRepository).save(row);
        verify(continueWatchingService).onWatchStatusChanged(row);
    }

    @Test
    void markPlayedChapterMarksTheSingleRowWatched() {
        ChapterEntity chapter = ChapterEntity.builder().id(mediaId).build();
        WatchStatusEntity row = WatchStatusEntity.builder().chapterEntity(chapter).watched(false).build();
        when(chapterRepository.findById(mediaId)).thenReturn(Optional.of(chapter));
        when(watchStatusService.getOrCreateForChapter(authentication, chapter)).thenReturn(row);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.CHAPTER, mediaId);

        assertTrue(result.isWatched());
        verify(continueWatchingService).onWatchStatusChanged(row);
    }

    // --- deleteWatchStatus ---

    @Test
    void deletesAnOwnRowAndRebuildsContinueWatching() {
        UUID id = UUID.randomUUID();
        WatchStatusEntity row = WatchStatusEntity.builder().userEntity(user).build();
        when(watchStatusRepository.findById(id)).thenReturn(Optional.of(row));

        assertTrue(subject.deleteWatchStatus(authentication, id));

        verify(watchStatusRepository).delete(row);
        verify(continueWatchingService).rebuildForUser(user);
    }

    @Test
    void refusesToDeleteAnotherUsersRow() {
        UUID id = UUID.randomUUID();
        UserEntity other = UserEntity.builder().id(UUID.randomUUID()).externalId("someone-else").build();
        WatchStatusEntity row = WatchStatusEntity.builder().userEntity(other).build();
        when(watchStatusRepository.findById(id)).thenReturn(Optional.of(row));

        assertFalse(subject.deleteWatchStatus(authentication, id));

        verify(watchStatusRepository, never()).delete(any(WatchStatusEntity.class));
        verify(continueWatchingService, never()).rebuildForUser(any());
    }

    @Test
    void deletingAMissingRowReturnsFalse() {
        UUID id = UUID.randomUUID();
        when(watchStatusRepository.findById(id)).thenReturn(Optional.empty());

        assertFalse(subject.deleteWatchStatus(authentication, id));

        verify(watchStatusRepository, never()).delete(any(WatchStatusEntity.class));
    }

    // --- history of the other media types ---

    @Test
    void episodeHistoryAsksForThatEpisodeOfTheCaller() {
        EpisodeEntity episode = EpisodeEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().episodeEntity(episode).build());
        when(episodeRepository.findById(mediaId)).thenReturn(Optional.of(episode));
        when(watchStatusRepository.findByUserEntityExternalIdAndEpisodeEntity(
                "user-1", episode, Sort.by("dateUpdated").descending())).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.EPISODE, mediaId));
    }

    @Test
    void trackHistoryOfOneTrackAsksForThatTrackOfTheCaller() {
        TrackEntity track = TrackEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().trackEntity(track).build());
        when(trackRepository.findById(mediaId)).thenReturn(Optional.of(track));
        when(watchStatusRepository.findByUserEntityExternalIdAndTrackEntity(
                "user-1", track, Sort.by("dateUpdated").descending())).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.TRACK, mediaId));
    }

    @Test
    void podcastEpisodeHistoryAsksForThatEpisodeOfTheCaller() {
        PodcastEpisodeEntity episode = PodcastEpisodeEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().podcastEpisodeEntity(episode).build());
        when(podcastEpisodeRepository.findById(mediaId)).thenReturn(Optional.of(episode));
        when(watchStatusRepository.findByUserEntityExternalIdAndPodcastEpisodeEntity(
                "user-1", episode, Sort.by("dateUpdated").descending())).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.PODCAST_EPISODE, mediaId));
    }

    @Test
    void chapterHistoryAsksForThatChapterOfTheCaller() {
        ChapterEntity chapter = ChapterEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().chapterEntity(chapter).build());
        when(chapterRepository.findById(mediaId)).thenReturn(Optional.of(chapter));
        when(watchStatusRepository.findByUserEntityExternalIdAndChapterEntity(
                "user-1", chapter, Sort.by("dateUpdated").descending())).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.CHAPTER, mediaId));
    }

    @Test
    void gameHistoryIsTheOneRowOfTheCaller() {
        GameEntity game = GameEntity.builder().id(mediaId).build();
        List<WatchStatusEntity> rows = List.of(WatchStatusEntity.builder().gameEntity(game).build());
        when(gameRepository.findById(mediaId)).thenReturn(Optional.of(game));
        when(watchStatusRepository.findByUserEntityExternalIdAndGameEntity("user-1", game)).thenReturn(rows);

        assertEquals(rows, subject.history(authentication, MediaType.GAME, mediaId));
    }

    @Test
    void comicHistoryIsReadLikeABook() {
        BookEntity comic = BookEntity.builder().id(mediaId).build();
        WatchStatusEntity row = statusUpdatedAt(Instant.parse("2026-08-01T10:00:00Z"));
        when(bookRepository.findById(mediaId)).thenReturn(Optional.of(comic));
        when(watchStatusRepository.findByUserEntityExternalIdAndBookEntity(
                eq("user-1"), eq(comic), any(Sort.class))).thenReturn(List.of(row));
        when(watchStatusRepository.findByUserEntityExternalIdAndChapterEntityBookEntity(
                eq("user-1"), eq(comic), any(Sort.class))).thenReturn(List.of());

        assertEquals(List.of(row), subject.history(authentication, MediaType.COMIC, mediaId));
    }

    @Test
    void anUnknownItemThrowsAMessageNamingItsTypeAndId() {
        when(episodeRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(trackRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(podcastEpisodeRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(chapterRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(bookRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(gameRepository.findById(mediaId)).thenReturn(Optional.empty());

        assertEquals("Episode not found: " + mediaId, notFoundMessage(MediaType.EPISODE));
        assertEquals("Track not found: " + mediaId, notFoundMessage(MediaType.TRACK));
        assertEquals("PodcastEpisode not found: " + mediaId, notFoundMessage(MediaType.PODCAST_EPISODE));
        assertEquals("Chapter not found: " + mediaId, notFoundMessage(MediaType.CHAPTER));
        assertEquals("Book not found: " + mediaId, notFoundMessage(MediaType.BOOK));
        assertEquals("Game not found: " + mediaId, notFoundMessage(MediaType.GAME));
        verifyNoInteractions(watchStatusRepository);
    }

    private String notFoundMessage(MediaType mediaType) {
        return assertThrows(NoSuchElementException.class,
                () -> subject.history(authentication, mediaType, mediaId)).getMessage();
    }

    @Test
    void aLimitBelowOneIsRaisedToOne() {
        ArgumentCaptor<Pageable> pageable = ArgumentCaptor.forClass(Pageable.class);
        when(watchStatusRepository.findByUserEntityExternalIdAndTrackEntityAlbumEntityId(
                eq("user-1"), eq(mediaId), pageable.capture())).thenReturn(List.of());

        subject.trackHistory(authentication, TrackHistoryScope.ALBUM, mediaId, 0, Optional.empty());

        assertEquals(1, pageable.getValue().getPageSize());
    }

    @Test
    void anExplicitLimitIsPassedOnToTheArtistQuery() {
        when(watchStatusRepository.findTrackHistoryForPerson(mediaId, "user-1", 25)).thenReturn(List.of());

        assertTrue(subject.trackHistory(
                authentication, TrackHistoryScope.ARTIST, mediaId, 25, Optional.empty()).isEmpty());
    }

    // --- markPlayed of the other media types ---

    @Test
    void markPlayedEpisodeCreatesAFreshWatchedRow() {
        EpisodeEntity episode = EpisodeEntity.builder().id(mediaId).build();
        WatchStatusEntity created = WatchStatusEntity.builder().episodeEntity(episode).watched(false).build();
        when(episodeRepository.findById(mediaId)).thenReturn(Optional.of(episode));
        ArgumentCaptor<UUID> queueItemId = ArgumentCaptor.forClass(UUID.class);
        when(watchStatusService.getOrCreate(eq(authentication), queueItemId.capture(), eq(episode), eq(null)))
                .thenReturn(created);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.EPISODE, mediaId);

        assertSame(created, result);
        assertTrue(result.isWatched());
        assertNotEquals(mediaId, queueItemId.getValue());
        verify(watchStatusRepository).save(created);
        verify(continueWatchingService).onWatchStatusChanged(created);
    }

    @Test
    void markPlayedPodcastEpisodeCreatesAFreshWatchedRow() {
        PodcastEpisodeEntity episode = PodcastEpisodeEntity.builder().id(mediaId).build();
        WatchStatusEntity created = WatchStatusEntity.builder().podcastEpisodeEntity(episode).watched(false).build();
        when(podcastEpisodeRepository.findById(mediaId)).thenReturn(Optional.of(episode));
        when(watchStatusService.getOrCreateForPodcastEpisode(eq(authentication), any(UUID.class), eq(episode)))
                .thenReturn(created);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.PODCAST_EPISODE, mediaId);

        assertTrue(result.isWatched());
        // Only a book has reading progress to finish.
        assertNull(result.getReadingProgress());
        verify(watchStatusRepository).save(created);
        verify(continueWatchingService).onWatchStatusChanged(created);
    }

    @Test
    void markPlayedComicMarksTheSingleRowFinished() {
        BookEntity comic = BookEntity.builder().id(mediaId).build();
        WatchStatusEntity row = WatchStatusEntity.builder().bookEntity(comic).watched(false).build();
        when(bookRepository.findById(mediaId)).thenReturn(Optional.of(comic));
        when(watchStatusService.getOrCreateForBook(authentication, comic)).thenReturn(row);

        WatchStatusEntity result = subject.markPlayed(authentication, MediaType.COMIC, mediaId);

        assertTrue(result.isWatched());
        assertEquals(1.0, result.getReadingProgress());
    }

    @Test
    void aGameCannotBeMarkedPlayed() {
        assertThrows(IllegalArgumentException.class,
                () -> subject.markPlayed(authentication, MediaType.GAME, mediaId));

        verifyNoInteractions(watchStatusService, watchStatusRepository, continueWatchingService, gameRepository);
    }

    @Test
    void markPlayedOfAnUnknownItemWritesNothing() {
        when(trackRepository.findById(mediaId)).thenReturn(Optional.empty());

        assertThrows(NoSuchElementException.class,
                () -> subject.markPlayed(authentication, MediaType.TRACK, mediaId));

        verifyNoInteractions(watchStatusService, watchStatusRepository, continueWatchingService);
    }

    // --- libraryOf / libraryOfAlbum ---

    private static LibraryEntity library() {
        return LibraryEntity.builder().id(UUID.randomUUID()).build();
    }

    @Test
    void libraryOfAMovieIsItsOwnLibrary() {
        LibraryEntity library = library();
        when(movieRepository.findById(mediaId))
                .thenReturn(Optional.of(MovieEntity.builder().id(mediaId).libraryEntity(library).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.MOVIE, mediaId));
    }

    @Test
    void libraryOfAnEpisodeIsItsShowsLibrary() {
        LibraryEntity library = library();
        when(episodeRepository.findById(mediaId)).thenReturn(Optional.of(EpisodeEntity.builder().id(mediaId)
                .showEntity(ShowEntity.builder().libraryEntity(library).build()).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.EPISODE, mediaId));
    }

    @Test
    void libraryOfATrackIsItsAlbumsLibrary() {
        LibraryEntity library = library();
        when(trackRepository.findById(mediaId)).thenReturn(Optional.of(TrackEntity.builder().id(mediaId)
                .albumEntity(AlbumEntity.builder().libraryEntity(library).build()).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.TRACK, mediaId));
    }

    @Test
    void libraryOfAChapterIsItsBooksLibrary() {
        LibraryEntity library = library();
        when(chapterRepository.findById(mediaId)).thenReturn(Optional.of(ChapterEntity.builder().id(mediaId)
                .bookEntity(BookEntity.builder().libraryEntity(library).build()).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.CHAPTER, mediaId));
    }

    @Test
    void libraryOfABookOrComicIsItsOwnLibrary() {
        LibraryEntity library = library();
        when(bookRepository.findById(mediaId))
                .thenReturn(Optional.of(BookEntity.builder().id(mediaId).libraryEntity(library).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.BOOK, mediaId));
        assertEquals(Optional.of(library), subject.libraryOf(MediaType.COMIC, mediaId));
    }

    @Test
    void libraryOfAGameIsItsOwnLibrary() {
        LibraryEntity library = library();
        when(gameRepository.findById(mediaId))
                .thenReturn(Optional.of(GameEntity.builder().id(mediaId).libraryEntity(library).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.GAME, mediaId));
    }

    @Test
    void libraryOfAPodcastEpisodeIsItsPodcastsLibrary() {
        LibraryEntity library = library();
        when(podcastEpisodeRepository.findById(mediaId)).thenReturn(Optional.of(PodcastEpisodeEntity.builder()
                .id(mediaId).podcastEntity(PodcastEntity.builder().libraryEntity(library).build()).build()));

        assertEquals(Optional.of(library), subject.libraryOf(MediaType.PODCAST_EPISODE, mediaId));
    }

    @Test
    void libraryOfAnUnknownItemIsEmptyInsteadOfThrowing() {
        when(movieRepository.findById(mediaId)).thenReturn(Optional.empty());
        when(episodeRepository.findById(mediaId)).thenReturn(Optional.empty());

        assertTrue(subject.libraryOf(MediaType.MOVIE, mediaId).isEmpty());
        assertTrue(subject.libraryOf(MediaType.EPISODE, mediaId).isEmpty());
    }

    @Test
    void libraryOfAlbumIsTheAlbumsLibraryOrEmptyWhenItDoesNotExist() {
        LibraryEntity library = library();
        UUID unknown = UUID.randomUUID();
        when(albumRepository.findById(mediaId))
                .thenReturn(Optional.of(AlbumEntity.builder().id(mediaId).libraryEntity(library).build()));
        when(albumRepository.findById(unknown)).thenReturn(Optional.empty());

        assertEquals(Optional.of(library), subject.libraryOfAlbum(mediaId));
        assertTrue(subject.libraryOfAlbum(unknown).isEmpty());
    }
}
