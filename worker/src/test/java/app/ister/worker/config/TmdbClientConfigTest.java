package app.ister.worker.config;

import app.ister.tmdbapi.model.MovieDetails200Response;
import app.ister.worker.clients.TmdbClient;
import app.ister.worker.clients.TmdbRateLimiter;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.context.annotation.AnnotationConfigApplicationContext;
import org.springframework.core.env.MapPropertySource;
import org.springframework.web.client.HttpClientErrorException;

import java.io.IOException;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;

/**
 * The TMDB client as Spring wires it, against a local HTTP server: the generated
 * {@code @HttpExchange} interface, the group configurer and the retry interceptor together.
 */
class TmdbClientConfigTest {

    private static final String MOVIE_JSON = "{\"id\":603,\"title\":\"The Matrix\",\"poster_path\":\"/p.jpg\"}";

    private final TmdbRateLimiter rateLimiter = mock(TmdbRateLimiter.class);
    private final List<HttpExchange> requests = new CopyOnWriteArrayList<>();
    private HttpServer server;
    private AnnotationConfigApplicationContext context;

    @BeforeEach
    void startServer() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.start();
    }

    @AfterEach
    void stop() {
        if (context != null) {
            context.close();
        }
        server.stop(0);
    }

    @Test
    void sendsTheBearerTokenAndDecodesTheAnswer() {
        respond("/3/movie/603", 200, MOVIE_JSON);

        MovieDetails200Response movie = client("app.ister.worker.tmdb.api-base")
                .movieDetails(603, "", "nl").getBody();

        assertNotNull(movie);
        assertEquals("The Matrix", movie.getTitle());
        assertEquals("/p.jpg", movie.getPosterPath());
        HttpExchange request = requests.getFirst();
        assertEquals("Bearer secret-token", request.getRequestHeaders().getFirst("Authorization"));
        assertEquals("append_to_response=&language=nl", request.getRequestURI().getQuery());
        verify(rateLimiter).acquire();
    }

    /** An override written for the Feign client must keep pointing the client somewhere else. */
    @Test
    void theFormerFeignUrlPropertyStillSetsTheBaseUrl() {
        respond("/3/movie/603", 200, MOVIE_JSON);

        client("spring.cloud.openfeign.client.config.tmdb.url").movieDetails(603, "", "nl");

        assertEquals(1, requests.size());
    }

    @Test
    void aRateLimitedRequestIsRetriedAndPacedAgain() {
        server.createContext("/3/movie/603", exchange -> {
            requests.add(exchange);
            if (requests.size() == 1) {
                exchange.getResponseHeaders().add("Retry-After", "0");
                send(exchange, 429, "{}");
            } else {
                send(exchange, 200, MOVIE_JSON);
            }
        });

        MovieDetails200Response movie = client("app.ister.worker.tmdb.api-base")
                .movieDetails(603, "", "nl").getBody();

        assertNotNull(movie);
        assertEquals(2, requests.size());
        verify(rateLimiter, times(2)).acquire();
    }

    /** EpisodeMetadata treats exactly this exception as "TMDB does not have this episode". */
    @Test
    void notFoundSurfacesAsNotFound() {
        respond("/3/tv/1/season/5/episode/10", 404, "{\"status_code\":34}");
        TmdbClient client = client("app.ister.worker.tmdb.api-base");

        assertThrows(HttpClientErrorException.NotFound.class, () -> client.tvEpisodeDetails(1, 5, 10, "", "en"));
        assertEquals(1, requests.size());
    }

    private void respond(String path, int status, String body) {
        server.createContext(path, exchange -> {
            requests.add(exchange);
            send(exchange, status, body);
        });
    }

    private static void send(HttpExchange exchange, int status, String body) throws IOException {
        byte[] bytes = body.getBytes(StandardCharsets.UTF_8);
        exchange.getResponseHeaders().add("Content-Type", "application/json");
        exchange.sendResponseHeaders(status, bytes.length);
        try (exchange) {
            exchange.getResponseBody().write(bytes);
        }
    }

    private TmdbClient client(String baseUrlProperty) {
        context = new AnnotationConfigApplicationContext();
        context.getEnvironment().getPropertySources().addFirst(new MapPropertySource("test", Map.of(
                baseUrlProperty, "http://127.0.0.1:" + server.getAddress().getPort(),
                "app.ister.server.TMDB.apikey", "secret-token")));
        context.registerBean(TmdbRateLimiter.class, () -> rateLimiter);
        context.register(TmdbClientConfig.class);
        context.refresh();
        return context.getBean(TmdbClient.class);
    }
}
