package app.ister.core.service;

import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAlbumAssetEntity;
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
import lombok.RequiredArgsConstructor;
import org.springframework.security.core.Authentication;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import java.time.Instant;
import java.util.Collection;
import java.util.List;
import java.util.NoSuchElementException;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.stream.Collectors;

/**
 * The write side of photos that needs no file access: albums and their members, favourites, the
 * trash, and which user a photo root belongs to. Deleting bytes is not done here: a trashed photo
 * is only marked, and the node that owns its directory removes the file in its purge run.
 *
 * <p>Every method that takes ids silently skips the ones the caller may not touch and returns
 * what it did change — a denied photo looks exactly like one that does not exist.
 */
@Service
@RequiredArgsConstructor
@Transactional
public class PhotoLibraryService {
    private final PhotoAssetRepository photoAssetRepository;
    private final PhotoRootRepository photoRootRepository;
    private final PhotoAlbumRepository photoAlbumRepository;
    private final PhotoAlbumMemberRepository photoAlbumMemberRepository;
    private final PhotoAlbumAssetRepository photoAlbumAssetRepository;
    private final PhotoFavoriteRepository photoFavoriteRepository;
    private final UserRepository userRepository;
    private final PhotoAccessService photoAccessService;
    private final PhotoQueryService photoQueryService;

    // ---- albums --------------------------------------------------------------------------------

    @SuppressWarnings("java:S3252") // Lombok @SuperBuilder declares builder() on the subclass itself
    public PhotoAlbumEntity createAlbum(UserEntity user, String name) {
        return photoAlbumRepository.save(PhotoAlbumEntity.builder()
                .ownerUserEntityId(user.getId())
                .name(requireName(name))
                .build());
    }

    public Optional<PhotoAlbumEntity> renameAlbum(UserEntity user, UUID albumId, String name) {
        return manageable(user, albumId).map(album -> {
            album.setName(requireName(name));
            return photoAlbumRepository.save(album);
        });
    }

    /**
     * Only the owner. The photos that live in the album's own folder go to the trash with it (they
     * have no other home); photos that were only referenced stay where they are.
     */
    public boolean deleteAlbum(UserEntity user, UUID albumId) {
        Optional<PhotoAlbumEntity> album = photoAlbumRepository.findById(albumId)
                .filter(a -> a.getOwnerUserEntityId().equals(user.getId()));
        if (album.isEmpty()) {
            return false;
        }
        Set<UUID> albumRoots = photoRootRepository.findByPhotoAlbumEntityId(albumId).stream()
                .map(PhotoRootEntity::getId).collect(Collectors.toSet());
        if (!albumRoots.isEmpty()) {
            for (PhotoAssetEntity asset : albumAssets(albumId)) {
                if (albumRoots.contains(asset.getPhotoRootEntityId()) && asset.getTrashedAt() == null) {
                    markTrashed(asset, user);
                }
            }
        }
        photoAlbumRepository.delete(album.get());
        return true;
    }

    public Optional<PhotoAlbumEntity> setAlbumCover(UserEntity user, UUID albumId, UUID assetId) {
        return manageable(user, albumId).map(album -> {
            boolean inAlbum = assetId != null && photoAlbumAssetRepository
                    .findByPhotoAlbumEntityIdAndPhotoAssetEntityId(albumId, assetId).isPresent();
            album.setCoverAssetId(inAlbum ? assetId : null);
            return photoAlbumRepository.save(album);
        });
    }

    /** Adds references to photos the caller can see; needs contributor rights. Returns how many were new. */
    public int addToAlbum(UserEntity user, Authentication authentication, UUID albumId, Collection<UUID> assetIds) {
        if (!photoAccessService.albumAccess(albumId, user).map(PhotoAccessService.AlbumAccess::canContribute).orElse(false)) {
            return 0;
        }
        Set<UUID> present = photoAlbumAssetRepository.findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(albumId, assetIds)
                .stream().map(PhotoAlbumAssetEntity::getPhotoAssetEntityId).collect(Collectors.toSet());
        int added = 0;
        for (PhotoAssetEntity asset : photoAssetRepository.findAllById(assetIds)) {
            if (present.contains(asset.getId()) || asset.getTrashedAt() != null || asset.getLiveParentId() != null
                    || !photoAccessService.canView(asset, authentication)) {
                continue;
            }
            photoAlbumAssetRepository.insertIfAbsent(albumId, asset.getId(), user.getId());
            added++;
        }
        return added;
    }

    /**
     * Takes photos out of an album: a manager any, a contributor the ones they added. A photo that
     * lives in the album's own folder has nowhere else to be, so it goes to the trash instead.
     */
    public int removeFromAlbum(UserEntity user, UUID albumId, Collection<UUID> assetIds) {
        Optional<PhotoAccessService.AlbumAccess> access = photoAccessService.albumAccess(albumId, user);
        if (access.isEmpty() || !access.get().canContribute()) {
            return 0;
        }
        Set<UUID> albumRoots = photoRootRepository.findByPhotoAlbumEntityId(albumId).stream()
                .map(PhotoRootEntity::getId).collect(Collectors.toSet());
        List<PhotoAlbumAssetEntity> links = photoAlbumAssetRepository
                .findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(albumId, assetIds).stream()
                .filter(link -> access.get().canManage() || user.getId().equals(link.getAddedByUserEntityId()))
                .toList();
        for (PhotoAlbumAssetEntity link : links) {
            Optional<PhotoAssetEntity> asset = photoAssetRepository.findById(link.getPhotoAssetEntityId());
            if (asset.isPresent() && albumRoots.contains(asset.get().getPhotoRootEntityId())) {
                markTrashed(asset.get(), user);
            } else {
                photoAlbumAssetRepository.delete(link);
            }
        }
        return links.size();
    }

    /**
     * Adds a member, changes their role, or (role {@code null}) removes them. Managers and the
     * owner may; the owner is not a member and cannot be given a role.
     */
    @SuppressWarnings("java:S3252")
    public boolean setMember(UserEntity user, UUID albumId, UUID memberUserId, PhotoAlbumRole role) {
        Optional<PhotoAlbumEntity> album = manageable(user, albumId);
        if (album.isEmpty() || album.get().getOwnerUserEntityId().equals(memberUserId)
                || !userRepository.existsById(memberUserId)) {
            return false;
        }
        Optional<PhotoAlbumMemberEntity> existing =
                photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(albumId, memberUserId);
        if (role == null) {
            existing.ifPresent(photoAlbumMemberRepository::delete);
            return existing.isPresent();
        }
        PhotoAlbumMemberEntity member = existing.orElseGet(() -> PhotoAlbumMemberEntity.builder()
                .photoAlbumEntityId(albumId).userEntityId(memberUserId).build());
        member.setRole(role);
        photoAlbumMemberRepository.save(member);
        return true;
    }

    public boolean leaveAlbum(UserEntity user, UUID albumId) {
        Optional<PhotoAlbumMemberEntity> member =
                photoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId(albumId, user.getId());
        member.ifPresent(photoAlbumMemberRepository::delete);
        return member.isPresent();
    }

    // ---- favourites ----------------------------------------------------------------------------

    public int setFavorite(UserEntity user, Authentication authentication, Collection<UUID> assetIds, boolean favorite) {
        if (!favorite) {
            photoFavoriteRepository.deleteByUserEntityIdAndPhotoAssetEntityIdIn(user.getId(), assetIds);
            return assetIds.size();
        }
        int marked = 0;
        for (PhotoAssetEntity asset : photoAssetRepository.findAllById(assetIds)) {
            if (photoAccessService.canView(asset, authentication)) {
                photoFavoriteRepository.insertIfAbsent(user.getId(), asset.getId());
                marked++;
            }
        }
        return marked;
    }

    // ---- trash ---------------------------------------------------------------------------------

    public List<UUID> trash(UserEntity user, Authentication authentication, Collection<UUID> assetIds) {
        return photoAssetRepository.findAllById(assetIds).stream()
                .filter(asset -> asset.getTrashedAt() == null && photoAccessService.canDelete(asset, user, authentication))
                .map(asset -> markTrashed(asset, user).getId())
                .toList();
    }

    public List<UUID> restore(UserEntity user, Authentication authentication, Collection<UUID> assetIds) {
        return photoAssetRepository.findAllById(assetIds).stream()
                .filter(asset -> asset.getTrashedAt() != null && !asset.isPurgeRequested() && mayEmpty(asset, user, authentication))
                .map(asset -> {
                    asset.setTrashedAt(null);
                    asset.setTrashedByUserEntityId(null);
                    return photoAssetRepository.save(asset).getId();
                })
                .toList();
    }

    /** Deletes trashed photos for good, ahead of the retention. {@code assetIds} null = the caller's whole trash. */
    public int purge(UserEntity user, Authentication authentication, Collection<UUID> assetIds) {
        List<PhotoAssetEntity> candidates = assetIds == null
                ? photoQueryService.newest(PhotoFilter.of(PhotoFilter.Scope.TRASH), Integer.MAX_VALUE, user, Optional.empty())
                : photoAssetRepository.findAllById(assetIds);
        int requested = 0;
        for (PhotoAssetEntity asset : candidates) {
            if (asset.getTrashedAt() != null && !asset.isPurgeRequested() && mayEmpty(asset, user, authentication)) {
                asset.setPurgeRequested(true);
                photoAssetRepository.save(asset);
                requested++;
            }
        }
        return requested;
    }

    // ---- roots ---------------------------------------------------------------------------------

    /**
     * The admin's assignment of a scanned folder: to one user, to everybody, or to nobody (both
     * empty). An album's folder is not assignable — its album decides.
     */
    public PhotoRootEntity assignRoot(UUID rootId, UUID ownerUserId, boolean visibleToAll) {
        PhotoRootEntity root = photoRootRepository.findById(rootId).orElseThrow(NoSuchElementException::new);
        if (root.getPhotoAlbumEntityId() != null) {
            throw new IllegalArgumentException("An album folder cannot be assigned");
        }
        if (ownerUserId != null && !userRepository.existsById(ownerUserId)) {
            throw new NoSuchElementException("No such user");
        }
        root.setOwnerUserEntityId(ownerUserId);
        root.setVisibleToAll(ownerUserId == null && visibleToAll);
        return photoRootRepository.save(root);
    }

    // ---- helpers -------------------------------------------------------------------------------

    private boolean mayEmpty(PhotoAssetEntity asset, UserEntity user, Authentication authentication) {
        return user.getId().equals(asset.getTrashedByUserEntityId()) || photoAccessService.canDelete(asset, user, authentication);
    }

    private PhotoAssetEntity markTrashed(PhotoAssetEntity asset, UserEntity user) {
        asset.setTrashedAt(Instant.now());
        asset.setTrashedByUserEntityId(user.getId());
        return photoAssetRepository.save(asset);
    }

    private List<PhotoAssetEntity> albumAssets(UUID albumId) {
        return photoQueryService.newest(PhotoFilter.album(albumId), Integer.MAX_VALUE, null, Optional.empty());
    }

    private Optional<PhotoAlbumEntity> manageable(UserEntity user, UUID albumId) {
        return photoAlbumRepository.findById(albumId)
                .filter(album -> photoAccessService.albumAccess(album, user)
                        .map(PhotoAccessService.AlbumAccess::canManage).orElse(false));
    }

    private static String requireName(String name) {
        if (name == null || name.isBlank()) {
            throw new IllegalArgumentException("An album needs a name");
        }
        String trimmed = name.strip();
        return trimmed.length() > 200 ? trimmed.substring(0, 200) : trimmed;
    }
}
