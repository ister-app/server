package app.ister.core.repository;

import app.ister.core.entity.PhotoUploadEntity;
import app.ister.core.enums.PhotoUploadStatus;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoUploadRepository extends JpaRepository<PhotoUploadEntity, UUID> {
    Optional<PhotoUploadEntity> findFirstByUserEntityIdAndSha256AndStatus(UUID userEntityId, String sha256, PhotoUploadStatus status);

    List<PhotoUploadEntity> findByStatusAndDateUpdatedBefore(PhotoUploadStatus status, java.time.Instant cutoff);

    boolean existsByDirectoryEntityIdAndTargetPathAndStatus(UUID directoryEntityId, String targetPath, PhotoUploadStatus status);
}
