package app.ister.core.repository;

import app.ister.core.entity.PhotoAlbumMemberEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoAlbumMemberRepository extends JpaRepository<PhotoAlbumMemberEntity, UUID> {
    Optional<PhotoAlbumMemberEntity> findByPhotoAlbumEntityIdAndUserEntityId(UUID photoAlbumEntityId, UUID userEntityId);

    List<PhotoAlbumMemberEntity> findByPhotoAlbumEntityIdOrderByDateCreated(UUID photoAlbumEntityId);

    List<PhotoAlbumMemberEntity> findByPhotoAlbumEntityIdIn(Collection<UUID> photoAlbumEntityIds);

    @Modifying
    void deleteByPhotoAlbumEntityIdAndUserEntityId(UUID photoAlbumEntityId, UUID userEntityId);
}
