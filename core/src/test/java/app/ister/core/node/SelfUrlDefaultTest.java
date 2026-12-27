package app.ister.core.node;

import org.junit.jupiter.api.Test;
import org.springframework.boot.env.YamlPropertySourceLoader;
import org.springframework.core.io.ClassPathResource;
import org.springframework.mock.env.MockEnvironment;

import java.io.IOException;

import static org.junit.jupiter.api.Assertions.assertEquals;

/**
 * The node reads its S3 files for ffmpeg through its own {@code /mediaFile/{id}/download}. On a
 * server with a servlet context path (production runs under {@code /api}) the default address
 * left that path out: every ffprobe of an S3 file got a 404 and no photo video was ever analysed.
 */
class SelfUrlDefaultTest {

    private static String selfUrl(MockEnvironment environment) throws IOException {
        new YamlPropertySourceLoader().load("core", new ClassPathResource("core.yaml"))
                .forEach(environment.getPropertySources()::addLast);
        return environment.getProperty("app.ister.server.self-url");
    }

    @Test
    void theDefaultFollowsTheContextPath() throws IOException {
        assertEquals("http://127.0.0.1:8080/api",
                selfUrl(new MockEnvironment().withProperty("server.servlet.context-path", "/api")));
    }

    @Test
    void withoutAContextPathItIsThePlainLoopbackAddress() throws IOException {
        assertEquals("http://127.0.0.1:8080", selfUrl(new MockEnvironment()));
    }

    @Test
    void anExplicitValueWins() throws IOException {
        assertEquals("http://10.0.0.5:9000/x", selfUrl(new MockEnvironment()
                .withProperty("SELF_URL", "http://10.0.0.5:9000/x")
                .withProperty("server.servlet.context-path", "/api")));
    }
}
