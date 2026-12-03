package app.ister.core.repository;

import app.ister.core.entity.MediaFileKeyframeGridEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;
import org.springframework.transaction.annotation.Transactional;

import java.util.UUID;

public interface MediaFileKeyframeGridRepository extends JpaRepository<MediaFileKeyframeGridEntity, UUID> {

    /**
     * Stores the scan of a media file, replacing an older one. An upsert because two nodes (or two
     * passes on one node) can finish scanning the same file at the same moment; and it quietly
     * does nothing when the media file row is gone, which a scan of several minutes can outlive.
     */
    @Modifying
    @Transactional
    @Query(value = """
            INSERT INTO media_file_keyframe_grid
                (media_file_entity_id, file_size, cut_candidates, last_keyframe, last_packet_end, date_created)
            SELECT :mediaFileId, :fileSize, :cutCandidates, :lastKeyframe, :lastPacketEnd, clock_timestamp()
            WHERE EXISTS (SELECT 1 FROM media_file_entity WHERE id = :mediaFileId)
            ON CONFLICT (media_file_entity_id) DO UPDATE SET
                file_size = EXCLUDED.file_size,
                cut_candidates = EXCLUDED.cut_candidates,
                last_keyframe = EXCLUDED.last_keyframe,
                last_packet_end = EXCLUDED.last_packet_end,
                date_created = EXCLUDED.date_created""",
            nativeQuery = true)
    void upsert(@Param("mediaFileId") UUID mediaFileId, @Param("fileSize") long fileSize,
                @Param("cutCandidates") String cutCandidates, @Param("lastKeyframe") double lastKeyframe,
                @Param("lastPacketEnd") double lastPacketEnd);
}
