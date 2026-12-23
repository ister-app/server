package app.ister.api.controller;

import app.ister.core.repository.ScheduledJobRunRepository;
import app.ister.core.service.EffectiveConfigService;
import lombok.RequiredArgsConstructor;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.stereotype.Controller;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.ResponseBody;

import java.util.Comparator;
import java.util.List;

/**
 * Admin view on one node's own state. The configuration is REST and per node on purpose: every
 * node has its own, so the question goes to the node it is about, as with the upload. What is
 * the same for the whole cluster (the scheduled job runs) is GraphQL.
 */
@Controller
public class AdminNodeController {

    private final EffectiveConfigService effectiveConfigService;
    private final ScheduledJobRunRepository scheduledJobRunRepository;
    private final String nodeName;
    private final String version;

    public AdminNodeController(EffectiveConfigService effectiveConfigService,
                               ScheduledJobRunRepository scheduledJobRunRepository,
                               @Value("${app.ister.server.name}") String nodeName,
                               @Value("${git.build.version:?.?.?-development}") String version) {
        this.effectiveConfigService = effectiveConfigService;
        this.scheduledJobRunRepository = scheduledJobRunRepository;
        this.nodeName = nodeName;
        this.version = version;
    }

    /** The configuration this node runs with; secrets masked. */
    public record NodeConfig(String nodeName, String version, List<EffectiveConfigService.Property> properties) {
    }

    public record ScheduledJobRun(String name, String lastRunAt) {
    }

    @GetMapping("/admin/config")
    @ResponseBody
    @PreAuthorize("hasRole('admin')")
    public NodeConfig config() {
        return new NodeConfig(nodeName, version, effectiveConfigService.properties());
    }

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public List<ScheduledJobRun> scheduledJobRuns() {
        return scheduledJobRunRepository.findAll().stream()
                .map(run -> new ScheduledJobRun(run.getName(), String.valueOf(run.getLastRunAt())))
                .sorted(Comparator.comparing(ScheduledJobRun::name))
                .toList();
    }
}
