package app.ister.server;

import org.junit.jupiter.api.Test;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.testcontainers.containers.PostgreSQLContainer;
import org.testcontainers.rabbitmq.RabbitMQContainer;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.Socket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * The websocket handshake itself, with the raw header combinations a browser and a
 * reverse proxy produce. The server speaks plain HTTP; the public origin is https.
 */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT, properties = {
        "app.ister.server.tmp-dir=${java.io.tmpdir}/ister-wsh-it/tmp/",
        "app.ister.server.cache-dir=${java.io.tmpdir}/ister-wsh-it/cache/",
        "app.ister.disk.libraries[0].name=it-lib",
        "app.ister.disk.libraries[0].type=SHOW",
        "app.ister.disk.directories[0].name=it-disk",
        "app.ister.disk.directories[0].path=${java.io.tmpdir}/ister-wsh-it/media/",
        "app.ister.disk.directories[0].library=it-lib",
        "server.forward-headers-strategy=framework",
        // The public name the proxy serves under; the app itself speaks plain HTTP.
        "app.ister.server.url=https://media.droogers.cloud/api",
})
@Testcontainers(disabledWithoutDocker = true)
class GraphQlWebSocketHandshakeIntegrationTest {

    @Container
    @ServiceConnection
    static final PostgreSQLContainer<?> POSTGRES = new PostgreSQLContainer<>("postgres:19-alpine");

    @Container
    @ServiceConnection
    static final RabbitMQContainer RABBIT = new RabbitMQContainer("rabbitmq:4-alpine");

    private static final String PUBLIC_HOST = "media.droogers.cloud";

    @LocalServerPort
    int port;

    @Test
    void noOrigin() throws Exception {
        assertEquals(101, handshake(List.of()));
    }

    @Test
    void httpOrigin() throws Exception {
        assertEquals(101, handshake(List.of("Origin: http://" + PUBLIC_HOST)));
    }

    @Test
    void httpsOrigin() throws Exception {
        assertEquals(101, handshake(List.of("Origin: https://" + PUBLIC_HOST)));
    }

    @Test
    void httpsOriginBehindProxy() throws Exception {
        assertEquals(101, handshake(List.of(
                "Origin: https://" + PUBLIC_HOST,
                "X-Forwarded-Proto: https")));
    }

    @Test
    void httpsOriginBehindProxyWithFullForwardedHeaders() throws Exception {
        assertEquals(101, handshake(List.of(
                "Origin: https://" + PUBLIC_HOST,
                "X-Forwarded-Proto: https",
                "X-Forwarded-Host: " + PUBLIC_HOST,
                "X-Forwarded-Port: 443")));
    }

    @Test
    void foreignOriginIsStillRejected() throws Exception {
        assertEquals(403, handshake(List.of("Origin: https://evil.example.com")));
    }

    /** The JSON of the API is compressed for a client that asks for it, and only then. */
    @Test
    void answersAreCompressedOnRequest() throws Exception {
        HttpRequest.Builder request = HttpRequest.newBuilder(URI.create("http://localhost:" + port + "/graphql"))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(
                        "{\"query\":\"{ __schema { types { name fields { name } } } }\"}"));
        try (HttpClient client = HttpClient.newHttpClient()) {
            HttpResponse<byte[]> plain = client.send(request.build(), HttpResponse.BodyHandlers.ofByteArray());
            HttpResponse<byte[]> zipped = client.send(
                    request.header("Accept-Encoding", "gzip").build(), HttpResponse.BodyHandlers.ofByteArray());

            assertEquals(200, plain.statusCode());
            assertTrue(plain.headers().firstValue("Content-Encoding").isEmpty());
            assertEquals("gzip", zipped.headers().firstValue("Content-Encoding").orElse(""));
            assertTrue(zipped.body().length * 3 < plain.body().length);
        }
    }

    private int handshake(List<String> extraHeaders) throws Exception {
        StringBuilder request = new StringBuilder()
                .append("GET /graphql HTTP/1.1\r\n")
                .append("Host: ").append(PUBLIC_HOST).append("\r\n")
                .append("Connection: Upgrade\r\n")
                .append("Upgrade: websocket\r\n")
                .append("Sec-WebSocket-Version: 13\r\n")
                .append("Sec-WebSocket-Protocol: graphql-transport-ws\r\n")
                .append("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n");
        for (String header : extraHeaders) {
            request.append(header).append("\r\n");
        }
        request.append("\r\n");

        try (Socket socket = new Socket("localhost", port)) {
            OutputStream out = socket.getOutputStream();
            out.write(request.toString().getBytes(StandardCharsets.UTF_8));
            out.flush();
            BufferedReader in = new BufferedReader(
                    new InputStreamReader(socket.getInputStream(), StandardCharsets.UTF_8));
            String statusLine = in.readLine();
            return Integer.parseInt(statusLine.split(" ")[1]);
        }
    }
}
