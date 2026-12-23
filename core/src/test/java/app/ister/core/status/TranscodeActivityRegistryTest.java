package app.ister.core.status;

import app.ister.core.eventdata.TranscodeActivityStatusData;
import app.ister.core.eventdata.TranscodeActivityStatusData.TranscodePass;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

import java.time.Instant;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

class TranscodeActivityRegistryTest {

    private TranscodeActivityRegistry registry;

    @BeforeEach
    void setUp() {
        registry = new TranscodeActivityRegistry();
    }

    private static TranscodeActivityStatusData snapshot(String node, Instant timestamp, TranscodePass... passes) {
        return new TranscodeActivityStatusData(node, timestamp, List.of(passes));
    }

    private static TranscodePass pass(String mediaFileId) {
        return new TranscodePass(mediaFileId, "movie.mkv", "video_720p", false, Instant.now());
    }

    @Test
    void keepsTheLatestSnapshotPerNode() {
        registry.update(snapshot("node-a", Instant.now(), pass("id-1")));
        registry.update(snapshot("node-a", Instant.now(), pass("id-2")));
        registry.update(snapshot("node-b", Instant.now(), pass("id-3")));

        var nodes = registry.nodesSnapshot();
        assertEquals(2, nodes.size());
        assertEquals("id-2", nodes.getFirst().getPasses().getFirst().getMediaFileId());
    }

    @Test
    void anEmptyPassListRemovesTheNode() {
        registry.update(snapshot("node-a", Instant.now(), pass("id-1")));

        registry.update(snapshot("node-a", Instant.now()));

        assertTrue(registry.nodesSnapshot().isEmpty());
    }

    @Test
    void sweepDropsEntriesOlderThanTheExpiry() {
        registry.update(snapshot("node-dead", Instant.now().minus(TranscodeActivityRegistry.EXPIRY).minusSeconds(1),
                pass("id-1")));
        registry.update(snapshot("node-live", Instant.now(), pass("id-2")));

        registry.sweep();

        var nodes = registry.nodesSnapshot();
        assertEquals(1, nodes.size());
        assertEquals("node-live", nodes.getFirst().getNodeName());
    }

    @Test
    void anIdleNodeKeepsItsCapacityAndItsEndedPasses() {
        registry.update(snapshot("node-a", Instant.now(), pass("id-1")));
        var ended = TranscodeActivityStatusData.EndedPass.builder().mediaFileId("id-1").outcome("STOPPED").build();
        registry.update(new TranscodeActivityStatusData("node-a", Instant.now(), List.of(),
                new TranscodeActivityStatusData.Capacity(2, 0, 4, 0), List.of(ended)));

        assertTrue(registry.nodesSnapshot().isEmpty());
        var history = registry.historySnapshot();
        assertEquals(1, history.size());
        assertEquals(2, history.getFirst().getCapacity().getFileSlots());
        assertEquals("STOPPED", history.getFirst().getEnded().getFirst().getOutcome());
    }

    @Test
    void aNodeWithWaitingPassesIsNotIdle() {
        registry.update(new TranscodeActivityStatusData("node-a", Instant.now(), List.of(),
                new TranscodeActivityStatusData.Capacity(2, 2, 4, 3), List.of()));

        assertEquals(1, registry.nodesSnapshot().size());
    }

    @Test
    void anOlderNodeWithoutCapacityLeavesNoHistoryAndASilentNodeLosesIt() {
        registry.update(snapshot("node-old", Instant.now(), pass("id-1")));
        registry.update(new TranscodeActivityStatusData("node-gone",
                Instant.now().minus(TranscodeActivityRegistry.HISTORY_EXPIRY).minusSeconds(1), List.of(),
                new TranscodeActivityStatusData.Capacity(2, 0, 4, 0), List.of()));

        registry.sweep();

        assertTrue(registry.historySnapshot().isEmpty());
    }
}
