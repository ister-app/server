package app.ister.core.repository;

import app.ister.core.entity.PhotoRootEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoRootRepository extends JpaRepository<PhotoRootEntity, UUID> {
    Optional<PhotoRootEntity> findByDirectoryEntityIdAndName(UUID directoryEntityId, String name);

    List<PhotoRootEntity> findByDirectoryEntityIdOrderByName(UUID directoryEntityId);

    List<PhotoRootEntity> findByDirectoryEntityIdAndOwnerUserEntityIdOrderByDateCreated(UUID directoryEntityId, UUID ownerUserEntityId);

    List<PhotoRootEntity> findByOwnerUserEntityId(UUID ownerUserEntityId);

    List<PhotoRootEntity> findByPhotoAlbumEntityId(UUID photoAlbumEntityId);

    Optional<PhotoRootEntity> findFirstByDirectoryEntityIdAndPhotoAlbumEntityId(UUID directoryEntityId, UUID photoAlbumEntityId);

    /** Race-free create: a concurrent scan of two files of one new folder must not fail on the unique key. */
    @Modifying
    @Query(value = """
            INSERT INTO photo_root_entity (id, date_created, date_updated, directory_entity_id, name, visible_to_all)
            VALUES (gen_random_uuid(), now(), now(), :directoryId, :name, FALSE)
            ON CONFLICT (directory_entity_id, name) DO NOTHING
            """, nativeQuery = true)
    void insertIfAbsent(@Param("directoryId") UUID directoryId, @Param("name") String name);
}
