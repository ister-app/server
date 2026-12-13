package app.ister.core.service;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAlbumAssetRepository;
import app.ister.core.repository.PhotoAlbumMemberRepository;
import app.ister.core.repository.PhotoAlbumRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.UserRepository;
import lombok.RequiredArgsConstructor;
import org.springframework.security.core.Authentication;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.util.Optional;
import java.util.UUID;

/**
 * Who may see and change a photo. Unlike every other media type this is not decided by the
 * library: a photo belongs to the owner of its {@link PhotoRootEntity}, and is additionally
 * visible to everybody with library access when the root is shared with all, and to the members
 * of every album it is in. <strong>Admins get no bypass</strong>: photos are personal, and the
 * admin role is for running the server.
 */
@Service
@RequiredArgsConstructor
public class PhotoAccessService {
    private final PhotoAssetRepository photoAssetRepository;
    private final PhotoRootRepository photoRootRepository;
    private final PhotoAlbumRepository photoAlbumRepository;
    private final PhotoAlbumMemberRepository photoAlbumMemberRepository;
    private final PhotoAlbumAssetRepository photoAlbumAssetRepository;
    private final MediaFileRepository mediaFileRepository;
    private final DirectoryRepository directoryRepository;
    private final UserRepository userRepository;
    private final LibraryAccessService libraryAccessService;

    /** What a user may do in an album; {@code owner} implies everything. */
    public record AlbumAccess(boolean owner, PhotoAlbumRole role) {
        public boolean canContribute() {
            return owner || role.canContribute();
        }

        public boolean canManage() {
            return owner || role.canManage();
        }
    }

    public Optional<UserEntity> userOf(Authentication authentication) {
        return userRepository.findByExternalId(authentication.getName());
    }

    /** For the REST filter: is this id a photo the caller may see? Unknown ids are not visible. */
    @Transactional(readOnly = true)
    public boolean canView(UUID assetId, Authentication authentication) {
        return viewable(assetId, authentication);
    }

    /**
     * For the REST filter on {@code /hls/{mediaFileId}}: empty when the media file is not a photo
     * library video (the library check decides then), else whether the caller may see it.
     */
    @Transactional(readOnly = true)
    public Optional<Boolean> canViewMediaFile(UUID mediaFileId, Authentication authentication) {
        return mediaFileRepository.findPhotoAssetIdById(mediaFileId).map(assetId -> viewable(assetId, authentication));
    }

    @Transactional(readOnly = true)
    public boolean canView(PhotoAssetEntity asset, Authentication authentication) {
        return viewable(asset, authentication);
    }

    // The public entry points above each open the (read-only) transaction; these two do the work,
    // so that none of them reaches another through "this" and its transaction proxy.
    private boolean viewable(UUID assetId, Authentication authentication) {
        return photoAssetRepository.findById(assetId).map(asset -> viewable(asset, authentication)).orElse(false);
    }

    private boolean viewable(PhotoAssetEntity asset, Authentication authentication) {
        Optional<UserEntity> user = userOf(authentication);
        if (user.isEmpty()) {
            return false;
        }
        // The clip of a live photo is seen through its still.
        if (asset.getLiveParentId() != null) {
            return photoAssetRepository.findById(asset.getLiveParentId())
                    .map(parent -> viewable(parent, authentication)).orElse(false);
        }
        UUID userId = user.get().getId();
        Optional<PhotoRootEntity> root = photoRootRepository.findById(asset.getPhotoRootEntityId());
        if (root.isPresent()) {
            if (userId.equals(root.get().getOwnerUserEntityId())) {
                return true;
            }
            if (root.get().isVisibleToAll() && libraryAccessible(asset.getDirectoryEntityId(), authentication)) {
                return true;
            }
        }
        return photoAlbumAssetRepository.visibleThroughAlbum(asset.getId(), userId);
    }

    /**
     * Trashing and restoring: the owner of the root; in an album's folder the uploader and whoever
     * manages the album; in a root shared with everybody only an admin.
     */
    @Transactional(readOnly = true)
    public boolean canDelete(PhotoAssetEntity asset, UserEntity user, Authentication authentication) {
        Optional<PhotoRootEntity> root = photoRootRepository.findById(asset.getPhotoRootEntityId());
        if (root.isEmpty()) {
            return false;
        }
        if (user.getId().equals(root.get().getOwnerUserEntityId())) {
            return true;
        }
        if (root.get().getPhotoAlbumEntityId() != null) {
            if (user.getId().equals(asset.getUploadedByUserEntityId())) {
                return true;
            }
            return photoAlbumRepository.findById(root.get().getPhotoAlbumEntityId())
                    .flatMap(album -> albumAccess(album, user)).map(AlbumAccess::canManage).orElse(false);
        }
        return root.get().isVisibleToAll() && libraryAccessService.isAdmin(authentication);
    }

    @Transactional(readOnly = true)
    public Optional<AlbumAccess> albumAccess(UUID albumId, UserEntity user) {
        return photoAlbumRepository.findById(albumId).flatMap(album -> albumAccess(album, user));
    }

    public Optional<AlbumAccess> albumAccess(PhotoAlbumEntity album, UserEntity user) {
        if (album.getOwnerUserEntityId().equals(user.getId())) {
            return Optional.of(new AlbumAccess(true, PhotoAlbumRole.MANAGER));
        }
        return photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(album.getId(), user.getId())
                .map(member -> new AlbumAccess(false, member.getRole()));
    }

    private boolean libraryAccessible(UUID directoryId, Authentication authentication) {
        return directoryRepository.findById(directoryId)
                .map(DirectoryEntity::getLibraryEntity)
                .map(library -> libraryAccessService.canAccess(library, authentication))
                .orElse(false);
    }
}
