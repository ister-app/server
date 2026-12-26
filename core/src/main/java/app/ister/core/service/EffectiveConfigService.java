package app.ister.core.service;

import org.springframework.core.env.ConfigurableEnvironment;
import org.springframework.core.env.EnumerablePropertySource;
import org.springframework.core.env.PropertySource;
import org.springframework.stereotype.Service;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.TreeSet;
import java.util.regex.Pattern;

/**
 * The configuration this process actually runs with: every {@code app.ister.*} key any property
 * source defines, a handful of Spring keys that decide how the node connects, their resolved
 * values, and which source won. That last part is the point: "I set the variable and nothing
 * changed" is answered by seeing that the value still comes from the YAML default.
 *
 * <p>Secrets never leave the process: a key that names a password, secret, token, key or
 * credential is masked, and so is the password inside a URL.
 */
@Service
public class EffectiveConfigService {

    static final String MASK = "******";

    private static final String PREFIX = "app.ister.";
    /** The same prefix as an environment variable; such a key may exist in no file at all. */
    private static final String ENV_PREFIX = "APP_ISTER_";

    /** Outside {@code app.ister}: where the node connects to, and the switches that bit before. */
    private static final List<String> SPRING_KEYS = List.of(
            "spring.profiles.active",
            "spring.datasource.url", "spring.datasource.username", "spring.datasource.hikari.maximum-pool-size",
            "spring.rabbitmq.host", "spring.rabbitmq.port", "spring.rabbitmq.username", "spring.rabbitmq.virtual-host",
            "spring.jpa.open-in-view", "spring.threads.virtual.enabled",
            "spring.security.oauth2.resourceserver.jwt.issuer-uri",
            "server.port", "management.server.port");

    private static final Pattern SECRET_KEY = Pattern.compile(
            "password|passwd|secret|token|credential|api[-_.]?key|access[-_.]?key|private[-_.]?key");
    /** A setting ABOUT a secret (how long a token lives) is not one: showing it is the point. */
    private static final Pattern ABOUT_A_SECRET = Pattern.compile(
            "[-_.](ttl|timeout|expiry|lifetime|interval|days|hours|minutes|seconds|enabled)$");
    /** {@code scheme://user:password@host} */
    private static final Pattern URL_PASSWORD = Pattern.compile("(://[^/:@\\s]+:)[^@/\\s]+(@)");
    /** {@code ?password=…} and the like inside a URL. */
    private static final Pattern QUERY_SECRET = Pattern.compile("(?i)((?:password|secret|token|key)=)[^&;\\s]+");

    private final ConfigurableEnvironment environment;

    public EffectiveConfigService(ConfigurableEnvironment environment) {
        this.environment = environment;
    }

    /**
     * @param name   the key, as it is written in the YAML files (or as the environment variable
     *               that set it, when no file knows the key)
     * @param value  the resolved value, masked when it is a secret; null when it does not resolve
     * @param source the property source the value comes from
     */
    public record Property(String name, String value, String source) {
    }

    /** Sorted by name. */
    public List<Property> properties() {
        Set<String> names = new TreeSet<>(SPRING_KEYS);
        for (PropertySource<?> source : environment.getPropertySources()) {
            if (source instanceof EnumerablePropertySource<?> enumerable) {
                for (String name : enumerable.getPropertyNames()) {
                    if (name.startsWith(PREFIX) || name.startsWith(ENV_PREFIX)) {
                        names.add(name);
                    }
                }
            }
        }
        List<Property> properties = new ArrayList<>();
        for (String name : names) {
            String source = sourceOf(name);
            if (source == null) {
                continue; // a Spring key nobody set
            }
            properties.add(new Property(name, masked(name, resolve(name)), source));
        }
        return properties;
    }

    private String resolve(String name) {
        try {
            return environment.getProperty(name);
        } catch (IllegalArgumentException e) {
            // an unresolvable ${placeholder}: that is worth seeing, not worth failing on
            return "unresolvable: " + e.getMessage();
        }
    }

    /** The first source that has the key: the order of the sources is their precedence. */
    private String sourceOf(String name) {
        for (PropertySource<?> source : environment.getPropertySources()) {
            // "configurationProperties" is Boot's view over all the others, not a source of its own.
            if (!"configurationProperties".equals(source.getName()) && source.containsProperty(name)) {
                return source.getName();
            }
        }
        return null;
    }

    static String masked(String name, String value) {
        if (value == null || value.isEmpty()) {
            return value;
        }
        String key = name.toLowerCase(Locale.ROOT);
        if (SECRET_KEY.matcher(key).find() && !ABOUT_A_SECRET.matcher(key).find()) {
            return MASK;
        }
        String masked = URL_PASSWORD.matcher(value).replaceAll("$1" + MASK + "$2");
        return QUERY_SECRET.matcher(masked).replaceAll("$1" + MASK);
    }
}
