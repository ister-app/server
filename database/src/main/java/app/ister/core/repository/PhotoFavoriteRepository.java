package app.ister.core.repository;

import app.ister.core.entity.PhotoFavoriteEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoFavoriteRepository extends JpaRepository<PhotoFavoriteEntity, UUID> {
    @Query("SELECT f.photoAssetEntityId FROM PhotoFavoriteEntity f WHERE f.userEntityId = :userId AND f.photoAssetEntityId IN :assetIds")
    List<UUID> findFavoriteIds(@Param("userId") UUID userId, @Param("assetIds") Collection<UUID> assetIds);

    @Modifying
    @Query(value = """
            INSERT INTO photo_favorite_entity (id, date_created, date_updated, user_entity_id, photo_asset_entity_id)
            VALUES (gen_random_uuid(), now(), now(), :userId, :assetId)
            ON CONFLICT (user_entity_id, photo_asset_entity_id) DO NOTHING
            """, nativeQuery = true)
    void insertIfAbsent(@Param("userId") UUID userId, @Param("assetId") UUID assetId);

    @Modifying
    void deleteByUserEntityIdAndPhotoAssetEntityIdIn(UUID userEntityId, Collection<UUID> photoAssetEntityIds);
}
