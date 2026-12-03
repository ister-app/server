package app.ister.transcoder;

import org.junit.jupiter.api.Test;

import java.util.Set;
import java.util.TreeSet;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

class RangePlannerTest {

    private static final long SEEK_WAIT = 8_000;
    private static final Set<Integer> NONE_LOCAL = Set.of();

    private final RangePlanner planner = new RangePlanner();

    private static TreeSet<Integer> segments(int fromInclusive, int toExclusive) {
        TreeSet<Integer> set = new TreeSet<>();
        for (int i = fromInclusive; i < toExclusive; i++) set.add(i);
        return set;
    }

    @Test
    void aColdRenditionGetsAPassThatBeginsAtTheRequestedSegment() {
        RangePlanner.Decision decision = planner.decide(900, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        assertTrue(decision.request());
        assertEquals(900, decision.start());
        assertNull(decision.endExclusive(), "nothing exists further on, so it runs to the end");
    }

    @Test
    void thePassEndsAtTheNextSegmentThatIsAlreadyThere() {
        RangePlanner.Decision decision = planner.decide(10, segments(40, 60), 0, true, SEEK_WAIT, NONE_LOCAL);

        assertEquals(10, decision.start());
        assertEquals(Integer.valueOf(40), decision.endExclusive());
    }

    @Test
    void theSegmentAPassIsWritingIsWaitedFor() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        RangePlanner.Decision again = planner.decide(100, new TreeSet<>(), 500, true, SEEK_WAIT, NONE_LOCAL);

        assertFalse(again.request(), "a second request for the same segment must not start a second pass");
        assertEquals(100, again.start(), "it waits on the pass that started there");
    }

    @Test
    void aSegmentJustAheadOfAFastPassIsWaitedFor() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        // 10 segments in 2 s; 20 more take ~4 s.
        RangePlanner.Decision decision = planner.decide(130, segments(100, 110), 2_000, true, SEEK_WAIT, NONE_LOCAL);

        assertFalse(decision.request());
    }

    @Test
    void aSegmentFarAheadOfASlowPassGetsItsOwn() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        // 2 segments in 4 s; 400 more would take a quarter of an hour.
        RangePlanner.Decision decision = planner.decide(502, segments(100, 102), 4_000, true, SEEK_WAIT, NONE_LOCAL);

        assertTrue(decision.request());
        assertEquals(502, decision.start());
    }

    @Test
    void beforeAnySpeedIsKnownOnlyTheNextFewSegmentsWait() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        assertFalse(planner.decide(102, new TreeSet<>(), 100, true, SEEK_WAIT, NONE_LOCAL).request());
        assertTrue(planner.decide(300, new TreeSet<>(), 100, true, SEEK_WAIT, NONE_LOCAL).request());
    }

    @Test
    void aSegmentBeforeEveryRunningPassGetsItsOwn() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        RangePlanner.Decision decision = planner.decide(20, segments(100, 105), 1_000, true, SEEK_WAIT, NONE_LOCAL);

        assertTrue(decision.request());
        assertEquals(20, decision.start());
        assertEquals(Integer.valueOf(100), decision.endExclusive());
    }

    @Test
    void theNearestPassBelowTheSegmentIsTheOneThatCounts() {
        planner.decide(0, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);
        planner.decide(500, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);
        TreeSet<Integer> existing = segments(0, 3);
        existing.addAll(segments(500, 520));

        // The pass from 0 is hopelessly far away, the one from 500 is almost there.
        assertFalse(planner.decide(521, existing, 2_000, true, SEEK_WAIT, NONE_LOCAL).request());
    }

    @Test
    void aFileThatCannotBeEnteredHalfwayOnlyEverGetsThePassFromZero() {
        RangePlanner.Decision first = planner.decide(900, new TreeSet<>(), 0, false, SEEK_WAIT, NONE_LOCAL);
        RangePlanner.Decision second = planner.decide(950, segments(0, 2), 5_000, false, SEEK_WAIT, NONE_LOCAL);

        assertTrue(first.request());
        assertEquals(0, first.start());
        assertNull(first.endExclusive());
        assertFalse(second.request(), "however far away, the pass from zero is the only one there is");
    }

    @Test
    void aPassStartedByPreTranscodeIsRecognisedWithoutHavingBeenAskedForHere() {
        RangePlanner.Decision decision = planner.decide(1, segments(0, 1), 0, true, SEEK_WAIT, Set.of(0));

        assertFalse(decision.request());
        assertEquals(0, decision.start());
    }

    @Test
    void aLocalPassThatIsGoneIsReplacedAtOnce() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);
        planner.decide(100, new TreeSet<>(), 100, true, SEEK_WAIT, Set.of(100)); // seen running here

        // It stopped (its range ended, it failed, it was preempted) and the segment is still missing.
        RangePlanner.Decision decision = planner.decide(104, segments(100, 104), 200, true, SEEK_WAIT, NONE_LOCAL);

        assertTrue(decision.request());
        assertEquals(104, decision.start());
    }

    @Test
    void aPassOnAnotherNodeIsGivenUpOnWhenItsSegmentsStopComing() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);

        assertFalse(planner.decide(100, new TreeSet<>(), RangePlanner.STALL_MS - 1, true, SEEK_WAIT, NONE_LOCAL).request(),
                "still in the queue, or seeking: it gets time");
        assertTrue(planner.decide(100, new TreeSet<>(), RangePlanner.STALL_MS + 1, true, SEEK_WAIT, NONE_LOCAL).request());
    }

    @Test
    void aPassOnAnotherNodeStaysAliveWhileItsSegmentsArrive() {
        planner.decide(100, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);
        planner.decide(101, segments(100, 101), 15_000, true, SEEK_WAIT, NONE_LOCAL);

        assertFalse(planner.decide(102, segments(100, 102), 30_000, true, SEEK_WAIT, NONE_LOCAL).request());
    }

    @Test
    void aPlannerWithNothingToWatchIsIdle() {
        assertTrue(planner.isIdle());
        planner.decide(5, new TreeSet<>(), 0, true, SEEK_WAIT, NONE_LOCAL);
        assertFalse(planner.isIdle());
    }
}
