package app.ister.api.controller;

import app.ister.api.controller.ConsistencyController.MaintenanceRun;
import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.service.ConsistencyReportService;
import app.ister.core.service.ConsistencyReportService.Check;
import app.ister.core.service.ConsistencyReportService.Report;
import app.ister.core.service.MaintenanceRunService;
import org.junit.jupiter.api.Test;

import java.time.Instant;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

class ConsistencyControllerTest {

    private final ConsistencyReportService reports = mock(ConsistencyReportService.class);
    private final MaintenanceRunService runs = mock(MaintenanceRunService.class);
    private final ConsistencyController controller = new ConsistencyController(reports, runs);

    @Test
    void theReportIsTheServices() {
        UUID library = UUID.randomUUID();
        Report report = new Report(Check.DUPLICATE_TMDB_IDS, 0, List.of());
        when(reports.report(Check.DUPLICATE_TMDB_IDS, library, 25)).thenReturn(report);

        assertSame(report, controller.consistencyReport(Check.DUPLICATE_TMDB_IDS, library, 25));
    }

    @Test
    void aRunIsMappedWithItsExamplesAsAList() {
        MaintenanceRunEntity withExamples = new MaintenanceRunEntity(MaintenanceRunEntity.CACHE_CLEANUP, "cache");
        withExamples.setNodeName("node-a");
        withExamples.setRanAt(Instant.parse("2026-12-23T04:30:00Z"));
        withExamples.setDryRun(true);
        withExamples.setAffected(2);
        withExamples.setBytes(5_000_000_000L);
        withExamples.setKept(7);
        withExamples.setExamples("/cache/a.jpg\n/cache/b.jpg");
        MaintenanceRunEntity failed = new MaintenanceRunEntity(MaintenanceRunEntity.MISSING_FILES, "movies");
        failed.setNodeName("node-b");
        failed.setRanAt(Instant.parse("2026-12-20T05:00:00Z"));
        failed.setError("not mounted");
        when(runs.runs()).thenReturn(List.of(withExamples, failed));

        List<MaintenanceRun> result = controller.maintenanceRuns();

        assertEquals(new MaintenanceRun("CACHE_CLEANUP", "cache", "node-a", "2026-12-23T04:30:00Z", true, 2,
                5_000_000_000d, 7, List.of("/cache/a.jpg", "/cache/b.jpg"), null), result.get(0));
        assertTrue(result.get(1).examples().isEmpty());
        assertEquals("not mounted", result.get(1).error());
        assertNull(result.get(0).error());
    }
}
