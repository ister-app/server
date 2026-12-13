package app.ister.api.controller;

import app.ister.api.dto.ShareableUser;
import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.PhotoAlbumEntity;
import app.ister.core.entity.PhotoAlbumAssetEntity;
import app.ister.core.entity.PhotoAlbumMemberEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoPlaceEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoAlbumRole;
import app.ister.core.enums.PhotoKind;
import app.ister.core.photos.PhotoFilter;
import app.ister.core.photos.PhotoPaths;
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
import lombok.RequiredArgsConstructor;
import org.jspecify.annotations.Nullable;
import org.springframework.graphql.data.method.annotation.Argument;
import org.springframework.graphql.data.method.annotation.BatchMapping;
import org.springframework.graphql.data.method.annotation.MutationMapping;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.graphql.data.method.annotation.SchemaMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.security.core.Authentication;
import org.springframework.stereotype.Controller;
import org.springframework.transaction.annotation.Transactional;

import java.time.format.DateTimeFormatter;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.function.Function;
import java.util.stream.Collectors;

/**
 * GraphQL side of photos: the timeline, folders, albums, places and the per-user state
 * (favourites, trash). The bytes (thumbnails, originals, uploads) are REST in the disk module
 * ({@code PhotoResourceController}, {@code PhotoUploadController}).
 *
 * <p>Visibility is per photo, not per library, and there is no admin bypass — see
 * {@link PhotoAccessService}. A photo or album the caller may not see is indistinguishable from
 * one that does not exist: null, an empty list, or a mutation that changed nothing.
 */
@Controller
@RequiredArgsConstructor
public class PhotoController {
    private final PhotoAssetRepository assetRepository;
    private final PhotoRootRepository rootRepository;
    private final PhotoAlbumRepository albumRepository;
    private final PhotoAlbumMemberRepository albumMemberRepository;
    private final PhotoAlbumAssetRepository albumAssetRepository;
    private final PhotoFavoriteRepository favoriteRepository;
    private final PhotoPlaceRepository placeRepository;
    private final MediaFileRepository mediaFileRepository;
    private final DirectoryRepository directoryRepository;
    private final UserRepository userRepository;
    private final PhotoQueryService queryService;
    private final PhotoLibraryService libraryService;
    private final PhotoAccessService accessService;
    private final LibraryAccessService libraryAccessService;
    private final UserService userService;
    private final PhotoUploadTarget uploadTarget;
    private final LibraryWriteStoreResolver storeResolver;
    private final PhotoProperties properties;

    public record PhotoFilterInput(PhotoFilter.@Nullable Scope scope, @Nullable UUID albumId, @Nullable String folder,
                                   @Nullable UUID directoryId, @Nullable Boolean favorite, @Nullable PhotoKind kind,
                                   @Nullable UUID placeId, @Nullable String from, @Nullable String to,
                                   @Nullable String fileName, @Nullable Double south, @Nullable Double west,
                                   @Nullable Double north, @Nullable Double east) {
    }

    public record PhotoConfig(boolean available, @Nullable String uploadNodeUrl, @Nullable String mapTileUrl,
                              @Nullable String mapAttribution, boolean placesEnabled, int trashRetentionDays) {
    }

    public record PhotoBucket(String month, int count) {
    }

    public record PhotoFolder(UUID directoryId, String path, int count, @Nullable PhotoAssetEntity cover) {
    }

    public record PhotoPlaceCount(PhotoPlaceEntity place, int count, @Nullable PhotoAssetEntity cover) {
    }

    public record PhotoCluster(double latitude, double longitude, int count, @Nullable PhotoAssetEntity sample) {
    }

    public record PhotoAlbumMember(ShareableUser user, PhotoAlbumRole role) {
    }

    public record PhotoAlbum(UUID id, String name, ShareableUser owner, boolean isOwner, @Nullable PhotoAlbumRole role,
                             boolean canContribute, boolean canManage, int photoCount, @Nullable PhotoAssetEntity cover,
                             List<PhotoAlbumMember> members, String createdAt) {
    }

    public record PhotoRoot(UUID id, String name, DirectoryEntity directory, @Nullable ShareableUser owner,
                            boolean visibleToAll, @Nullable String albumName, int photoCount) {
    }

    // ---- queries -------------------------------------------------------------------------------

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    @Transactional(readOnly = true)
    public PhotoConfig photoConfig() {
        boolean available = !uploadTarget.photoDirectories().isEmpty();
        return new PhotoConfig(available, uploadTarget.nodeUrl().orElse(null),
                blankToNull(properties.getMap().getTileUrl()), blankToNull(properties.getMap().getAttribution()),
                properties.getGeocoder().enabled(), (int) properties.getTrashRetention().toDays());
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoBucket> photoTimelineBuckets(@Argument @Nullable PhotoFilterInput filter, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return resolve(filter, user)
                .map(f -> queryService.buckets(f, user, libraryAccessService.allowedLibraryIds(authentication)).stream()
                        .map(bucket -> new PhotoBucket(bucket.month(), (int) bucket.count())).toList())
                .orElse(List.of());
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoAssetEntity> photoTimeline(@Argument @Nullable PhotoFilterInput filter, @Argument String month,
                                                Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return resolve(filter, user)
                .map(f -> queryService.month(f, month, user, libraryAccessService.allowedLibraryIds(authentication)))
                .orElse(List.of());
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoAssetEntity> recentPhotos(@Argument @Nullable PhotoFilterInput filter, @Argument @Nullable Integer limit,
                                               Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        int max = Math.clamp(limit == null ? 30 : limit, 1, 200);
        return resolve(filter, user)
                .map(f -> queryService.newest(f, max, user, libraryAccessService.allowedLibraryIds(authentication)))
                .orElse(List.of());
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public Optional<PhotoAssetEntity> photo(@Argument UUID id, Authentication authentication) {
        return assetRepository.findById(id).filter(asset -> accessService.canView(asset, authentication));
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoFolder> photoFolders(@Argument PhotoFilter.@Nullable Scope scope, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        PhotoFilter filter = PhotoFilter.of(scope == PhotoFilter.Scope.SHARED ? PhotoFilter.Scope.SHARED : PhotoFilter.Scope.MINE);
        List<PhotoQueryService.FolderCount> folders =
                queryService.folders(filter, user, libraryAccessService.allowedLibraryIds(authentication));
        Map<UUID, PhotoAssetEntity> covers = byId(folders.stream().map(PhotoQueryService.FolderCount::newestAssetId).toList());
        return folders.stream().map(folder -> new PhotoFolder(folder.directoryId(), folder.folder(),
                (int) folder.count(), covers.get(folder.newestAssetId()))).toList();
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    @Transactional(readOnly = true)
    public List<PhotoAlbum> photoAlbums(Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return albumViews(albumRepository.findVisibleTo(user.getId()), user);
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    @Transactional(readOnly = true)
    public Optional<PhotoAlbum> photoAlbum(@Argument UUID id, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return albumRepository.findById(id)
                .filter(album -> accessService.albumAccess(album, user).isPresent())
                .map(album -> albumViews(List.of(album), user).getFirst());
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoPlaceCount> photoPlaces(@Argument @Nullable PhotoFilterInput filter, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        Optional<PhotoFilter> resolved = resolve(filter, user);
        if (resolved.isEmpty()) {
            return List.of();
        }
        List<PhotoQueryService.PlaceCount> counts =
                queryService.places(resolved.get(), user, libraryAccessService.allowedLibraryIds(authentication));
        Map<UUID, PhotoPlaceEntity> places = placeRepository
                .findAllById(counts.stream().map(PhotoQueryService.PlaceCount::placeId).toList()).stream()
                .collect(Collectors.toMap(PhotoPlaceEntity::getId, Function.identity()));
        Map<UUID, PhotoAssetEntity> covers = byId(counts.stream().map(PhotoQueryService.PlaceCount::newestAssetId).toList());
        return counts.stream().filter(count -> places.containsKey(count.placeId()))
                .map(count -> new PhotoPlaceCount(places.get(count.placeId()), (int) count.count(),
                        covers.get(count.newestAssetId()))).toList();
    }

    @PreAuthorize("hasRole('user')")
    @QueryMapping
    public List<PhotoCluster> photoMapClusters(@Argument @Nullable PhotoFilterInput filter, @Argument int zoom,
                                               Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        Optional<PhotoFilter> resolved = resolve(filter, user);
        if (resolved.isEmpty()) {
            return List.of();
        }
        List<PhotoQueryService.Cluster> clusters =
                queryService.clusters(resolved.get(), zoom, user, libraryAccessService.allowedLibraryIds(authentication));
        Map<UUID, PhotoAssetEntity> samples = byId(clusters.stream().map(PhotoQueryService.Cluster::sampleAssetId).toList());
        return clusters.stream().map(cluster -> new PhotoCluster(cluster.latitude(), cluster.longitude(),
                (int) cluster.count(), samples.get(cluster.sampleAssetId()))).toList();
    }

    @PreAuthorize("hasRole('admin')")
    @QueryMapping
    @Transactional(readOnly = true)
    public List<PhotoRoot> photoRoots() {
        List<PhotoRoot> result = new ArrayList<>();
        for (DirectoryEntity directory : uploadTarget.photoDirectories()) {
            for (PhotoRootEntity root : rootRepository.findByDirectoryEntityIdOrderByName(directory.getId())) {
                result.add(rootView(root, directory));
            }
        }
        return result;
    }

    // ---- mutations -----------------------------------------------------------------------------

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public int setPhotoFavorite(@Argument List<UUID> ids, @Argument boolean favorite, Authentication authentication) {
        return libraryService.setFavorite(userService.getOrCreateUser(authentication), authentication, ids, favorite);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public List<UUID> trashPhotos(@Argument List<UUID> ids, Authentication authentication) {
        return libraryService.trash(userService.getOrCreateUser(authentication), authentication, ids);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public List<UUID> restorePhotos(@Argument List<UUID> ids, Authentication authentication) {
        return libraryService.restore(userService.getOrCreateUser(authentication), authentication, ids);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public int purgePhotos(@Argument @Nullable List<UUID> ids, Authentication authentication) {
        return libraryService.purge(userService.getOrCreateUser(authentication), authentication, ids);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    @Transactional
    public PhotoAlbum createPhotoAlbum(@Argument String name, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return albumViews(List.of(libraryService.createAlbum(user, name)), user).getFirst();
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    @Transactional
    public Optional<PhotoAlbum> renamePhotoAlbum(@Argument UUID id, @Argument String name, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return libraryService.renameAlbum(user, id, name).map(album -> albumViews(List.of(album), user).getFirst());
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public boolean deletePhotoAlbum(@Argument UUID id, Authentication authentication) {
        return libraryService.deleteAlbum(userService.getOrCreateUser(authentication), id);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    @Transactional
    public Optional<PhotoAlbum> setPhotoAlbumCover(@Argument UUID id, @Argument @Nullable UUID photoId,
                                                   Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        return libraryService.setAlbumCover(user, id, photoId).map(album -> albumViews(List.of(album), user).getFirst());
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public int addPhotosToAlbum(@Argument UUID albumId, @Argument List<UUID> photoIds, Authentication authentication) {
        return libraryService.addToAlbum(userService.getOrCreateUser(authentication), authentication, albumId, photoIds);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public int removePhotosFromAlbum(@Argument UUID albumId, @Argument List<UUID> photoIds, Authentication authentication) {
        return libraryService.removeFromAlbum(userService.getOrCreateUser(authentication), albumId, photoIds);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public boolean setPhotoAlbumMember(@Argument UUID albumId, @Argument UUID userId, @Argument @Nullable PhotoAlbumRole role,
                                       Authentication authentication) {
        return libraryService.setMember(userService.getOrCreateUser(authentication), albumId, userId, role);
    }

    @PreAuthorize("hasRole('user')")
    @MutationMapping
    public boolean leavePhotoAlbum(@Argument UUID albumId, Authentication authentication) {
        return libraryService.leaveAlbum(userService.getOrCreateUser(authentication), albumId);
    }

    @PreAuthorize("hasRole('admin')")
    @MutationMapping
    @Transactional
    public PhotoRoot setPhotoRootOwner(@Argument UUID rootId, @Argument @Nullable UUID userId,
                                       @Argument @Nullable Boolean visibleToAll) {
        PhotoRootEntity root = libraryService.assignRoot(rootId, userId, Boolean.TRUE.equals(visibleToAll));
        return rootView(root, directoryRepository.findById(root.getDirectoryEntityId()).orElseThrow());
    }

    // ---- Photo fields --------------------------------------------------------------------------

    @SchemaMapping(typeName = "Photo", field = "takenAt")
    public String takenAt(PhotoAssetEntity asset) {
        return asset.getTakenAt().format(DateTimeFormatter.ISO_LOCAL_DATE_TIME);
    }

    @SchemaMapping(typeName = "Photo", field = "sizeBytes")
    public double sizeBytes(PhotoAssetEntity asset) {
        return (double) asset.getSize();
    }

    @SchemaMapping(typeName = "Photo", field = "hasPreview")
    public boolean hasPreview(PhotoAssetEntity asset) {
        return asset.getPreviewPath() != null;
    }

    @SchemaMapping(typeName = "Photo", field = "browserDecodable")
    public boolean browserDecodable(PhotoAssetEntity asset) {
        return PhotoPaths.browserDecodable(asset.getPath());
    }

    @SchemaMapping(typeName = "Photo", field = "trashedAt")
    public @Nullable String trashedAt(PhotoAssetEntity asset) {
        return asset.getTrashedAt() == null ? null : asset.getTrashedAt().toString();
    }

    @SchemaMapping(typeName = "Photo", field = "canDelete")
    public boolean canDelete(PhotoAssetEntity asset, Authentication authentication) {
        return accessService.canDelete(asset, userService.getOrCreateUser(authentication), authentication);
    }

    @SchemaMapping(typeName = "Photo", field = "albums")
    @Transactional(readOnly = true)
    public List<PhotoAlbum> albums(PhotoAssetEntity asset, Authentication authentication) {
        UserEntity user = userService.getOrCreateUser(authentication);
        Set<UUID> albumIds = albumAssetRepository.findByPhotoAssetEntityId(asset.getId()).stream()
                .map(PhotoAlbumAssetEntity::getPhotoAlbumEntityId).collect(Collectors.toSet());
        return albumViews(albumRepository.findVisibleTo(user.getId()).stream()
                .filter(album -> albumIds.contains(album.getId())).toList(), user);
    }

    @BatchMapping(typeName = "Photo", field = "favorite")
    public Map<PhotoAssetEntity, Boolean> favorite(List<PhotoAssetEntity> assets, Authentication authentication) {
        UUID userId = userService.getOrCreateUser(authentication).getId();
        Set<UUID> favorites = new HashSet<>(favoriteRepository.findFavoriteIds(userId, ids(assets)));
        return toLinkedMap(assets, asset -> favorites.contains(asset.getId()));
    }

    @BatchMapping(typeName = "Photo", field = "place")
    public Map<PhotoAssetEntity, PhotoPlaceEntity> place(List<PhotoAssetEntity> assets) {
        Set<UUID> placeIds = assets.stream().map(PhotoAssetEntity::getPhotoPlaceEntityId)
                .filter(Objects::nonNull).collect(Collectors.toSet());
        Map<UUID, PhotoPlaceEntity> places = placeIds.isEmpty() ? Map.of()
                : placeRepository.findAllById(placeIds).stream()
                        .collect(Collectors.toMap(PhotoPlaceEntity::getId, Function.identity()));
        return toLinkedMap(assets, asset -> asset.getPhotoPlaceEntityId() == null ? null
                : places.get(asset.getPhotoPlaceEntityId()));
    }

    /** One lookup per directory, not per photo: a timeline month is thousands of rows of one directory. */
    @BatchMapping(typeName = "Photo", field = "nodeUrl")
    @Transactional(readOnly = true)
    public Map<PhotoAssetEntity, String> nodeUrl(List<PhotoAssetEntity> assets) {
        Map<UUID, String> urlByDirectory = new HashMap<>();
        for (PhotoAssetEntity asset : assets) {
            urlByDirectory.computeIfAbsent(asset.getDirectoryEntityId(), id -> directoryRepository.findById(id)
                    .map(directory -> storeResolver.servingNode(directory).getUrl()).orElse(""));
        }
        return toLinkedMap(assets, asset -> urlByDirectory.get(asset.getDirectoryEntityId()));
    }

    @BatchMapping(typeName = "Photo", field = "mediaFileId")
    public Map<PhotoAssetEntity, UUID> mediaFileId(List<PhotoAssetEntity> assets) {
        List<UUID> videoIds = assets.stream().filter(asset -> asset.getKind() == PhotoKind.VIDEO)
                .map(PhotoAssetEntity::getId).toList();
        Map<UUID, UUID> byAsset = videoIds.isEmpty() ? Map.of()
                : mediaFileRepository.findByPhotoAssetEntityIdIn(videoIds).stream()
                        .collect(Collectors.toMap(MediaFileEntity::getPhotoAssetEntityId, MediaFileEntity::getId, (a, _) -> a));
        return toLinkedMap(assets, asset -> byAsset.get(asset.getId()));
    }

    @BatchMapping(typeName = "Photo", field = "uploadedBy")
    public Map<PhotoAssetEntity, ShareableUser> uploadedBy(List<PhotoAssetEntity> assets) {
        Map<UUID, ShareableUser> users = users(assets.stream().map(PhotoAssetEntity::getUploadedByUserEntityId)
                .filter(Objects::nonNull).collect(Collectors.toSet()));
        return toLinkedMap(assets, asset -> asset.getUploadedByUserEntityId() == null ? null
                : users.get(asset.getUploadedByUserEntityId()));
    }

    // ---- helpers -------------------------------------------------------------------------------

    /**
     * The filter a request means, with its access resolved: an album the caller is not in yields
     * empty (the query then returns nothing), every other scope is safe by construction.
     */
    private Optional<PhotoFilter> resolve(@Nullable PhotoFilterInput input, UserEntity user) {
        if (input == null) {
            return Optional.of(PhotoFilter.of(PhotoFilter.Scope.MINE));
        }
        PhotoFilter.Scope scope = input.scope();
        if (scope == null) {
            scope = input.albumId() != null ? PhotoFilter.Scope.ALBUM : PhotoFilter.Scope.MINE;
        }
        if (scope == PhotoFilter.Scope.ALBUM
                && (input.albumId() == null || accessService.albumAccess(input.albumId(), user).isEmpty())) {
            return Optional.empty();
        }
        return Optional.of(new PhotoFilter(scope, scope == PhotoFilter.Scope.ALBUM ? input.albumId() : null,
                input.folder(), input.directoryId(), input.favorite(), input.kind(), input.placeId(),
                PhotoQueryService.parseLocal(input.from()), PhotoQueryService.parseLocal(input.to()), input.fileName(),
                input.south(), input.west(), input.north(), input.east()));
    }

    private List<PhotoAlbum> albumViews(List<PhotoAlbumEntity> albums, UserEntity user) {
        if (albums.isEmpty()) {
            return List.of();
        }
        List<UUID> albumIds = albums.stream().map(PhotoAlbumEntity::getId).toList();
        Map<UUID, Integer> counts = new HashMap<>();
        for (Object[] row : albumAssetRepository.countByAlbum(albumIds)) {
            counts.put((UUID) row[0], ((Number) row[1]).intValue());
        }
        Map<UUID, List<PhotoAlbumMemberEntity>> members = albumMemberRepository.findByPhotoAlbumEntityIdIn(albumIds)
                .stream().collect(Collectors.groupingBy(PhotoAlbumMemberEntity::getPhotoAlbumEntityId));
        Set<UUID> userIds = new HashSet<>();
        albums.forEach(album -> userIds.add(album.getOwnerUserEntityId()));
        members.values().forEach(list -> list.forEach(member -> userIds.add(member.getUserEntityId())));
        Map<UUID, ShareableUser> users = users(userIds);
        Map<UUID, UUID> coverIds = new HashMap<>();
        for (PhotoAlbumEntity album : albums) {
            UUID cover = album.getCoverAssetId() != null ? album.getCoverAssetId()
                    : albumAssetRepository.findNewestAssetId(album.getId()).orElse(null);
            if (cover != null) {
                coverIds.put(album.getId(), cover);
            }
        }
        Map<UUID, PhotoAssetEntity> covers = byId(coverIds.values());
        List<PhotoAlbum> views = new ArrayList<>();
        for (PhotoAlbumEntity album : albums) {
            boolean owner = album.getOwnerUserEntityId().equals(user.getId());
            List<PhotoAlbumMemberEntity> albumMembers = members.getOrDefault(album.getId(), List.of());
            PhotoAlbumRole role = owner ? null : albumMembers.stream()
                    .filter(member -> member.getUserEntityId().equals(user.getId()))
                    .map(PhotoAlbumMemberEntity::getRole).findFirst().orElse(PhotoAlbumRole.VIEWER);
            PhotoAssetEntity cover = covers.get(coverIds.get(album.getId()));
            views.add(new PhotoAlbum(album.getId(), album.getName(),
                    users.getOrDefault(album.getOwnerUserEntityId(), new ShareableUser(album.getOwnerUserEntityId(), null)),
                    owner, role, owner || role.canContribute(), owner || role.canManage(),
                    counts.getOrDefault(album.getId(), 0),
                    cover != null && cover.getTrashedAt() == null ? cover : null,
                    albumMembers.stream()
                            .sorted(java.util.Comparator.comparing(PhotoAlbumMemberEntity::getDateCreated))
                            .map(member -> new PhotoAlbumMember(
                                    users.getOrDefault(member.getUserEntityId(), new ShareableUser(member.getUserEntityId(), null)),
                                    member.getRole()))
                            .toList(),
                    album.getDateCreated().toString()));
        }
        return views;
    }

    private PhotoRoot rootView(PhotoRootEntity root, DirectoryEntity directory) {
        ShareableUser owner = root.getOwnerUserEntityId() == null ? null
                : users(Set.of(root.getOwnerUserEntityId())).get(root.getOwnerUserEntityId());
        String albumName = root.getPhotoAlbumEntityId() == null ? null
                : albumRepository.findById(root.getPhotoAlbumEntityId()).map(PhotoAlbumEntity::getName).orElse(null);
        return new PhotoRoot(root.getId(), root.getName(), directory, owner, root.isVisibleToAll(), albumName,
                (int) assetRepository.countByPhotoRootEntityId(root.getId()));
    }

    private Map<UUID, ShareableUser> users(java.util.Collection<UUID> userIds) {
        Map<UUID, ShareableUser> result = new HashMap<>();
        if (!userIds.isEmpty()) {
            userRepository.findAllById(userIds).forEach(u -> result.put(u.getId(), new ShareableUser(u.getId(), u.getName())));
        }
        return result;
    }

    private Map<UUID, PhotoAssetEntity> byId(java.util.Collection<UUID> assetIds) {
        List<UUID> ids = assetIds.stream().filter(Objects::nonNull).distinct().toList();
        // A HashMap on purpose: callers look up ids that may be null (an album without a cover),
        // which the immutable Map.of() answers with a NullPointerException.
        Map<UUID, PhotoAssetEntity> result = new HashMap<>();
        if (!ids.isEmpty()) {
            assetRepository.findAllById(ids).forEach(asset -> result.put(asset.getId(), asset));
        }
        return result;
    }

    private static List<UUID> ids(List<PhotoAssetEntity> assets) {
        return assets.stream().map(PhotoAssetEntity::getId).toList();
    }

    private static <V> Map<PhotoAssetEntity, V> toLinkedMap(List<PhotoAssetEntity> assets, Function<PhotoAssetEntity, V> value) {
        Map<PhotoAssetEntity, V> result = new LinkedHashMap<>();
        assets.forEach(asset -> result.put(asset, value.apply(asset)));
        return result;
    }

    private static @Nullable String blankToNull(@Nullable String value) {
        return value == null || value.isBlank() ? null : value;
    }
}
