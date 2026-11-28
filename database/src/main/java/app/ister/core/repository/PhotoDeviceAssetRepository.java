package app.ister.core.repository;

import app.ister.core.entity.PhotoDeviceAssetEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoDeviceAssetRepository extends JpaRepository<PhotoDeviceAssetEntity, UUID> {
    List<PhotoDeviceAssetEntity> findByUserEntityIdAndDeviceIdAndDeviceAssetIdIn(UUID userEntityId, String deviceId, Collection<String> deviceAssetIds);

    @Modifying
    @Query(value = """
            INSERT INTO photo_device_asset_entity (id, date_created, date_updated, user_entity_id, device_id, device_asset_id, sha256)
            VALUES (gen_random_uuid(), now(), now(), :userId, :deviceId, :deviceAssetId, :sha256)
            ON CONFLICT (user_entity_id, device_id, device_asset_id) DO UPDATE SET sha256 = EXCLUDED.sha256, date_updated = now()
            """, nativeQuery = true)
    void upsert(@Param("userId") UUID userId, @Param("deviceId") String deviceId,
                @Param("deviceAssetId") String deviceAssetId, @Param("sha256") String sha256);
}
