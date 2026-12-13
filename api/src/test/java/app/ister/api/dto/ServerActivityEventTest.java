package app.ister.api.dto;

import app.ister.api.dto.ServerActivityEvent.EventFailure;
import app.ister.api.dto.ServerActivityEvent.HelperDisk;
import app.ister.api.dto.ServerActivityEvent.NodeDirectory;
import app.ister.api.dto.ServerActivityEvent.NodeInfo;
import app.ister.api.dto.ServerActivityEvent.ProcessingItem;
import app.ister.api.dto.ServerActivityEvent.QueueStat;
import app.ister.api.dto.ServerActivityEvent.ServerActivityEventType;
import app.ister.api.dto.ServerActivityEvent.TranscodePass;
import app.ister.core.eventdata.EventFailureStatusData;
import app.ister.core.eventdata.NodeActivityStatusData;
import app.ister.core.eventdata.QueueStatsStatusData;
import app.ister.core.eventdata.TranscodeActivityStatusData;
import org.junit.jupiter.api.Test;

import java.time.Instant;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

class ServerActivityEventTest {

    private static final Instant NOW = Instant.parse("2026-08-04T10:00:00Z");
    private static final Instant STARTED = Instant.parse("2026-08-04T09:59:30Z");

    @Test
    void nodeActivityCarriesTheProcessingItemsCountersAndNodeFacts() {
        NodeActivityStatusData data = NodeActivityStatusData.builder()
                .nodeName("node-a").timestamp(NOW).processedCount(120).failedCount(3)
                .processing(List.of(NodeActivityStatusData.ProcessingItem.builder()
                        .queue("app.ister.server.MediaFileFound").eventType("MEDIA_FILE_FOUND").startedAt(STARTED)
                        .subject("Heat (1995).mkv").step("probe").context("Heat").contextType("MOVIE")
                        .contextId("42").directory("movies-1").library("Movies").build()))
                .facts(NodeActivityStatusData.NodeFacts.builder()
                        .hostname("host-a").startedAt(STARTED).javaVersion("25").availableProcessors(8)
                        .maxMemoryBytes(8_000_000_000L)
                        .directories(List.of(
                                NodeActivityStatusData.DirectoryFact.builder().name("movies-1").path("/mnt/movies")
                                        .type("LIBRARY").library("Movies").totalBytes(4_000_000_000_000L)
                                        .freeBytes(1_500_000_000_000L).writable(true).build(),
                                // An S3 directory reports no sizes.
                                NodeActivityStatusData.DirectoryFact.builder().name("s3-1").path("s3://bucket/x")
                                        .type("LIBRARY").library("Shows").build()))
                        .helperDisks(List.of(
                                NodeActivityStatusData.HelperDiskFact.builder().name("other-disk")
                                        .jobs(List.of("TRANSCODE")).build(),
                                NodeActivityStatusData.HelperDiskFact.builder().name("legacy-disk").build()))
                        .offloadJobs(List.of("SUBTITLES"))
                        .build())
                .build();

        ServerActivityEvent event = ServerActivityEvent.from(data);

        assertEquals(new ServerActivityEvent(ServerActivityEventType.NODE_ACTIVITY, "node-a", "2026-08-04T10:00:00Z",
                List.of(new ProcessingItem("app.ister.server.MediaFileFound", "MEDIA_FILE_FOUND",
                        "2026-08-04T09:59:30Z", "Heat (1995).mkv", "probe", "Heat", "MOVIE", "42", "movies-1", "Movies")),
                120L, 3L, null, null, null,
                new NodeInfo("host-a", "2026-08-04T09:59:30Z", "25", 8, 8_000_000_000d,
                        List.of(new NodeDirectory("movies-1", "/mnt/movies", "LIBRARY", "Movies",
                                        4_000_000_000_000d, 1_500_000_000_000d, true),
                                new NodeDirectory("s3-1", "s3://bucket/x", "LIBRARY", "Shows", null, null, null)),
                        List.of(new HelperDisk("other-disk", List.of("TRANSCODE")),
                                new HelperDisk("legacy-disk", List.of())),
                        List.of("SUBTITLES"))), event);
    }

    @Test
    void nodeActivityFromAnOlderNodeHasNoNodeInfo() {
        ServerActivityEvent event = ServerActivityEvent.from(
                new NodeActivityStatusData("node-old", NOW, List.of(), 1, 0));

        assertNull(event.nodeInfo());
        assertEquals(List.of(), event.processing());
        assertEquals(1L, event.processedCount());
        assertEquals(0L, event.failedCount());
    }

    @Test
    void nodeFactsWithoutListsBecomeEmptyListsAndAMissingStartTimeStaysNull() {
        ServerActivityEvent event = ServerActivityEvent.from(NodeActivityStatusData.builder()
                .nodeName("node-a").timestamp(NOW).processing(List.of())
                .facts(NodeActivityStatusData.NodeFacts.builder().hostname("host-a").build()).build());

        assertEquals(new NodeInfo("host-a", null, null, 0, 0d, List.of(), List.of(), List.of()), event.nodeInfo());
    }

    @Test
    void queueStatsOnlySetsTheQueueStats() {
        ServerActivityEvent event = ServerActivityEvent.from(QueueStatsStatusData.builder()
                .nodeName("node-a").timestamp(NOW)
                .stats(List.of(new QueueStatsStatusData.QueueStat("app.ister.server.ImageFound", 17, 2))).build());

        assertEquals(new ServerActivityEvent(ServerActivityEventType.QUEUE_STATS, "node-a", "2026-08-04T10:00:00Z",
                null, null, null, List.of(new QueueStat("app.ister.server.ImageFound", 17, 2)), null, null, null),
                event);
    }

    @Test
    void failureOnlySetsTheFailure() {
        ServerActivityEvent event = ServerActivityEvent.from(EventFailureStatusData.builder()
                .nodeName("node-a").timestamp(NOW).queue("app.ister.server.ShowFound").eventType("SHOW_FOUND")
                .errorMessage("TMDB 503").build());

        assertEquals(new ServerActivityEvent(ServerActivityEventType.FAILURE, "node-a", "2026-08-04T10:00:00Z",
                null, null, null, null,
                new EventFailure("node-a", "app.ister.server.ShowFound", "SHOW_FOUND", "TMDB 503",
                        "2026-08-04T10:00:00Z"), null, null), event);
    }

    @Test
    void transcodeActivityStampsEveryPassWithItsNode() {
        ServerActivityEvent event = ServerActivityEvent.from(TranscodeActivityStatusData.builder()
                .nodeName("node-b").timestamp(NOW)
                .passes(List.of(
                        new TranscodeActivityStatusData.TranscodePass("mf-1", "Heat", "1080p", false, STARTED,
                                "Heat", "MOVIE", "42"),
                        new TranscodeActivityStatusData.TranscodePass("mf-2", "Ronin", "audio", true, STARTED)))
                .build());

        assertEquals(new ServerActivityEvent(ServerActivityEventType.TRANSCODE_ACTIVITY, "node-b",
                "2026-08-04T10:00:00Z", null, null, null, null, null,
                List.of(new TranscodePass("node-b", "mf-1", "Heat", "1080p", false, "2026-08-04T09:59:30Z",
                                "Heat", "MOVIE", "42"),
                        new TranscodePass("node-b", "mf-2", "Ronin", "audio", true, "2026-08-04T09:59:30Z",
                                null, null, null)), null), event);
    }
}
