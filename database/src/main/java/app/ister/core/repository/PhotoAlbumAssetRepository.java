package app.ister.core.repository;

import app.ister.core.entity.PhotoAlbumAssetEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoAlbumAssetRepository extends JpaRepository<PhotoAlbumAssetEntity, UUID> {
    Optional<PhotoAlbumAssetEntity> findByPhotoAlbumEntityIdAndPhotoAssetEntityId(UUID photoAlbumEntityId, UUID photoAssetEntityId);

    List<PhotoAlbumAssetEntity> findByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(UUID photoAlbumEntityId, Collection<UUID> photoAssetEntityIds);

    List<PhotoAlbumAssetEntity> findByPhotoAssetEntityId(UUID photoAssetEntityId);

    @Modifying
    @Query(value = """
            INSERT INTO photo_album_asset_entity (id, date_created, date_updated, photo_album_entity_id, photo_asset_entity_id, added_by_user_entity_id)
            VALUES (gen_random_uuid(), now(), now(), :albumId, :assetId, :userId)
            ON CONFLICT (photo_album_entity_id, photo_asset_entity_id) DO NOTHING
            """, nativeQuery = true)
    void insertIfAbsent(@Param("albumId") UUID albumId, @Param("assetId") UUID assetId, @Param("userId") UUID userId);

    /** Whether a photo is in any album the user owns or is a member of. */
    @Query(value = """
            SELECT EXISTS (
                SELECT 1 FROM photo_album_asset_entity aa
                JOIN photo_album_entity al ON al.id = aa.photo_album_entity_id
                LEFT JOIN photo_album_member_entity m ON m.photo_album_entity_id = al.id AND m.user_entity_id = :userId
                WHERE aa.photo_asset_entity_id = :assetId AND (al.owner_user_entity_id = :userId OR m.id IS NOT NULL))
            """, nativeQuery = true)
    boolean visibleThroughAlbum(@Param("assetId") UUID assetId, @Param("userId") UUID userId);

    /** Photo counts per album, live photo clips and trash left out. */
    @Query(value = """
            SELECT aa.photo_album_entity_id, count(*) FROM photo_album_asset_entity aa
            JOIN photo_asset_entity a ON a.id = aa.photo_asset_entity_id
            WHERE aa.photo_album_entity_id IN (:albumIds) AND a.trashed_at IS NULL AND a.live_parent_id IS NULL
            GROUP BY aa.photo_album_entity_id
            """, nativeQuery = true)
    List<Object[]> countByAlbum(@Param("albumIds") Collection<UUID> albumIds);

    /** The newest photo of an album: its cover when none was picked. */
    @Query(value = """
            SELECT a.id FROM photo_album_asset_entity aa
            JOIN photo_asset_entity a ON a.id = aa.photo_asset_entity_id
            WHERE aa.photo_album_entity_id = :albumId AND a.trashed_at IS NULL AND a.live_parent_id IS NULL
            ORDER BY a.taken_at DESC, a.id DESC LIMIT 1
            """, nativeQuery = true)
    Optional<UUID> findNewestAssetId(@Param("albumId") UUID albumId);

    @Modifying
    void deleteByPhotoAlbumEntityIdAndPhotoAssetEntityIdIn(UUID photoAlbumEntityId, Collection<UUID> photoAssetEntityIds);
}
