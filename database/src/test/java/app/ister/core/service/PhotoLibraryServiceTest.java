package app.ister.core.service;

import app.ister.core.entity.PhotoAlbumAssetEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAlbumMemberEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.photos.PhotoFilter;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAlbumMemberRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoFavoriteRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.UserRepository;
import app.ister.core.service.PhotoAccessService.AlbumAccess;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.security.core.Authentication;

import java.time.Instant;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.lenient;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.verifyNoMoreInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoLibraryServiceTest {

    private static final AlbumAccess OWNER = new AlbumAccess(true, PhotoAlbumRole.MANAGER);
    private static final AlbumAccess MANAGER = new AlbumAccess(false, PhotoAlbumRole.MANAGER);
    private static final AlbumAccess CONTRIBUTOR = new AlbumAccess(false, PhotoAlbumRole.CONTRIBUTOR);
    private static final AlbumAccess VIEWER = new AlbumAccess(false, PhotoAlbumRole.VIEWER);

    @InjectMocks
    private PhotoLibraryService subject;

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
    private PhotoFavoriteRepository photoFavoriteRepository;
    @Mock
    private UserRepository userRepository;
    @Mock
    private PhotoAccessService photoAccessService;
    @Mock
    private PhotoQueryService photoQueryService;
    @Mock
    private Authentication authentication;

    private UserEntity user;
    private UUID otherUserId;

    @BeforeEach
    void setUp() {
        user = UserEntity.builder().id(UUID.randomUUID()).externalId("ext-1").build();
        otherUserId = UUID.randomUUID();
        lenient().when(photoAssetRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));
        lenient().when(photoAlbumRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));
        lenient().when(photoRootRepository.save(any())).thenAnswer(inv -> inv.getArgument(0));
    }

    private PhotoAlbumEntity album(UUID ownerId) {
        PhotoAlbumEntity album = PhotoAlbumEntity.builder().id(UUID.randomUUID())
                .ownerUserEntityId(ownerId).name("Album").build();
        lenient().when(photoAlbumRepository.findById(album.getId())).thenReturn(Optional.of(album));
        return album;
    }

    /** An album found by id in which the caller has the given access (null = none). */
    private PhotoAlbumEntity albumWithAccess(AlbumAccess access) {
        PhotoAlbumEntity album = album(access != null && access.owner() ? user.getId() : otherUserId);
        when(photoAccessService.albumAccess(album, user)).thenReturn(Optional.ofNullable(access));
        return album;
    }

    private static PhotoAssetEntity asset(UUID rootId) {
        return PhotoAssetEntity.builder().id(UUID.randomUUID()).photoRootEntityId(rootId).build();
    }

    private static PhotoAssetEntity trashedAsset(UUID trashedBy) {
        PhotoAssetEntity asset = asset(UUID.randomUUID());
        asset.setTrashedAt(Instant.parse("2026-11-01T10:00:00Z"));
        asset.setTrashedByUserEntityId(trashedBy);
        return asset;
    }

    private static PhotoAlbumAssetEntity link(UUID albumId, UUID assetId, UUID addedBy) {
        return PhotoAlbumAssetEntity.builder().id(UUID.randomUUID()).photoAlbumEntityId(albumId)
                .photoAssetEntityId(assetId).addedByUserEntityId(addedBy).build();
    }

    private static PhotoRootEntity albumRoot(UUID albumId) {
        return PhotoRootEntity.builder().id(UUID.randomUUID()).name("albums/x").photoAlbumEntityId(albumId).build();
    }

    private static void assertTrashedBy(PhotoAssetEntity asset, UserEntity by) {
        assertNotNull(asset.getTrashedAt());
        assertEquals(by.getId(), asset.getTrashedByUserEntityId());
    }

    // --- createAlbum / renameAlbum ---

    @Test
    void createAlbumBelongsToTheCallerAndStripsTheName() {
        PhotoAlbumEntity created = subject.createAlbum(user, "  Summer 2026 ");

        assertEquals(user.getId(), created.getOwnerUserEntityId());
        assertEquals("Summer 2026", created.getName());
        verify(photoAlbumRepository).save(created);
    }

    @Test
    void createAlbumRejectsAMissingOrBlankName() {
        assertThrows(IllegalArgumentException.class, () -> subject.createAlbum(user, null));
        assertThrows(IllegalArgumentException.class, () -> subject.createAlbum(user, "   "));
        verifyNoInteractions(photoAlbumRepository);
    }

    @Test
    void createAlbumCutsANameOffAtTwoHundredCharacters() {
        PhotoAlbumEntity created = subject.createAlbum(user, "x".repeat(250));

        assertEquals("x".repeat(200), created.getName());
    }

    @Test
    void aManagerRenamesAnAlbum() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);

        Optional<PhotoAlbumEntity> renamed = subject.renameAlbum(user, album.getId(), " Winter ");

        assertEquals("Winter", renamed.orElseThrow().getName());
        verify(photoAlbumRepository).save(album);
    }

    @Test
    void aContributorCannotRenameAnAlbum() {
        PhotoAlbumEntity album = albumWithAccess(CONTRIBUTOR);

        assertTrue(subject.renameAlbum(user, album.getId(), "Winter").isEmpty());
        assertEquals("Album", album.getName());
        verify(photoAlbumRepository, never()).save(any());
    }

    @Test
    void renamingAnUnknownAlbumLooksLikeADeniedOne() {
        UUID albumId = UUID.randomUUID();
        when(photoAlbumRepository.findById(albumId)).thenReturn(Optional.empty());

        assertTrue(subject.renameAlbum(user, albumId, "Winter").isEmpty());
        verifyNoInteractions(photoAccessService);
    }

    @Test
    void renamingToABlankNameIsRejected() {
        PhotoAlbumEntity album = albumWithAccess(OWNER);
        UUID albumId = album.getId();

        assertThrows(IllegalArgumentException.class, () -> subject.renameAlbum(user, albumId, " "));
        assertEquals("Album", album.getName());
    }

    // --- deleteAlbum ---

    @Test
    void onlyTheOwnerDeletesAnAlbumNotEvenAManager() {
        PhotoAlbumEntity album = album(otherUserId);

        assertFalse(subject.deleteAlbum(user, album.getId()));
        verify(photoAlbumRepository, never()).delete(any());
        // Being a manager is not even looked at.
        verifyNoInteractions(photoAccessService, photoRootRepository);
    }

    @Test
    void deletingAnUnknownAlbumReturnsFalse() {
        UUID albumId = UUID.randomUUID();
        when(photoAlbumRepository.findById(albumId)).thenReturn(Optional.empty());

        assertFalse(subject.deleteAlbum(user, albumId));
    }

    @Test
    void deletingAnAlbumWithoutAFolderLeavesItsReferencedPhotosAlone() {
        PhotoAlbumEntity album = album(user.getId());
        when(photoRootRepository.findByPhotoAlbumEntityId(album.getId())).thenReturn(List.of());

        assertTrue(subject.deleteAlbum(user, album.getId()));

        verify(photoAlbumRepository).delete(album);
        verifyNoInteractions(photoQueryService, photoAssetRepository);
    }

    @Test
    void deletingAnAlbumTrashesOnlyThePhotosLivingInItsOwnFolder() {
        PhotoAlbumEntity album = album(user.getId());
        PhotoRootEntity root = albumRoot(album.getId());
        when(photoRootRepository.findByPhotoAlbumEntityId(album.getId())).thenReturn(List.of(root));
        PhotoAssetEntity inFolder = asset(root.getId());
        PhotoAssetEntity referenced = asset(UUID.randomUUID());
        PhotoAssetEntity alreadyTrashed = asset(root.getId());
        Instant earlier = Instant.parse("2026-11-01T10:00:00Z");
        alreadyTrashed.setTrashedAt(earlier);
        alreadyTrashed.setTrashedByUserEntityId(otherUserId);
        when(photoQueryService.newest(PhotoFilter.album(album.getId()), Integer.MAX_VALUE, null, Optional.empty()))
                .thenReturn(List.of(inFolder, referenced, alreadyTrashed));

        assertTrue(subject.deleteAlbum(user, album.getId()));

        assertTrashedBy(inFolder, user);
        assertNull(referenced.getTrashedAt());
        // Who trashed it first, and when, is kept.
        assertEquals(earlier, alreadyTrashed.getTrashedAt());
        assertEquals(otherUserId, alreadyTrashed.getTrashedByUserEntityId());
        verify(photoAssetRepository).save(inFolder);
        verifyNoMoreInteractions(photoAssetRepository);
        verify(photoAlbumRepository).delete(album);
    }

    // --- setAlbumCover ---

    @Test
    void aPhotoOfTheAlbumBecomesItsCover() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);
        UUID assetId = UUID.randomUUID();
        when(photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityId(album.getId(), assetId))
                .thenReturn(Optional.of(link(album.getId(), assetId, user.getId())));

        assertEquals(assetId, subject.setAlbumCover(user, album.getId(), assetId).orElseThrow().getCoverAssetId());
    }

    @Test
    void aPhotoThatIsNotInTheAlbumResetsTheCover() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);
        album.setCoverAssetId(UUID.randomUUID());
        UUID assetId = UUID.randomUUID();
        when(photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityId(album.getId(), assetId))
                .thenReturn(Optional.empty());

        assertNull(subject.setAlbumCover(user, album.getId(), assetId).orElseThrow().getCoverAssetId());
    }

    @Test
    void aNullCoverGoesBackToTheNewestPhoto() {
        PhotoAlbumEntity album = albumWithAccess(OWNER);
        album.setCoverAssetId(UUID.randomUUID());

        assertNull(subject.setAlbumCover(user, album.getId(), null).orElseThrow().getCoverAssetId());
        verifyNoInteractions(photoAlbumAssetRepository);
    }

    @Test
    void aViewerCannotSetTheCover() {
        PhotoAlbumEntity album = albumWithAccess(VIEWER);

        assertTrue(subject.setAlbumCover(user, album.getId(), UUID.randomUUID()).isEmpty());
        assertNull(album.getCoverAssetId());
        verify(photoAlbumRepository, never()).save(any());
    }

    // --- addToAlbum ---

    @Test
    void addingNeedsContributorRights() {
        UUID albumId = UUID.randomUUID();
        List<UUID> ids = List.of(UUID.randomUUID());
        when(photoAccessService.albumAccess(albumId, user)).thenReturn(Optional.of(VIEWER)).thenReturn(Optional.empty());

        assertEquals(0, subject.addToAlbum(user, authentication, albumId, ids));
        assertEquals(0, subject.addToAlbum(user, authentication, albumId, ids));
        verifyNoInteractions(photoAlbumAssetRepository, photoAssetRepository);
    }

    @Test
    void addingSkipsWhatIsAlreadyThereTrashedAClipOrNotVisible() {
        UUID albumId = UUID.randomUUID();
        PhotoAssetEntity fresh = asset(UUID.randomUUID());
        PhotoAssetEntity present = asset(UUID.randomUUID());
        PhotoAssetEntity trashed = trashedAsset(user.getId());
        PhotoAssetEntity clip = asset(UUID.randomUUID());
        clip.setLiveParentId(fresh.getId());
        PhotoAssetEntity invisible = asset(UUID.randomUUID());
        List<UUID> ids = List.of(fresh.getId(), present.getId(), trashed.getId(), clip.getId(), invisible.getId());
        when(photoAccessService.albumAccess(albumId, user)).thenReturn(Optional.of(CONTRIBUTOR));
        when(photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(albumId, ids))
                .thenReturn(List.of(link(albumId, present.getId(), otherUserId)));
        when(photoAssetRepository.findAllById(ids)).thenReturn(List.of(fresh, present, trashed, clip, invisible));
        when(photoAccessService.canView(fresh, authentication)).thenReturn(true);
        when(photoAccessService.canView(invisible, authentication)).thenReturn(false);

        assertEquals(1, subject.addToAlbum(user, authentication, albumId, ids));

        verify(photoAlbumAssetRepository).insertIfAbsent(albumId, fresh.getId(), user.getId());
        verify(photoAlbumAssetRepository, never()).insertIfAbsent(albumId, present.getId(), user.getId());
        verify(photoAlbumAssetRepository, never()).insertIfAbsent(albumId, trashed.getId(), user.getId());
        verify(photoAlbumAssetRepository, never()).insertIfAbsent(albumId, clip.getId(), user.getId());
        verify(photoAlbumAssetRepository, never()).insertIfAbsent(albumId, invisible.getId(), user.getId());
    }

    // --- removeFromAlbum ---

    @Test
    void removingNeedsContributorRights() {
        UUID albumId = UUID.randomUUID();
        List<UUID> ids = List.of(UUID.randomUUID());
        when(photoAccessService.albumAccess(albumId, user)).thenReturn(Optional.empty()).thenReturn(Optional.of(VIEWER));

        assertEquals(0, subject.removeFromAlbum(user, albumId, ids));
        assertEquals(0, subject.removeFromAlbum(user, albumId, ids));
        verifyNoInteractions(photoAlbumAssetRepository, photoRootRepository);
    }

    @Test
    void aContributorOnlyRemovesWhatTheyAddedThemselves() {
        UUID albumId = UUID.randomUUID();
        PhotoAssetEntity mine = asset(UUID.randomUUID());
        PhotoAssetEntity theirs = asset(UUID.randomUUID());
        List<UUID> ids = List.of(mine.getId(), theirs.getId());
        PhotoAlbumAssetEntity myLink = link(albumId, mine.getId(), user.getId());
        PhotoAlbumAssetEntity theirLink = link(albumId, theirs.getId(), otherUserId);
        when(photoAccessService.albumAccess(albumId, user)).thenReturn(Optional.of(CONTRIBUTOR));
        when(photoRootRepository.findByPhotoAlbumEntityId(albumId)).thenReturn(List.of());
        when(photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(albumId, ids))
                .thenReturn(List.of(myLink, theirLink));
        when(photoAssetRepository.findById(mine.getId())).thenReturn(Optional.of(mine));

        assertEquals(1, subject.removeFromAlbum(user, albumId, ids));

        verify(photoAlbumAssetRepository).delete(myLink);
        verify(photoAlbumAssetRepository, never()).delete(theirLink);
        assertNull(mine.getTrashedAt());
    }

    @Test
    void aManagerRemovesAnybodysPhotosAndAlbumFolderPhotosGoToTheTrash() {
        UUID albumId = UUID.randomUUID();
        PhotoRootEntity root = albumRoot(albumId);
        PhotoAssetEntity referenced = asset(UUID.randomUUID());
        PhotoAssetEntity inFolder = asset(root.getId());
        UUID vanishedAssetId = UUID.randomUUID();
        List<UUID> ids = List.of(referenced.getId(), inFolder.getId(), vanishedAssetId);
        PhotoAlbumAssetEntity referencedLink = link(albumId, referenced.getId(), otherUserId);
        PhotoAlbumAssetEntity folderLink = link(albumId, inFolder.getId(), otherUserId);
        PhotoAlbumAssetEntity danglingLink = link(albumId, vanishedAssetId, null);
        when(photoAccessService.albumAccess(albumId, user)).thenReturn(Optional.of(MANAGER));
        when(photoRootRepository.findByPhotoAlbumEntityId(albumId)).thenReturn(List.of(root));
        when(photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(albumId, ids))
                .thenReturn(List.of(referencedLink, folderLink, danglingLink));
        when(photoAssetRepository.findById(referenced.getId())).thenReturn(Optional.of(referenced));
        when(photoAssetRepository.findById(inFolder.getId())).thenReturn(Optional.of(inFolder));
        when(photoAssetRepository.findById(vanishedAssetId)).thenReturn(Optional.empty());

        assertEquals(3, subject.removeFromAlbum(user, albumId, ids));

        // Referenced: only the link goes. In the album's own folder: trashed, link kept.
        verify(photoAlbumAssetRepository).delete(referencedLink);
        verify(photoAlbumAssetRepository).delete(danglingLink);
        verify(photoAlbumAssetRepository, never()).delete(folderLink);
        assertNull(referenced.getTrashedAt());
        assertTrashedBy(inFolder, user);
        verify(photoAssetRepository).save(inFolder);
    }

    // --- setMember / leaveAlbum ---

    @Test
    void aNonManagerCannotChangeMembers() {
        PhotoAlbumEntity album = albumWithAccess(CONTRIBUTOR);

        assertFalse(subject.setMember(user, album.getId(), UUID.randomUUID(), PhotoAlbumRole.VIEWER));
        verifyNoInteractions(userRepository, photoAlbumMemberRepository);
    }

    @Test
    void theOwnerCannotBeGivenARole() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);

        assertFalse(subject.setMember(user, album.getId(), album.getOwnerUserEntityId(), PhotoAlbumRole.VIEWER));
        verifyNoInteractions(userRepository, photoAlbumMemberRepository);
    }

    @Test
    void anUnknownUserCannotBecomeAMember() {
        PhotoAlbumEntity album = albumWithAccess(OWNER);
        UUID ghost = UUID.randomUUID();
        when(userRepository.existsById(ghost)).thenReturn(false);

        assertFalse(subject.setMember(user, album.getId(), ghost, PhotoAlbumRole.VIEWER));
        verifyNoInteractions(photoAlbumMemberRepository);
    }

    @Test
    void aNewMemberIsSavedWithTheirRole() {
        PhotoAlbumEntity album = albumWithAccess(OWNER);
        UUID memberId = UUID.randomUUID();
        when(userRepository.existsById(memberId)).thenReturn(true);
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), memberId))
                .thenReturn(Optional.empty());

        assertTrue(subject.setMember(user, album.getId(), memberId, PhotoAlbumRole.CONTRIBUTOR));

        ArgumentCaptor<PhotoAlbumMemberEntity> saved = ArgumentCaptor.forClass(PhotoAlbumMemberEntity.class);
        verify(photoAlbumMemberRepository).save(saved.capture());
        assertEquals(album.getId(), saved.getValue().getPhotoAlbumEntityId());
        assertEquals(memberId, saved.getValue().getUserEntityId());
        assertEquals(PhotoAlbumRole.CONTRIBUTOR, saved.getValue().getRole());
    }

    @Test
    void anExistingMemberGetsTheNewRoleOnTheSameRow() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);
        UUID memberId = UUID.randomUUID();
        PhotoAlbumMemberEntity existing = PhotoAlbumMemberEntity.builder().id(UUID.randomUUID())
                .photoAlbumEntityId(album.getId()).userEntityId(memberId).role(PhotoAlbumRole.VIEWER).build();
        when(userRepository.existsById(memberId)).thenReturn(true);
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), memberId))
                .thenReturn(Optional.of(existing));

        assertTrue(subject.setMember(user, album.getId(), memberId, PhotoAlbumRole.MANAGER));

        assertEquals(PhotoAlbumRole.MANAGER, existing.getRole());
        verify(photoAlbumMemberRepository).save(existing);
    }

    @Test
    void aNullRoleRemovesTheMember() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);
        UUID memberId = UUID.randomUUID();
        PhotoAlbumMemberEntity existing = PhotoAlbumMemberEntity.builder().id(UUID.randomUUID())
                .photoAlbumEntityId(album.getId()).userEntityId(memberId).role(PhotoAlbumRole.VIEWER).build();
        when(userRepository.existsById(memberId)).thenReturn(true);
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), memberId))
                .thenReturn(Optional.of(existing));

        assertTrue(subject.setMember(user, album.getId(), memberId, null));

        verify(photoAlbumMemberRepository).delete(existing);
        verify(photoAlbumMemberRepository, never()).save(any());
    }

    @Test
    void removingSomeoneWhoIsNoMemberReportsNothingChanged() {
        PhotoAlbumEntity album = albumWithAccess(MANAGER);
        UUID memberId = UUID.randomUUID();
        when(userRepository.existsById(memberId)).thenReturn(true);
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), memberId))
                .thenReturn(Optional.empty());

        assertFalse(subject.setMember(user, album.getId(), memberId, null));

        verify(photoAlbumMemberRepository, never()).delete(any());
        verify(photoAlbumMemberRepository, never()).save(any());
    }

    @Test
    void aMemberLeavesAnAlbum() {
        UUID albumId = UUID.randomUUID();
        PhotoAlbumMemberEntity membership = PhotoAlbumMemberEntity.builder().id(UUID.randomUUID())
                .photoAlbumEntityId(albumId).userEntityId(user.getId()).role(PhotoAlbumRole.VIEWER).build();
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(albumId, user.getId()))
                .thenReturn(Optional.of(membership));

        assertTrue(subject.leaveAlbum(user, albumId));
        verify(photoAlbumMemberRepository).delete(membership);
    }

    @Test
    void leavingAnAlbumOneIsNotInChangesNothing() {
        UUID albumId = UUID.randomUUID();
        when(photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(albumId, user.getId()))
                .thenReturn(Optional.empty());

        assertFalse(subject.leaveAlbum(user, albumId));
        verify(photoAlbumMemberRepository, never()).delete(any());
    }

    // --- favourites ---

    @Test
    void onlyVisiblePhotosBecomeFavourites() {
        PhotoAssetEntity visible = asset(UUID.randomUUID());
        PhotoAssetEntity hidden = asset(UUID.randomUUID());
        List<UUID> ids = List.of(visible.getId(), hidden.getId());
        when(photoAssetRepository.findAllById(ids)).thenReturn(List.of(visible, hidden));
        when(photoAccessService.canView(visible, authentication)).thenReturn(true);
        when(photoAccessService.canView(hidden, authentication)).thenReturn(false);

        assertEquals(1, subject.setFavorite(user, authentication, ids, true));

        verify(photoFavoriteRepository).insertIfAbsent(user.getId(), visible.getId());
        verifyNoMoreInteractions(photoFavoriteRepository);
    }

    @Test
    void unfavouritingNeedsNoAccessCheckAndOnlyTouchesTheCallersOwnRows() {
        List<UUID> ids = List.of(UUID.randomUUID(), UUID.randomUUID());

        assertEquals(2, subject.setFavorite(user, authentication, ids, false));

        verify(photoFavoriteRepository).deleteByUserEntityIdAndPhotoAssetEntityIdIn(user.getId(), ids);
        verifyNoInteractions(photoAccessService, photoAssetRepository);
    }

    // --- trash / restore / purge ---

    @Test
    void trashMarksOnlyTheDeletablePhotosThatAreNotTrashedYet() {
        PhotoAssetEntity deletable = asset(UUID.randomUUID());
        PhotoAssetEntity denied = asset(UUID.randomUUID());
        PhotoAssetEntity alreadyTrashed = trashedAsset(otherUserId);
        List<UUID> ids = List.of(deletable.getId(), denied.getId(), alreadyTrashed.getId());
        when(photoAssetRepository.findAllById(ids)).thenReturn(List.of(deletable, denied, alreadyTrashed));
        when(photoAccessService.canDelete(deletable, user, authentication)).thenReturn(true);
        when(photoAccessService.canDelete(denied, user, authentication)).thenReturn(false);

        assertEquals(List.of(deletable.getId()), subject.trash(user, authentication, ids));

        assertTrashedBy(deletable, user);
        assertNull(denied.getTrashedAt());
        assertEquals(otherUserId, alreadyTrashed.getTrashedByUserEntityId());
        verify(photoAssetRepository).save(deletable);
        verify(photoAssetRepository, never()).save(denied);
        verify(photoAssetRepository, never()).save(alreadyTrashed);
    }

    @Test
    void whoTrashedAPhotoMayRestoreItWithoutDeleteRights() {
        PhotoAssetEntity mine = trashedAsset(user.getId());
        List<UUID> ids = List.of(mine.getId());
        when(photoAssetRepository.findAllById(ids)).thenReturn(List.of(mine));

        assertEquals(ids, subject.restore(user, authentication, ids));

        assertNull(mine.getTrashedAt());
        assertNull(mine.getTrashedByUserEntityId());
        verify(photoAssetRepository).save(mine);
        verifyNoInteractions(photoAccessService);
    }

    @Test
    void restoreSkipsWhatIsNotTrashedBeingPurgedOrNotTheCallersToRestore() {
        PhotoAssetEntity notTrashed = asset(UUID.randomUUID());
        PhotoAssetEntity beingPurged = trashedAsset(user.getId());
        beingPurged.setPurgeRequested(true);
        PhotoAssetEntity someoneElses = trashedAsset(otherUserId);
        PhotoAssetEntity ownerOfRoot = trashedAsset(otherUserId);
        List<UUID> ids = List.of(notTrashed.getId(), beingPurged.getId(), someoneElses.getId(), ownerOfRoot.getId());
        when(photoAssetRepository.findAllById(ids))
                .thenReturn(List.of(notTrashed, beingPurged, someoneElses, ownerOfRoot));
        when(photoAccessService.canDelete(someoneElses, user, authentication)).thenReturn(false);
        when(photoAccessService.canDelete(ownerOfRoot, user, authentication)).thenReturn(true);

        assertEquals(List.of(ownerOfRoot.getId()), subject.restore(user, authentication, ids));

        assertNotNull(beingPurged.getTrashedAt());
        assertNotNull(someoneElses.getTrashedAt());
        assertNull(ownerOfRoot.getTrashedAt());
        verify(photoAssetRepository).save(ownerOfRoot);
        verify(photoAssetRepository, never()).save(beingPurged);
        verify(photoAssetRepository, never()).save(someoneElses);
    }

    @Test
    void purgeOfGivenIdsOnlyMarksTrashedPhotosTheCallerMayEmpty() {
        PhotoAssetEntity mine = trashedAsset(user.getId());
        PhotoAssetEntity notTrashed = asset(UUID.randomUUID());
        PhotoAssetEntity alreadyRequested = trashedAsset(user.getId());
        alreadyRequested.setPurgeRequested(true);
        PhotoAssetEntity someoneElses = trashedAsset(otherUserId);
        List<UUID> ids = List.of(mine.getId(), notTrashed.getId(), alreadyRequested.getId(), someoneElses.getId());
        when(photoAssetRepository.findAllById(ids))
                .thenReturn(List.of(mine, notTrashed, alreadyRequested, someoneElses));
        when(photoAccessService.canDelete(someoneElses, user, authentication)).thenReturn(false);

        assertEquals(1, subject.purge(user, authentication, ids));

        assertTrue(mine.isPurgeRequested());
        assertFalse(notTrashed.isPurgeRequested());
        assertFalse(someoneElses.isPurgeRequested());
        verify(photoAssetRepository).save(mine);
        verify(photoAssetRepository, never()).save(notTrashed);
        verify(photoAssetRepository, never()).save(alreadyRequested);
        verify(photoAssetRepository, never()).save(someoneElses);
        verifyNoInteractions(photoQueryService);
    }

    @Test
    void purgeWithoutIdsEmptiesTheCallersWholeTrash() {
        PhotoAssetEntity mine = trashedAsset(user.getId());
        PhotoAssetEntity fromMyRoot = trashedAsset(otherUserId);
        when(photoQueryService.newest(PhotoFilter.of(PhotoFilter.Scope.TRASH), Integer.MAX_VALUE, user, Optional.empty()))
                .thenReturn(List.of(mine, fromMyRoot));
        when(photoAccessService.canDelete(fromMyRoot, user, authentication)).thenReturn(true);

        assertEquals(2, subject.purge(user, authentication, null));

        assertTrue(mine.isPurgeRequested());
        assertTrue(fromMyRoot.isPurgeRequested());
        verify(photoAssetRepository, never()).findAllById(any());
    }

    // --- assignRoot ---

    @Test
    void assigningAnUnknownRootThrows() {
        UUID rootId = UUID.randomUUID();
        when(photoRootRepository.findById(rootId)).thenReturn(Optional.empty());

        UUID userId = user.getId();
        assertThrows(NoSuchElementException.class, () -> subject.assignRoot(rootId, userId, false));
    }

    @Test
    void anAlbumFolderCannotBeAssigned() {
        PhotoRootEntity root = albumRoot(UUID.randomUUID());
        UUID rootId = root.getId();
        UUID ownerId = user.getId();
        when(photoRootRepository.findById(rootId)).thenReturn(Optional.of(root));

        assertThrows(IllegalArgumentException.class, () -> subject.assignRoot(rootId, ownerId, false));
        assertNull(root.getOwnerUserEntityId());
        verify(photoRootRepository, never()).save(any());
    }

    @Test
    void aRootCannotBeAssignedToAnUnknownUser() {
        PhotoRootEntity root = PhotoRootEntity.builder().id(UUID.randomUUID()).name("anna").build();
        UUID rootId = root.getId();
        UUID ghost = UUID.randomUUID();
        when(photoRootRepository.findById(rootId)).thenReturn(Optional.of(root));
        when(userRepository.existsById(ghost)).thenReturn(false);

        assertThrows(NoSuchElementException.class, () -> subject.assignRoot(rootId, ghost, false));
        assertNull(root.getOwnerUserEntityId());
        verify(photoRootRepository, never()).save(any());
    }

    @Test
    void aRootWithAnOwnerIsNeverVisibleToAll() {
        PhotoRootEntity root = PhotoRootEntity.builder().id(UUID.randomUUID()).name("anna").visibleToAll(true).build();
        when(photoRootRepository.findById(root.getId())).thenReturn(Optional.of(root));
        when(userRepository.existsById(user.getId())).thenReturn(true);

        PhotoRootEntity result = subject.assignRoot(root.getId(), user.getId(), true);

        assertSame(root, result);
        assertEquals(user.getId(), result.getOwnerUserEntityId());
        assertFalse(result.isVisibleToAll());
        verify(photoRootRepository).save(root);
    }

    @Test
    void aRootWithoutAnOwnerCanBeSharedWithEverybody() {
        PhotoRootEntity root = PhotoRootEntity.builder().id(UUID.randomUUID()).name("family")
                .ownerUserEntityId(otherUserId).build();
        when(photoRootRepository.findById(root.getId())).thenReturn(Optional.of(root));

        PhotoRootEntity result = subject.assignRoot(root.getId(), null, true);

        assertNull(result.getOwnerUserEntityId());
        assertTrue(result.isVisibleToAll());
        verifyNoInteractions(userRepository);
    }

    @Test
    void aRootCanBeUnassignedAltogether() {
        PhotoRootEntity root = PhotoRootEntity.builder().id(UUID.randomUUID()).name("family")
                .ownerUserEntityId(otherUserId).visibleToAll(true).build();
        when(photoRootRepository.findById(root.getId())).thenReturn(Optional.of(root));

        PhotoRootEntity result = subject.assignRoot(root.getId(), null, false);

        assertNull(result.getOwnerUserEntityId());
        assertFalse(result.isVisibleToAll());
    }
}
