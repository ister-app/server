package app.ister.core.service;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAlbumMemberEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAlbumMemberRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.UserRepository;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoAccessServiceTest {

    @InjectMocks
    private PhotoAccessService subject;

    @Mock
    private PhotoAssetRepository photoAssetRepository;
    @Mock
    private PhotoRootRepository photoRootRepository;
    @Mock
    private PhotoAlbumRepository photoAlbumRepository;
    @Mock
    private PhotoAlbumMemberRepository photoAlbumMemberRepository;
    @Mock
    private PhotoAlbumAssetRepository photoAlbumAssetRepository;
    @Mock
    private MediaFileRepository mediaFileRepository;
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private UserRepository userRepository;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private Authentication authentication;

    private UserEntity user;
    private UUID otherUserId;
    private UUID directoryId;

    @BeforeEach
    void setUp() {
        user = UserEntity.builder().id(UUID.randomUUID()).externalId("ext-1").build();
        otherUserId = UUID.randomUUID();
        directoryId = UUID.randomUUID();
        lenient().when(authentication.getName()).thenReturn("ext-1");
    }

    private void knownUser() {
        when(userRepository.findByExternalId("ext-1")).thenReturn(Optional.of(user));
    }

    private PhotoRootEntity root(UUID ownerId, boolean visibleToAll, UUID albumId) {
        PhotoRootEntity root = PhotoRootEntity.builder().id(UUID.randomUUID()).directoryEntityId(directoryId)
                .name("root").ownerUserEntityId(ownerId).visibleToAll(visibleToAll).photoAlbumEntityId(albumId).build();
        when(photoRootRepository.findById(root.getId())).thenReturn(Optional.of(root));
        return root;
    }

    private PhotoAssetEntity assetIn(UUID rootId) {
        return PhotoAssetEntity.builder().id(UUID.randomUUID()).photoRootEntityId(rootId)
                .directoryEntityId(directoryId).build();
    }

    private LibraryEntity libraryOfDirectory() {
        LibraryEntity library = LibraryEntity.builder().id(UUID.randomUUID()).libraryType(LibraryType.PHOTO).build();
        when(directoryRepository.findById(directoryId))
                .thenReturn(Optional.of(DirectoryEntity.builder().id(directoryId).libraryEntity(library).build()));
        return library;
    }

    private PhotoAlbumEntity album(UUID ownerId) {
        return PhotoAlbumEntity.builder().id(UUID.randomUUID()).ownerUserEntityId(ownerId).name("Album").build();
    }

    private void member(PhotoAlbumEntity album, PhotoAlbumRole role) {
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), user.getId()))
                .thenReturn(Optional.of(PhotoAlbumMemberEntity.builder()
                        .photoAlbumEntityId(album.getId()).userEntityId(user.getId()).role(role).build()));
    }

    // --- userOf ---

    @Test
    void userOfLooksTheCallerUpByExternalId() {
        knownUser();

        assertEquals(Optional.of(user), subject.userOf(authentication));
    }

    // --- canView ---

    @Test
    void theOwnerOfTheRootSeesThePhoto() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(user.getId(), false, null).getId());

        assertTrue(subject.canView(asset, authentication));
        // The owner needs neither library access nor an album.
        verifyNoInteractions(libraryAccessService, photoAlbumAssetRepository, directoryRepository);
    }

    @Test
    void aCallerWithoutAUserRowSeesNothing() {
        when(userRepository.findByExternalId("ext-1")).thenReturn(Optional.empty());
        PhotoAssetEntity asset = assetIn(UUID.randomUUID());

        assertFalse(subject.canView(asset, authentication));
        verifyNoInteractions(photoRootRepository, photoAlbumAssetRepository);
    }

    @Test
    void anUnknownAssetIdIsNotVisible() {
        UUID assetId = UUID.randomUUID();
        when(photoAssetRepository.findById(assetId)).thenReturn(Optional.empty());

        assertFalse(subject.canView(assetId, authentication));
        verifyNoInteractions(userRepository);
    }

    @Test
    void canViewByIdAppliesTheSameRulesAsByEntity() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(user.getId(), false, null).getId());
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.of(asset));

        assertTrue(subject.canView(asset.getId(), authentication));
    }

    @Test
    void aRootSharedWithAllIsVisibleToWhoeverHasLibraryAccess() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(null, true, null).getId());
        LibraryEntity library = libraryOfDirectory();
        when(libraryAccessService.canAccess(library, authentication)).thenReturn(true);

        assertTrue(subject.canView(asset, authentication));
        verifyNoInteractions(photoAlbumAssetRepository);
    }

    @Test
    void aRootSharedWithAllIsNotVisibleWithoutLibraryAccess() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(null, true, null).getId());
        LibraryEntity library = libraryOfDirectory();
        when(libraryAccessService.canAccess(library, authentication)).thenReturn(false);
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(false);

        assertFalse(subject.canView(asset, authentication));
    }

    @Test
    void aRootSharedWithAllWhoseDirectoryIsGoneIsNotVisible() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(null, true, null).getId());
        when(directoryRepository.findById(directoryId)).thenReturn(Optional.empty());
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(false);

        assertFalse(subject.canView(asset, authentication));
        verifyNoInteractions(libraryAccessService);
    }

    @Test
    void someoneElsesPrivateRootIsNotVisibleAndAnAdminGetsNoBypass() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(otherUserId, false, null).getId());
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(false);

        assertFalse(subject.canView(asset, authentication));
        // Neither the admin role nor library access is even asked for a private root.
        verifyNoInteractions(libraryAccessService);
    }

    @Test
    void someoneElsesPhotoIsVisibleThroughAnAlbumTheCallerIsIn() {
        knownUser();
        PhotoAssetEntity asset = assetIn(root(otherUserId, false, null).getId());
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(true);

        assertTrue(subject.canView(asset, authentication));
    }

    @Test
    void aPhotoWhoseRootIsGoneIsOnlyVisibleThroughAnAlbum() {
        knownUser();
        PhotoAssetEntity asset = assetIn(UUID.randomUUID());
        when(photoRootRepository.findById(asset.getPhotoRootEntityId())).thenReturn(Optional.empty());
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(true);

        assertTrue(subject.canView(asset, authentication));
    }

    @Test
    void theClipOfALivePhotoIsSeenThroughItsStill() {
        knownUser();
        PhotoAssetEntity still = assetIn(root(user.getId(), false, null).getId());
        // The clip itself sits in a root the caller has nothing to do with.
        PhotoAssetEntity clip = assetIn(UUID.randomUUID());
        clip.setLiveParentId(still.getId());
        when(photoAssetRepository.findById(still.getId())).thenReturn(Optional.of(still));

        assertTrue(subject.canView(clip, authentication));
        verify(photoRootRepository, never()).findById(clip.getPhotoRootEntityId());
    }

    @Test
    void theClipOfALivePhotoFollowsItsStillEvenWhenTheStillIsDenied() {
        knownUser();
        PhotoAssetEntity still = assetIn(root(otherUserId, false, null).getId());
        // The caller owns the clip's root, but that does not count: the still decides.
        PhotoAssetEntity clip = assetIn(UUID.randomUUID());
        clip.setLiveParentId(still.getId());
        when(photoAssetRepository.findById(still.getId())).thenReturn(Optional.of(still));
        when(photoAlbumAssetRepository.visibleThroughAlbum(still.getId(), user.getId())).thenReturn(false);

        assertFalse(subject.canView(clip, authentication));
        verify(photoAlbumAssetRepository, never()).visibleThroughAlbum(clip.getId(), user.getId());
    }

    @Test
    void aClipWhoseStillIsGoneIsNotVisible() {
        knownUser();
        PhotoAssetEntity clip = assetIn(UUID.randomUUID());
        clip.setLiveParentId(UUID.randomUUID());
        when(photoAssetRepository.findById(clip.getLiveParentId())).thenReturn(Optional.empty());

        assertFalse(subject.canView(clip, authentication));
        verifyNoInteractions(photoRootRepository, photoAlbumAssetRepository);
    }

    // --- canViewMediaFile ---

    @Test
    void canViewMediaFileIsEmptyForANonPhotoMediaFile() {
        UUID mediaFileId = UUID.randomUUID();
        when(mediaFileRepository.findPhotoAssetIdById(mediaFileId)).thenReturn(Optional.empty());

        assertEquals(Optional.empty(), subject.canViewMediaFile(mediaFileId, authentication));
        verifyNoInteractions(photoAssetRepository, userRepository);
    }

    @Test
    void canViewMediaFileAllowsThePhotoVideoOfTheOwner() {
        knownUser();
        UUID mediaFileId = UUID.randomUUID();
        PhotoAssetEntity asset = assetIn(root(user.getId(), false, null).getId());
        when(mediaFileRepository.findPhotoAssetIdById(mediaFileId)).thenReturn(Optional.of(asset.getId()));
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.of(asset));

        assertEquals(Optional.of(true), subject.canViewMediaFile(mediaFileId, authentication));
    }

    @Test
    void canViewMediaFileDeniesAPhotoVideoOfSomeoneElseRatherThanLeavingItToTheLibraryCheck() {
        knownUser();
        UUID mediaFileId = UUID.randomUUID();
        PhotoAssetEntity asset = assetIn(root(otherUserId, false, null).getId());
        when(mediaFileRepository.findPhotoAssetIdById(mediaFileId)).thenReturn(Optional.of(asset.getId()));
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.of(asset));
        when(photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), user.getId())).thenReturn(false);

        assertEquals(Optional.of(false), subject.canViewMediaFile(mediaFileId, authentication));
    }

    @Test
    void canViewMediaFileDeniesWhenThePhotoRowIsGone() {
        UUID mediaFileId = UUID.randomUUID();
        UUID assetId = UUID.randomUUID();
        when(mediaFileRepository.findPhotoAssetIdById(mediaFileId)).thenReturn(Optional.of(assetId));
        when(photoAssetRepository.findById(assetId)).thenReturn(Optional.empty());

        assertEquals(Optional.of(false), subject.canViewMediaFile(mediaFileId, authentication));
    }

    // --- canDelete ---

    @Test
    void nobodyDeletesAPhotoWithoutARoot() {
        PhotoAssetEntity asset = assetIn(UUID.randomUUID());
        when(photoRootRepository.findById(asset.getPhotoRootEntityId())).thenReturn(Optional.empty());

        assertFalse(subject.canDelete(asset, user, authentication));
    }

    @Test
    void theOwnerOfTheRootMayDelete() {
        PhotoAssetEntity asset = assetIn(root(user.getId(), false, null).getId());

        assertTrue(subject.canDelete(asset, user, authentication));
        verifyNoInteractions(libraryAccessService, photoAlbumRepository);
    }

    @Test
    void anAdminMayNotDeleteFromSomeoneElsesPrivateRoot() {
        PhotoAssetEntity asset = assetIn(root(otherUserId, false, null).getId());

        assertFalse(subject.canDelete(asset, user, authentication));
        // The admin role only counts in a root shared with everybody.
        verify(libraryAccessService, never()).isAdmin(any());
    }

    @Test
    void inARootSharedWithAllOnlyAnAdminMayDelete() {
        PhotoAssetEntity asset = assetIn(root(null, true, null).getId());
        when(libraryAccessService.isAdmin(authentication)).thenReturn(true, false);

        assertTrue(subject.canDelete(asset, user, authentication));
        assertFalse(subject.canDelete(asset, user, authentication));
    }

    @Test
    void inAnAlbumFolderTheUploaderMayDeleteTheirOwnPhoto() {
        PhotoAssetEntity asset = assetIn(root(null, false, UUID.randomUUID()).getId());
        asset.setUploadedByUserEntityId(user.getId());

        assertTrue(subject.canDelete(asset, user, authentication));
        verifyNoInteractions(photoAlbumRepository);
    }

    @Test
    void inAnAlbumFolderTheAlbumOwnerMayDeleteAnybodysPhoto() {
        PhotoAlbumEntity album = album(user.getId());
        when(photoAlbumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        PhotoAssetEntity asset = assetIn(root(null, false, album.getId()).getId());
        asset.setUploadedByUserEntityId(otherUserId);

        assertTrue(subject.canDelete(asset, user, authentication));
    }

    @Test
    void inAnAlbumFolderAManagerMayDeleteButAContributorMayNot() {
        PhotoAlbumEntity album = album(otherUserId);
        when(photoAlbumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        PhotoAssetEntity asset = assetIn(root(null, false, album.getId()).getId());
        asset.setUploadedByUserEntityId(otherUserId);

        member(album, PhotoAlbumRole.MANAGER);
        assertTrue(subject.canDelete(asset, user, authentication));

        member(album, PhotoAlbumRole.CONTRIBUTOR);
        assertFalse(subject.canDelete(asset, user, authentication));
    }

    @Test
    void inAnAlbumFolderANonMemberMayNotDeleteEvenAsAdminOfASharedRoot() {
        PhotoAlbumEntity album = album(otherUserId);
        when(photoAlbumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), user.getId()))
                .thenReturn(Optional.empty());
        PhotoAssetEntity asset = assetIn(root(null, true, album.getId()).getId());

        assertFalse(subject.canDelete(asset, user, authentication));
        verifyNoInteractions(libraryAccessService);
    }

    @Test
    void inAnAlbumFolderWhoseAlbumIsGoneOnlyTheUploaderIsLeft() {
        UUID albumId = UUID.randomUUID();
        when(photoAlbumRepository.findById(albumId)).thenReturn(Optional.empty());
        PhotoAssetEntity asset = assetIn(root(null, false, albumId).getId());

        assertFalse(subject.canDelete(asset, user, authentication));
    }

    // --- albumAccess ---

    @Test
    void theAlbumOwnerMayDoEverythingWithoutBeingAMember() {
        PhotoAlbumEntity album = album(user.getId());

        PhotoAccessService.AlbumAccess access = subject.albumAccess(album, user).orElseThrow();

        assertTrue(access.owner());
        assertTrue(access.canContribute());
        assertTrue(access.canManage());
        verifyNoInteractions(photoAlbumMemberRepository);
    }

    @Test
    void aViewerMayNeitherContributeNorManage() {
        PhotoAlbumEntity album = album(otherUserId);
        member(album, PhotoAlbumRole.VIEWER);

        PhotoAccessService.AlbumAccess access = subject.albumAccess(album, user).orElseThrow();

        assertFalse(access.owner());
        assertEquals(PhotoAlbumRole.VIEWER, access.role());
        assertFalse(access.canContribute());
        assertFalse(access.canManage());
    }

    @Test
    void aContributorMayContributeButNotManage() {
        PhotoAlbumEntity album = album(otherUserId);
        member(album, PhotoAlbumRole.CONTRIBUTOR);

        PhotoAccessService.AlbumAccess access = subject.albumAccess(album, user).orElseThrow();

        assertFalse(access.owner());
        assertTrue(access.canContribute());
        assertFalse(access.canManage());
    }

    @Test
    void aManagerMemberMayManageWithoutBeingTheOwner() {
        PhotoAlbumEntity album = album(otherUserId);
        member(album, PhotoAlbumRole.MANAGER);

        PhotoAccessService.AlbumAccess access = subject.albumAccess(album, user).orElseThrow();

        assertFalse(access.owner());
        assertTrue(access.canContribute());
        assertTrue(access.canManage());
    }

    @Test
    void someoneWhoIsNoMemberHasNoAlbumAccess() {
        PhotoAlbumEntity album = album(otherUserId);
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), user.getId()))
                .thenReturn(Optional.empty());

        assertTrue(subject.albumAccess(album, user).isEmpty());
    }

    @Test
    void albumAccessByIdResolvesTheAlbumFirst() {
        PhotoAlbumEntity album = album(otherUserId);
        when(photoAlbumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        member(album, PhotoAlbumRole.CONTRIBUTOR);

        assertEquals(Optional.of(new PhotoAccessService.AlbumAccess(false, PhotoAlbumRole.CONTRIBUTOR)),
                subject.albumAccess(album.getId(), user));
    }

    @Test
    void albumAccessByIdIsEmptyForAnUnknownAlbum() {
        UUID albumId = UUID.randomUUID();
        when(photoAlbumRepository.findById(albumId)).thenReturn(Optional.empty());

        assertTrue(subject.albumAccess(albumId, user).isEmpty());
        verifyNoInteractions(photoAlbumMemberRepository);
    }
}
