package app.ister.core.config;

import app.ister.core.MessageQueue;
import app.ister.core.enums.EventType;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.config.ContainerCustomizer;
import org.springframework.amqp.rabbit.listener.SimpleMessageListenerContainer;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

import java.util.Arrays;
import java.util.Set;

/**
 * Keeps the listener containers of the events in {@code app.ister.events.disabled} from
 * starting. A container is recognised by its queues, which carry the event's base name.
 */
@Slf4j
@Configuration(proxyBeanMethods = false)
public class DisabledEventsConfig {

    @Bean
    public ContainerCustomizer<SimpleMessageListenerContainer> disabledEventsCustomizer(
            EventConsumptionProperties properties) {
        Set<EventType> disabled = properties.getDisabled();
        return container -> {
            String[] queues = container.getQueueNames();
            if (consumesDisabledEvent(disabled, queues)) {
                container.setAutoStartup(false);
                log.info("Not consuming {}: the event is in app.ister.events.disabled", Arrays.toString(queues));
            }
        };
    }

    static boolean consumesDisabledEvent(Set<EventType> disabled, String[] queues) {
        if (disabled == null || disabled.isEmpty()) {
            return false;
        }
        return Arrays.stream(queues)
                .anyMatch(queue -> disabled.stream().anyMatch(event -> MessageQueue.isQueueOf(event, queue)));
    }
}
