package app.ister.core.service;

import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.BookEntity;
import app.ister.core.entity.EpisodeEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.entity.PlaylistEntity;
import app.ister.core.entity.PlaylistItemEntity;
import app.ister.core.entity.PodcastEntity;
import app.ister.core.entity.PodcastEpisodeEntity;
import app.ister.core.entity.ShowEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.MediaType;
import app.ister.core.enums.PlaylistType;
import app.ister.core.enums.SortingEnum;
import app.ister.core.enums.SortingOrder;
import app.ister.core.filter.FilterJson;
import app.ister.core.filter.FilterKind;
import app.ister.core.filter.FilterMatch;
import app.ister.core.filter.MediaFilter;
import app.ister.core.repository.BookRepository;
import app.ister.core.repository.EpisodeRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.LibraryRepository;
import app.ister.core.repository.MovieRepository;
import app.ister.core.repository.PlaylistItemRepository;
import app.ister.core.repository.PlaylistRepository;
import app.ister.core.repository.PodcastEpisodeRepository;
import app.ister.core.repository.TrackRepository;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.stream.IntStream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PlaylistServiceTest {

    @InjectMocks
    private PlaylistService subject;

    @Mock
    private PlaylistRepository playlistRepository;

    @Mock
    private PlaylistItemRepository playlistItemRepository;

    @Mock
    private ImageRepository imageRepository;

    @Mock
    private LibraryRepository libraryRepository;

    @Mock
    private LibraryAccessService libraryAccessService;

    @Mock
    private FilterQueryService filterQueryService;

    @Mock
    private UserService userService;

    @Mock
    private MovieRepository movieRepository;

    @Mock
    private EpisodeRepository episodeRepository;

    @Mock
    private TrackRepository trackRepository;

    @Mock
    private BookRepository bookRepository;

    @Mock
    private PodcastEpisodeRepository podcastEpisodeRepository;

    @Mock
    private Authentication authentication;

    private UserEntity user;
    private LibraryEntity musicLibrary;

    @BeforeEach
    void setUp() {
        user = UserEntity.builder().id(UUID.randomUUID()).build();
        musicLibrary = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.MUSIC).build();
        lenient().when(userService.getOrCreateUser(authentication)).thenReturn(user);
        lenient().when(playlistRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));
    }

    private void mockAccessibleLibrary(LibraryEntity library) {
        when(libraryRepository.findById(library.getId())).thenReturn(Optional.of(library));
        when(libraryAccessService.canAccess(library, authentication)).thenReturn(true);
    }

    private PlaylistEntity ownedManualPlaylist(LibraryEntity library) {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user)
                .libraryEntity(library)
                .name("Mine")
                .type(PlaylistType.MANUAL)
                .build();
        playlist.setId(UUID.randomUUID());
        when(playlistRepository.findById(playlist.getId())).thenReturn(Optional.of(playlist));
        return playlist;
    }

    private static MediaFilter emptyFilter() {
        return new MediaFilter(FilterMatch.ALL, List.of(), List.of(), null);
    }

    private static PlaylistService.PlaylistSpec manualSpec(String name, UUID libraryId) {
        return new PlaylistService.PlaylistSpec(name, libraryId, PlaylistType.MANUAL, null, null, null, null);
    }

    @Test
    void createManualPlaylist() {
        mockAccessibleLibrary(musicLibrary);

        PlaylistEntity result = subject.create(authentication, manualSpec("Roadtrip", musicLibrary.getId()));

        assertEquals("Roadtrip", result.getName());
        assertEquals(PlaylistType.MANUAL, result.getType());
        assertEquals(musicLibrary, result.getLibraryEntity());
        assertEquals(user, result.getUserEntity());
    }

    @Test
    void createRejectsABlankName() {
        mockAccessibleLibrary(musicLibrary);
        PlaylistService.PlaylistSpec spec = manualSpec("  ", musicLibrary.getId());
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createRejectsAMissingLibrary() {
        PlaylistService.PlaylistSpec spec = manualSpec("Roadtrip", null);
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createRejectsAnInaccessibleLibraryAsNotFound() {
        when(libraryRepository.findById(musicLibrary.getId())).thenReturn(Optional.of(musicLibrary));
        when(libraryAccessService.canAccess(musicLibrary, authentication)).thenReturn(false);
        PlaylistService.PlaylistSpec spec = manualSpec("Roadtrip", musicLibrary.getId());
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createRejectsAComicLibrary() {
        LibraryEntity comics = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.COMIC).build();
        mockAccessibleLibrary(comics);
        PlaylistService.PlaylistSpec spec = manualSpec("Comics", comics.getId());
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createRejectsFilterFieldsOnAManualPlaylist() {
        mockAccessibleLibrary(musicLibrary);
        PlaylistService.PlaylistSpec spec = new PlaylistService.PlaylistSpec("Roadtrip", musicLibrary.getId(),
                PlaylistType.MANUAL, FilterKind.TRACK, emptyFilter(), null, null);
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createSmartPlaylistValidatesItsFilter() {
        mockAccessibleLibrary(musicLibrary);

        PlaylistEntity result = subject.create(authentication, new PlaylistService.PlaylistSpec(
                "Never played", musicLibrary.getId(), PlaylistType.SMART, FilterKind.TRACK, emptyFilter(), null, null));

        assertEquals(PlaylistType.SMART, result.getType());
        assertEquals(FilterKind.TRACK, result.getFilterKind());
        verify(filterQueryService).validate(eq(FilterKind.TRACK), any());
    }

    @Test
    void createSmartPlaylistRejectsAKindNotMatchingTheLibraryType() {
        mockAccessibleLibrary(musicLibrary);
        PlaylistService.PlaylistSpec spec = new PlaylistService.PlaylistSpec("Movies in music", musicLibrary.getId(),
                PlaylistType.SMART, FilterKind.MOVIE, emptyFilter(), null, null);
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void createSmartPlaylistRejectsABookLibrary() {
        LibraryEntity books = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.BOOK).build();
        mockAccessibleLibrary(books);
        PlaylistService.PlaylistSpec spec = new PlaylistService.PlaylistSpec("Smart books", books.getId(),
                PlaylistType.SMART, FilterKind.TRACK, emptyFilter(), null, null);
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
    }

    @Test
    void ownedPlaylistDeniesSomeoneElsesAsNotFound() {
        PlaylistEntity other = PlaylistEntity.builder()
                .userEntity(UserEntity.builder().id(UUID.randomUUID()).build())
                .libraryEntity(musicLibrary)
                .name("Not mine")
                .type(PlaylistType.MANUAL)
                .build();
        other.setId(UUID.randomUUID());
        when(playlistRepository.findById(other.getId())).thenReturn(Optional.of(other));

        UUID otherId = other.getId();
        UUID mediaId = UUID.randomUUID();

        assertTrue(subject.ownedPlaylist(authentication, otherId).isEmpty());
        assertThrows(IllegalArgumentException.class, () -> subject.delete(authentication, otherId));
        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, otherId, mediaId, null));
    }

    @Test
    void updateRejectsChangingTheLibraryOrType() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        UUID playlistId = playlist.getId();
        PlaylistService.PlaylistSpec otherLibrary = manualSpec("Mine", UUID.randomUUID());
        assertThrows(IllegalArgumentException.class, () -> subject.update(authentication, playlistId, otherLibrary));

        PlaylistService.PlaylistSpec otherType = new PlaylistService.PlaylistSpec("Mine", musicLibrary.getId(),
                PlaylistType.SMART, FilterKind.TRACK, emptyFilter(), null, null);
        assertThrows(IllegalArgumentException.class, () -> subject.update(authentication, playlistId, otherType));
    }

    @Test
    void updateRenamesAManualPlaylist() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);

        PlaylistEntity result = subject.update(authentication, playlist.getId(), manualSpec("Renamed", null));

        assertEquals("Renamed", result.getName());
    }

    private TrackEntity trackIn(LibraryEntity library, UUID trackId) {
        TrackEntity track = TrackEntity.builder()
                .albumEntity(AlbumEntity.builder().libraryEntity(library).build())
                .build();
        track.setId(trackId);
        when(trackRepository.findById(trackId)).thenReturn(Optional.of(track));
        return track;
    }

    @Test
    void addItemAppendsATrackOfTheSameLibrary() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        UUID trackId = UUID.randomUUID();
        trackIn(musicLibrary, trackId);

        PlaylistEntity result = subject.addItem(authentication, playlist.getId(), trackId, null);

        assertEquals(1, result.getItems().size());
        PlaylistItemEntity item = result.getItems().getFirst();
        assertEquals(MediaType.TRACK, item.getType());
        assertEquals(trackId, item.getTrackEntityId());
        assertEquals(new BigDecimal("1000"), item.getPosition());
    }

    @Test
    void addItemRejectsAnItemFromAnotherLibrary() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        LibraryEntity otherLibrary = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.MUSIC).build();
        UUID trackId = UUID.randomUUID();
        trackIn(otherLibrary, trackId);
        UUID playlistId = playlist.getId();

        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, playlistId, trackId, null));
    }

    @Test
    void addItemRejectsAMissingMediaItem() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        UUID unknown = UUID.randomUUID();
        when(trackRepository.findById(unknown)).thenReturn(Optional.empty());
        UUID playlistId = playlist.getId();

        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, playlistId, unknown, null));
    }

    @Test
    void addItemRejectsASmartPlaylist() {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user)
                .libraryEntity(musicLibrary)
                .name("Smart")
                .type(PlaylistType.SMART)
                .build();
        playlist.setId(UUID.randomUUID());
        when(playlistRepository.findById(playlist.getId())).thenReturn(Optional.of(playlist));
        UUID playlistId = playlist.getId();
        UUID mediaId = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, playlistId, mediaId, null));
    }

    @Test
    void addItemUsesTheLibraryTypesItemKind() {
        LibraryEntity movieLibrary = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.MOVIE).build();
        PlaylistEntity playlist = ownedManualPlaylist(movieLibrary);
        UUID movieId = UUID.randomUUID();
        MovieEntity movie = MovieEntity.builder().libraryEntity(movieLibrary).build();
        movie.setId(movieId);
        when(movieRepository.findById(movieId)).thenReturn(Optional.of(movie));

        PlaylistEntity result = subject.addItem(authentication, playlist.getId(), movieId, null);

        assertEquals(MediaType.MOVIE, result.getItems().getFirst().getType());
        assertEquals(movieId, result.getItems().getFirst().getMovieEntityId());
    }

    @Test
    void addItemInsertsAfterAnExistingEntry() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        PlaylistItemEntity second = playlistItem(playlist, "2000");
        playlist.getItems().add(first);
        playlist.getItems().add(second);
        UUID trackId = UUID.randomUUID();
        trackIn(musicLibrary, trackId);

        PlaylistEntity result = subject.addItem(authentication, playlist.getId(), trackId, first.getId());

        assertEquals(3, result.getItems().size());
        assertEquals(trackId, result.getItems().get(1).getTrackEntityId());
        assertEquals(new BigDecimal("1500.0000000000"), result.getItems().get(1).getPosition());
    }

    @Test
    void moveItemReordersEntries() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        PlaylistItemEntity second = playlistItem(playlist, "2000");
        playlist.getItems().add(first);
        playlist.getItems().add(second);

        PlaylistEntity result = subject.moveItem(authentication, playlist.getId(), second.getId(), null);

        assertEquals(second.getId(), result.getItems().getFirst().getId());
    }

    @Test
    void moveItemRejectsMovingAfterItself() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        playlist.getItems().add(first);
        UUID itemId = first.getId();
        UUID playlistId = playlist.getId();

        assertThrows(IllegalArgumentException.class,
                () -> subject.moveItem(authentication, playlistId, itemId, itemId));
    }

    @Test
    void removeItemDeletesTheEntry() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        playlist.getItems().add(first);

        PlaylistEntity result = subject.removeItem(authentication, playlist.getId(), first.getId());

        assertTrue(result.getItems().isEmpty());
    }

    @Test
    void removeItemRejectsAnUnknownEntry() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        UUID unknown = UUID.randomUUID();
        UUID playlistId = playlist.getId();
        assertThrows(IllegalArgumentException.class,
                () -> subject.removeItem(authentication, playlistId, unknown));
    }

    private PlaylistItemEntity playlistItem(PlaylistEntity playlist, String position) {
        PlaylistItemEntity item = PlaylistItemEntity.builder()
                .playlistEntity(playlist)
                .type(MediaType.TRACK)
                .position(new BigDecimal(position))
                .build();
        item.setId(UUID.randomUUID());
        item.setTrackEntityId(UUID.randomUUID());
        return item;
    }

    // --- cover mosaic ---

    private static ImageEntity albumImage(ImageType type, UUID albumId) {
        ImageEntity image = ImageEntity.builder().type(type).build();
        image.setId(UUID.randomUUID());
        image.setAlbumEntityId(albumId);
        return image;
    }

    /** A manual music playlist whose entries are tracks off the given albums, in that order. */
    private PlaylistEntity musicPlaylistWithTracks(List<UUID> trackIds, List<UUID> albumIds) {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user).libraryEntity(musicLibrary).name("Mine").type(PlaylistType.MANUAL).build();
        playlist.setId(UUID.randomUUID());
        when(playlistItemRepository.findMediaIdsForPlaylistOrdered(eq(playlist.getId()), anyInt(), eq(0)))
                .thenReturn(trackIds);
        List<TrackEntity> tracks = new ArrayList<>();
        for (int i = 0; i < trackIds.size(); i++) {
            AlbumEntity album = AlbumEntity.builder().build();
            album.setId(albumIds.get(i));
            TrackEntity track = TrackEntity.builder().albumEntity(album).number(i + 1).discNumber(1).build();
            track.setId(trackIds.get(i));
            tracks.add(track);
        }
        when(trackRepository.findAllById(trackIds)).thenReturn(tracks);
        return playlist;
    }

    @Test
    void coverImagesTakeTheFirstFourDistinctCovers() {
        List<UUID> trackIds = IntStream.range(0, 6).mapToObj(i -> UUID.randomUUID()).toList();
        List<UUID> albumIds = IntStream.range(0, 6).mapToObj(i -> UUID.randomUUID()).toList();
        PlaylistEntity playlist = musicPlaylistWithTracks(trackIds, albumIds);
        List<ImageEntity> covers = albumIds.stream()
                .map(albumId -> albumImage(ImageType.COVER, albumId))
                .toList();
        when(imageRepository.findByAlbumEntityIdIn(albumIds)).thenReturn(covers);

        assertEquals(covers.subList(0, 4), subject.coverImages(authentication, playlist),
                "four covers, in playlist order");
    }

    @Test
    void coverImagesReturnOnlyWhatIsDistinctWhenAlbumsRepeat() {
        // Six tracks off two albums: the client repeats the two covers over the mosaic.
        UUID albumA = UUID.randomUUID();
        UUID albumB = UUID.randomUUID();
        List<UUID> trackIds = IntStream.range(0, 6).mapToObj(i -> UUID.randomUUID()).toList();
        PlaylistEntity playlist = musicPlaylistWithTracks(trackIds,
                List.of(albumA, albumA, albumB, albumA, albumB, albumB));
        ImageEntity coverA = albumImage(ImageType.COVER, albumA);
        ImageEntity coverB = albumImage(ImageType.COVER, albumB);
        when(imageRepository.findByAlbumEntityIdIn(List.of(albumA, albumB)))
                .thenReturn(List.of(coverA, coverB));

        assertEquals(List.of(coverA, coverB), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesPreferACoverAndSkipItemsWithoutArtwork() {
        UUID albumA = UUID.randomUUID();
        UUID albumB = UUID.randomUUID();
        List<UUID> trackIds = List.of(UUID.randomUUID(), UUID.randomUUID());
        PlaylistEntity playlist = musicPlaylistWithTracks(trackIds, List.of(albumA, albumB));
        ImageEntity background = albumImage(ImageType.BACKGROUND, albumA);
        ImageEntity cover = albumImage(ImageType.COVER, albumA);
        // Album B has no artwork at all, so it contributes nothing.
        when(imageRepository.findByAlbumEntityIdIn(List.of(albumA, albumB)))
                .thenReturn(List.of(background, cover));

        assertEquals(List.of(cover), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfASmartPlaylistResolveThroughItsFilter() {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user).libraryEntity(musicLibrary).name("Smart").type(PlaylistType.SMART)
                .filterKind(FilterKind.TRACK).filter(FilterJson.writeFilter(emptyFilter())).build();
        playlist.setId(UUID.randomUUID());
        UUID trackId = UUID.randomUUID();
        UUID albumId = UUID.randomUUID();
        AlbumEntity album = AlbumEntity.builder().build();
        album.setId(albumId);
        TrackEntity track = TrackEntity.builder().albumEntity(album).number(1).discNumber(1).build();
        track.setId(trackId);
        when(libraryAccessService.allowedLibraryIdsForUser(user)).thenReturn(Optional.empty());
        when(filterQueryService.chunkIds(eq(FilterKind.TRACK), any(), any(), any(),
                argThat(scope -> musicLibrary.getId().equals(scope.libraryId())), any()))
                .thenReturn(List.of(trackId));
        when(trackRepository.findAllById(List.of(trackId))).thenReturn(List.of(track));
        ImageEntity cover = albumImage(ImageType.COVER, albumId);
        when(imageRepository.findByAlbumEntityIdIn(List.of(albumId))).thenReturn(List.of(cover));

        assertEquals(List.of(cover), subject.coverImages(authentication, playlist));
        verifyNoInteractions(playlistItemRepository);
    }

    @Test
    void coverImagesOfAnEmptyPlaylistAreEmpty() {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user).libraryEntity(musicLibrary).name("Empty").type(PlaylistType.MANUAL).build();
        playlist.setId(UUID.randomUUID());
        when(playlistItemRepository.findMediaIdsForPlaylistOrdered(eq(playlist.getId()), anyInt(), eq(0)))
                .thenReturn(List.of());

        assertTrue(subject.coverImages(authentication, playlist).isEmpty());
    }

    // --- listing ---

    private PlaylistEntity playlistIn(LibraryEntity library, PlaylistType type) {
        PlaylistEntity playlist = PlaylistEntity.builder()
                .userEntity(user).libraryEntity(library).name("Mine").type(type).build();
        playlist.setId(UUID.randomUUID());
        return playlist;
    }

    private static LibraryEntity library(LibraryType type) {
        return LibraryEntity.builder().id(UUID.randomUUID()).libraryType(type).build();
    }

    @Test
    void playlistsCanBeNarrowedToOneLibrary() {
        LibraryEntity movieLibrary = library(LibraryType.MOVIE);
        PlaylistEntity inMusic = playlistIn(musicLibrary, PlaylistType.MANUAL);
        PlaylistEntity inMovies = playlistIn(movieLibrary, PlaylistType.MANUAL);
        when(playlistRepository.findByUserEntityOrderByNameAsc(user)).thenReturn(List.of(inMusic, inMovies));

        assertEquals(List.of(inMusic, inMovies), subject.playlists(authentication, null));
        assertEquals(List.of(inMovies), subject.playlists(authentication, movieLibrary.getId()));
        assertTrue(subject.playlists(authentication, UUID.randomUUID()).isEmpty());
    }

    @Test
    void playlistsInLibrariesAsksForTheCallersOwnPlaylistsOnly() {
        List<UUID> libraryIds = List.of(musicLibrary.getId());
        List<PlaylistEntity> mine = List.of(playlistIn(musicLibrary, PlaylistType.MANUAL));
        when(playlistRepository.findByUserEntityAndLibraryEntityIdInOrderByNameAsc(user, libraryIds)).thenReturn(mine);

        assertEquals(mine, subject.playlistsInLibraries(authentication, libraryIds));
    }

    @Test
    void ownedPlaylistReturnsTheCallersOwn() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);

        assertEquals(Optional.of(playlist), subject.ownedPlaylist(authentication, playlist.getId()));
    }

    // --- create / update / delete: the remaining branches ---

    @Test
    void createRejectsAMissingType() {
        PlaylistService.PlaylistSpec spec = new PlaylistService.PlaylistSpec(
                "Roadtrip", musicLibrary.getId(), null, null, null, null, null);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, spec));
        verifyNoInteractions(libraryRepository, playlistRepository);
    }

    @Test
    void createRejectsSortingOnAManualPlaylist() {
        mockAccessibleLibrary(musicLibrary);
        PlaylistService.PlaylistSpec sorting = new PlaylistService.PlaylistSpec("Roadtrip", musicLibrary.getId(),
                PlaylistType.MANUAL, null, null, SortingEnum.NAME, null);
        PlaylistService.PlaylistSpec order = new PlaylistService.PlaylistSpec("Roadtrip", musicLibrary.getId(),
                PlaylistType.MANUAL, null, null, null, SortingOrder.DESCENDING);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, sorting));
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, order));
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void createSmartPlaylistNeedsBothAFilterAndItsKind() {
        mockAccessibleLibrary(musicLibrary);
        PlaylistService.PlaylistSpec noFilter = new PlaylistService.PlaylistSpec("Smart", musicLibrary.getId(),
                PlaylistType.SMART, FilterKind.TRACK, null, null, null);
        PlaylistService.PlaylistSpec noKind = new PlaylistService.PlaylistSpec("Smart", musicLibrary.getId(),
                PlaylistType.SMART, null, emptyFilter(), null, null);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, noFilter));
        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, noKind));
        verify(playlistRepository, never()).save(any());
        verifyNoInteractions(filterQueryService);
    }

    @Test
    void createSmartPlaylistStoresTheFilterJsonAndSortingAndUsesTheLibrarysOwnKind() {
        LibraryEntity shows = library(LibraryType.SHOW);
        mockAccessibleLibrary(shows);

        PlaylistEntity result = subject.create(authentication, new PlaylistService.PlaylistSpec(
                " Unwatched ", shows.getId(), PlaylistType.SMART, FilterKind.EPISODE, emptyFilter(),
                SortingEnum.DATE_CREATED, SortingOrder.DESCENDING));

        assertEquals("Unwatched", result.getName());
        assertEquals(FilterKind.EPISODE, result.getFilterKind());
        assertEquals(emptyFilter(), FilterJson.readFilter(result.getFilter()));
        assertEquals(SortingEnum.DATE_CREATED, result.getSorting());
        assertEquals(SortingOrder.DESCENDING, result.getSortingOrder());
    }

    @Test
    void aMovieLibrarysSmartPlaylistFiltersOnMovies() {
        LibraryEntity movies = library(LibraryType.MOVIE);
        mockAccessibleLibrary(movies);
        PlaylistService.PlaylistSpec episodes = new PlaylistService.PlaylistSpec("Smart", movies.getId(),
                PlaylistType.SMART, FilterKind.EPISODE, emptyFilter(), null, null);

        assertThrows(IllegalArgumentException.class, () -> subject.create(authentication, episodes));
        assertEquals(FilterKind.MOVIE, subject.create(authentication, new PlaylistService.PlaylistSpec("Smart",
                movies.getId(), PlaylistType.SMART, FilterKind.MOVIE, emptyFilter(), null, null)).getFilterKind());
    }

    @Test
    void updateReplacesASmartPlaylistsFilter() {
        PlaylistEntity playlist = playlistIn(musicLibrary, PlaylistType.SMART);
        playlist.setFilterKind(FilterKind.TRACK);
        playlist.setFilter(FilterJson.writeFilter(emptyFilter()));
        when(playlistRepository.findById(playlist.getId())).thenReturn(Optional.of(playlist));
        MediaFilter limited = new MediaFilter(FilterMatch.ANY, List.of(), List.of(), 10);

        PlaylistEntity result = subject.update(authentication, playlist.getId(), new PlaylistService.PlaylistSpec(
                "Top ten", musicLibrary.getId(), PlaylistType.SMART, FilterKind.TRACK, limited,
                SortingEnum.NAME, SortingOrder.ASCENDING));

        assertSame(playlist, result);
        assertEquals("Top ten", result.getName());
        assertEquals(limited, FilterJson.readFilter(result.getFilter()));
        assertEquals(SortingEnum.NAME, result.getSorting());
        verify(filterQueryService).validate(FilterKind.TRACK, limited);
    }

    @Test
    void updateOfAnUnknownPlaylistThrows() {
        UUID unknown = UUID.randomUUID();
        when(playlistRepository.findById(unknown)).thenReturn(Optional.empty());
        PlaylistService.PlaylistSpec spec = manualSpec("Renamed", null);

        assertThrows(IllegalArgumentException.class, () -> subject.update(authentication, unknown, spec));
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void deleteRemovesTheCallersOwnPlaylist() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);

        assertTrue(subject.delete(authentication, playlist.getId()));
        verify(playlistRepository).delete(playlist);
    }

    // --- itemTypeFor ---

    @Test
    void everyPlayableLibraryTypeHasItsItemType() {
        assertEquals(MediaType.TRACK, PlaylistService.itemTypeFor(LibraryType.MUSIC));
        assertEquals(MediaType.MOVIE, PlaylistService.itemTypeFor(LibraryType.MOVIE));
        assertEquals(MediaType.EPISODE, PlaylistService.itemTypeFor(LibraryType.SHOW));
        assertEquals(MediaType.PODCAST_EPISODE, PlaylistService.itemTypeFor(LibraryType.PODCAST));
        assertEquals(MediaType.BOOK, PlaylistService.itemTypeFor(LibraryType.BOOK));
    }

    @Test
    void comicGameAndPhotoLibrariesHaveNoPlaylists() {
        assertThrows(IllegalArgumentException.class, () -> PlaylistService.itemTypeFor(LibraryType.COMIC));
        assertThrows(IllegalArgumentException.class, () -> PlaylistService.itemTypeFor(LibraryType.GAME));
        assertThrows(IllegalArgumentException.class, () -> PlaylistService.itemTypeFor(LibraryType.PHOTO));
    }

    // --- addItem / moveItem: the remaining item kinds and the exhausted gap ---

    @Test
    void addItemStoresAnEpisodeOfAShowLibrary() {
        LibraryEntity shows = library(LibraryType.SHOW);
        PlaylistEntity playlist = ownedManualPlaylist(shows);
        UUID episodeId = UUID.randomUUID();
        when(episodeRepository.findById(episodeId)).thenReturn(Optional.of(EpisodeEntity.builder().id(episodeId)
                .showEntity(ShowEntity.builder().libraryEntity(shows).build()).build()));

        PlaylistItemEntity item = subject.addItem(authentication, playlist.getId(), episodeId, null)
                .getItems().getFirst();

        assertEquals(MediaType.EPISODE, item.getType());
        assertEquals(episodeId, item.getEpisodeEntityId());
        assertSame(playlist, item.getPlaylistEntity());
    }

    @Test
    void addItemStoresAWholeBookOfABookLibrary() {
        LibraryEntity books = library(LibraryType.BOOK);
        PlaylistEntity playlist = ownedManualPlaylist(books);
        UUID bookId = UUID.randomUUID();
        when(bookRepository.findById(bookId))
                .thenReturn(Optional.of(BookEntity.builder().id(bookId).libraryEntity(books).build()));

        PlaylistItemEntity item = subject.addItem(authentication, playlist.getId(), bookId, null)
                .getItems().getFirst();

        assertEquals(MediaType.BOOK, item.getType());
        assertEquals(bookId, item.getBookEntityId());
    }

    @Test
    void addItemStoresAPodcastEpisodeOfAPodcastLibrary() {
        LibraryEntity podcasts = library(LibraryType.PODCAST);
        PlaylistEntity playlist = ownedManualPlaylist(podcasts);
        UUID episodeId = UUID.randomUUID();
        when(podcastEpisodeRepository.findById(episodeId)).thenReturn(Optional.of(PodcastEpisodeEntity.builder()
                .id(episodeId).podcastEntity(PodcastEntity.builder().libraryEntity(podcasts).build()).build()));

        PlaylistItemEntity item = subject.addItem(authentication, playlist.getId(), episodeId, null)
                .getItems().getFirst();

        assertEquals(MediaType.PODCAST_EPISODE, item.getType());
        assertEquals(episodeId, item.getPodcastEpisodeEntityId());
    }

    @Test
    void addItemToAGameLibrarysPlaylistIsRejectedBeforeAnyLookup() {
        PlaylistEntity playlist = ownedManualPlaylist(library(LibraryType.GAME));
        UUID playlistId = playlist.getId();
        UUID mediaId = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, playlistId, mediaId, null));
        assertTrue(playlist.getItems().isEmpty());
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void addItemAppendsAfterTheHighestPosition() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        playlist.getItems().add(playlistItem(playlist, "1000"));
        playlist.getItems().add(playlistItem(playlist, "2500"));
        UUID trackId = UUID.randomUUID();
        trackIn(musicLibrary, trackId);

        PlaylistEntity result = subject.addItem(authentication, playlist.getId(), trackId, null);

        assertEquals(trackId, result.getItems().getLast().getTrackEntityId());
        assertEquals(new BigDecimal("3500"), result.getItems().getLast().getPosition());
    }

    @Test
    void addItemRebalancesWhenTheGapBetweenTheNeighboursIsExhausted() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        PlaylistItemEntity second = playlistItem(playlist, "1000.0000000001");
        playlist.getItems().add(first);
        playlist.getItems().add(second);
        UUID trackId = UUID.randomUUID();
        trackIn(musicLibrary, trackId);

        PlaylistEntity result = subject.addItem(authentication, playlist.getId(), trackId, first.getId());

        assertEquals(List.of(first.getId(), second.getId()),
                List.of(result.getItems().get(0).getId(), result.getItems().get(2).getId()));
        assertEquals(trackId, result.getItems().get(1).getTrackEntityId());
        assertEquals(0, new BigDecimal("1000").compareTo(first.getPosition()));
        assertEquals(0, new BigDecimal("1500").compareTo(result.getItems().get(1).getPosition()));
        assertEquals(0, new BigDecimal("2000").compareTo(second.getPosition()));
    }

    @Test
    void addItemAfterAnEntryThatIsNotInThePlaylistIsRejected() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        playlist.getItems().add(playlistItem(playlist, "1000"));
        UUID trackId = UUID.randomUUID();
        trackIn(musicLibrary, trackId);
        UUID playlistId = playlist.getId();
        UUID unknownItem = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class,
                () -> subject.addItem(authentication, playlistId, trackId, unknownItem));
        assertEquals(1, playlist.getItems().size());
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void moveItemPlacesAnEntryBetweenTwoOthers() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        PlaylistItemEntity second = playlistItem(playlist, "2000");
        PlaylistItemEntity third = playlistItem(playlist, "3000");
        playlist.getItems().addAll(List.of(first, second, third));

        PlaylistEntity result = subject.moveItem(authentication, playlist.getId(), third.getId(), first.getId());

        assertEquals(List.of(first.getId(), third.getId(), second.getId()),
                result.getItems().stream().map(PlaylistItemEntity::getId).toList());
        assertEquals(0, new BigDecimal("1500").compareTo(third.getPosition()));
    }

    @Test
    void moveItemToTheFrontRebalancesWhenThereIsNoRoomLeftBeforeTheFirstEntry() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "0.0000000001");
        PlaylistItemEntity second = playlistItem(playlist, "2000");
        playlist.getItems().addAll(List.of(first, second));

        PlaylistEntity result = subject.moveItem(authentication, playlist.getId(), second.getId(), null);

        assertEquals(List.of(second.getId(), first.getId()),
                result.getItems().stream().map(PlaylistItemEntity::getId).toList());
        assertEquals(0, new BigDecimal("500").compareTo(second.getPosition()));
        assertEquals(0, new BigDecimal("1000").compareTo(first.getPosition()));
    }

    @Test
    void moveItemRejectsAnEntryThatIsNotInThePlaylist() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        playlist.getItems().add(first);
        UUID playlistId = playlist.getId();
        UUID unknown = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class,
                () -> subject.moveItem(authentication, playlistId, unknown, null));
        assertEquals(new BigDecimal("1000"), first.getPosition());
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void aSmartPlaylistsItemsCannotBeMovedOrRemoved() {
        PlaylistEntity playlist = playlistIn(musicLibrary, PlaylistType.SMART);
        when(playlistRepository.findById(playlist.getId())).thenReturn(Optional.of(playlist));
        UUID playlistId = playlist.getId();
        UUID itemId = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class,
                () -> subject.moveItem(authentication, playlistId, itemId, null));
        assertThrows(IllegalArgumentException.class,
                () -> subject.removeItem(authentication, playlistId, itemId));
        verify(playlistRepository, never()).save(any());
    }

    @Test
    void removeItemKeepsTheOtherEntries() {
        PlaylistEntity playlist = ownedManualPlaylist(musicLibrary);
        PlaylistItemEntity first = playlistItem(playlist, "1000");
        PlaylistItemEntity second = playlistItem(playlist, "2000");
        playlist.getItems().addAll(List.of(first, second));

        PlaylistEntity result = subject.removeItem(authentication, playlist.getId(), first.getId());

        assertEquals(List.of(second.getId()), result.getItems().stream().map(PlaylistItemEntity::getId).toList());
    }

    // --- cover mosaic: the other library types ---

    private PlaylistEntity manualPlaylistWithEntries(LibraryEntity library, List<UUID> mediaIds) {
        PlaylistEntity playlist = playlistIn(library, PlaylistType.MANUAL);
        when(playlistItemRepository.findMediaIdsForPlaylistOrdered(playlist.getId(), 40, 0)).thenReturn(mediaIds);
        return playlist;
    }

    private static ImageEntity image(ImageType type) {
        ImageEntity image = ImageEntity.builder().type(type).build();
        image.setId(UUID.randomUUID());
        return image;
    }

    @Test
    void coverImagesOfAMoviePlaylistAreTheMoviesOwnCoversInPlaylistOrder() {
        UUID movieA = UUID.randomUUID();
        UUID movieB = UUID.randomUUID();
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.MOVIE), List.of(movieA, movieB, movieA));
        ImageEntity coverA = image(ImageType.COVER);
        coverA.setMovieEntityId(movieA);
        ImageEntity coverB = image(ImageType.COVER);
        coverB.setMovieEntityId(movieB);
        // The repository's order is not the playlist's order; a duplicate entry is asked for once.
        when(imageRepository.findByMovieEntityIdIn(List.of(movieA, movieB))).thenReturn(List.of(coverB, coverA));

        assertEquals(List.of(coverA, coverB), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfABookPlaylistAreTheBooksCovers() {
        UUID bookId = UUID.randomUUID();
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.BOOK), List.of(bookId));
        ImageEntity cover = image(ImageType.COVER);
        cover.setBookEntityId(bookId);
        when(imageRepository.findByBookEntityIdIn(List.of(bookId))).thenReturn(List.of(cover));

        assertEquals(List.of(cover), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfAPodcastPlaylistAreThePodcastsCoversOncePerPodcast() {
        UUID podcastId = UUID.randomUUID();
        PodcastEntity podcast = PodcastEntity.builder().id(podcastId).build();
        UUID episodeA = UUID.randomUUID();
        UUID episodeB = UUID.randomUUID();
        UUID vanished = UUID.randomUUID();
        List<UUID> entries = List.of(episodeA, vanished, episodeB);
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.PODCAST), entries);
        // The vanished episode has no row any more and is dropped.
        when(podcastEpisodeRepository.findAllById(entries)).thenReturn(List.of(
                PodcastEpisodeEntity.builder().id(episodeA).podcastEntity(podcast).build(),
                PodcastEpisodeEntity.builder().id(episodeB).podcastEntity(podcast).build()));
        ImageEntity cover = image(ImageType.COVER);
        cover.setPodcastEntityId(podcastId);
        when(imageRepository.findByPodcastEntityIdIn(List.of(podcastId))).thenReturn(List.of(cover));

        assertEquals(List.of(cover), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfAShowPlaylistFallBackToTheShowsCoverForAnEpisodeWithoutArtwork() {
        UUID showId = UUID.randomUUID();
        ShowEntity show = ShowEntity.builder().id(showId).build();
        UUID withStill = UUID.randomUUID();
        UUID withoutStill = UUID.randomUUID();
        UUID orphan = UUID.randomUUID();
        UUID orphanShowId = UUID.randomUUID();
        List<UUID> entries = List.of(withoutStill, withStill, orphan);
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.SHOW), entries);
        ImageEntity still = image(ImageType.BACKGROUND);
        still.setEpisodeEntityId(withStill);
        when(imageRepository.findByEpisodeEntityIdIn(entries)).thenReturn(List.of(still));
        when(episodeRepository.findAllById(entries)).thenReturn(List.of(
                EpisodeEntity.builder().id(withoutStill).showEntity(show).build(),
                EpisodeEntity.builder().id(withStill).showEntity(show).build(),
                EpisodeEntity.builder().id(orphan).showEntity(ShowEntity.builder().id(orphanShowId).build()).build()));
        ImageEntity showBackground = image(ImageType.BACKGROUND);
        showBackground.setShowEntityId(showId);
        ImageEntity showCover = image(ImageType.COVER);
        showCover.setShowEntityId(showId);
        // The orphan's show has no artwork either: it contributes nothing.
        when(imageRepository.findByShowEntityIdIn(List.of(showId, orphanShowId)))
                .thenReturn(List.of(showBackground, showCover));

        assertEquals(List.of(showCover, still), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfAShowPlaylistSkipTheShowLookupWhenEveryEpisodeHasArtwork() {
        UUID episodeId = UUID.randomUUID();
        List<UUID> entries = List.of(episodeId);
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.SHOW), entries);
        ImageEntity still = image(ImageType.COVER);
        still.setEpisodeEntityId(episodeId);
        when(imageRepository.findByEpisodeEntityIdIn(entries)).thenReturn(List.of(still));
        when(episodeRepository.findAllById(entries))
                .thenReturn(List.of(EpisodeEntity.builder().id(episodeId).build()));

        assertEquals(List.of(still), subject.coverImages(authentication, playlist));
        verify(imageRepository, never()).findByShowEntityIdIn(any());
    }

    @Test
    void coverImagesKeepTheFirstImageWhenAnOwnerHasNoCoverType() {
        UUID movieId = UUID.randomUUID();
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.MOVIE), List.of(movieId));
        ImageEntity background = image(ImageType.BACKGROUND);
        background.setMovieEntityId(movieId);
        ImageEntity logo = image(ImageType.BACKGROUND);
        logo.setMovieEntityId(movieId);
        when(imageRepository.findByMovieEntityIdIn(List.of(movieId))).thenReturn(List.of(background, logo));

        assertEquals(List.of(background), subject.coverImages(authentication, playlist));
    }

    @Test
    void coverImagesOfAGameLibraryPlaylistAreEmpty() {
        PlaylistEntity playlist = manualPlaylistWithEntries(library(LibraryType.GAME), List.of(UUID.randomUUID()));

        assertTrue(subject.coverImages(authentication, playlist).isEmpty());
        verifyNoInteractions(imageRepository);
    }

    @Test
    void coverImagesOfASmartPlaylistWithoutAFilterAreEmpty() {
        PlaylistEntity noFilter = playlistIn(musicLibrary, PlaylistType.SMART);
        noFilter.setFilterKind(FilterKind.TRACK);
        PlaylistEntity noKind = playlistIn(musicLibrary, PlaylistType.SMART);
        noKind.setFilter(FilterJson.writeFilter(emptyFilter()));

        assertTrue(subject.coverImages(authentication, noFilter).isEmpty());
        assertTrue(subject.coverImages(authentication, noKind).isEmpty());
        verifyNoInteractions(filterQueryService, playlistItemRepository, imageRepository);
    }

    @Test
    void coverImagesOfASmartPlaylistAreScopedToTheCallerAndUseThePlaylistsSorting() {
        PlaylistEntity playlist = playlistIn(musicLibrary, PlaylistType.SMART);
        playlist.setFilterKind(FilterKind.TRACK);
        playlist.setFilter(FilterJson.writeFilter(emptyFilter()));
        playlist.setSorting(SortingEnum.DATE_CREATED);
        playlist.setSortingOrder(SortingOrder.DESCENDING);
        UserEntity caller = UserEntity.builder().id(UUID.randomUUID()).externalId("ext-1").build();
        when(userService.getOrCreateUser(authentication)).thenReturn(caller);
        Set<UUID> allowed = Set.of(musicLibrary.getId());
        when(libraryAccessService.allowedLibraryIdsForUser(caller)).thenReturn(Optional.of(allowed));
        ArgumentCaptor<FilterQueryService.FilterScope> scope = ArgumentCaptor.forClass(FilterQueryService.FilterScope.class);
        ArgumentCaptor<FilterQueryService.ChunkPage> page = ArgumentCaptor.forClass(FilterQueryService.ChunkPage.class);
        when(filterQueryService.chunkIds(eq(FilterKind.TRACK), eq(emptyFilter()), eq(SortingEnum.DATE_CREATED),
                eq(SortingOrder.DESCENDING), scope.capture(), page.capture())).thenReturn(List.of());

        assertTrue(subject.coverImages(authentication, playlist).isEmpty());

        assertEquals(new FilterQueryService.FilterScope(allowed, musicLibrary.getId(), "ext-1"), scope.getValue());
        assertEquals(new FilterQueryService.ChunkPage(null, null, null, 40, 0), page.getValue());
        verifyNoInteractions(trackRepository, imageRepository);
    }

    @Test
    void coverImagesOfASmartPlaylistWithoutSortingDefaultToNameAscending() {
        PlaylistEntity playlist = playlistIn(musicLibrary, PlaylistType.SMART);
        playlist.setFilterKind(FilterKind.TRACK);
        playlist.setFilter(FilterJson.writeFilter(emptyFilter()));
        when(libraryAccessService.allowedLibraryIdsForUser(user)).thenReturn(Optional.empty());
        ArgumentCaptor<FilterQueryService.FilterScope> scope = ArgumentCaptor.forClass(FilterQueryService.FilterScope.class);
        when(filterQueryService.chunkIds(eq(FilterKind.TRACK), any(), eq(SortingEnum.NAME),
                eq(SortingOrder.ASCENDING), scope.capture(), any())).thenReturn(List.of());

        assertTrue(subject.coverImages(authentication, playlist).isEmpty());
        // An unrestricted caller has no library whitelist; the playlist's own library still scopes the query.
        assertNull(scope.getValue().libraryIds());
        assertEquals(musicLibrary.getId(), scope.getValue().libraryId());
    }
}
