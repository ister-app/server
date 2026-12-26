package app.ister.core.entity;

import app.ister.core.enums.StreamCodecType;
import com.fasterxml.jackson.annotation.JsonBackReference;
import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;

@Entity
@Table(uniqueConstraints = @UniqueConstraint(columnNames = {"mediaFileEntityId", "streamIndex", "path"}))
@Getter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class MediaFileStreamEntity extends BaseEntity {

    @Getter(onMethod = @__(@JsonBackReference))
    @ManyToOne(optional = false)
    private MediaFileEntity mediaFileEntity;

    private int streamIndex;

    @Column(nullable = false)
    private String codecName;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false)
    private StreamCodecType codecType;

    @Column(nullable = false)
    private int width;

    @Column(nullable = false)
    private int height;

    @Column(nullable = false)
    private String path;

    // https://en.wikipedia.org/wiki/ISO_639-3
    private String language;

    private String title;

    /**
     * Baked-in black-bar crop rect (source pixels), detected with ffmpeg
     * cropdetect after the stream rows are built — hence the setters. Null =
     * never detected; equal to the full frame = detected, no bars.
     */
    // Explicit column names: Hibernate's camel-to-underscores strategy only
    // splits before an uppercase that is followed by a lowercase, so cropX
    // would map to "cropx" instead of "crop_x".
    @Setter
    @Column(name = "crop_x")
    private Integer cropX;
    @Setter
    @Column(name = "crop_y")
    private Integer cropY;
    @Setter
    @Column(name = "crop_width")
    private Integer cropWidth;
    @Setter
    @Column(name = "crop_height")
    private Integer cropHeight;

    /**
     * What a video stream is made of, as ffprobe names it: the profile ("Main 10") and level
     * (153 for 5.1) it was encoded with, its pixel format ("yuv420p10le"), the transfer and
     * primaries its colours are to be read with ("smpte2084" and "bt2020" for HDR10), and its
     * frame rate. A null {@code pixFmt} on a video stream means the file was analyzed before
     * these existed; the scanner's backfill fills them in. Hence the setters.
     */
    @Setter
    private String profile;
    @Setter
    private Integer level;
    @Setter
    private String pixFmt;
    @Setter
    private String colorTransfer;
    @Setter
    private String colorPrimaries;
    @Setter
    private Double frameRate;

    /**
     * The Dolby Vision configuration of a video stream: its profile (5, 7, 8), its level, and
     * what the stream is without Dolby Vision (1 = HDR10, 2 = SDR, 4 = HLG, 0 = nothing a
     * player without Dolby Vision can show). All null for a stream without Dolby Vision.
     */
    @Setter
    private Integer dvProfile;
    @Setter
    private Integer dvLevel;
    @Setter
    private Integer dvCompatibility;

    /**
     * True when extracting this subtitle stream to SRT was attempted during analysis
     * but failed (ffmpeg failure). Null = never attempted or not applicable. The
     * extraction skips streams marked true, so a redelivered event does not retry a
     * permanently failing one; a re-analysis rewrites the rows and retries anyway.
     */
    @Setter
    private Boolean extractionFailed;
}
