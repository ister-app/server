package app.ister.transcoder;

import app.ister.core.entity.MediaFileKeyframeGridEntity;
import app.ister.core.repository.MediaFileKeyframeGridRepository;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;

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
 */
@Component
@RequiredArgsConstructor
@Slf4j
public class KeyframeGridStore {

    private final MediaFileKeyframeGridRepository repository;

    /** The stored scan of the media file, if there is one for a file of this size. */
    public Optional<FfprobeService.VideoTiming> load(UUID mediaFileId, long fileSize) {
        try {
            return repository.findById(mediaFileId)
                    .filter(row -> row.getFileSize() == fileSize)
                    .map(KeyframeGridStore::toTiming);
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
            repository.upsert(mediaFileId, fileSize, encode(timing.cutCandidates()),
                    timing.lastKeyframe(), timing.lastPacketEnd());
        } catch (RuntimeException e) {
            log.debug("Could not store the keyframe grid of {}: {}", mediaFileId, e.toString());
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
