package app.ister.core.service;

import app.ister.core.entity.MaintenanceRunEntity;
import io.micrometer.observation.Observation;
import io.micrometer.observation.ObservationHandler;
import org.springframework.scheduling.support.ScheduledTaskObservationContext;
import org.springframework.stereotype.Component;
import org.springframework.util.ClassUtils;

import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Puts a scheduled job that ended in an exception into {@code maintenance_run}, where an admin
 * sees it ({@code maintenanceRuns}) without reading the log of the node that ran it.
 * <p>
 * A failed {@code @Scheduled} method is otherwise only a stack trace in that log: the weekly
 * missing-files check failed on its first line for as long as it existed, and the only sign was
 * that its report stayed empty. Spring runs every scheduled method inside an observation, so
 * this sees all of them, also the ones written later.
 * <p>
 * Only failures are written, plus the first good run after one (which clears the error): most
 * scheduled methods run every few seconds and have nothing to tell.
 */
@Component
public class ScheduledFailureRecorder implements ObservationHandler<ScheduledTaskObservationContext> {

    private final MaintenanceRunService maintenanceRunService;
    private final Set<String> failing = ConcurrentHashMap.newKeySet();

    public ScheduledFailureRecorder(MaintenanceRunService maintenanceRunService) {
        this.maintenanceRunService = maintenanceRunService;
    }

    @Override
    public boolean supportsContext(Observation.Context context) {
        return context instanceof ScheduledTaskObservationContext;
    }

    @Override
    public void onStop(ScheduledTaskObservationContext context) {
        String task = ClassUtils.getUserClass(context.getTargetClass()).getSimpleName()
                + "." + context.getMethod().getName();
        Throwable error = context.getError();
        if (error != null) {
            failing.add(task);
            maintenanceRunService.recordRun(MaintenanceRunEntity.SCHEDULED_TASK, task, true, 0, 0, 0, null,
                    describe(error));
        } else if (failing.remove(task)) {
            maintenanceRunService.recordRun(MaintenanceRunEntity.SCHEDULED_TASK, task, true, 0, 0, 0, null, null);
        }
    }

    /** The failure with its root cause: the outermost exception is often only "JDBC exception". */
    static String describe(Throwable error) {
        Throwable root = error;
        while (root.getCause() != null && root.getCause() != root) {
            root = root.getCause();
        }
        return root == error ? error.toString() : error + " (caused by " + root + ")";
    }
}
