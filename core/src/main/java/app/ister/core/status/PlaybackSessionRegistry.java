package app.ister.core.status;

import app.ister.core.eventdata.PlaybackStatusData;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Component;

import java.time.Clock;
import java.time.Duration;
import java.time.Instant;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Active playback sessions across the cluster, keyed by play queue. Expiry is based on
 * the local receive time of the last heartbeat (not the producer timestamp), so clock
 * skew between nodes cannot expire live sessions; the producer timestamp is only used
 * to drop out-of-order fan-out deliveries.
 */
@Component
public class PlaybackSessionRegistry {

    /** @param pausedSince when this node first saw the session paused; null while it plays */
    private record Entry(PlaybackStatusData data, Instant receivedAt, Instant pausedSince) {
    }

    /**
     * Somebody playing a media file, as the transcoder needs to know it: where they are, and
     * for how long they have been paused ({@link Duration#ZERO} while playing).
     */
    public record Viewer(long positionInMilliseconds, Duration pausedFor) {
    }

    private final Map<java.util.UUID, Entry> sessions = new ConcurrentHashMap<>();
    private final Clock clock;

    @Autowired
    public PlaybackSessionRegistry() {
        this(Clock.systemUTC());
    }

    PlaybackSessionRegistry(Clock clock) {
        this.clock = clock;
    }

    public void update(PlaybackStatusData heartbeat) {
        Instant now = clock.instant();
        boolean paused = heartbeat.getPlayState() == app.ister.core.enums.PlayState.PAUSED;
        sessions.merge(heartbeat.getPlayQueueId(), new Entry(heartbeat, now, paused ? now : null),
                (existing, incoming) -> {
                    if (isStale(existing.data(), incoming.data())) return existing;
                    // A pause began when it was first seen, not at its latest heartbeat.
                    return paused && existing.pausedSince() != null
                            ? new Entry(incoming.data(), incoming.receivedAt(), existing.pausedSince())
                            : incoming;
                });
    }

    /**
     * The playback sessions that have {@code mediaFileId} open. Reading and game sessions are
     * not viewers: nothing is transcoded for them.
     */
    public List<Viewer> viewersOf(java.util.UUID mediaFileId) {
        Instant now = clock.instant();
        return sessions.values().stream()
                .filter(entry -> mediaFileId.equals(entry.data().getMediaFileId()))
                .filter(entry -> entry.data().getActivityKind() == null
                        || entry.data().getActivityKind() == app.ister.core.enums.ActivityKind.PLAYBACK)
                .map(entry -> new Viewer(entry.data().getProgressInMilliseconds(),
                        entry.pausedSince() == null ? Duration.ZERO : Duration.between(entry.pausedSince(), now)))
                .toList();
    }

    private static boolean isStale(PlaybackStatusData existing, PlaybackStatusData incoming) {
        return existing.getTimestamp() != null && incoming.getTimestamp() != null
                && incoming.getTimestamp().isBefore(existing.getTimestamp());
    }

    /**
     * Drops sessions whose client stopped sending heartbeats; returns true when
     * anything expired, so the caller knows to broadcast the new now-playing list.
     */
    public boolean removeExpired(Duration timeout) {
        Instant cutoff = clock.instant().minus(timeout);
        return sessions.values().removeIf(entry -> entry.receivedAt().isBefore(cutoff));
    }

    /** Drops one session (an activity that ended explicitly); true when it was present. */
    public boolean remove(java.util.UUID playQueueId) {
        return sessions.remove(playQueueId) != null;
    }

    public java.util.Optional<PlaybackStatusData> find(java.util.UUID playQueueId) {
        return java.util.Optional.ofNullable(sessions.get(playQueueId)).map(Entry::data);
    }

    public List<PlaybackStatusData> snapshot() {
        return sessions.values().stream()
                .map(Entry::data)
                .sorted(Comparator.comparing(PlaybackStatusData::getUserName,
                        Comparator.nullsLast(Comparator.naturalOrder())))
                .toList();
    }
}
