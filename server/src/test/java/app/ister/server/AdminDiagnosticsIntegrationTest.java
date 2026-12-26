package app.ister.server;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.ImageEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.MovieEntity;
import app.ister.core.enums.ImageType;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.MovieRepository;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;
import org.testcontainers.containers.PostgreSQLContainer;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;
import org.testcontainers.rabbitmq.RabbitMQContainer;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.ObjectMapper;

import java.net.URI;
import java.net.URLEncoder;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * The admin diagnostics over real HTTP against the full application, with real rows behind them:
 * what the unit tests cannot show is that the queries run and the answers serialize.
 */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT, properties = {
        "app.ister.server.tmp-dir=${java.io.tmpdir}/ister-diag-it/tmp/",
        "app.ister.server.cache-dir=${java.io.tmpdir}/ister-diag-it/cache/",
        "app.ister.disk.libraries[0].name=it-diag-movies",
        "app.ister.disk.libraries[0].type=MOVIE",
        "app.ister.disk.directories[0].name=it-diag-disk",
        "app.ister.disk.directories[0].path=${java.io.tmpdir}/ister-diag-it/media",
        "app.ister.disk.directories[0].library=it-diag-movies",
})
@Testcontainers(disabledWithoutDocker = true)
class AdminDiagnosticsIntegrationTest {

    @Container
    @ServiceConnection
    static final PostgreSQLContainer<?> POSTGRES = new PostgreSQLContainer<>("postgres:19-alpine");

    @Container
    @ServiceConnection
    static final RabbitMQContainer RABBIT = new RabbitMQContainer("rabbitmq:4-alpine");

    // The JwtDecoder stub comes from GraphQlSubscriptionIntegrationTest.FakeJwtConfig: any bearer
    // token is an admin.

    private static final ObjectMapper MAPPER = new ObjectMapper();

    @Autowired
    private DirectoryRepository directoryRepository;
    @Autowired
    private MovieRepository movieRepository;
    @Autowired
    private MediaFileRepository mediaFileRepository;
    @Autowired
    private MetadataRepository metadataRepository;
    @Autowired
    private ImageRepository imageRepository;
    @Autowired
    private PlatformTransactionManager transactionManager;

    @LocalServerPort
    private int port;

    private final HttpClient http = HttpClient.newHttpClient();

    @Test
    void pathDiagnosisFollowsAFileFromTheStorageToItsMetadata() throws Exception {
        DirectoryEntity directory = directoryRepository.findByName("it-diag-disk").orElseThrow();
        Path movieFolder = Files.createDirectories(Path.of(directory.getPath(), "Painted (2021)"));
        Path file = movieFolder.resolve("Painted (2021).mkv");
        Files.write(file, new byte[]{1, 2, 3, 4});
        String stored = file.toString();

        UUID[] ids = new TransactionTemplate(transactionManager).execute(_ -> {
            MovieEntity movie = movieRepository.save(MovieEntity.builder()
                    .libraryEntity(directory.getLibraryEntity()).name("Painted").releaseYear(2021).build());
            MediaFileEntity mediaFile = mediaFileRepository.save(MediaFileEntity.builder()
                    .directoryEntityId(directory.getId()).path(stored).size(4).movieEntity(movie).build());
            metadataRepository.save(MetadataEntity.builder().movieEntity(movie).language("eng").title("Painted")
                    .description("A film.").sourceUri("https://www.themoviedb.org/movie/1").build());
            metadataRepository.save(MetadataEntity.builder().movieEntity(movie).language("nld").title("Geschilderd").build());
            imageRepository.save(ImageEntity.builder().directoryEntityId(directory.getId())
                    .path(movieFolder.resolve("cover.jpg").toString()).type(ImageType.COVER).movieEntityId(movie.getId()).build());
            return new UUID[]{movie.getId(), mediaFile.getId()};
        });

        // by path, without naming the directory
        JsonNode byPath = get("/admin/diagnostics/path?path=" + encode(stored));
        assertTheFileAndItsRows(byPath, ids[1]);
        assertTheMovieAndItsMetadata(byPath, ids[0]);

        // by media file id: the same answer
        JsonNode byId = get("/admin/diagnostics/path?mediaFileId=" + ids[1]);
        assertEquals(stored, byId.path("path").asText());

        // the cover is an image row of the movie; a file that is not there and that no scanner takes
        JsonNode cover = get("/admin/diagnostics/path?directoryId=" + directory.getId() + "&path=" + encode("Painted (2021)/cover.jpg"));
        assertEquals("MOVIE", cover.path("rows").path("image").path("ownerType").asText(), cover.toString());
        assertFalse(cover.path("file").path("exists").asBoolean());
        JsonNode notes = get("/admin/diagnostics/path?directoryId=" + directory.getId() + "&path=" + encode("Painted (2021)/notes.txt"));
        assertEquals("UNSUPPORTED_FILE", notes.path("scan").path("outcome").asText());
        assertTrue(notes.path("rows").isMissingNode());

        // bad input and callers
        assertEquals(400, status("/admin/diagnostics/path?path=" + encode("/nowhere/a.mkv"), true));
        assertEquals(404, status("/admin/diagnostics/path?mediaFileId=" + UUID.randomUUID(), true));
        assertEquals(401, status("/admin/diagnostics/path?path=" + encode(stored) + "&token=x", false));
    }

    private static void assertTheFileAndItsRows(JsonNode byPath, UUID mediaFileId) {
        assertEquals("it-diag-disk", byPath.path("directoryName").asText(), byPath.toString());
        assertEquals("Painted (2021)/Painted (2021).mkv", byPath.path("relativePath").asText());
        assertTrue(byPath.path("storageChecked").asBoolean());
        assertTrue(byPath.path("file").path("exists").asBoolean());
        assertEquals(4, byPath.path("file").path("size").asLong());
        assertEquals("PICKED_UP", byPath.path("scan").path("outcome").asText(), byPath.toString());
        assertEquals(2021, byPath.path("scan").path("recognition").path("year").asInt());
        assertEquals(mediaFileId.toString(), byPath.path("rows").path("mediaFile").path("id").asText());
        assertEquals(0, byPath.path("rows").path("mediaFile").path("streams").asInt(), "never analysed: no streams");
    }

    private static void assertTheMovieAndItsMetadata(JsonNode byPath, UUID movieId) {
        assertEquals("MOVIE", byPath.path("item").path("type").asText());
        assertEquals(movieId.toString(), byPath.path("item").path("id").asText());
        JsonNode metadata = byPath.path("item").path("metadata");
        assertEquals(2, metadata.size(), byPath.toString());
        assertEquals("eng", metadata.get(0).path("language").asText());
        assertTrue(metadata.get(0).path("description").asBoolean());
        assertEquals("nld", metadata.get(1).path("language").asText());
        assertFalse(metadata.get(1).path("description").asBoolean());
        assertEquals("COVER", byPath.path("item").path("images").get(0).path("type").asText());
        assertEquals(1, byPath.path("item").path("images").get(0).path("count").asInt());
        assertEquals(0, byPath.path("deadLetters").size());
    }

    @Test
    void transcodeStateAnswersForAFileThatWasNeverPlayedAndTheSnapshotCarriesTheNewFields() throws Exception {
        UUID mediaFileId = UUID.randomUUID();

        JsonNode state = graphql("{ transcodeState(mediaFileId: \\\"" + mediaFileId + "\\\") { mediaFileId nodeName localFiles "
                + "sharedTmp masterPlaylist legacyTiming viewers "
                + "renditions { rendition seekable done segmentsAdvertised segmentsPresent segmentsShared missing { from to } activeStarts } "
                + "running { nodeName quality startSegment lastSegment segments } "
                + "ended { nodeName quality outcome reason startSegment firstSegment lastSegment segments startedAt endedAt } } }")
                .path("data").path("transcodeState");
        assertEquals(mediaFileId.toString(), state.path("mediaFileId").asText(), state.toString());
        assertFalse(state.path("localFiles").asBoolean());
        assertEquals(0, state.path("renditions").size());
        assertEquals(0, state.path("viewers").asInt());

        JsonNode snapshot = graphql("{ serverActivitySnapshot { transcodes { startSegment lastSegment segments } "
                + "transcodeCapacity { nodeName fileSlots fileSlotsInUse passThreads passesWaiting } "
                + "endedTranscodes { nodeName mediaFileId outcome reason } } }").path("data").path("serverActivitySnapshot");
        assertTrue(snapshot.path("transcodeCapacity").isArray(), snapshot.toString());
        assertTrue(snapshot.path("endedTranscodes").isArray());
    }

    @Test
    void republishEventReportsIdsWithoutARowInsteadOfPublishingThem() throws Exception {
        UUID unknown = UUID.randomUUID();

        for (String eventType : new String[]{"MOVIE_FOUND", "MEDIA_FILE_FOUND", "DETECT_SEGMENTS"}) {
            JsonNode result = graphql("mutation { republishEvent(eventType: " + eventType + ", ids: [\\\"" + unknown
                    + "\\\"]) { published notFound unsupported } }").path("data").path("republishEvent");
            assertEquals(0, result.path("published").asInt(), result.toString());
            assertEquals(unknown.toString(), result.path("notFound").get(0).asText());
            assertEquals(0, result.path("unsupported").size());
        }
    }

    @Test
    void aNodeShowsItsEffectiveConfigurationWithSecretsMaskedAndItsRuntimeFacts() throws Exception {
        JsonNode config = get("/admin/config");
        assertFalse(config.path("nodeName").asText().isBlank(), config.toString());
        JsonNode properties = config.path("properties");
        JsonNode cacheDir = null;
        for (JsonNode property : properties) {
            String name = property.path("name").asText();
            if (name.equals("app.ister.server.cache-dir")) {
                cacheDir = property;
            }
            if (name.toLowerCase().contains("api-key") || name.toLowerCase().contains("password")) {
                String value = property.path("value").asText("");
                assertTrue(value.isEmpty() || value.equals("******"), name + " must be masked");
            }
        }
        assertTrue(cacheDir != null && cacheDir.path("value").asText().endsWith("ister-diag-it/cache/"), properties.toString());
        assertFalse(cacheDir.path("source").asText().isBlank(), "the source that won is named");
        assertEquals(401, status("/admin/config", false));

        JsonNode jobs = graphql("{ scheduledJobRuns { name lastRunAt } }").path("data").path("scheduledJobRuns");
        assertTrue(jobs.isArray(), jobs.toString());

        // The heartbeat carries the runtime facts; it is published at startup and at least every minute.
        org.awaitility.Awaitility.await().atMost(java.time.Duration.ofSeconds(90)).untilAsserted(() -> {
            JsonNode nodes = graphql("{ serverActivitySnapshot { nodes { nodeInfo { version ffmpegMajorVersion "
                    + "dbPool { max active idle waiting peakActive peakWaiting } } } } }")
                    .path("data").path("serverActivitySnapshot").path("nodes");
            assertTrue(nodes.size() > 0, "no heartbeat yet");
            JsonNode info = nodes.get(0).path("nodeInfo");
            assertFalse(info.path("version").asText("").isBlank(), nodes.toString());
            assertTrue(info.path("dbPool").path("max").asInt() > 0, nodes.toString());
        });
    }

    @Test
    void consistencyReportsFindWhatIsIncompleteAndTheMissingFilesCheckReportsARowWithoutFile() throws Exception {
        DirectoryEntity directory = directoryRepository.findByName("it-diag-disk").orElseThrow();
        Files.createDirectories(Path.of(directory.getPath()));
        String gone = Path.of(directory.getPath(), "Vanished (2019)", "Vanished (2019).mkv").toString();
        UUID[] ids = new TransactionTemplate(transactionManager).execute(_ -> {
            MovieEntity bare = movieRepository.save(MovieEntity.builder()
                    .libraryEntity(directory.getLibraryEntity()).name("Vanished").releaseYear(2019).tmdbId(4242).build());
            MovieEntity twin = movieRepository.save(MovieEntity.builder()
                    .libraryEntity(directory.getLibraryEntity()).name("Vanished Again").releaseYear(2019).tmdbId(4242).build());
            MediaFileEntity mediaFile = mediaFileRepository.save(MediaFileEntity.builder()
                    .directoryEntityId(directory.getId()).path(gone).size(4).movieEntity(bare).build());
            return new UUID[]{bare.getId(), twin.getId(), mediaFile.getId()};
        });
        String library = directory.getLibraryEntity().getId().toString();

        for (String check : List.of("ITEMS_WITHOUT_METADATA", "ITEMS_WITHOUT_ARTWORK")) {
            JsonNode report = report(check, library);
            assertTrue(report.path("total").asInt() >= 2, report.toString());
            JsonNode found = item(report, ids[0]);
            assertEquals("MOVIE", found.path("type").asText(), report.toString());
            assertEquals("Vanished (2019)", found.path("title").asText());
        }
        JsonNode streams = report("MEDIA_FILES_WITHOUT_STREAMS", library);
        assertEquals(gone, item(streams, ids[2]).path("detail").asText(), streams.toString());
        JsonNode duplicates = report("DUPLICATE_TMDB_IDS", library);
        assertEquals(2, duplicates.path("total").asInt(), duplicates.toString());
        assertEquals("TMDB 4242", item(duplicates, ids[0]).path("detail").asText());
        assertEquals("TMDB 4242", item(duplicates, ids[1]).path("detail").asText());
        // another library has none of this, and limit cuts the items but not the total
        JsonNode elsewhere = report("DUPLICATE_TMDB_IDS", UUID.randomUUID().toString());
        assertEquals(0, elsewhere.path("total").asInt());
        JsonNode limited = graphql("{ consistencyReport(check: DUPLICATE_TMDB_IDS, limit: 1) { total items { id } } }")
                .path("data").path("consistencyReport");
        assertEquals(2, limited.path("total").asInt());
        assertEquals(1, limited.path("items").size());

        // the missing-files check: started over REST, reported through maintenanceRuns
        HttpResponse<String> started = http.send(request("/admin/diagnostics/missing-files?directoryId=" + directory.getId())
                .POST(HttpRequest.BodyPublishers.noBody()).build(), HttpResponse.BodyHandlers.ofString());
        assertEquals(202, started.statusCode(), started.body());
        HttpResponse<String> unknown = http.send(request("/admin/diagnostics/missing-files?directoryId=" + UUID.randomUUID())
                .POST(HttpRequest.BodyPublishers.noBody()).build(), HttpResponse.BodyHandlers.ofString());
        assertEquals(400, unknown.statusCode(), unknown.body());
        org.awaitility.Awaitility.await().atMost(java.time.Duration.ofSeconds(30)).untilAsserted(() -> {
            JsonNode runs = graphql("{ maintenanceRuns { job directoryName nodeName dryRun affected kept examples error } }")
                    .path("data").path("maintenanceRuns");
            JsonNode run = null;
            for (JsonNode candidate : runs) {
                if (candidate.path("job").asText().equals("MISSING_FILES")
                        && candidate.path("directoryName").asText().equals("it-diag-disk")) {
                    run = candidate;
                }
            }
            assertNotNull(run, runs.toString());
            assertTrue(run.path("error").isNull(), run.toString());
            assertTrue(run.path("dryRun").asBoolean());
            assertTrue(run.path("affected").asInt() >= 1, run.toString());
            boolean named = false;
            for (JsonNode example : run.path("examples")) {
                named |= example.asText().equals(gone);
            }
            assertTrue(named, run.toString());
        });
        assertTrue(mediaFileRepository.existsById(ids[2]), "the check reports, it never deletes a row");
    }

    private JsonNode report(String check, String libraryId) throws Exception {
        return graphql("{ consistencyReport(check: " + check + ", libraryId: \\\"" + libraryId
                + "\\\") { check total items { type id title detail } } }").path("data").path("consistencyReport");
    }

    private static JsonNode item(JsonNode report, UUID id) {
        for (JsonNode item : report.path("items")) {
            if (item.path("id").asText().equals(id.toString())) {
                return item;
            }
        }
        return MAPPER.createObjectNode();
    }

    private static String encode(String value) {
        return URLEncoder.encode(value, StandardCharsets.UTF_8);
    }

    private int status(String path, boolean authenticated) throws Exception {
        HttpRequest.Builder request = HttpRequest.newBuilder(URI.create("http://localhost:" + port + path));
        if (authenticated) {
            request.header("Authorization", "Bearer test-token");
        }
        return http.send(request.GET().build(), HttpResponse.BodyHandlers.ofString()).statusCode();
    }

    private JsonNode get(String path) throws Exception {
        HttpResponse<String> response = http.send(request(path).GET().build(), HttpResponse.BodyHandlers.ofString());
        assertEquals(200, response.statusCode(), response.body());
        return MAPPER.readTree(response.body());
    }

    private HttpRequest.Builder request(String path) {
        return HttpRequest.newBuilder(URI.create("http://localhost:" + port + path))
                .header("Authorization", "Bearer test-token");
    }

    JsonNode graphql(String document) throws Exception {
        HttpResponse<String> response = http.send(request("/graphql")
                        .header("Content-Type", "application/json")
                        .POST(HttpRequest.BodyPublishers.ofString("{\"query\":\"" + document + "\"}")).build(),
                HttpResponse.BodyHandlers.ofString());
        assertEquals(200, response.statusCode(), response.body());
        JsonNode body = MAPPER.readTree(response.body());
        assertTrue(body.path("errors").isMissingNode() || body.path("errors").isEmpty(), response.body());
        return body;
    }
}
