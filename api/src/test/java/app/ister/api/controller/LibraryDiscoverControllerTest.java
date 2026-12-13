package app.ister.api.controller;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.PodcastEntity;
import app.ister.core.entity.SeriesEntity;
import app.ister.core.entity.ShowEntity;
import app.ister.core.enums.RankKind;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.BookRepository;
import app.ister.core.repository.LibraryRepository;
import app.ister.core.repository.MovieRepository;
import app.ister.core.repository.PodcastRepository;
import app.ister.core.repository.SeriesRepository;
import app.ister.core.repository.ShowRepository;
import app.ister.core.service.LibraryAccessService;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.EnumSource;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.data.domain.Page;
import org.springframework.security.core.Authentication;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

/**
 * Direct tests of the Discover lists; {@link LibraryDiscoverControllerGraphQlTest} covers the
 * schema binding. Every stub names the exact ranked query, so a list wired to the wrong query
 * (most-played instead of recently-played, say) fails here.
 */
@ExtendWith(MockitoExtension.class)
class LibraryDiscoverControllerTest {

    private static final String USER = "user-1";

    @InjectMocks
    private LibraryDiscoverController subject;

    @Mock
    private LibraryRepository libraryRepository;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private MovieRepository movieRepository;
    @Mock
    private ShowRepository showRepository;
    @Mock
    private AlbumRepository albumRepository;
    @Mock
    private BookRepository bookRepository;
    @Mock
    private SeriesRepository seriesRepository;
    @Mock
    private PodcastRepository podcastRepository;
    @Mock
    private Authentication authentication;

    private final LibraryEntity library = LibraryEntity.builder().name("Library").build();
    private UUID libraryId;

    @BeforeEach
    void setUp() {
        libraryId = UUID.randomUUID();
        library.setId(libraryId);
        lenient().when(authentication.getName()).thenReturn(USER);
    }

    private static MovieEntity movie() {
        MovieEntity entity = MovieEntity.builder().name("Movie").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static ShowEntity show() {
        ShowEntity entity = ShowEntity.builder().name("Show").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static AlbumEntity album() {
        AlbumEntity entity = AlbumEntity.builder().name("Album").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static BookEntity book() {
        BookEntity entity = BookEntity.builder().name("Book").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static SeriesEntity series() {
        SeriesEntity entity = SeriesEntity.builder().name("Series").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static PodcastEntity podcast() {
        PodcastEntity entity = PodcastEntity.builder().title("Podcast").build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    // ---- libraryById -----------------------------------------------------------------------------

    @Test
    void libraryByIdReturnsAnAccessibleLibraryOnly() {
        LibraryEntity denied = LibraryEntity.builder().name("Denied").build();
        denied.setId(UUID.randomUUID());
        UUID unknown = UUID.randomUUID();
        when(libraryRepository.findById(libraryId)).thenReturn(Optional.of(library));
        when(libraryRepository.findById(denied.getId())).thenReturn(Optional.of(denied));
        when(libraryRepository.findById(unknown)).thenReturn(Optional.empty());
        when(libraryAccessService.canAccess(library, authentication)).thenReturn(true);
        when(libraryAccessService.canAccess(denied, authentication)).thenReturn(false);

        assertEquals(Optional.of(library), subject.libraryById(libraryId, authentication));
        assertEquals(Optional.empty(), subject.libraryById(denied.getId(), authentication));
        assertEquals(Optional.empty(), subject.libraryById(unknown, authentication));
    }

    // ---- top lists -------------------------------------------------------------------------------

    @Test
    void aTopListKeepsTheRankedOrderAndDropsIdsWithoutARow() {
        MovieEntity first = movie();
        MovieEntity second = movie();
        UUID gone = UUID.randomUUID();
        List<UUID> ranked = List.of(first.getId(), gone, second.getId());
        when(movieRepository.findRecentlyPlayedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(ranked);
        // The database answers in its own order.
        when(movieRepository.findAllById(ranked)).thenReturn(List.of(second, first));

        assertEquals(List.of(first, second),
                subject.recentlyPlayedMovies(library, Optional.empty(), authentication));
    }

    @Test
    void theTopListLimitIsClampedBetweenOneAndFifty() {
        when(movieRepository.findMostPlayedMovieIdsForLibrary(libraryId, USER, 1, 0)).thenReturn(List.of());
        when(movieRepository.findMostPlayedMovieIdsForLibrary(libraryId, USER, 50, 0)).thenReturn(List.of());
        when(movieRepository.findMostPlayedMovieIdsForLibrary(libraryId, USER, 7, 0)).thenReturn(List.of());
        when(movieRepository.findAllById(List.of())).thenReturn(List.of());

        assertTrue(subject.mostPlayedMovies(library, Optional.of(-3), authentication).isEmpty());
        assertTrue(subject.mostPlayedMovies(library, Optional.of(500), authentication).isEmpty());
        assertTrue(subject.mostPlayedMovies(library, Optional.of(7), authentication).isEmpty());
    }

    @Test
    void theMovieTopListsEachUseTheirOwnRanking() {
        MovieEntity recent = movie();
        MovieEntity most = movie();
        MovieEntity rated = movie();
        when(movieRepository.findRecentlyPlayedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(movieRepository.findMostPlayedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(movieRepository.findHighestRatedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(movieRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(movieRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(movieRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));

        assertEquals(List.of(recent), subject.recentlyPlayedMovies(library, Optional.empty(), authentication));
        assertEquals(List.of(most), subject.mostPlayedMovies(library, Optional.empty(), authentication));
        assertEquals(List.of(rated), subject.highestRatedMovies(library, Optional.empty(), authentication));
    }

    @Test
    void theShowTopListsEachUseTheirOwnRanking() {
        ShowEntity recent = show();
        ShowEntity most = show();
        ShowEntity rated = show();
        when(showRepository.findRecentlyPlayedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(showRepository.findMostPlayedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(showRepository.findHighestRatedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(showRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(showRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(showRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));

        assertEquals(List.of(recent), subject.recentlyPlayedShows(library, Optional.empty(), authentication));
        assertEquals(List.of(most), subject.mostPlayedShows(library, Optional.empty(), authentication));
        assertEquals(List.of(rated), subject.highestRatedShows(library, Optional.empty(), authentication));
    }

    @Test
    void theAlbumTopListsEachUseTheirOwnRanking() {
        AlbumEntity recent = album();
        AlbumEntity most = album();
        AlbumEntity rated = album();
        when(albumRepository.findRecentlyPlayedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(albumRepository.findMostPlayedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(albumRepository.findHighestRatedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(albumRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(albumRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(albumRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));

        assertEquals(List.of(recent), subject.recentlyPlayedAlbums(library, Optional.empty(), authentication));
        assertEquals(List.of(most), subject.mostPlayedAlbums(library, Optional.empty(), authentication));
        assertEquals(List.of(rated), subject.highestRatedAlbums(library, Optional.empty(), authentication));
    }

    @Test
    void theBookAndSeriesTopListsEachUseTheirOwnRanking() {
        BookEntity recent = book();
        BookEntity rated = book();
        SeriesEntity recentSeries = series();
        when(bookRepository.findRecentlyReadBookIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(bookRepository.findHighestRatedBookIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(seriesRepository.findRecentlyReadSeriesIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recentSeries.getId()));
        when(bookRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(bookRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(seriesRepository.findAllById(List.of(recentSeries.getId()))).thenReturn(List.of(recentSeries));

        assertEquals(List.of(recent), subject.recentlyReadBooks(library, Optional.empty(), authentication));
        assertEquals(List.of(rated), subject.highestRatedBooks(library, Optional.empty(), authentication));
        assertEquals(List.of(recentSeries), subject.recentlyReadSeries(library, Optional.empty(), authentication));
    }

    @Test
    void thePodcastTopListsEachUseTheirOwnRanking() {
        PodcastEntity recent = podcast();
        PodcastEntity most = podcast();
        PodcastEntity rated = podcast();
        when(podcastRepository.findRecentlyPlayedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(podcastRepository.findMostPlayedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(podcastRepository.findHighestRatedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(podcastRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(podcastRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(podcastRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));

        assertEquals(List.of(recent), subject.recentlyPlayedPodcasts(library, Optional.empty(), authentication));
        assertEquals(List.of(most), subject.mostPlayedPodcasts(library, Optional.empty(), authentication));
        assertEquals(List.of(rated), subject.highestRatedPodcasts(library, Optional.empty(), authentication));
    }

    // ---- ranked pages ----------------------------------------------------------------------------
    // The totals in these tests exceed the page size on purpose: PageImpl corrects the total of a
    // page that is not full to offset + content size.

    @Test
    void aRankedPageTranslatesPageAndSizeToLimitAndOffsetAndCarriesTheTotal() {
        MovieEntity movie = movie();
        when(movieRepository.findMostPlayedMovieIdsForLibrary(libraryId, USER, 10, 20)).thenReturn(List.of(movie.getId()));
        when(movieRepository.findAllById(List.of(movie.getId()))).thenReturn(List.of(movie));
        when(movieRepository.countPlayedMoviesForLibrary(libraryId, USER)).thenReturn(21L);

        Page<MovieEntity> page = subject.rankedMovies(library, RankKind.MOST_PLAYED,
                Optional.of(2), Optional.of(10), authentication);

        assertEquals(List.of(movie), page.getContent());
        assertEquals(21, page.getTotalElements());
        assertEquals(2, page.getNumber());
        assertEquals(10, page.getSize());
        assertEquals(3, page.getTotalPages());
    }

    @Test
    void aRankedPageDefaultsToTheFirstFifteenAndClampsWildValues() {
        when(showRepository.findRecentlyPlayedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of());
        when(showRepository.findRecentlyPlayedShowIdsForLibrary(libraryId, USER, 50, 0)).thenReturn(List.of());
        when(showRepository.findAllById(List.of())).thenReturn(List.of());
        when(showRepository.countPlayedShowsForLibrary(libraryId, USER)).thenReturn(0L);

        Page<ShowEntity> defaults = subject.rankedShows(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<ShowEntity> clamped = subject.rankedShows(library, RankKind.RECENTLY_PLAYED,
                Optional.of(-4), Optional.of(9999), authentication);

        assertEquals(15, defaults.getSize());
        assertEquals(0, defaults.getNumber());
        assertEquals(50, clamped.getSize());
        assertEquals(0, clamped.getNumber());
    }

    @Test
    void rankedMoviesPairsEachRankingWithItsOwnTotal() {
        MovieEntity recent = movie();
        MovieEntity rated = movie();
        when(movieRepository.findRecentlyPlayedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(movieRepository.findHighestRatedMovieIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(movieRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(movieRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(movieRepository.countPlayedMoviesForLibrary(libraryId, USER)).thenReturn(40L);
        when(movieRepository.countRatedMoviesForLibrary(libraryId, USER)).thenReturn(34L);

        Page<MovieEntity> played = subject.rankedMovies(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<MovieEntity> highest = subject.rankedMovies(library, RankKind.HIGHEST_RATED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(recent), played.getContent());
        assertEquals(40, played.getTotalElements());
        assertEquals(List.of(rated), highest.getContent());
        assertEquals(34, highest.getTotalElements());
    }

    @Test
    void rankedShowsPairsEachRankingWithItsOwnTotal() {
        ShowEntity most = show();
        ShowEntity rated = show();
        when(showRepository.findMostPlayedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(showRepository.findHighestRatedShowIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(showRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(showRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(showRepository.countPlayedShowsForLibrary(libraryId, USER)).thenReturn(40L);
        when(showRepository.countRatedShowsForLibrary(libraryId, USER)).thenReturn(34L);

        Page<ShowEntity> played = subject.rankedShows(library, RankKind.MOST_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<ShowEntity> highest = subject.rankedShows(library, RankKind.HIGHEST_RATED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(most), played.getContent());
        assertEquals(40, played.getTotalElements());
        assertEquals(List.of(rated), highest.getContent());
        assertEquals(34, highest.getTotalElements());
    }

    @Test
    void rankedAlbumsPairsEachRankingWithItsOwnTotal() {
        AlbumEntity recent = album();
        AlbumEntity most = album();
        AlbumEntity rated = album();
        when(albumRepository.findRecentlyPlayedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(albumRepository.findMostPlayedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(albumRepository.findHighestRatedAlbumIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(albumRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(albumRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(albumRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(albumRepository.countPlayedAlbumsForLibrary(libraryId, USER)).thenReturn(40L);
        when(albumRepository.countRatedAlbumsForLibrary(libraryId, USER)).thenReturn(34L);

        Page<AlbumEntity> recentPage = subject.rankedAlbums(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<AlbumEntity> mostPage = subject.rankedAlbums(library, RankKind.MOST_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<AlbumEntity> ratedPage = subject.rankedAlbums(library, RankKind.HIGHEST_RATED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(recent), recentPage.getContent());
        assertEquals(40, recentPage.getTotalElements());
        assertEquals(List.of(most), mostPage.getContent());
        assertEquals(40, mostPage.getTotalElements());
        assertEquals(List.of(rated), ratedPage.getContent());
        assertEquals(34, ratedPage.getTotalElements());
    }

    @Test
    void rankedBooksKnowsRecentlyReadAndHighestRated() {
        BookEntity recent = book();
        BookEntity rated = book();
        when(bookRepository.findRecentlyReadBookIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(bookRepository.findHighestRatedBookIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(bookRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(bookRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(bookRepository.countReadBooksForLibrary(libraryId, USER)).thenReturn(112L);
        when(bookRepository.countRatedBooksForLibrary(libraryId, USER)).thenReturn(22L);

        Page<BookEntity> read = subject.rankedBooks(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<BookEntity> highest = subject.rankedBooks(library, RankKind.HIGHEST_RATED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(recent), read.getContent());
        assertEquals(112, read.getTotalElements());
        assertEquals(List.of(rated), highest.getContent());
        assertEquals(22, highest.getTotalElements());
    }

    @Test
    void rankedSeriesKnowsRecentlyReadOnly() {
        SeriesEntity recent = series();
        when(seriesRepository.findRecentlyReadSeriesIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(seriesRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(seriesRepository.countReadSeriesForLibrary(libraryId, USER)).thenReturn(66L);

        Page<SeriesEntity> read = subject.rankedSeries(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(recent), read.getContent());
        assertEquals(66, read.getTotalElements());
    }

    @Test
    void rankedPodcastsPairsEachRankingWithItsOwnTotal() {
        PodcastEntity recent = podcast();
        PodcastEntity most = podcast();
        PodcastEntity rated = podcast();
        when(podcastRepository.findRecentlyPlayedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(recent.getId()));
        when(podcastRepository.findMostPlayedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(most.getId()));
        when(podcastRepository.findHighestRatedPodcastIdsForLibrary(libraryId, USER, 15, 0)).thenReturn(List.of(rated.getId()));
        when(podcastRepository.findAllById(List.of(recent.getId()))).thenReturn(List.of(recent));
        when(podcastRepository.findAllById(List.of(most.getId()))).thenReturn(List.of(most));
        when(podcastRepository.findAllById(List.of(rated.getId()))).thenReturn(List.of(rated));
        when(podcastRepository.countPlayedPodcastsForLibrary(libraryId, USER)).thenReturn(40L);
        when(podcastRepository.countRatedPodcastsForLibrary(libraryId, USER)).thenReturn(34L);

        Page<PodcastEntity> recentPage = subject.rankedPodcasts(library, RankKind.RECENTLY_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<PodcastEntity> mostPage = subject.rankedPodcasts(library, RankKind.MOST_PLAYED,
                Optional.empty(), Optional.empty(), authentication);
        Page<PodcastEntity> ratedPage = subject.rankedPodcasts(library, RankKind.HIGHEST_RATED,
                Optional.empty(), Optional.empty(), authentication);

        assertEquals(List.of(recent), recentPage.getContent());
        assertEquals(40, recentPage.getTotalElements());
        assertEquals(List.of(most), mostPage.getContent());
        assertEquals(40, mostPage.getTotalElements());
        assertEquals(List.of(rated), ratedPage.getContent());
        assertEquals(34, ratedPage.getTotalElements());
    }

    @Test
    void recentlyAddedIsAnArtistOnlyRankingAndAnEmptyPageEverywhereHere() {
        Optional<Integer> page = Optional.of(1);
        Optional<Integer> size = Optional.of(5);

        List<Page<?>> pages = List.of(
                subject.rankedMovies(library, RankKind.RECENTLY_ADDED, page, size, authentication),
                subject.rankedShows(library, RankKind.RECENTLY_ADDED, page, size, authentication),
                subject.rankedAlbums(library, RankKind.RECENTLY_ADDED, page, size, authentication),
                subject.rankedBooks(library, RankKind.RECENTLY_ADDED, page, size, authentication),
                subject.rankedSeries(library, RankKind.RECENTLY_ADDED, page, size, authentication),
                subject.rankedPodcasts(library, RankKind.RECENTLY_ADDED, page, size, authentication));

        for (Page<?> result : pages) {
            assertTrue(result.isEmpty());
            assertEquals(0, result.getTotalElements());
            assertEquals(1, result.getNumber());
            assertEquals(5, result.getSize());
        }
        verifyNoInteractions(movieRepository, showRepository, albumRepository, bookRepository,
                seriesRepository, podcastRepository);
    }

    @ParameterizedTest
    @EnumSource(value = RankKind.class, names = {"MOST_PLAYED", "HIGHEST_RATED"})
    void seriesHaveNoPlayCountOrRatingRanking(RankKind kind) {
        Page<SeriesEntity> result = subject.rankedSeries(library, kind, Optional.empty(), Optional.empty(), authentication);

        assertTrue(result.isEmpty());
        verifyNoInteractions(seriesRepository);
    }

    @Test
    void booksHaveNoMostPlayedRanking() {
        Page<BookEntity> result = subject.rankedBooks(library, RankKind.MOST_PLAYED,
                Optional.empty(), Optional.empty(), authentication);

        assertTrue(result.isEmpty());
        verifyNoInteractions(bookRepository);
    }
}
