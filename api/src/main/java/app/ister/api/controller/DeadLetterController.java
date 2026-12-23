package app.ister.api.controller;

import app.ister.core.service.DeadLetter;
import app.ister.core.service.DeadLetterFilter;
import app.ister.core.service.DeadLetterService;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.graphql.data.method.annotation.Argument;
import org.springframework.graphql.data.method.annotation.MutationMapping;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.stereotype.Controller;
import java.util.List;

/** Admin view on the dead-letter queue: which events failed for good, and a way to retry or drop them. */
@Slf4j
@Controller
@RequiredArgsConstructor
public class DeadLetterController {
    private final DeadLetterService deadLetterService;

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public Integer deadLetterCount() {
        return deadLetterService.count();
    }

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public List<DeadLetter> deadLetters(@Argument Integer limit) {
        return deadLetterService.list(limit == null ? 100 : limit);
    }

    @MutationMapping
    @PreAuthorize("hasRole('admin')")
    public Integer replayDeadLetters(@Argument DeadLetterFilter filter) {
        log.info("replayDeadLetters requested with {}", filter);
        return deadLetterService.replay(filter);
    }

    @MutationMapping
    @PreAuthorize("hasRole('admin')")
    public Integer discardDeadLetters(@Argument DeadLetterFilter filter) {
        log.info("discardDeadLetters requested with {}", filter);
        return deadLetterService.discard(filter);
    }
}
