package app.ister.core.service;

import app.ister.core.entity.MaintenanceRunEntity;
import org.junit.jupiter.api.Test;
import org.springframework.scheduling.support.ScheduledTaskObservationContext;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.contains;
import static org.mockito.ArgumentMatchers.isNull;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;

class ScheduledFailureRecorderTest {

    private final MaintenanceRunService runs = mock(MaintenanceRunService.class);
    private final ScheduledFailureRecorder recorder = new ScheduledFailureRecorder(runs);

    public void weekly() {
        // the scheduled method these observations are about
    }

    private ScheduledTaskObservationContext run(Throwable error) throws NoSuchMethodException {
        ScheduledTaskObservationContext context = new ScheduledTaskObservationContext(this,
                ScheduledFailureRecorderTest.class.getMethod("weekly"));
        if (error != null) {
            context.setError(error);
        }
        return context;
    }

    @Test
    void aRunThatSucceedsLeavesNoTrace() throws Exception {
        assertTrue(recorder.supportsContext(run(null)));

        recorder.onStop(run(null));

        verifyNoInteractions(runs);
    }

    @Test
    void aFailedRunIsRecordedWithItsRootCause() throws Exception {
        recorder.onStop(run(new IllegalStateException("JDBC exception executing SQL",
                new java.sql.SQLException("cannot execute INSERT in a read-only transaction"))));

        verify(runs).recordRun(org.mockito.ArgumentMatchers.eq(MaintenanceRunEntity.SCHEDULED_TASK),
                org.mockito.ArgumentMatchers.eq("ScheduledFailureRecorderTest.weekly"),
                org.mockito.ArgumentMatchers.eq(true), org.mockito.ArgumentMatchers.eq(0L),
                org.mockito.ArgumentMatchers.eq(0L), org.mockito.ArgumentMatchers.eq(0L), isNull(),
                contains("read-only transaction"));
    }

    @Test
    void theFirstGoodRunAfterAFailureClearsTheErrorAndLaterOnesAreSilentAgain() throws Exception {
        recorder.onStop(run(new IllegalStateException("boom")));
        recorder.onStop(run(null));
        recorder.onStop(run(null));

        verify(runs, times(2)).recordRun(org.mockito.ArgumentMatchers.anyString(),
                org.mockito.ArgumentMatchers.anyString(), org.mockito.ArgumentMatchers.anyBoolean(),
                org.mockito.ArgumentMatchers.anyLong(), org.mockito.ArgumentMatchers.anyLong(),
                org.mockito.ArgumentMatchers.anyLong(), org.mockito.ArgumentMatchers.any(),
                org.mockito.ArgumentMatchers.any());
        verify(runs).recordRun(org.mockito.ArgumentMatchers.anyString(), org.mockito.ArgumentMatchers.anyString(),
                org.mockito.ArgumentMatchers.anyBoolean(), org.mockito.ArgumentMatchers.anyLong(),
                org.mockito.ArgumentMatchers.anyLong(), org.mockito.ArgumentMatchers.anyLong(), isNull(), isNull());
    }

    @Test
    void anErrorWithoutACauseIsDescribedAsItIs() {
        assertEquals("java.lang.IllegalStateException: boom",
                ScheduledFailureRecorder.describe(new IllegalStateException("boom")));
    }
}
