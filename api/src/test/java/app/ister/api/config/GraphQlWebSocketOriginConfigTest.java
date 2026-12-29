package app.ister.api.config;

import org.junit.jupiter.api.Test;
import org.springframework.http.server.ServletServerHttpRequest;
import org.springframework.http.server.ServletServerHttpResponse;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.mock.web.MockHttpServletResponse;
import org.springframework.web.socket.server.support.OriginHandshakeInterceptor;

import java.util.HashMap;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class GraphQlWebSocketOriginConfigTest {

    @Test
    void derivesBothSchemesAndAnyPortFromThePublicUrl() {
        assertEquals(
                List.of(
                        GraphQlWebSocketOriginConfig.WEBOS_APP,
                        "http://media.droogers.cloud",
                        "https://media.droogers.cloud",
                        "http://media.droogers.cloud:*",
                        "https://media.droogers.cloud:*"),
                GraphQlWebSocketOriginConfig.allowedOriginPatterns(
                        "https://media.droogers.cloud/api", new String[0]));
    }

    @Test
    void keepsConfiguredOriginsNextToTheDerivedOnes() {
        var patterns = GraphQlWebSocketOriginConfig.allowedOriginPatterns(
                "http://localhost:8080", new String[]{"http://localhost:5000"});

        assertTrue(patterns.contains("http://localhost:5000"));
        assertTrue(patterns.contains("https://localhost:*"));
    }

    @Test
    void wildcardShortCircuitsEverythingElse() {
        assertEquals(List.of("*"), GraphQlWebSocketOriginConfig.allowedOriginPatterns(
                "https://media.droogers.cloud", new String[]{"*"}));
    }

    @Test
    void withoutAPublicUrlOnlyTheTelevisionAppIsAdded() {
        assertEquals(List.of("file://nl.g4d.girens-webos"),
                GraphQlWebSocketOriginConfig.allowedOriginPatterns("", new String[0]));
    }

    @Test
    void theHandshakeLetsTheTelevisionAppInAndNoOtherPage() throws Exception {
        var interceptor = new OriginHandshakeInterceptor();
        interceptor.setAllowedOriginPatterns(
                GraphQlWebSocketOriginConfig.allowedOriginPatterns("https://media.droogers.cloud", new String[0]));

        assertTrue(allows(interceptor, "file://nl.g4d.girens-webos"));
        assertTrue(allows(interceptor, "https://media.droogers.cloud"));
        assertFalse(allows(interceptor, "file://nl.example.other"));
        assertFalse(allows(interceptor, "https://nl.g4d.girens-webos"));
        assertFalse(allows(interceptor, "null"));
    }

    private static boolean allows(OriginHandshakeInterceptor interceptor, String origin) throws Exception {
        var request = new MockHttpServletRequest("GET", "/graphql");
        request.addHeader("Origin", origin);
        return interceptor.beforeHandshake(new ServletServerHttpRequest(request),
                new ServletServerHttpResponse(new MockHttpServletResponse()), null, new HashMap<>());
    }
}
