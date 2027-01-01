package app.ister.core.config;

import app.ister.core.enums.EventType;
import org.junit.jupiter.api.Test;
import org.springframework.amqp.rabbit.config.ContainerCustomizer;
import org.springframework.amqp.rabbit.listener.SimpleMessageListenerContainer;

import java.util.EnumSet;

import static org.assertj.core.api.Assertions.assertThat;

class DisabledEventsConfigTest {

    @Test
    void aContainerOfADisabledEventDoesNotStart() {
        SimpleMessageListenerContainer movie = container("app.ister.server.MovieFound");
        SimpleMessageListenerContainer scoped = container("app.ister.server.TranscodeRequested.disk1",
                "app.ister.server.TranscodeRequested.node-cache-directory");
        SimpleMessageListenerContainer other = container("app.ister.server.TranscodePassRequested.disk1");

        ContainerCustomizer<SimpleMessageListenerContainer> customizer =
                customizer(EnumSet.of(EventType.MOVIE_FOUND, EventType.TRANSCODE_REQUESTED));
        customizer.configure(movie);
        customizer.configure(scoped);
        customizer.configure(other);

        assertThat(movie.isAutoStartup()).isFalse();
        assertThat(scoped.isAutoStartup()).isFalse();
        assertThat(other.isAutoStartup()).isTrue();
    }

    @Test
    void nothingIsDisabledByDefault() {
        SimpleMessageListenerContainer movie = container("app.ister.server.MovieFound");

        customizer(new EventConsumptionProperties().getDisabled()).configure(movie);

        assertThat(movie.isAutoStartup()).isTrue();
    }

    @Test
    void theStatusQueueIsNeverAnEventQueue() {
        assertThat(DisabledEventsConfig.consumesDisabledEvent(EnumSet.allOf(EventType.class),
                new String[]{"ister.status.abc"})).isFalse();
    }

    /** As core.yaml has it: empty by default, a comma-separated list from the environment. */
    @Test
    void theListIsBoundFromACommaSeparatedValue() {
        assertThat(bound("")).isEmpty();
        assertThat(bound("MOVIE_FOUND, SHOW_FOUND")).containsExactlyInAnyOrder(EventType.MOVIE_FOUND, EventType.SHOW_FOUND);
    }

    private static java.util.Set<EventType> bound(String value) {
        var source = new org.springframework.boot.context.properties.source.MapConfigurationPropertySource(
                java.util.Map.of("app.ister.events.disabled", value));
        return new org.springframework.boot.context.properties.bind.Binder(source)
                .bind("app.ister.events", EventConsumptionProperties.class).get().getDisabled();
    }

    private static ContainerCustomizer<SimpleMessageListenerContainer> customizer(java.util.Set<EventType> disabled) {
        EventConsumptionProperties properties = new EventConsumptionProperties();
        properties.setDisabled(disabled);
        return new DisabledEventsConfig().disabledEventsCustomizer(properties);
    }

    private static SimpleMessageListenerContainer container(String... queues) {
        SimpleMessageListenerContainer container = new SimpleMessageListenerContainer();
        container.setQueueNames(queues);
        return container;
    }
}
