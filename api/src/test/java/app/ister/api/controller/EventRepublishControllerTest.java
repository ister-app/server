package app.ister.api.controller;

import app.ister.core.service.EventRepublishService;
import app.ister.core.service.EventRepublishService.Kind;
import app.ister.core.service.EventRepublishService.Result;
import org.junit.jupiter.api.Test;

import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertSame;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

class EventRepublishControllerTest {

    @Test
    void delegates() {
        EventRepublishService service = mock(EventRepublishService.class);
        List<UUID> ids = List.of(UUID.randomUUID());
        Result result = new Result(1, List.of(), List.of());
        when(service.republish(Kind.EPISODE_FOUND, ids)).thenReturn(result);

        assertSame(result, new EventRepublishController(service).republishEvent(Kind.EPISODE_FOUND, ids));
    }
}
