package app.ister.core.entity;

import app.ister.core.enums.PhotoKind;
import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

import java.time.Instant;
import java.time.LocalDateTime;
import java.util.UUID;

/**
 * A photo or video in a PHOTO library. Who may see it follows from its {@link PhotoRootEntity}
 * (and from the albums it is in), never from the library alone. The row is created by the scanner
 * with what the path and file attributes say; {@code PHOTO_FILE_FOUND} then reads the file and
 * fills the rest ({@link #processed}).
 */
@Entity
@Table(name = "photo_asset_entity", uniqueConstraints = @UniqueConstraint(
        name = "photo_asset_path_uq", columnNames = {"directoryEntityId", "path"}))
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoAssetEntity extends FileFromPathEntity {

    @Column(nullable = false)
    private UUID photoRootEntityId;

    /** Folder relative to the directory root ("anna/2024/05"). */
    @Column(nullable = false, length = 2048)
    private String folder;

    @Column(nullable = false, length = 512)
    private String fileName;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false, length = 8)
    private PhotoKind kind;

    @Column(nullable = false)
    private long size;

    @Column(length = 64)
    private String sha256;

    @Column(length = 64)
    private String mimeType;

    /** Local wall-clock time of the shot; the timeline orders on it. */
    @Column(nullable = false)
    private LocalDateTime takenAt;

    private Integer takenAtOffsetMinutes;

    private Integer width;

    private Integer height;

    private Long durationMs;

    @Column(length = 128)
    private String make;

    @Column(length = 128)
    private String model;

    private String lens;

    @Column(name = "f_number")
    private Double fNumber;

    @Column(length = 32)
    private String exposureTime;

    private Integer iso;

    private Double focalLength;

    private Double latitude;

    private Double longitude;

    private Double altitude;

    private UUID photoPlaceEntityId;

    /** When the geocoder answered for this photo, with a place or with "nothing here". */
    private Instant placeLookupAt;

    @Column(length = 64)
    private String blurHash;

    /** The derived JPEG thumbnails are cut from (rotated, at most 2048 px), in a cache directory. */
    @Column(length = 2048)
    private String previewPath;

    private UUID previewDirectoryEntityId;

    /** Apple's id shared by the still and the clip of a live photo. */
    @Column(length = 64)
    private String contentIdentifier;

    /** On the clip of a live photo: the still it belongs to; such a row never shows on its own. */
    private UUID liveParentId;

    /** Google motion photo: where the embedded mp4 starts inside the still. */
    private Long motionOffset;

    private Long motionLength;

    private UUID uploadedByUserEntityId;

    private Instant trashedAt;

    private UUID trashedByUserEntityId;

    /** "Empty the trash": the owning node deletes the file at its next purge run. */
    @Column(nullable = false)
    private boolean purgeRequested;

    @Column(nullable = false)
    private boolean processed;
}
