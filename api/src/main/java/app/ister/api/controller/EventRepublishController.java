package app.ister.api.controller;

import app.ister.core.service.EventRepublishService;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.graphql.data.method.annotation.Argument;
import org.springframework.graphql.data.method.annotation.MutationMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.stereotype.Controller;

import java.util.List;
import java.util.UUID;

/** Admin: run the handler of one event again for chosen items, without wiping what they have. */
@Slf4j
@Controller
@RequiredArgsConstructor
public class EventRepublishController {

    private final EventRepublishService eventRepublishService;

    @MutationMapping
    @PreAuthorize("hasRole('admin')")
    public EventRepublishService.Result republishEvent(@Argument EventRepublishService.Kind eventType,
                                                       @Argument List<UUID> ids) {
        log.info("republishEvent {} requested for {} id(s)", eventType, ids == null ? 0 : ids.size());
        return eventRepublishService.republish(eventType, ids);
    }
}
