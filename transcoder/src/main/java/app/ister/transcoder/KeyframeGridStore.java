package app.ister.transcoder;

import app.ister.core.entity.MediaFileKeyframeGridEntity;
import app.ister.core.repository.MediaFileKeyframeGridRepository;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.TransactionDefinition;
import org.springframework.transaction.support.TransactionTemplate;

import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.stream.Collectors;

/**
 * Keeps the keyframe scan of a media file in the database, so that the first playback after a
 * restart does not read the timestamp of every video packet again — minutes, for a film on a
 * network mount, during which the player waits for its playlist.
 * <p>
 * It is a cache and behaves like one: a database that cannot be reached, a row that cannot be
 * read or one that belongs to a file since replaced all mean "not stored", and the file is
 * scanned.
 * <p>
 * Both directions run in a transaction of their own. Callers are often inside a read-only
 * transaction (a pass being started): an upsert there fails, and although the failure is
 * swallowed here, it would leave the caller's transaction rollback-only and fail the caller
 * after all.
 */
@Component
@Slf4j
public class KeyframeGridStore {

    private final MediaFileKeyframeGridRepository repository;
    private final TransactionTemplate ownTransaction;

    public KeyframeGridStore(MediaFileKeyframeGridRepository repository,
                             PlatformTransactionManager transactionManager) {
        this.repository = repository;
        this.ownTransaction = new TransactionTemplate(transactionManager);
        this.ownTransaction.setPropagationBehavior(TransactionDefinition.PROPAGATION_REQUIRES_NEW);
    }

    /** The stored scan of the media file, if there is one for a file of this size. */
    public Optional<FfprobeService.VideoTiming> load(UUID mediaFileId, long fileSize) {
        try {
            return ownTransaction.execute(_ -> repository.findById(mediaFileId)
                    .filter(row -> row.getFileSize() == fileSize)
                    .map(KeyframeGridStore::toTiming));
        } catch (RuntimeException e) {
            log.debug("Could not read the stored keyframe grid of {}: {}", mediaFileId, e.toString());
            return Optional.empty();
        }
    }

    public void save(UUID mediaFileId, long fileSize, FfprobeService.VideoTiming timing) {
        if (timing == null || timing.cutCandidates().isEmpty()
                || Double.isNaN(timing.lastKeyframe()) || Double.isNaN(timing.lastPacketEnd())) {
            return; // nothing a later playback could not find out at once
        }
        try {
            ownTransaction.executeWithoutResult(_ -> repository.upsert(mediaFileId, fileSize,
                    encode(timing.cutCandidates()), timing.lastKeyframe(), timing.lastPacketEnd()));
        } catch (RuntimeException e) {
            log.warn("Could not store the keyframe grid of {}: {}", mediaFileId, e.toString());
        }
    }

    private static FfprobeService.VideoTiming toTiming(MediaFileKeyframeGridEntity row) {
        return new FfprobeService.VideoTiming(decode(row.getCutCandidates()), row.getLastKeyframe(),
                row.getLastPacketEnd());
    }

    /** {@code Double.toString} round-trips exactly; the grid must be the same to the last bit on every node. */
    static String encode(List<Double> times) {
        return times.stream().map(d -> Double.toString(d)).collect(Collectors.joining(","));
    }

    static List<Double> decode(String encoded) {
        List<Double> times = new ArrayList<>();
        if (encoded == null || encoded.isBlank()) {
            return times;
        }
        for (String part : encoded.split(",")) {
            times.add(Double.parseDouble(part));
        }
        return List.copyOf(times);
    }
}
