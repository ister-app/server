package app.ister.core.service;

import app.ister.core.service.EffectiveConfigService.Property;
import org.junit.jupiter.api.Test;
import org.springframework.core.env.MapPropertySource;
import org.springframework.core.env.StandardEnvironment;
import org.springframework.core.env.SystemEnvironmentPropertySource;

import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

class EffectiveConfigServiceTest {

    private static Property find(List<Property> properties, String name) {
        return properties.stream().filter(p -> p.name().equals(name)).findFirst().orElseThrow();
    }

    private static StandardEnvironment environment(Map<String, Object> env, Map<String, Object> yaml) {
        StandardEnvironment environment = new StandardEnvironment();
        environment.getPropertySources().remove(StandardEnvironment.SYSTEM_ENVIRONMENT_PROPERTY_SOURCE_NAME);
        environment.getPropertySources().remove(StandardEnvironment.SYSTEM_PROPERTIES_PROPERTY_SOURCE_NAME);
        environment.getPropertySources().addLast(new SystemEnvironmentPropertySource("systemEnvironment", env));
        environment.getPropertySources().addLast(new MapPropertySource("core.yaml", yaml));
        return environment;
    }

    @Test
    void valuesAreResolvedAndTheWinningSourceIsNamed() {
        List<Property> properties = new EffectiveConfigService(environment(
                Map.of("CACHE_DIR", "/mnt/cache", "APP_ISTER_SERVER_NAME", "node-b"),
                Map.of("app.ister.server.cache-dir", "${CACHE_DIR:/tmp/cache}",
                        "app.ister.server.name", "node-a",
                        "app.ister.transcoder.max-concurrent-files", "2",
                        "spring.datasource.url", "jdbc:postgresql://db/ister",
                        "logging.level.root", "INFO"))).properties();

        assertEquals("/mnt/cache", find(properties, "app.ister.server.cache-dir").value(), "placeholder resolved");
        assertEquals("core.yaml", find(properties, "app.ister.server.cache-dir").source());
        assertEquals("node-b", find(properties, "app.ister.server.name").value(), "the environment wins");
        assertEquals("systemEnvironment", find(properties, "app.ister.server.name").source());
        assertEquals("core.yaml", find(properties, "app.ister.transcoder.max-concurrent-files").source());
        assertEquals("jdbc:postgresql://db/ister", find(properties, "spring.datasource.url").value());
        assertTrue(properties.stream().noneMatch(p -> p.name().equals("logging.level.root")), "not an Ister key");
        assertTrue(properties.stream().noneMatch(p -> p.name().equals("spring.rabbitmq.host")), "nobody set it");
        assertEquals(properties.stream().map(Property::name).sorted().toList(),
                properties.stream().map(Property::name).toList());
    }

    @Test
    void aKeyThatOnlyTheEnvironmentKnowsIsListedUnderItsVariable() {
        List<Property> properties = new EffectiveConfigService(environment(
                Map.of("APP_ISTER_WORKER_NEW_SWITCH", "true"), Map.of())).properties();

        assertEquals("true", find(properties, "APP_ISTER_WORKER_NEW_SWITCH").value());
    }

    @Test
    void secretsAreMaskedByKeyAndInsideUrls() {
        List<Property> properties = new EffectiveConfigService(environment(Map.of(), Map.of(
                "app.ister.server.tmdb.api-key", "eyJhbGciOi",
                "app.ister.s3.connections[0].secret-key", "s3cr3t",
                "app.ister.s3.connections[0].access-key", "AKIA",
                "app.ister.s3.connections[0].endpoint", "https://s3.example",
                "app.ister.photos.geocoder.url", "https://user:hunter2@maps.example/api?token=abc&lang=nl",
                "app.ister.photos.backup-token-ttl", "90d",
                "app.ister.server.empty", ""))).properties();

        assertEquals("90d", find(properties, "app.ister.photos.backup-token-ttl").value(),
                "how long a token lives is not a secret");

        assertEquals(EffectiveConfigService.MASK, find(properties, "app.ister.server.tmdb.api-key").value());
        assertEquals(EffectiveConfigService.MASK, find(properties, "app.ister.s3.connections[0].secret-key").value());
        assertEquals(EffectiveConfigService.MASK, find(properties, "app.ister.s3.connections[0].access-key").value());
        assertEquals("https://s3.example", find(properties, "app.ister.s3.connections[0].endpoint").value());
        String url = find(properties, "app.ister.photos.geocoder.url").value();
        assertEquals("https://user:******@maps.example/api?token=******&lang=nl", url);
        assertFalse(url.contains("hunter2"));
        assertEquals("", find(properties, "app.ister.server.empty").value(), "an empty value is not a secret");
        assertNull(EffectiveConfigService.masked("app.ister.x.password", null));
    }

    @Test
    void anUnresolvablePlaceholderIsShownNotThrown() {
        List<Property> properties = new EffectiveConfigService(environment(Map.of(),
                Map.of("app.ister.server.url", "${NO_SUCH_VARIABLE}"))).properties();

        assertTrue(find(properties, "app.ister.server.url").value().startsWith("unresolvable"));
    }
}
