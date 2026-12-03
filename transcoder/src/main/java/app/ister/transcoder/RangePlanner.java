package app.ister.transcoder;

import java.util.Iterator;
import java.util.NavigableSet;
import java.util.Set;
import java.util.TreeMap;
import java.util.function.IntPredicate;

/**
 * Decides, for one rendition, what a request for a segment that does not exist yet should do:
 * wait for a pass that is on its way there, or ask for a pass that begins at that segment.
 * <p>
 * It knows nothing about FFmpeg or nodes. All it sees is which segments are in the cache
 * directory right now and which passes this node asked for, and it measures how fast those
 * are advancing by watching the segments arrive. That is the same evidence whether the pass
 * runs in this process, on a helper, or on another node of an S3 directory — which is why the
 * decision is made here, where the viewer is, and not where the encoder is.
 */
final class RangePlanner {

    /** A pass this node cannot see running is given up on after this long without a new segment. */
    static final long STALL_MS = 20_000;

    /** Without a measured speed yet, a request this close behind the head of a pass just waits. */
    static final int BLIND_WAIT_SEGMENTS = 2;

    /**
     * @param request      true: ask for a pass over {@code [start, endExclusive)}; false: wait for
     *                     the pass that started at {@code start}
     * @param endExclusive the next segment that already exists, or null to run to the end
     */
    record Decision(boolean request, int start, Integer endExclusive) {
    }

    private static final class Tracked {
        final int start;
        final long requestedAt;
        int head;
        long advancedAt;
        boolean seenLocally;

        Tracked(int start, long now) {
            this.start = start;
            this.requestedAt = now;
            this.head = start;
            this.advancedAt = now;
        }
    }

    private final TreeMap<Integer, Tracked> tracked = new TreeMap<>();

    /**
     * @param index         the segment a viewer asked for, which is not there
     * @param existing      the segments that are
     * @param seekable      whether a pass may begin halfway; if not, the only pass is the one from zero
     * @param seekWaitMs    how long a viewer may wait for a running pass before one is started at {@code index}
     * @param localStarts   start segments of the passes on this rendition that are queued or running
     *                      in this process — whoever asked for them (a pre-transcode did not ask here)
     */
    synchronized Decision decide(int index, NavigableSet<Integer> existing, long now, boolean seekable,
                                 long seekWaitMs, Set<Integer> localStarts) {
        for (int start : localStarts) {
            tracked.computeIfAbsent(start, s -> new Tracked(s, now));
        }
        refresh(existing, now, localStarts::contains);
        int wanted = seekable ? index : 0;
        var covering = tracked.floorEntry(wanted);
        if (covering != null && reachesInTime(covering.getValue(), index, now, seekable, seekWaitMs)) {
            return new Decision(false, covering.getKey(), null);
        }
        tracked.put(wanted, new Tracked(wanted, now));
        return new Decision(true, wanted, seekable ? existing.higher(index) : null);
    }

    private static boolean reachesInTime(Tracked pass, int index, long now, boolean seekable, long seekWaitMs) {
        int distance = index - pass.head;
        if (!seekable || distance <= 0) {
            return true; // it is the only pass there can be, or this segment is the one it is writing
        }
        int produced = pass.head - pass.start;
        if (produced == 0) {
            return distance <= BLIND_WAIT_SEGMENTS;
        }
        long elapsed = Math.max(1, now - pass.requestedAt);
        return distance * elapsed / produced <= seekWaitMs;
    }

    /** Moves every pass's head to where its segments have got to, and drops the ones that are gone. */
    private void refresh(NavigableSet<Integer> existing, long now, IntPredicate locallyActive) {
        for (Iterator<Tracked> it = tracked.values().iterator(); it.hasNext(); ) {
            Tracked pass = it.next();
            int head = firstMissing(existing, pass.head);
            if (head > pass.head) {
                pass.head = head;
                pass.advancedAt = now;
            }
            boolean local = locallyActive.test(pass.start);
            pass.seenLocally |= local;
            // A pass seen in this process is alive exactly as long as it is here. One that never
            // showed up runs elsewhere (or is still in the queue): its segments are the only sign.
            boolean alive = pass.seenLocally ? local : now - pass.advancedAt < STALL_MS;
            if (!alive) {
                it.remove();
            }
        }
    }

    private static int firstMissing(NavigableSet<Integer> existing, int from) {
        int i = from;
        while (existing.contains(i)) {
            i++;
        }
        return i;
    }

    synchronized boolean isIdle() {
        return tracked.isEmpty();
    }
}
