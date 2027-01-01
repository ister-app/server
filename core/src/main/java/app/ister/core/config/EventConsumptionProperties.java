package app.ister.core.config;

import app.ister.core.enums.EventType;
import lombok.Getter;
import lombok.Setter;
import org.springframework.boot.context.properties.ConfigurationProperties;
import org.springframework.context.annotation.Configuration;

import java.util.EnumSet;
import java.util.Set;

/**
 * Which events this node leaves to others ({@code app.ister.events.*}).
 *
 * <p>The queues of a disabled event are still declared and still published to, but this node
 * does not consume them: the messages wait for a node that does. That is how another
 * implementation of a handler takes an event over, one event at a time, in a running cluster.
 * It is read at runtime, not as a bean condition: those are frozen in the native image.
 */
@Getter
@Setter
@Configuration
@ConfigurationProperties(prefix = "app.ister.events")
public class EventConsumptionProperties {

    /** Events (by {@link EventType} name) this node does not consume. */
    private Set<EventType> disabled = EnumSet.noneOf(EventType.class);
}
