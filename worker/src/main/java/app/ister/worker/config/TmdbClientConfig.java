package app.ister.worker.config;

import app.ister.core.http.JdkHttpClients;
import app.ister.worker.clients.TmdbClient;
import app.ister.worker.clients.TmdbRateLimiter;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.HttpHeaders;
import org.springframework.web.client.support.RestClientHttpServiceGroupConfigurer;
import org.springframework.web.service.registry.ImportHttpServices;

import java.time.Duration;

/**
 * Registers {@link TmdbClient} as a Spring HTTP service client and configures its
 * {@code RestClient}.
 * <p>
 * The request factory is set explicitly to the JDK HTTP client: TMDB calls run on RabbitMQ
 * listener threads, which are virtual, and a client that reads the socket on the calling thread
 * can stall for its whole read timeout in the native image (GraalVM poller bug, see
 * {@link JdkHttpClients}).
 */
@Configuration
@ImportHttpServices(group = TmdbClientConfig.GROUP, types = TmdbClient.class)
public class TmdbClientConfig {

    static final String GROUP = "tmdb";

    private static final Duration CONNECT_TIMEOUT = Duration.ofSeconds(5);
    private static final Duration READ_TIMEOUT = Duration.ofSeconds(60);

    /**
     * {@code spring.cloud.openfeign.client.config.tmdb.url} is where the base URL lived while this
     * was a Feign client; it is still honoured as the fallback so an existing override keeps working.
     */
    @Bean
    public RestClientHttpServiceGroupConfigurer tmdbClientConfigurer(
            TmdbRateLimiter tmdbRateLimiter,
            @Value("${app.ister.worker.tmdb.api-base:${spring.cloud.openfeign.client.config.tmdb.url:https://api.themoviedb.org}}")
            String apiBase,
            @Value("${app.ister.server.TMDB.apikey:}") String apiKey) {
        return groups -> groups.filterByName(GROUP).forEachClient((_, builder) -> builder
                .baseUrl(apiBase)
                .requestFactory(JdkHttpClients.requestFactory(CONNECT_TIMEOUT, READ_TIMEOUT))
                .defaultHeader(HttpHeaders.AUTHORIZATION, "Bearer " + apiKey)
                .requestInterceptor(new TmdbRetryInterceptor(tmdbRateLimiter)));
    }
}
