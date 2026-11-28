package app.ister.core.repository;

import app.ister.core.entity.PhotoAlbumEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoAlbumRepository extends JpaRepository<PhotoAlbumEntity, UUID> {
    /** The albums a user owns or is a member of, newest first. */
    @Query("SELECT al FROM PhotoAlbumEntity al WHERE al.ownerUserEntityId = :userId OR al.id IN "
            + "(SELECT m.photoAlbumEntityId FROM PhotoAlbumMemberEntity m WHERE m.userEntityId = :userId) "
            + "ORDER BY al.dateCreated DESC")
    List<PhotoAlbumEntity> findVisibleTo(@Param("userId") UUID userId);
}
