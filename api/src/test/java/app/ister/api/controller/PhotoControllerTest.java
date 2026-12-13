package app.ister.api.controller;

import app.ister.api.controller.PhotoController.PhotoAlbum;
import app.ister.api.controller.PhotoController.PhotoBucket;
import app.ister.api.controller.PhotoController.PhotoCluster;
import app.ister.api.controller.PhotoController.PhotoConfig;
import app.ister.api.controller.PhotoController.PhotoFilterInput;
import app.ister.api.controller.PhotoController.PhotoFolder;
import app.ister.api.controller.PhotoController.PhotoPlaceCount;
import app.ister.api.controller.PhotoController.PhotoRoot;
import app.ister.api.dto.ShareableUser;
import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.entity.PhotoAlbumAssetEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAlbumMemberEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoPlaceEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.enums.PhotoKind;
import app.ister.core.photos.PhotoFilter;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAlbumMemberRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoFavoriteRepository;
import app.ister.core.repository.PhotoPlaceRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.UserRepository;
import app.ister.core.service.LibraryAccessService;
import app.ister.core.service.PhotoAccessService;
import app.ister.core.service.PhotoLibraryService;
import app.ister.core.service.PhotoQueryService;
import app.ister.core.service.UserService;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.PhotoUploadTarget;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.time.Duration;
import java.time.Instant;
import java.time.LocalDateTime;
import java.util.List;
import java.util.Map;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoControllerTest {

    @Mock
    private PhotoAssetRepository assetRepository;
    @Mock
    private PhotoRootRepository rootRepository;
    @Mock
    private PhotoAlbumRepository albumRepository;
    @Mock
    private PhotoAlbumMemberRepository albumMemberRepository;
    @Mock
    private PhotoAlbumAssetRepository albumAssetRepository;
    @Mock
    private PhotoFavoriteRepository favoriteRepository;
    @Mock
    private PhotoPlaceRepository placeRepository;
    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private UserRepository userRepository;
    @Mock
    private PhotoQueryService queryService;
    @Mock
    private PhotoLibraryService libraryService;
    @Mock
    private PhotoAccessService accessService;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private UserService userService;
    @Mock
    private PhotoUploadTarget uploadTarget;
    @Mock
    private LibraryWriteStoreResolver storeResolver;
    @Mock
    private Authentication authentication;

    private final PhotoProperties properties = new PhotoProperties();
    private final Optional<Set<UUID>> allowed = Optional.of(Set.of(UUID.randomUUID()));

    private PhotoController subject;
    private UserEntity user;

    @BeforeEach
    void setUp() {
        subject = new PhotoController(assetRepository, rootRepository, albumRepository, albumMemberRepository,
                albumAssetRepository, favoriteRepository, placeRepository, mediaFileRepository, directoryRepository,
                userRepository, queryService, libraryService, accessService, libraryAccessService, userService,
                uploadTarget, storeResolver, properties);
        user = user("Anna");
        lenient().when(userService.getOrCreateUser(authentication)).thenReturn(user);
        lenient().when(libraryAccessService.allowedLibraryIds(authentication)).thenReturn(allowed);
    }

    private static UserEntity user(String name) {
        UserEntity entity = UserEntity.builder().name(name).externalId(name.toLowerCase()).build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private static PhotoAssetEntity asset() {
        PhotoAssetEntity entity = PhotoAssetEntity.builder().path("/photos/anna/a.jpg").kind(PhotoKind.IMAGE)
                .takenAt(LocalDateTime.of(2024, java.time.Month.MAY, 17, 13, 45, 10)).build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    private PhotoAlbumEntity album(String name, UUID ownerId) {
        PhotoAlbumEntity entity = PhotoAlbumEntity.builder().name(name).ownerUserEntityId(ownerId).build();
        entity.setId(UUID.randomUUID());
        entity.setDateCreated(Instant.parse("2024-06-01T10:00:00Z"));
        return entity;
    }

    private static PhotoAlbumMemberEntity member(UUID albumId, UUID userId, PhotoAlbumRole role, String created) {
        PhotoAlbumMemberEntity entity = PhotoAlbumMemberEntity.builder()
                .photoAlbumEntityId(albumId).userEntityId(userId).role(role).build();
        entity.setDateCreated(Instant.parse(created));
        return entity;
    }

    private static PhotoFilterInput input(PhotoFilter.Scope scope, UUID albumId) {
        return new PhotoFilterInput(scope, albumId, null, null, null, null, null, null, null, null,
                null, null, null, null);
    }

    // ---- filter resolution -----------------------------------------------------------------------

    @Test
    void aMissingFilterMeansTheCallersOwnPhotos() {
        PhotoAssetEntity photo = asset();
        when(queryService.month(PhotoFilter.of(PhotoFilter.Scope.MINE), "2024-05", user, allowed))
                .thenReturn(List.of(photo));

        assertEquals(List.of(photo), subject.photoTimeline(null, "2024-05", authentication));
        verifyNoInteractions(accessService);
    }

    @Test
    void aFilterWithoutScopeOrAlbumAlsoMeansTheCallersOwnPhotos() {
        PhotoAssetEntity photo = asset();
        when(queryService.month(PhotoFilter.of(PhotoFilter.Scope.MINE), "2024-05", user, allowed))
                .thenReturn(List.of(photo));

        assertEquals(List.of(photo), subject.photoTimeline(input(null, null), "2024-05", authentication));
    }

    @Test
    void anAlbumIdWithoutScopeSelectsThatAlbum() {
        UUID albumId = UUID.randomUUID();
        PhotoAssetEntity photo = asset();
        when(accessService.albumAccess(albumId, user))
                .thenReturn(Optional.of(new PhotoAccessService.AlbumAccess(false, PhotoAlbumRole.VIEWER)));
        when(queryService.month(PhotoFilter.album(albumId), "2024-05", user, allowed)).thenReturn(List.of(photo));

        assertEquals(List.of(photo), subject.photoTimeline(input(null, albumId), "2024-05", authentication));
    }

    @Test
    void anAlbumTheCallerIsNotInYieldsNothingFromAnyListQuery() {
        UUID albumId = UUID.randomUUID();
        when(accessService.albumAccess(albumId, user)).thenReturn(Optional.empty());
        PhotoFilterInput filter = input(PhotoFilter.Scope.ALBUM, albumId);

        assertTrue(subject.photoTimelineBuckets(filter, authentication).isEmpty());
        assertTrue(subject.photoTimeline(filter, "2024-05", authentication).isEmpty());
        assertTrue(subject.recentPhotos(filter, 10, authentication).isEmpty());
        assertTrue(subject.photoPlaces(filter, authentication).isEmpty());
        assertTrue(subject.photoMapClusters(filter, 4, authentication).isEmpty());

        verifyNoInteractions(queryService);
        verifyNoInteractions(placeRepository);
        verifyNoInteractions(assetRepository);
    }

    @Test
    void albumScopeWithoutAnAlbumIdYieldsNothingAndAsksNoAccess() {
        assertTrue(subject.photoTimeline(input(PhotoFilter.Scope.ALBUM, null), "2024-05", authentication).isEmpty());

        verifyNoInteractions(accessService);
        verifyNoInteractions(queryService);
    }

    @Test
    void anExplicitNonAlbumScopeDropsTheAlbumIdAndCarriesEveryNarrowingField() {
        UUID directoryId = UUID.randomUUID();
        UUID placeId = UUID.randomUUID();
        PhotoFilterInput filter = new PhotoFilterInput(PhotoFilter.Scope.SHARED, UUID.randomUUID(), "anna/2024",
                directoryId, true, PhotoKind.VIDEO, placeId, "2024-01-01T00:00:00", " ", "IMG_",
                1.0, 2.0, 3.0, 4.0);
        PhotoFilter expected = new PhotoFilter(PhotoFilter.Scope.SHARED, null, "anna/2024", directoryId, true,
                PhotoKind.VIDEO, placeId, LocalDateTime.of(2024, java.time.Month.JANUARY, 1, 0, 0), null, "IMG_", 1.0, 2.0, 3.0, 4.0);
        PhotoAssetEntity photo = asset();
        when(queryService.month(expected, "2024-01", user, allowed)).thenReturn(List.of(photo));

        assertEquals(List.of(photo), subject.photoTimeline(filter, "2024-01", authentication));
        // The album id was not the selected scope, so nobody's album membership is consulted.
        verifyNoInteractions(accessService);
    }

    // ---- queries ---------------------------------------------------------------------------------

    @Test
    void photoConfigReportsNothingConfiguredAsUnavailableWithNullsForBlankValues() {
        when(uploadTarget.photoDirectories()).thenReturn(List.of());
        when(uploadTarget.nodeUrl()).thenReturn(Optional.empty());

        PhotoConfig config = subject.photoConfig();

        assertEquals(new PhotoConfig(false, null, null, null, false, 30), config);
    }

    @Test
    void photoConfigReportsTheConfiguredMapGeocoderAndRetention() {
        properties.getMap().setTileUrl("https://tiles.example/{z}/{x}/{y}.png");
        properties.getMap().setAttribution("(c) Example");
        properties.getGeocoder().setUrl("https://geo.example");
        properties.setTrashRetention(Duration.ofDays(7));
        when(uploadTarget.photoDirectories()).thenReturn(List.of(DirectoryEntity.builder().name("photos").build()));
        when(uploadTarget.nodeUrl()).thenReturn(Optional.of("https://node.example"));

        PhotoConfig config = subject.photoConfig();

        assertEquals(new PhotoConfig(true, "https://node.example", "https://tiles.example/{z}/{x}/{y}.png",
                "(c) Example", true, 7), config);
    }

    @Test
    void photoTimelineBucketsMapsTheMonthCounts() {
        when(queryService.buckets(PhotoFilter.of(PhotoFilter.Scope.MINE), user, allowed)).thenReturn(List.of(
                new PhotoQueryService.Bucket("2024-05", 12), new PhotoQueryService.Bucket("2024-04", 3)));

        assertEquals(List.of(new PhotoBucket("2024-05", 12), new PhotoBucket("2024-04", 3)),
                subject.photoTimelineBuckets(null, authentication));
    }

    @Test
    void recentPhotosDefaultsTheLimitAndClampsIt() {
        PhotoFilter mine = PhotoFilter.of(PhotoFilter.Scope.MINE);
        PhotoAssetEntity photo = asset();
        when(queryService.newest(mine, 30, user, allowed)).thenReturn(List.of(photo));
        when(queryService.newest(mine, 1, user, allowed)).thenReturn(List.of());
        when(queryService.newest(mine, 200, user, allowed)).thenReturn(List.of());

        assertEquals(List.of(photo), subject.recentPhotos(null, null, authentication));
        subject.recentPhotos(null, 0, authentication);
        subject.recentPhotos(null, 5000, authentication);

        verify(queryService).newest(mine, 1, user, allowed);
        verify(queryService).newest(mine, 200, user, allowed);
        verify(queryService, times(3)).newest(any(), anyInt(), any(), any());
    }

    @Test
    void photoIsOnlyReturnedWhenTheCallerMaySeeIt() {
        PhotoAssetEntity visible = asset();
        PhotoAssetEntity hidden = asset();
        UUID unknown = UUID.randomUUID();
        when(assetRepository.findById(visible.getId())).thenReturn(Optional.of(visible));
        when(assetRepository.findById(hidden.getId())).thenReturn(Optional.of(hidden));
        when(assetRepository.findById(unknown)).thenReturn(Optional.empty());
        when(accessService.canView(visible, authentication)).thenReturn(true);
        when(accessService.canView(hidden, authentication)).thenReturn(false);

        assertEquals(Optional.of(visible), subject.photo(visible.getId(), authentication));
        assertEquals(Optional.empty(), subject.photo(hidden.getId(), authentication));
        assertEquals(Optional.empty(), subject.photo(unknown, authentication));
    }

    @Test
    void photoFoldersResolvesTheNewestPhotoAsCoverAndToleratesAFolderWithoutOne() {
        UUID directoryId = UUID.randomUUID();
        PhotoAssetEntity cover = asset();
        when(queryService.folders(PhotoFilter.of(PhotoFilter.Scope.MINE), user, allowed)).thenReturn(List.of(
                new PhotoQueryService.FolderCount(directoryId, "anna/2024", 7, cover.getId()),
                new PhotoQueryService.FolderCount(directoryId, "anna/empty", 0, null)));
        when(assetRepository.findAllById(List.of(cover.getId()))).thenReturn(List.of(cover));

        List<PhotoFolder> folders = subject.photoFolders(null, authentication);

        assertEquals(List.of(new PhotoFolder(directoryId, "anna/2024", 7, cover),
                new PhotoFolder(directoryId, "anna/empty", 0, null)), folders);
    }

    @Test
    void photoFoldersOnlyKnowsMineAndShared() {
        when(queryService.folders(PhotoFilter.of(PhotoFilter.Scope.SHARED), user, allowed)).thenReturn(List.of());
        when(queryService.folders(PhotoFilter.of(PhotoFilter.Scope.MINE), user, allowed)).thenReturn(List.of());

        assertTrue(subject.photoFolders(PhotoFilter.Scope.SHARED, authentication).isEmpty());
        assertTrue(subject.photoFolders(PhotoFilter.Scope.ALL, authentication).isEmpty());
        assertTrue(subject.photoFolders(PhotoFilter.Scope.TRASH, authentication).isEmpty());

        verify(queryService).folders(PhotoFilter.of(PhotoFilter.Scope.SHARED), user, allowed);
        verify(queryService, times(2)).folders(PhotoFilter.of(PhotoFilter.Scope.MINE), user, allowed);
        // No cover ids at all: the asset table is not queried with an empty id list.
        verify(assetRepository, never()).findAllById(any());
    }

    @Test
    void photoAlbumsWithoutAnyVisibleAlbumQueriesNothingElse() {
        when(albumRepository.findVisibleTo(user.getId())).thenReturn(List.of());

        assertTrue(subject.photoAlbums(authentication).isEmpty());

        verifyNoInteractions(albumAssetRepository, albumMemberRepository, userRepository, assetRepository);
    }

    @Test
    void anOwnedAlbumGivesTheOwnerEveryRightAndListsItsMembersOldestFirst() {
        UserEntity bob = user("Bob");
        UUID strangerId = UUID.randomUUID();
        PhotoAlbumEntity album = album("Summer", user.getId());
        PhotoAssetEntity cover = asset();
        album.setCoverAssetId(cover.getId());
        when(albumRepository.findVisibleTo(user.getId())).thenReturn(List.of(album));
        when(albumAssetRepository.countByAlbum(List.of(album.getId())))
                .thenReturn(List.<Object[]>of(new Object[]{album.getId(), 42L}));
        when(albumMemberRepository.findByPhotoAlbumEntityIdIn(List.of(album.getId()))).thenReturn(List.of(
                member(album.getId(), strangerId, PhotoAlbumRole.MANAGER, "2024-06-03T00:00:00Z"),
                member(album.getId(), bob.getId(), PhotoAlbumRole.CONTRIBUTOR, "2024-06-02T00:00:00Z")));
        // The third user no longer has a row: the member still shows, without a name.
        when(userRepository.findAllById(Set.of(user.getId(), bob.getId(), strangerId))).thenReturn(List.of(user, bob));
        when(assetRepository.findAllById(List.of(cover.getId()))).thenReturn(List.of(cover));

        PhotoAlbum view = subject.photoAlbums(authentication).getFirst();

        assertEquals(album.getId(), view.id());
        assertEquals("Summer", view.name());
        assertEquals(new ShareableUser(user.getId(), "Anna"), view.owner());
        assertTrue(view.isOwner());
        assertNull(view.role());
        assertTrue(view.canContribute());
        assertTrue(view.canManage());
        assertEquals(42, view.photoCount());
        assertSame(cover, view.cover());
        assertEquals(List.of(
                new PhotoController.PhotoAlbumMember(new ShareableUser(bob.getId(), "Bob"), PhotoAlbumRole.CONTRIBUTOR),
                new PhotoController.PhotoAlbumMember(new ShareableUser(strangerId, null), PhotoAlbumRole.MANAGER)),
                view.members());
        assertEquals("2024-06-01T10:00:00Z", view.createdAt());
        // An explicit cover needs no "newest photo" lookup.
        verify(albumAssetRepository, never()).findNewestAssetId(any());
    }

    @Test
    void aMemberGetsTheRightsOfTheirRoleAndTheNewestPhotoAsCover() {
        UserEntity owner = user("Olga");
        PhotoAlbumEntity contributing = album("Contributing", owner.getId());
        PhotoAlbumEntity viewing = album("Viewing", owner.getId());
        PhotoAssetEntity newest = asset();
        List<UUID> albumIds = List.of(contributing.getId(), viewing.getId());
        when(albumRepository.findVisibleTo(user.getId())).thenReturn(List.of(contributing, viewing));
        when(albumAssetRepository.countByAlbum(albumIds))
                .thenReturn(List.<Object[]>of(new Object[]{contributing.getId(), 2}));
        when(albumMemberRepository.findByPhotoAlbumEntityIdIn(albumIds)).thenReturn(List.of(
                member(contributing.getId(), user.getId(), PhotoAlbumRole.CONTRIBUTOR, "2024-06-02T00:00:00Z")));
        when(userRepository.findAllById(Set.of(owner.getId(), user.getId()))).thenReturn(List.of(owner, user));
        when(albumAssetRepository.findNewestAssetId(contributing.getId())).thenReturn(Optional.of(newest.getId()));
        when(albumAssetRepository.findNewestAssetId(viewing.getId())).thenReturn(Optional.empty());
        when(assetRepository.findAllById(List.of(newest.getId()))).thenReturn(List.of(newest));

        List<PhotoAlbum> views = subject.photoAlbums(authentication);

        PhotoAlbum first = views.get(0);
        assertFalse(first.isOwner());
        assertEquals(new ShareableUser(owner.getId(), "Olga"), first.owner());
        assertEquals(PhotoAlbumRole.CONTRIBUTOR, first.role());
        assertTrue(first.canContribute());
        assertFalse(first.canManage());
        assertEquals(2, first.photoCount());
        assertSame(newest, first.cover());

        // Visible without a member row: the weakest role, no photos counted, no cover.
        PhotoAlbum second = views.get(1);
        assertEquals(PhotoAlbumRole.VIEWER, second.role());
        assertFalse(second.canContribute());
        assertFalse(second.canManage());
        assertEquals(0, second.photoCount());
        assertNull(second.cover());
        assertTrue(second.members().isEmpty());
    }

    @Test
    void aTrashedCoverIsNotShown() {
        PhotoAlbumEntity album = album("Summer", user.getId());
        PhotoAssetEntity cover = asset();
        cover.setTrashedAt(Instant.parse("2024-07-01T00:00:00Z"));
        album.setCoverAssetId(cover.getId());
        when(albumRepository.findVisibleTo(user.getId())).thenReturn(List.of(album));
        when(albumAssetRepository.countByAlbum(any())).thenReturn(List.of());
        when(albumMemberRepository.findByPhotoAlbumEntityIdIn(any())).thenReturn(List.of());
        when(userRepository.findAllById(any())).thenReturn(List.of(user));
        when(assetRepository.findAllById(any())).thenReturn(List.of(cover));

        assertNull(subject.photoAlbums(authentication).getFirst().cover());
    }

    @Test
    void photoAlbumIsEmptyForAnUnknownAlbumAndForOneTheCallerIsNotIn() {
        PhotoAlbumEntity foreign = album("Private", UUID.randomUUID());
        UUID unknown = UUID.randomUUID();
        when(albumRepository.findById(unknown)).thenReturn(Optional.empty());
        when(albumRepository.findById(foreign.getId())).thenReturn(Optional.of(foreign));
        when(accessService.albumAccess(foreign, user)).thenReturn(Optional.empty());

        assertEquals(Optional.empty(), subject.photoAlbum(unknown, authentication));
        assertEquals(Optional.empty(), subject.photoAlbum(foreign.getId(), authentication));
        verifyNoInteractions(albumAssetRepository, albumMemberRepository);
    }

    @Test
    void photoAlbumReturnsTheViewOfAnAccessibleAlbum() {
        PhotoAlbumEntity album = album("Summer", user.getId());
        when(albumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        when(accessService.albumAccess(album, user))
                .thenReturn(Optional.of(new PhotoAccessService.AlbumAccess(true, null)));
        stubEmptyAlbumView(album);

        PhotoAlbum view = subject.photoAlbum(album.getId(), authentication).orElseThrow();

        assertEquals(album.getId(), view.id());
        assertTrue(view.isOwner());
    }

    /** An album of the caller without photos, members or cover. */
    private void stubEmptyAlbumView(PhotoAlbumEntity album) {
        when(albumAssetRepository.countByAlbum(List.of(album.getId()))).thenReturn(List.of());
        when(albumMemberRepository.findByPhotoAlbumEntityIdIn(List.of(album.getId()))).thenReturn(List.of());
        when(userRepository.findAllById(Set.of(user.getId()))).thenReturn(List.of(user));
        when(albumAssetRepository.findNewestAssetId(album.getId())).thenReturn(Optional.empty());
    }

    @Test
    void photoPlacesJoinsPlaceRowsAndCoversAndSkipsAPlaceThatIsGone() {
        PhotoPlaceEntity amsterdam = PhotoPlaceEntity.builder().name("Amsterdam").build();
        amsterdam.setId(UUID.randomUUID());
        UUID gonePlaceId = UUID.randomUUID();
        PhotoAssetEntity cover = asset();
        when(queryService.places(PhotoFilter.of(PhotoFilter.Scope.MINE), user, allowed)).thenReturn(List.of(
                new PhotoQueryService.PlaceCount(amsterdam.getId(), 9, cover.getId()),
                new PhotoQueryService.PlaceCount(gonePlaceId, 4, cover.getId())));
        when(placeRepository.findAllById(List.of(amsterdam.getId(), gonePlaceId))).thenReturn(List.of(amsterdam));
        // The shared cover id is looked up once.
        when(assetRepository.findAllById(List.of(cover.getId()))).thenReturn(List.of(cover));

        List<PhotoPlaceCount> places = subject.photoPlaces(null, authentication);

        assertEquals(List.of(new PhotoPlaceCount(amsterdam, 9, cover)), places);
    }

    @Test
    void photoMapClustersResolvesTheSamplePhotoOfEachCluster() {
        PhotoAssetEntity sample = asset();
        UUID goneSample = UUID.randomUUID();
        when(queryService.clusters(PhotoFilter.of(PhotoFilter.Scope.MINE), 6, user, allowed)).thenReturn(List.of(
                new PhotoQueryService.Cluster(52.1, 5.2, 11, sample.getId()),
                new PhotoQueryService.Cluster(48.8, 2.3, 1, goneSample)));
        when(assetRepository.findAllById(List.of(sample.getId(), goneSample))).thenReturn(List.of(sample));

        List<PhotoCluster> clusters = subject.photoMapClusters(null, 6, authentication);

        assertEquals(List.of(new PhotoCluster(52.1, 5.2, 11, sample), new PhotoCluster(48.8, 2.3, 1, null)),
                clusters);
    }

    @Test
    void photoRootsListsTheRootsOfEveryPhotoDirectoryWithOwnerAlbumAndCount() {
        DirectoryEntity first = DirectoryEntity.builder().name("photos").build();
        first.setId(UUID.randomUUID());
        DirectoryEntity second = DirectoryEntity.builder().name("more-photos").build();
        second.setId(UUID.randomUUID());
        PhotoAlbumEntity album = album("Summer", user.getId());
        UUID goneAlbumId = UUID.randomUUID();
        PhotoRootEntity owned = root(first.getId(), "anna", user.getId(), false, null);
        PhotoRootEntity albumRoot = root(first.getId(), "albums/Summer", null, false, album.getId());
        PhotoRootEntity shared = root(second.getId(), "family", null, true, goneAlbumId);
        when(uploadTarget.photoDirectories()).thenReturn(List.of(first, second));
        when(rootRepository.findByDirectoryEntityIdOrderByName(first.getId())).thenReturn(List.of(owned, albumRoot));
        when(rootRepository.findByDirectoryEntityIdOrderByName(second.getId())).thenReturn(List.of(shared));
        when(userRepository.findAllById(Set.of(user.getId()))).thenReturn(List.of(user));
        when(albumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        when(albumRepository.findById(goneAlbumId)).thenReturn(Optional.empty());
        when(assetRepository.countByPhotoRootEntityId(owned.getId())).thenReturn(120L);
        when(assetRepository.countByPhotoRootEntityId(albumRoot.getId())).thenReturn(5L);
        when(assetRepository.countByPhotoRootEntityId(shared.getId())).thenReturn(0L);

        List<PhotoRoot> roots = subject.photoRoots();

        assertEquals(List.of(
                new PhotoRoot(owned.getId(), "anna", first, new ShareableUser(user.getId(), "Anna"), false, null, 120),
                new PhotoRoot(albumRoot.getId(), "albums/Summer", first, null, false, "Summer", 5),
                new PhotoRoot(shared.getId(), "family", second, null, true, null, 0)), roots);
    }

    private static PhotoRootEntity root(UUID directoryId, String name, UUID ownerId, boolean visibleToAll, UUID albumId) {
        PhotoRootEntity entity = PhotoRootEntity.builder().directoryEntityId(directoryId).name(name)
                .ownerUserEntityId(ownerId).visibleToAll(visibleToAll).photoAlbumEntityId(albumId).build();
        entity.setId(UUID.randomUUID());
        return entity;
    }

    // ---- mutations -------------------------------------------------------------------------------

    @Test
    void thePerPhotoMutationsDelegateWithTheResolvedUser() {
        List<UUID> ids = List.of(UUID.randomUUID(), UUID.randomUUID());
        when(libraryService.setFavorite(user, authentication, ids, true)).thenReturn(2);
        when(libraryService.trash(user, authentication, ids)).thenReturn(List.of(ids.get(0)));
        when(libraryService.restore(user, authentication, ids)).thenReturn(List.of(ids.get(1)));
        when(libraryService.purge(user, authentication, ids)).thenReturn(1);
        when(libraryService.purge(user, authentication, null)).thenReturn(9);

        assertEquals(2, subject.setPhotoFavorite(ids, true, authentication));
        assertEquals(List.of(ids.get(0)), subject.trashPhotos(ids, authentication));
        assertEquals(List.of(ids.get(1)), subject.restorePhotos(ids, authentication));
        assertEquals(1, subject.purgePhotos(ids, authentication));
        // No ids = empty the whole trash.
        assertEquals(9, subject.purgePhotos(null, authentication));
    }

    @Test
    void theAlbumMembershipMutationsDelegateWithTheResolvedUser() {
        UUID albumId = UUID.randomUUID();
        UUID otherUserId = UUID.randomUUID();
        List<UUID> photoIds = List.of(UUID.randomUUID());
        when(libraryService.deleteAlbum(user, albumId)).thenReturn(true);
        when(libraryService.addToAlbum(user, authentication, albumId, photoIds)).thenReturn(1);
        when(libraryService.removeFromAlbum(user, albumId, photoIds)).thenReturn(1);
        when(libraryService.setMember(user, albumId, otherUserId, PhotoAlbumRole.MANAGER)).thenReturn(true);
        when(libraryService.setMember(user, albumId, otherUserId, null)).thenReturn(false);
        when(libraryService.leaveAlbum(user, albumId)).thenReturn(true);

        assertTrue(subject.deletePhotoAlbum(albumId, authentication));
        assertEquals(1, subject.addPhotosToAlbum(albumId, photoIds, authentication));
        assertEquals(1, subject.removePhotosFromAlbum(albumId, photoIds, authentication));
        assertTrue(subject.setPhotoAlbumMember(albumId, otherUserId, PhotoAlbumRole.MANAGER, authentication));
        assertFalse(subject.setPhotoAlbumMember(albumId, otherUserId, null, authentication));
        assertTrue(subject.leavePhotoAlbum(albumId, authentication));
    }

    @Test
    void createPhotoAlbumReturnsTheViewOfTheNewAlbum() {
        PhotoAlbumEntity album = album("Summer", user.getId());
        when(libraryService.createAlbum(user, "Summer")).thenReturn(album);
        stubEmptyAlbumView(album);

        PhotoAlbum view = subject.createPhotoAlbum("Summer", authentication);

        assertEquals("Summer", view.name());
        assertTrue(view.isOwner());
        assertEquals(0, view.photoCount());
        assertNull(view.cover());
    }

    @Test
    void renameAndCoverReturnTheUpdatedViewOrNothingWhenTheServiceRefused() {
        PhotoAlbumEntity album = album("Renamed", user.getId());
        UUID refused = UUID.randomUUID();
        UUID photoId = UUID.randomUUID();
        when(libraryService.renameAlbum(user, album.getId(), "Renamed")).thenReturn(Optional.of(album));
        when(libraryService.renameAlbum(user, refused, "Renamed")).thenReturn(Optional.empty());
        when(libraryService.setAlbumCover(user, album.getId(), null)).thenReturn(Optional.of(album));
        when(libraryService.setAlbumCover(user, refused, photoId)).thenReturn(Optional.empty());
        stubEmptyAlbumView(album);

        assertEquals("Renamed", subject.renamePhotoAlbum(album.getId(), "Renamed", authentication).orElseThrow().name());
        assertEquals(Optional.empty(), subject.renamePhotoAlbum(refused, "Renamed", authentication));
        assertEquals(album.getId(), subject.setPhotoAlbumCover(album.getId(), null, authentication).orElseThrow().id());
        assertEquals(Optional.empty(), subject.setPhotoAlbumCover(refused, photoId, authentication));
    }

    @Test
    void setPhotoRootOwnerTreatsAMissingVisibleToAllAsFalseAndReturnsTheRootView() {
        DirectoryEntity directory = DirectoryEntity.builder().name("photos").build();
        directory.setId(UUID.randomUUID());
        PhotoRootEntity root = root(directory.getId(), "anna", user.getId(), false, null);
        when(libraryService.assignRoot(root.getId(), user.getId(), false)).thenReturn(root);
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        when(userRepository.findAllById(Set.of(user.getId()))).thenReturn(List.of(user));
        when(assetRepository.countByPhotoRootEntityId(root.getId())).thenReturn(3L);

        PhotoRoot view = subject.setPhotoRootOwner(root.getId(), user.getId(), null);

        assertEquals(new PhotoRoot(root.getId(), "anna", directory, new ShareableUser(user.getId(), "Anna"),
                false, null, 3), view);
    }

    @Test
    void setPhotoRootOwnerPassesVisibleToAllAndFailsWhenTheDirectoryIsGone() {
        UUID directoryId = UUID.randomUUID();
        PhotoRootEntity root = root(directoryId, "family", null, true, null);
        when(libraryService.assignRoot(root.getId(), null, true)).thenReturn(root);
        when(directoryRepository.findById(directoryId)).thenReturn(Optional.empty());

        UUID rootId = root.getId();
        assertThrows(NoSuchElementException.class, () -> subject.setPhotoRootOwner(rootId, null, true));
    }

    // ---- Photo fields ----------------------------------------------------------------------------

    @Test
    void theScalarPhotoFieldsAreDerivedFromTheRow() {
        PhotoAssetEntity jpeg = asset();
        jpeg.setSize(5_000_000_000L);
        jpeg.setPreviewPath("/cache/preview.jpg");
        jpeg.setTrashedAt(Instant.parse("2024-07-01T12:00:00Z"));
        PhotoAssetEntity heic = asset();
        heic.setPath("/photos/anna/b.HEIC");

        assertEquals("2024-05-17T13:45:10", subject.takenAt(jpeg));
        assertEquals(5_000_000_000d, subject.sizeBytes(jpeg));
        assertTrue(subject.hasPreview(jpeg));
        assertFalse(subject.hasPreview(heic));
        assertTrue(subject.browserDecodable(jpeg));
        assertFalse(subject.browserDecodable(heic));
        assertEquals("2024-07-01T12:00:00Z", subject.trashedAt(jpeg));
        assertNull(subject.trashedAt(heic));
    }

    @Test
    void canDeleteAsksTheAccessServiceForTheCaller() {
        PhotoAssetEntity own = asset();
        PhotoAssetEntity foreign = asset();
        when(accessService.canDelete(own, user, authentication)).thenReturn(true);
        when(accessService.canDelete(foreign, user, authentication)).thenReturn(false);

        assertTrue(subject.canDelete(own, authentication));
        assertFalse(subject.canDelete(foreign, authentication));
    }

    @Test
    void albumsOfAPhotoAreOnlyTheOnesTheCallerMaySee() {
        PhotoAssetEntity photo = asset();
        PhotoAlbumEntity visibleWithPhoto = album("Summer", user.getId());
        PhotoAlbumEntity visibleWithoutPhoto = album("Winter", user.getId());
        UUID hiddenAlbumId = UUID.randomUUID();
        when(albumAssetRepository.findByPhotoAssetEntityId(photo.getId())).thenReturn(List.of(
                PhotoAlbumAssetEntity.builder().photoAlbumEntityId(visibleWithPhoto.getId()).build(),
                PhotoAlbumAssetEntity.builder().photoAlbumEntityId(hiddenAlbumId).build()));
        when(albumRepository.findVisibleTo(user.getId())).thenReturn(List.of(visibleWithPhoto, visibleWithoutPhoto));
        stubEmptyAlbumView(visibleWithPhoto);

        List<PhotoAlbum> albums = subject.albums(photo, authentication);

        assertEquals(1, albums.size());
        assertEquals(visibleWithPhoto.getId(), albums.getFirst().id());
    }

    @Test
    void favoriteMarksTheCallersFavouritesInInputOrder() {
        PhotoAssetEntity liked = asset();
        PhotoAssetEntity plain = asset();
        when(favoriteRepository.findFavoriteIds(user.getId(), List.of(liked.getId(), plain.getId())))
                .thenReturn(List.of(liked.getId()));

        Map<PhotoAssetEntity, Boolean> result = subject.favorite(List.of(liked, plain), authentication);

        assertEquals(List.of(liked, plain), List.copyOf(result.keySet()));
        assertEquals(true, result.get(liked));
        assertEquals(false, result.get(plain));
    }

    @Test
    void placeResolvesEachPhotosPlaceWithOneLookup() {
        PhotoPlaceEntity amsterdam = PhotoPlaceEntity.builder().name("Amsterdam").build();
        amsterdam.setId(UUID.randomUUID());
        PhotoAssetEntity first = asset();
        first.setPhotoPlaceEntityId(amsterdam.getId());
        PhotoAssetEntity second = asset();
        second.setPhotoPlaceEntityId(amsterdam.getId());
        PhotoAssetEntity nowhere = asset();
        when(placeRepository.findAllById(Set.of(amsterdam.getId()))).thenReturn(List.of(amsterdam));

        Map<PhotoAssetEntity, PhotoPlaceEntity> result = subject.place(List.of(first, second, nowhere));

        assertSame(amsterdam, result.get(first));
        assertSame(amsterdam, result.get(second));
        assertTrue(result.containsKey(nowhere));
        assertNull(result.get(nowhere));
    }

    @Test
    void placeWithoutAnyGeotaggedPhotoQueriesNothing() {
        PhotoAssetEntity nowhere = asset();

        Map<PhotoAssetEntity, PhotoPlaceEntity> result = subject.place(List.of(nowhere));

        assertNull(result.get(nowhere));
        verifyNoInteractions(placeRepository);
    }

    @Test
    void nodeUrlLooksEachDirectoryUpOnceAndIsBlankForAMissingDirectory() {
        DirectoryEntity directory = DirectoryEntity.builder().name("photos").build();
        directory.setId(UUID.randomUUID());
        UUID goneDirectoryId = UUID.randomUUID();
        PhotoAssetEntity first = asset();
        first.setDirectoryEntityId(directory.getId());
        PhotoAssetEntity second = asset();
        second.setDirectoryEntityId(directory.getId());
        PhotoAssetEntity orphan = asset();
        orphan.setDirectoryEntityId(goneDirectoryId);
        when(directoryRepository.findById(directory.getId())).thenReturn(Optional.of(directory));
        when(directoryRepository.findById(goneDirectoryId)).thenReturn(Optional.empty());
        when(storeResolver.servingNode(directory))
                .thenReturn(NodeEntity.builder().name("node-a").url("https://a.example").build());

        Map<PhotoAssetEntity, String> result = subject.nodeUrl(List.of(first, second, orphan));

        assertEquals("https://a.example", result.get(first));
        assertEquals("https://a.example", result.get(second));
        assertEquals("", result.get(orphan));
        verify(directoryRepository, times(1)).findById(directory.getId());
        verify(storeResolver, times(1)).servingNode(directory);
    }

    @Test
    void mediaFileIdIsOnlyLookedUpForVideos() {
        PhotoAssetEntity still = asset();
        PhotoAssetEntity video = asset();
        video.setKind(PhotoKind.VIDEO);
        PhotoAssetEntity unprobedVideo = asset();
        unprobedVideo.setKind(PhotoKind.VIDEO);
        MediaFileEntity mediaFile = MediaFileEntity.builder().photoAssetEntityId(video.getId()).build();
        mediaFile.setId(UUID.randomUUID());
        // A second media file for the same video must not blow up the mapping; the first wins.
        MediaFileEntity duplicate = MediaFileEntity.builder().photoAssetEntityId(video.getId()).build();
        duplicate.setId(UUID.randomUUID());
        when(mediaFileRepository.findByPhotoAssetEntityIdIn(List.of(video.getId(), unprobedVideo.getId())))
                .thenReturn(List.of(mediaFile, duplicate));

        Map<PhotoAssetEntity, UUID> result = subject.mediaFileId(List.of(still, video, unprobedVideo));

        assertEquals(mediaFile.getId(), result.get(video));
        assertNull(result.get(still));
        assertNull(result.get(unprobedVideo));
        assertEquals(3, result.size());
    }

    @Test
    void mediaFileIdWithoutVideosQueriesNothing() {
        PhotoAssetEntity still = asset();

        assertNull(subject.mediaFileId(List.of(still)).get(still));
        verifyNoInteractions(mediaFileRepository);
    }

    @Test
    void uploadedByResolvesTheUploaderAndIsNullForScannedPhotos() {
        UserEntity bob = user("Bob");
        PhotoAssetEntity uploaded = asset();
        uploaded.setUploadedByUserEntityId(bob.getId());
        PhotoAssetEntity scanned = asset();
        when(userRepository.findAllById(Set.of(bob.getId()))).thenReturn(List.of(bob));

        Map<PhotoAssetEntity, ShareableUser> result = subject.uploadedBy(List.of(uploaded, scanned));

        assertEquals(new ShareableUser(bob.getId(), "Bob"), result.get(uploaded));
        assertNull(result.get(scanned));
    }

    @Test
    void uploadedByWithoutAnyUploaderQueriesNothing() {
        PhotoAssetEntity scanned = asset();

        assertNull(subject.uploadedBy(List.of(scanned)).get(scanned));
        verifyNoInteractions(userRepository);
    }
}
