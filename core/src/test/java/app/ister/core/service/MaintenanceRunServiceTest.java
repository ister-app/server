package app.ister.core.service;

import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.repository.MaintenanceRunRepository;
import org.junit.jupiter.api.Test;
import org.mockito.ArgumentCaptor;
import org.springframework.transaction.PlatformTransactionManager;

import java.util.List;
import java.util.Optional;
import java.util.stream.IntStream;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

class MaintenanceRunServiceTest {

    private final MaintenanceRunRepository repository = mock(MaintenanceRunRepository.class);
    private final MaintenanceRunService service =
            new MaintenanceRunService(repository, mock(PlatformTransactionManager.class), "node-a");

    @Test
    void aFirstRunCreatesTheRowWithAtMostFiftyExamples() {
        when(repository.findByJobAndDirectoryName("CACHE_CLEANUP", "cache")).thenReturn(Optional.empty());
        List<String> examples = IntStream.range(0, 80).mapToObj(i -> "/cache/" + i + ".jpg").toList();

        service.recordRun(MaintenanceRunEntity.CACHE_CLEANUP, "cache", true, 80, 4096, 12, examples, null);

        ArgumentCaptor<MaintenanceRunEntity> saved = ArgumentCaptor.forClass(MaintenanceRunEntity.class);
        verify(repository).save(saved.capture());
        MaintenanceRunEntity run = saved.getValue();
        assertNotNull(run.getId());
        assertEquals("node-a", run.getNodeName());
        assertEquals("cache", run.getDirectoryName());
        assertTrue(run.isDryRun());
        assertEquals(80, run.getAffected());
        assertEquals(4096, run.getBytes());
        assertEquals(12, run.getKept());
        assertEquals(MaintenanceRunService.MAX_EXAMPLES, run.getExamples().split("\n").length);
        assertNotNull(run.getRanAt());
        assertNull(run.getError());
    }

    @Test
    void aLaterRunOverwritesTheSameRow() {
        MaintenanceRunEntity existing = new MaintenanceRunEntity(MaintenanceRunEntity.MISSING_FILES, "movies");
        existing.setExamples("/old");
        existing.setError("old failure");
        when(repository.findByJobAndDirectoryName("MISSING_FILES", "movies")).thenReturn(Optional.of(existing));

        service.recordRun(MaintenanceRunEntity.MISSING_FILES, "movies", true, 0, 0, 10, List.of(), null);

        ArgumentCaptor<MaintenanceRunEntity> saved = ArgumentCaptor.forClass(MaintenanceRunEntity.class);
        verify(repository).save(saved.capture());
        assertSame(existing, saved.getValue());
        assertNull(existing.getExamples(), "no findings any more");
        assertNull(existing.getError());
        assertEquals(10, existing.getKept());
    }

    @Test
    void aFailingDatabaseNeverFailsTheJob() {
        when(repository.findByJobAndDirectoryName(any(), any())).thenThrow(new IllegalStateException("db down"));

        assertDoesNotThrow(() -> service.recordRun(MaintenanceRunEntity.CACHE_CLEANUP, "cache", false, 1, 1, 1, null, null));
    }
}
