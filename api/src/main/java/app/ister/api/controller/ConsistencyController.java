package app.ister.api.controller;

import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.service.ConsistencyReportService;
import app.ister.core.service.MaintenanceRunService;
import lombok.RequiredArgsConstructor;
import org.springframework.graphql.data.method.annotation.Argument;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.stereotype.Controller;

import java.util.List;
import java.util.UUID;

/** Admin: what in the library is incomplete, and what the maintenance jobs last found. */
@Controller
@RequiredArgsConstructor
public class ConsistencyController {

    private final ConsistencyReportService consistencyReportService;
    private final MaintenanceRunService maintenanceRunService;

    /** Byte counts travel as GraphQL Float: Int is 32-bit and a cache is not. */
    public record MaintenanceRun(String job, String directoryName, String nodeName, String ranAt, boolean dryRun,
                                 int affected, double bytes, int kept, List<String> examples, String error) {
        static MaintenanceRun from(MaintenanceRunEntity run) {
            return new MaintenanceRun(run.getJob(), run.getDirectoryName(), run.getNodeName(),
                    String.valueOf(run.getRanAt()), run.isDryRun(), (int) Math.min(Integer.MAX_VALUE, run.getAffected()),
                    (double) run.getBytes(), (int) Math.min(Integer.MAX_VALUE, run.getKept()),
                    run.getExamples() == null ? List.of() : List.of(run.getExamples().split("\n")), run.getError());
        }
    }

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public ConsistencyReportService.Report consistencyReport(@Argument ConsistencyReportService.Check check,
                                                             @Argument UUID libraryId, @Argument Integer limit) {
        return consistencyReportService.report(check, libraryId, limit);
    }

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public List<MaintenanceRun> maintenanceRuns() {
        return maintenanceRunService.runs().stream().map(MaintenanceRun::from).toList();
    }
}
