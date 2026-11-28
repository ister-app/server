package app.ister.core.repository;

import app.ister.core.entity.PhotoAssetEntity;
import org.springframework.data.domain.Pageable;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.time.Instant;
import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoAssetRepository extends JpaRepository<PhotoAssetEntity, UUID> {
    Optional<PhotoAssetEntity> findByDirectoryEntityIdAndPath(UUID directoryEntityId, String path);

    /** Every known path of a directory (the scan's "already seen" set and its zombie sweep). */
    @Query("SELECT a.path FROM PhotoAssetEntity a WHERE a.directoryEntityId = :directoryEntityId")
    List<String> findPathsByDirectoryEntityId(@Param("directoryEntityId") UUID directoryEntityId);

    @Query("SELECT a.path FROM PhotoAssetEntity a WHERE a.directoryEntityId = :directoryEntityId AND a.processed = FALSE")
    List<String> findUnprocessedPathsByDirectoryEntityId(@Param("directoryEntityId") UUID directoryEntityId);

    /** Previews in a cache directory (cache cleanup: they are referenced, not zombies). */
    @Query("SELECT a.previewPath FROM PhotoAssetEntity a WHERE a.previewDirectoryEntityId = :directoryEntityId AND a.previewPath IS NOT NULL")
    List<String> findPreviewPathsByPreviewDirectoryEntityId(@Param("directoryEntityId") UUID directoryEntityId);

    List<PhotoAssetEntity> findByDirectoryEntityIdAndPathIn(UUID directoryEntityId, Collection<String> paths);

    /** The other half of a live photo by Apple's content identifier, within one folder tree owner. */
    List<PhotoAssetEntity> findByPhotoRootEntityIdAndContentIdentifier(UUID photoRootEntityId, String contentIdentifier);

    /** Same-folder files with the same base name ({@code prefix} = "img_1234.%"): a live photo's other half. */
    @Query("SELECT a FROM PhotoAssetEntity a WHERE a.directoryEntityId = :directoryEntityId AND a.folder = :folder "
            + "AND lower(a.fileName) LIKE :prefix ESCAPE '\\'")
    List<PhotoAssetEntity> findSiblingsByBaseName(@Param("directoryEntityId") UUID directoryEntityId,
                                                  @Param("folder") String folder, @Param("prefix") String prefix);

    List<PhotoAssetEntity> findByLiveParentId(UUID liveParentId);

    /** Dedup of an upload: the same content already under one of the uploader's roots. */
    Optional<PhotoAssetEntity> findFirstBySha256AndPhotoRootEntityIdIn(String sha256, Collection<UUID> rootIds);

    /** Content a user already has: in a root of theirs or uploaded by them (into an album), trashed or not. */
    @Query("SELECT a.sha256 FROM PhotoAssetEntity a WHERE a.sha256 IN :hashes "
            + "AND (a.uploadedByUserEntityId = :userId OR a.photoRootEntityId IN :rootIds)")
    List<String> findHashesOfUser(@Param("hashes") Collection<String> hashes, @Param("userId") UUID userId,
                                  @Param("rootIds") Collection<UUID> rootIds);

    /** Like {@link #findHashesOfUser}, but only what is safely there: not in the trash. */
    @Query("SELECT a.sha256 FROM PhotoAssetEntity a WHERE a.sha256 IN :hashes AND a.trashedAt IS NULL "
            + "AND (a.uploadedByUserEntityId = :userId OR a.photoRootEntityId IN :rootIds)")
    List<String> findSafeHashesOfUser(@Param("hashes") Collection<String> hashes, @Param("userId") UUID userId,
                                      @Param("rootIds") Collection<UUID> rootIds);

    /** What a node's purge run deletes: emptied trash, and trash older than the retention. */
    @Query("SELECT a FROM PhotoAssetEntity a WHERE a.directoryEntityId IN :directoryIds AND a.trashedAt IS NOT NULL "
            + "AND (a.purgeRequested = TRUE OR a.trashedAt < :cutoff)")
    List<PhotoAssetEntity> findPurgeable(@Param("directoryIds") Collection<UUID> directoryIds, @Param("cutoff") Instant cutoff,
                                         Pageable pageable);

    /** Photos with coordinates that were never looked up (a geocoder was configured later). */
    @Query("SELECT a.id FROM PhotoAssetEntity a WHERE a.latitude IS NOT NULL AND a.placeLookupAt IS NULL ORDER BY a.id")
    List<UUID> findIdsWithoutPlaceLookup(Pageable pageable);

    /** A place another photo taken within ~50 m already has: no need to ask the geocoder again. */
    @Query(value = """
            SELECT a.photo_place_entity_id FROM photo_asset_entity a
            WHERE a.photo_place_entity_id IS NOT NULL
              AND a.latitude BETWEEN :latitude - 0.0005 AND :latitude + 0.0005
              AND a.longitude BETWEEN :longitude - 0.0005 AND :longitude + 0.0005
            LIMIT 1
            """, nativeQuery = true)
    Optional<UUID> findNearbyPlaceId(@Param("latitude") double latitude, @Param("longitude") double longitude);

    long countByPhotoRootEntityId(UUID photoRootEntityId);

    @Modifying
    @org.springframework.transaction.annotation.Transactional
    @Query("DELETE FROM PhotoAssetEntity a WHERE a.directoryEntityId = :directoryEntityId AND a.path IN :paths")
    void deleteByDirectoryEntityIdAndPathIn(@Param("directoryEntityId") UUID directoryEntityId, @Param("paths") Collection<String> paths);
}
