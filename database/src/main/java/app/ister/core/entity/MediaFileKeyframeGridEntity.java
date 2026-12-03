package app.ister.core.entity;

import jakarta.persistence.Column;
import jakarta.persistence.Entity;
import jakarta.persistence.Id;
import jakarta.persistence.Table;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;

import java.time.Instant;
import java.util.UUID;

/**
 * The keyframe scan of one media file: where its HLS segments may be cut. Written only through
 * {@link app.ister.core.repository.MediaFileKeyframeGridRepository#upsert}; a row whose
 * {@code fileSize} no longer matches the media file belongs to a file that was replaced.
 */
@Entity
@Table(name = "media_file_keyframe_grid")
@Getter
@NoArgsConstructor(access = AccessLevel.PROTECTED)
public class MediaFileKeyframeGridEntity {

    @Id
    @Column(nullable = false)
    private UUID mediaFileEntityId;

    @Column(nullable = false)
    private long fileSize;

    /** Keyframe times at least two seconds apart, in seconds, comma-separated. */
    @Column(nullable = false, columnDefinition = "text")
    private String cutCandidates;

    @Column(nullable = false)
    private double lastKeyframe;

    @Column(nullable = false)
    private double lastPacketEnd;

    @Column(nullable = false)
    private Instant dateCreated;
}
