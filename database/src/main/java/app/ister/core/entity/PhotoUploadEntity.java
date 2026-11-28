package app.ister.core.entity;

import app.ister.core.enums.PhotoUploadStatus;
import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.util.UUID;
/**
 * One file a user is uploading into a PHOTO library. Chunks are staged out of the scanners' sight;
 * completing verifies the hash and moves the file to {@link #targetPath}.
 */
@Entity
@Table(name = "photo_upload_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoUploadEntity extends BaseEntity {

    @Column(nullable = false)
    private UUID userEntityId;

    @Column(nullable = false)
    private UUID directoryEntityId;

    private UUID photoAlbumEntityId;

    @Column(nullable = false, length = 512)
    private String fileName;

    @Column(nullable = false, length = 2048)
    private String targetPath;

    @Column(nullable = false)
    private long size;

    @Column(nullable = false, length = 64)
    private String sha256;

    @Column(nullable = false)
    private long receivedBytes;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false, length = 16)
    private PhotoUploadStatus status;

    @Column(length = 1024)
    private String s3UploadId;

    /** "number:etag" of every part received so far, comma separated. */
    @Column(columnDefinition = "text")
    private String s3Parts;

    @Column(length = 64)
    private String deviceId;

    private String deviceAssetId;

    private UUID photoAssetEntityId;
}
