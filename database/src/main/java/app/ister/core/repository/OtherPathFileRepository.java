package app.ister.core.repository;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.OtherPathFileEntity;
import app.ister.core.enums.PathFileType;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;
import org.springframework.stereotype.Repository;

import java.time.Instant;
import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

@Repository
public interface OtherPathFileRepository extends JpaRepository<OtherPathFileEntity, UUID> {
    Optional<OtherPathFileEntity> findByDirectoryEntityAndPath(DirectoryEntity directoryEntity, String path);

    List<OtherPathFileEntity> findByDirectoryEntity(DirectoryEntity directoryEntity);

    /** The files of one type in a directory whose path starts with {@code pathPrefix} (the sidecar subtitles of a media file). */
    List<OtherPathFileEntity> findByDirectoryEntityIdAndPathFileTypeAndPathStartingWith(UUID directoryEntityId, PathFileType pathFileType, String pathPrefix);

    /**
     * NFO files nothing was read from and subtitles that belong to no media file, registered before
     * {@code before}: the event that should have done it is gone, or there is nothing to be had.
     */
    @Query("SELECT o FROM OtherPathFileEntity o WHERE o.directoryEntityId = :directoryEntityId AND o.dateCreated < :before AND ("
            + "(o.pathFileType = app.ister.core.enums.PathFileType.NFO AND o.metadataEntity IS NULL)"
            + " OR (o.pathFileType = app.ister.core.enums.PathFileType.SUBTITLE"
            + " AND NOT EXISTS (SELECT st.id FROM MediaFileStreamEntity st WHERE st.path = o.path)))")
    List<OtherPathFileEntity> findNeverRead(@Param("directoryEntityId") UUID directoryEntityId, @Param("before") Instant before);

    /** All paths of a directory (missing-files check). */
    @Query("SELECT o.path FROM OtherPathFileEntity o WHERE o.directoryEntityId = :directoryEntityId")
    List<String> findPathsByDirectoryEntityId(@Param("directoryEntityId") UUID directoryEntityId);

    /** Which of the given paths are already known in a directory (upload preview: "exists" check). */
    @Query("SELECT o.path FROM OtherPathFileEntity o WHERE o.directoryEntityId = :directoryEntityId AND o.path IN :paths")
    List<String> findPathsByDirectoryEntityIdAndPathIn(@Param("directoryEntityId") UUID directoryEntityId,
                                                       @Param("paths") Collection<String> paths);

    Optional<OtherPathFileEntity> findByMetadataEntity(MetadataEntity metadataEntity);

    Optional<OtherPathFileEntity> findByMediaFileStreamEntity(MediaFileStreamEntity mediaFileStreamEntity);
}
