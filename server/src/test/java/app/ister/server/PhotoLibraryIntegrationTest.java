package app.ister.server;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.entity.PhotoRootEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.EventType;
import app.ister.core.enums.PhotoKind;
import app.ister.core.eventdata.NewDirectoriesScanRequestedData;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.repository.PhotoRootRepository;
import app.ister.core.repository.UserRepository;
import app.ister.core.service.MessageSender;
import app.ister.disk.photos.PhotoMaintenanceScheduler;
import org.awaitility.Awaitility;
import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;
import org.springframework.boot.testcontainers.service.connection.ServiceConnection;
import org.testcontainers.containers.PostgreSQLContainer;
import org.testcontainers.containers.RabbitMQContainer;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;

import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.security.MessageDigest;
import java.time.Duration;
import java.time.LocalDateTime;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * End-to-end photo flow against real PostgreSQL, RabbitMQ, exiftool, libvips and ffmpeg: a PHOTO
 * library is scanned, the files are read (EXIF, hash, preview, live photo pairing), and then the
 * things that make photos different from every other library type are exercised — per-user
 * ownership without an admin bypass, uploads by ordinary users with hash verification, albums
 * shared between users, the trash, and the device backup token.
 *
 * <p>Skipped where exiftool or vipsthumbnail is not installed; CI installs both.
 */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT, properties = {
        "app.ister.server.tmp-dir=${java.io.tmpdir}/ister-photo-it/tmp/",
        "app.ister.server.cache-dir=${java.io.tmpdir}/ister-photo-it/cache/",
        "app.ister.disk.libraries[0].name=it-photos",
        "app.ister.disk.libraries[0].type=PHOTO",
        "app.ister.disk.directories[0].name=it-photo-disk",
        "app.ister.disk.directories[0].path=${java.io.tmpdir}/ister-photo-it/media",
        "app.ister.disk.directories[0].library=it-photos",
        // The purge is driven by hand in the test; no free-space reserve on a developer's /tmp.
        "app.ister.photos.purge-interval=PT24H",
        "app.ister.upload.min-free-space=0",
})
@Testcontainers(disabledWithoutDocker = true)
class PhotoLibraryIntegrationTest {

    private static final Path BASE = Path.of(System.getProperty("java.io.tmpdir"), "ister-photo-it");
    private static final Path MEDIA = BASE.resolve("media");
    private static final JsonMapper JSON = JsonMapper.builder().build();
    private static final String ANNA = "anna-token";
    private static final String BOB = "bob-token";

    @Container
    @ServiceConnection
    static final PostgreSQLContainer<?> POSTGRES = new PostgreSQLContainer<>("postgres:18-alpine");

    @Container
    @ServiceConnection
    static final RabbitMQContainer RABBIT = new RabbitMQContainer("rabbitmq:3-alpine");

    @Autowired
    private MessageSender messageSender;
    @Autowired
    private DirectoryRepository directoryRepository;
    @Autowired
    private PhotoAssetRepository assetRepository;
    @Autowired
    private PhotoRootRepository rootRepository;
    @Autowired
    private MediaFileRepository mediaFileRepository;
    @Autowired
    private UserRepository userRepository;
    @Autowired
    private PhotoMaintenanceScheduler maintenanceScheduler;

    @LocalServerPort
    private int port;

    private final HttpClient http = HttpClient.newHttpClient();

    @BeforeAll
    static void createPhotoLibrary() throws Exception {
        Assumptions.assumeTrue(runs("exiftool", "-ver") && runs("vipsthumbnail", "--version"),
                "exiftool and vipsthumbnail are needed for the photo pipeline");
        deleteRecursively(BASE);
        Path anna = MEDIA.resolve("anna").resolve("2024");
        Files.createDirectories(anna);
        Files.createDirectories(MEDIA.resolve("bob"));

        // A portrait shot (orientation 6) with a date, a place and a camera; and next to it the
        // short clip that makes it a live photo.
        Path still = anna.resolve("IMG_0001.JPG");
        writeJpeg(still, 400, 300);
        run("exiftool", "-q", "-overwrite_original", "-DateTimeOriginal=2024:05:01 12:00:00", "-OffsetTimeOriginal=+02:00",
                "-Orientation#=6", "-GPSLatitude=52.0907", "-GPSLatitudeRef=N", "-GPSLongitude=5.1214", "-GPSLongitudeRef=E",
                "-Make=Canon", "-Model=EOS R6", "-FNumber=2.8", "-ExposureTime=1/200", "-ISO=400", still.toString());
        writeClip(anna.resolve("IMG_0001.MOV"), 2);
        // A video of its own, and a format only libheif decodes.
        writeClip(anna.resolve("holiday.mov"), 3);
        try (InputStream heic = PhotoLibraryIntegrationTest.class.getResourceAsStream("/photos/sample.heic")) {
            Files.copy(heic, anna.resolve("sample.heic"));
        }
        // Bob: no EXIF at all (the file name carries the date), and a Google motion photo.
        writeJpeg(MEDIA.resolve("bob").resolve("PXL_20230101_101010.jpg"), 200, 100);
        Path motion = MEDIA.resolve("bob").resolve("motion.jpg");
        writeJpeg(motion, 200, 100);
        Path embedded = BASE.resolve("embedded.mp4");
        writeClip(embedded, 1);
        run("exiftool", "-q", "-overwrite_original", "-XMP-GCamera:MicroVideo=1", "-XMP-GCamera:MicroVideoVersion=1",
                "-XMP-GCamera:MicroVideoOffset=" + Files.size(embedded), motion.toString());
        Files.write(motion, Files.readAllBytes(embedded), StandardOpenOption.APPEND);
        // Not photos: must be ignored.
        Files.writeString(MEDIA.resolve("anna").resolve("notes.txt"), "not a photo");
        Files.createDirectories(MEDIA.resolve("anna").resolve(".hidden"));
        writeJpeg(MEDIA.resolve("anna").resolve(".hidden").resolve("secret.jpg"), 10, 10);
    }

    @Test
    void photosAreScannedReadOwnedUploadedSharedAndTrashed() throws Exception {
        DirectoryEntity directory = java.util.stream.StreamSupport
                .stream(directoryRepository.findAll().spliterator(), false)
                .filter(dir -> dir.getDirectoryType() == DirectoryType.LIBRARY)
                .findFirst().orElseThrow();
        messageSender.sendNewDirectoriesScanRequested(NewDirectoriesScanRequestedData.builder()
                .eventType(EventType.NEW_DIRECTORIES_SCAN_REQUEST)
                .directoryEntityUUID(directory.getId())
                .build(), directory.getName());

        verifyScanReadEveryFile(directory);
        verifyNobodySeesUnassignedPhotos();
        assignRootsToTheirOwners(directory);
        verifyTimelineAndBytesForTheOwner();
        verifyOtherUsersAreDeniedEvenAsAdmin();
        verifyUploadWithHashVerificationAndDedup(directory);
        verifySharedAlbum(directory);
        verifyTrashAndPurge();
        verifyBackupTokenOnlyOpensTheUploadEndpoints();
    }

    // ---- scan --------------------------------------------------------------------------------

    private void verifyScanReadEveryFile(DirectoryEntity directory) {
        Awaitility.await().atMost(Duration.ofSeconds(120)).untilAsserted(() -> {
            List<PhotoAssetEntity> assets = assetRepository.findAll();
            assertEquals(6, assets.size(), "six photo files; the txt and the dot-folder are ignored");
            assertTrue(assets.stream().allMatch(PhotoAssetEntity::isProcessed), "every file was read");
        });

        PhotoAssetEntity still = asset("IMG_0001.JPG");
        assertEquals(LocalDateTime.of(2024, 5, 1, 12, 0, 0), still.getTakenAt(), "EXIF DateTimeOriginal");
        assertEquals(120, still.getTakenAtOffsetMinutes());
        assertEquals(300, still.getWidth(), "orientation 6: width and height as displayed");
        assertEquals(400, still.getHeight());
        assertEquals("Canon", still.getMake());
        assertEquals("1/200", still.getExposureTime());
        assertEquals(52.0907, still.getLatitude(), 0.0001);
        assertEquals("anna/2024", still.getFolder());
        assertNotNull(still.getSha256());
        assertNotNull(still.getPreviewPath(), "a preview was cut");
        assertNotNull(still.getBlurHash());

        // The clip pairs with the still by name, whichever of the two was read first.
        Awaitility.await().atMost(Duration.ofSeconds(30)).untilAsserted(() -> {
            assertEquals(PhotoKind.LIVE, asset("IMG_0001.JPG").getKind());
            assertEquals(asset("IMG_0001.JPG").getId(), asset("IMG_0001.MOV").getLiveParentId());
        });

        PhotoAssetEntity video = asset("holiday.mov");
        assertEquals(PhotoKind.VIDEO, video.getKind());
        assertNull(video.getLiveParentId(), "a 3 s clip without a still is a video of its own");
        assertEquals(3000, video.getDurationMs(), 200);
        assertNotNull(video.getPreviewPath(), "a frame was grabbed");
        assertTrue(mediaFileRepository.findFirstByPhotoAssetEntityId(video.getId()).isPresent(),
                "a video gets a media file row for the HLS pipeline");

        PhotoAssetEntity heic = asset("sample.heic");
        assertEquals(LocalDateTime.of(2023, 12, 24, 18, 30, 0), heic.getTakenAt());
        assertNotNull(heic.getPreviewPath(), "libheif decoded the HEIC");
        assertEquals("Apple", heic.getMake());

        assertEquals(LocalDateTime.of(2023, 1, 1, 10, 10, 10), asset("PXL_20230101_101010.jpg").getTakenAt(),
                "no EXIF: the date in the file name");

        PhotoAssetEntity motion = asset("motion.jpg");
        assertEquals(PhotoKind.LIVE, motion.getKind(), "an embedded clip makes a motion photo");
        assertEquals(motion.getSize() - motion.getMotionLength(), motion.getMotionOffset());

        List<String> roots = rootRepository.findByDirectoryEntityIdOrderByName(directory.getId()).stream()
                .map(PhotoRootEntity::getName).toList();
        assertEquals(List.of("anna", "bob"), roots);
    }

    private void verifyNobodySeesUnassignedPhotos() throws Exception {
        // Both tokens are admins (FakeJwtConfig): photos have no admin bypass.
        assertEquals(0, graphql(ANNA, "{ photoTimelineBuckets { month count } }").path("photoTimelineBuckets").size());
        assertEquals(0, graphql(ANNA, "{ photoTimelineBuckets(filter: {scope: ALL}) { month } }")
                .path("photoTimelineBuckets").size());
        assertEquals(404, get(ANNA, "/photo/" + asset("IMG_0001.JPG").getId() + "/thumb?width=240").statusCode());
        assertTrue(graphql(ANNA, "{ photoConfig { available uploadNodeUrl placesEnabled trashRetentionDays } }")
                .path("photoConfig").path("available").asBoolean());
    }

    private void assignRootsToTheirOwners(DirectoryEntity directory) throws Exception {
        graphql(BOB, "{ photoTimelineBuckets { month } }"); // the first authenticated request creates Bob's user row
        JsonNode roots = graphql(ANNA, "{ photoRoots { id name photoCount owner { id } } }").path("photoRoots");
        assertEquals(2, roots.size());
        for (JsonNode root : roots) {
            String owner = "anna".equals(root.path("name").asString()) ? ANNA : BOB;
            JsonNode assigned = graphql(ANNA, "mutation { setPhotoRootOwner(rootId: \"%s\", userId: \"%s\") { owner { id } visibleToAll } }"
                    .formatted(root.path("id").asString(), user(owner).getId())).path("setPhotoRootOwner");
            assertEquals(user(owner).getId().toString(), assigned.path("owner").path("id").asString());
        }
    }

    // ---- reading ---------------------------------------------------------------------------------

    private void verifyTimelineAndBytesForTheOwner() throws Exception {
        JsonNode buckets = graphql(ANNA, "{ photoTimelineBuckets { month count } }").path("photoTimelineBuckets");
        // IMG_0001 (2024-05, its clip hidden), sample.heic (2023-12), holiday.mov (file date: now).
        assertEquals(3, buckets.size());
        assertEquals(1, bucket(buckets, "2024-05"));
        assertEquals(1, bucket(buckets, "2023-12"));

        JsonNode may = graphql(ANNA, """
                { photoTimeline(month: "2024-05") { id kind takenAt width height blurHash favorite nodeUrl mediaFileId
                    hasPreview browserDecodable fileName sizeBytes make latitude canDelete place { name } } }""")
                .path("photoTimeline");
        assertEquals(1, may.size());
        JsonNode photo = may.get(0);
        assertEquals("LIVE", photo.path("kind").asString());
        assertEquals("2024-05-01T12:00:00", photo.path("takenAt").asString());
        assertEquals(300, photo.path("width").asInt());
        assertFalse(photo.path("favorite").asBoolean());
        assertTrue(photo.path("hasPreview").asBoolean());
        assertTrue(photo.path("canDelete").asBoolean());
        assertTrue(photo.path("mediaFileId").isNull(), "a still has no media file");
        String id = photo.path("id").asString();

        HttpResponse<byte[]> thumb = get(ANNA, "/photo/" + id + "/thumb?width=200");
        assertEquals(200, thumb.statusCode());
        BufferedImage thumbImage = ImageIO.read(new ByteArrayInputStream(thumb.body()));
        assertEquals(240, thumbImage.getWidth(), "snapped up to the 240 bucket");
        assertTrue(thumbImage.getHeight() > thumbImage.getWidth(), "rotated upright: portrait");
        assertTrue(thumb.headers().firstValue("Cache-Control").orElse("").contains("immutable"));
        assertEquals(304, getWithHeader(ANNA, "/photo/" + id + "/thumb?width=200", "If-None-Match",
                thumb.headers().firstValue("ETag").orElseThrow()).statusCode());

        HttpResponse<byte[]> original = getWithHeader(ANNA, "/photo/" + id + "/original", "Range", "bytes=0-9");
        assertEquals(206, original.statusCode());
        assertEquals(10, original.body().length);

        HttpResponse<byte[]> motion = get(ANNA, "/photo/" + id + "/motion");
        assertEquals(200, motion.statusCode());
        assertEquals(Files.size(MEDIA.resolve("anna/2024/IMG_0001.MOV")), motion.body().length, "the paired clip");

        // HEIC: no browser decodes it, so /full renders a JPEG at full resolution.
        String heicId = asset("sample.heic").getId().toString();
        HttpResponse<byte[]> full = get(ANNA, "/photo/" + heicId + "/full");
        assertEquals(200, full.statusCode());
        assertEquals("image/jpeg", full.headers().firstValue("Content-Type").orElse(""));
        assertEquals(320, ImageIO.read(new ByteArrayInputStream(full.body())).getWidth());

        // The video is found in the timeline with a media file to stream.
        JsonNode videos = graphql(ANNA, "{ recentPhotos(filter: {kind: VIDEO}) { fileName mediaFileId durationMs } }")
                .path("recentPhotos");
        assertEquals(1, videos.size());
        assertEquals("holiday.mov", videos.get(0).path("fileName").asString());
        assertFalse(videos.get(0).path("mediaFileId").isNull());

        // Bob's motion photo: /full is the still without the clip, /motion the clip alone.
        PhotoAssetEntity motionPhoto = asset("motion.jpg");
        assertEquals(motionPhoto.getMotionOffset(), get(BOB, "/photo/" + motionPhoto.getId() + "/full").body().length);
        assertEquals(motionPhoto.getMotionLength(), get(BOB, "/photo/" + motionPhoto.getId() + "/motion").body().length);

        // Favourites are per user, and a filter.
        assertEquals(1, graphql(ANNA, "mutation { setPhotoFavorite(ids: [\"%s\"], favorite: true) }".formatted(id))
                .path("setPhotoFavorite").asInt());
        assertEquals(1, graphql(ANNA, "{ recentPhotos(filter: {favorite: true}) { id } }").path("recentPhotos").size());

        JsonNode folders = graphql(ANNA, "{ photoFolders { path count cover { id } } }").path("photoFolders");
        assertEquals(1, folders.size());
        assertEquals("anna/2024", folders.get(0).path("path").asString());
        assertEquals(3, folders.get(0).path("count").asInt());
    }

    private void verifyOtherUsersAreDeniedEvenAsAdmin() throws Exception {
        PhotoAssetEntity annas = asset("IMG_0001.JPG");
        assertEquals(404, get(BOB, "/photo/" + annas.getId() + "/thumb").statusCode());
        assertEquals(404, get(BOB, "/photo/" + annas.getId() + "/original").statusCode());
        assertTrue(graphql(BOB, "{ photo(id: \"%s\") { id } }".formatted(annas.getId())).path("photo").isNull());
        // A photo-library video streams through /hls, where the library check would let anyone in.
        UUID videoFile = mediaFileRepository.findFirstByPhotoAssetEntityId(asset("holiday.mov").getId()).orElseThrow().getId();
        assertEquals(404, get(BOB, "/hls/" + videoFile + "/master.m3u8").statusCode());
        // Mutations on somebody else's photo change nothing.
        assertEquals(0, graphql(BOB, "mutation { trashPhotos(ids: [\"%s\"]) }".formatted(annas.getId()))
                .path("trashPhotos").size());
        assertEquals(0, graphql(BOB, "mutation { setPhotoFavorite(ids: [\"%s\"], favorite: true) }".formatted(annas.getId()))
                .path("setPhotoFavorite").asInt());
        assertEquals(2, bucketsOf(BOB), "Bob's own two photos, in two months");
    }

    // ---- uploading -------------------------------------------------------------------------------

    private void verifyUploadWithHashVerificationAndDedup(DirectoryEntity directory) throws Exception {
        Path source = BASE.resolve("upload.jpg");
        writeJpeg(source, 640, 480);
        byte[] bytes = Files.readAllBytes(source);
        String sha = sha256(bytes);
        long takenAt = java.time.ZonedDateTime.of(2022, 7, 15, 9, 0, 0, 0, java.time.ZoneId.systemDefault())
                .toInstant().toEpochMilli();

        // Not a photo → refused before a byte is sent.
        assertEquals(415, post(ANNA, "/photo-upload/files",
                json(Map.of("fileName", "virus.exe", "size", 10, "sha256", sha))).statusCode());

        JsonNode created = body(post(ANNA, "/photo-upload/files", json(Map.of("fileName", "IMG_9000.jpg", "size",
                bytes.length, "sha256", sha, "deviceId", "phone-1", "deviceAssetId", "local-9000", "takenAtEpochMs", takenAt))));
        assertFalse(created.path("duplicate").asBoolean());
        String uploadId = created.path("id").asString();

        // Two chunks; a chunk at the wrong offset is told where to continue.
        int half = bytes.length / 2;
        assertEquals(200, postBytes(ANNA, "/photo-upload/files/" + uploadId + "/chunk?offset=0",
                java.util.Arrays.copyOfRange(bytes, 0, half)).statusCode());
        HttpResponse<byte[]> wrong = postBytes(ANNA, "/photo-upload/files/" + uploadId + "/chunk?offset=0",
                java.util.Arrays.copyOfRange(bytes, 0, half));
        assertEquals(409, wrong.statusCode());
        assertEquals(half, body(wrong).path("receivedBytes").asInt());
        assertEquals(404, postBytes(BOB, "/photo-upload/files/" + uploadId + "/chunk?offset=" + half,
                java.util.Arrays.copyOfRange(bytes, half, bytes.length)).statusCode(), "not Bob's upload");
        assertEquals(200, postBytes(ANNA, "/photo-upload/files/" + uploadId + "/chunk?offset=" + half,
                java.util.Arrays.copyOfRange(bytes, half, bytes.length)).statusCode());
        JsonNode done = body(post(ANNA, "/photo-upload/files/" + uploadId + "/complete", "{}"));
        assertEquals("COMPLETED", done.path("status").asString());

        // In Anna's own folder (the root the admin gave her), filed by the month it was taken.
        Path landed = MEDIA.resolve("anna/2022/07/IMG_9000.jpg");
        assertTrue(Files.exists(landed), "uploaded into <user>/<yyyy>/<mm>/");
        assertEquals(bytes.length, Files.size(landed));
        assertFalse(Files.exists(MEDIA.resolve(".ister-upload").resolve(uploadId)), "staging is gone");
        Awaitility.await().atMost(Duration.ofSeconds(60)).untilAsserted(() -> {
            PhotoAssetEntity uploaded = asset("IMG_9000.jpg");
            assertTrue(uploaded.isProcessed());
            assertEquals(sha, uploaded.getSha256());
            assertEquals(user(ANNA).getId(), uploaded.getUploadedByUserEntityId());
        });

        // The same content again, under another name: nothing to send.
        JsonNode again = body(post(ANNA, "/photo-upload/files", json(Map.of("fileName", "copy.jpg", "size",
                bytes.length, "sha256", sha, "deviceId", "phone-1", "deviceAssetId", "local-9001"))));
        assertTrue(again.path("duplicate").asBoolean());
        assertEquals(asset("IMG_9000.jpg").getId().toString(), again.path("assetId").asString());

        // The phone's bookkeeping: both local ids are done, and safe to free up.
        JsonNode check = body(post(ANNA, "/photo-upload/check", json(Map.of("deviceId", "phone-1", "items", List.of(
                Map.of("deviceAssetId", "local-9000", "sha256", sha),
                Map.of("deviceAssetId", "never-sent", "sha256", "0".repeat(64)))))));
        assertEquals(List.of("local-9000"), strings(check.path("done")));
        JsonNode verify = body(post(ANNA, "/photo-upload/verify",
                json(Map.of("deviceId", "phone-1", "deviceAssetIds", List.of("local-9000", "local-9001", "never-sent")))));
        assertEquals(List.of("local-9000", "local-9001"), strings(verify.path("safe")).stream().sorted().toList());

        // A transfer whose bytes are not what was announced is not kept.
        byte[] other = "this is not the announced content".getBytes(StandardCharsets.UTF_8);
        String badId = body(post(ANNA, "/photo-upload/files", json(Map.of("fileName", "corrupt.jpg", "size",
                other.length, "sha256", "a".repeat(64))))).path("id").asString();
        HttpResponse<byte[]> corrupt = postBytes(ANNA, "/photo-upload/files/" + badId + "/content", other);
        assertEquals(422, corrupt.statusCode());
        try (Stream<Path> files = Files.walk(MEDIA.resolve("anna"))) {
            assertTrue(files.noneMatch(p -> p.getFileName().toString().equals("corrupt.jpg")), "the unverified file was removed");
        }
    }

    // ---- sharing ---------------------------------------------------------------------------------

    private void verifySharedAlbum(DirectoryEntity directory) throws Exception {
        String albumId = graphql(ANNA, "mutation { createPhotoAlbum(name: \"Summer: 2024\") { id isOwner canManage } }")
                .path("createPhotoAlbum").path("id").asString();
        String stillId = asset("IMG_0001.JPG").getId().toString();
        assertEquals(1, graphql(ANNA, "mutation { addPhotosToAlbum(albumId: \"%s\", photoIds: [\"%s\"]) }"
                .formatted(albumId, stillId)).path("addPhotosToAlbum").asInt());

        // Not shared yet: Bob neither sees the album nor the photo in it.
        assertTrue(graphql(BOB, "{ photoAlbum(id: \"%s\") { id } }".formatted(albumId)).path("photoAlbum").isNull());
        assertEquals(404, get(BOB, "/photo/" + stillId + "/thumb").statusCode());
        assertEquals(0, graphql(BOB, "{ photoTimeline(filter: {albumId: \"%s\"}, month: \"2024-05\") { id } }".formatted(albumId))
                .path("photoTimeline").size());

        // A viewer sees; a viewer cannot add.
        assertTrue(graphql(ANNA, "mutation { setPhotoAlbumMember(albumId: \"%s\", userId: \"%s\", role: VIEWER) }"
                .formatted(albumId, user(BOB).getId())).path("setPhotoAlbumMember").asBoolean());
        JsonNode asViewer = graphql(BOB, "{ photoAlbum(id: \"%s\") { name photoCount role canContribute cover { id } members { role user { id } } } }"
                .formatted(albumId)).path("photoAlbum");
        assertEquals("Summer: 2024", asViewer.path("name").asString());
        assertEquals(1, asViewer.path("photoCount").asInt());
        assertEquals("VIEWER", asViewer.path("role").asString());
        assertFalse(asViewer.path("canContribute").asBoolean());
        assertEquals(200, get(BOB, "/photo/" + stillId + "/thumb").statusCode(), "membership makes the referenced photo visible");
        assertEquals(1, graphql(BOB, "{ photoTimeline(filter: {albumId: \"%s\"}, month: \"2024-05\") { id } }".formatted(albumId))
                .path("photoTimeline").size());
        String bobsPhoto = asset("PXL_20230101_101010.jpg").getId().toString();
        assertEquals(0, graphql(BOB, "mutation { addPhotosToAlbum(albumId: \"%s\", photoIds: [\"%s\"]) }"
                .formatted(albumId, bobsPhoto)).path("addPhotosToAlbum").asInt());
        byte[] contribution = Files.readAllBytes(MEDIA.resolve("bob/PXL_20230101_101010.jpg"));
        assertEquals(404, post(BOB, "/photo-upload/files", json(Map.of("fileName", "from-bob.jpg", "size",
                contribution.length, "sha256", sha256(contribution), "albumId", albumId))).statusCode());

        // A contributor uploads into the album: the file lands in the album's own folder.
        graphql(ANNA, "mutation { setPhotoAlbumMember(albumId: \"%s\", userId: \"%s\", role: CONTRIBUTOR) }"
                .formatted(albumId, user(BOB).getId()));
        String uploadId = body(post(BOB, "/photo-upload/files", json(Map.of("fileName", "from-bob.jpg", "size",
                contribution.length, "sha256", sha256(contribution), "albumId", albumId)))).path("id").asString();
        assertEquals(200, postBytes(BOB, "/photo-upload/files/" + uploadId + "/content", contribution).statusCode());
        // The colon is not a legal file name everywhere: the folder gets a safe version of the album name.
        Path inAlbum = MEDIA.resolve("albums/Summer 2024/from-bob.jpg");
        assertTrue(Files.exists(inAlbum), "uploaded into albums/<album>/");
        Awaitility.await().atMost(Duration.ofSeconds(60)).untilAsserted(() ->
                assertTrue(asset("from-bob.jpg").isProcessed()));
        String contributedId = asset("from-bob.jpg").getId().toString();
        assertEquals(2, graphql(ANNA, "{ photoAlbum(id: \"%s\") { photoCount } }".formatted(albumId))
                .path("photoAlbum").path("photoCount").asInt());
        assertEquals(200, get(ANNA, "/photo/" + contributedId + "/thumb").statusCode(), "the owner sees the contribution");
        // It is the album's photo, not Bob's: it does not show in his own timeline.
        assertEquals(2, bucketsOf(BOB));

        // Leaving ends the access; the photo Anna only referenced never left her folder.
        assertTrue(graphql(BOB, "mutation { leavePhotoAlbum(albumId: \"%s\") }".formatted(albumId)).path("leavePhotoAlbum").asBoolean());
        assertEquals(404, get(BOB, "/photo/" + stillId + "/thumb").statusCode());

        // Deleting the album trashes what lives in its folder and nothing else.
        assertTrue(graphql(ANNA, "mutation { deletePhotoAlbum(id: \"%s\") }".formatted(albumId)).path("deletePhotoAlbum").asBoolean());
        assertNotNull(asset("from-bob.jpg").getTrashedAt());
        assertNull(asset("IMG_0001.JPG").getTrashedAt());
    }

    // ---- trash -----------------------------------------------------------------------------------

    private void verifyTrashAndPurge() throws Exception {
        PhotoAssetEntity heic = asset("sample.heic");
        Path file = Path.of(heic.getPath());
        assertEquals(List.of(heic.getId().toString()), strings(graphql(ANNA,
                "mutation { trashPhotos(ids: [\"%s\"]) }".formatted(heic.getId())).path("trashPhotos")));
        assertEquals(0, bucket(graphql(ANNA, "{ photoTimelineBuckets { month count } }").path("photoTimelineBuckets"), "2023-12"));
        // Her trash: this photo, and the contribution that went with the album she deleted.
        assertEquals(2, graphql(ANNA, "{ recentPhotos(filter: {scope: TRASH}) { id trashedAt } }").path("recentPhotos").size());
        assertTrue(Files.exists(file), "the trash keeps the file");

        // Restoring brings it back untouched.
        graphql(ANNA, "mutation { restorePhotos(ids: [\"%s\"]) }".formatted(heic.getId()));
        assertEquals(1, bucket(graphql(ANNA, "{ photoTimelineBuckets { month count } }").path("photoTimelineBuckets"), "2023-12"));

        // Trashing the still of a live photo and emptying the trash removes both of its files.
        PhotoAssetEntity still = asset("IMG_0001.JPG");
        Path stillFile = Path.of(still.getPath());
        Path clipFile = Path.of(asset("IMG_0001.MOV").getPath());
        graphql(ANNA, "mutation { trashPhotos(ids: [\"%s\"]) }".formatted(still.getId()));
        maintenanceScheduler.run();
        assertTrue(Files.exists(stillFile), "within the retention nothing is deleted");
        Path albumFile = Path.of(asset("from-bob.jpg").getPath());
        assertEquals(2, graphql(ANNA, "mutation { purgePhotos }").path("purgePhotos").asInt(),
                "emptying the trash: the still and the album's photo");
        assertEquals(0, graphql(ANNA, "{ recentPhotos(filter: {scope: TRASH}) { id } }").path("recentPhotos").size());
        maintenanceScheduler.run();
        assertFalse(Files.exists(stillFile), "the purge deleted the still");
        assertFalse(Files.exists(clipFile), "and its clip");
        assertFalse(Files.exists(albumFile), "and the album's photo");
        assertTrue(assetRepository.findById(still.getId()).isEmpty());
        assertTrue(Files.exists(file), "other photos are untouched");
    }

    // ---- backup token ----------------------------------------------------------------------------

    private void verifyBackupTokenOnlyOpensTheUploadEndpoints() throws Exception {
        String token = body(post(ANNA, "/photo-upload/token", json(Map.of("deviceId", "phone-1")))).path("token").asString();
        assertEquals(36, token.length());

        // Without a login: the token alone uploads...
        HttpResponse<byte[]> check = http.send(HttpRequest.newBuilder(uri("/photo-upload/check?token=" + token))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(json(Map.of("deviceId", "phone-1", "items", List.of()))))
                .build(), HttpResponse.BodyHandlers.ofByteArray());
        assertEquals(200, check.statusCode());
        // ...but reads nothing, and cannot renew itself.
        String heicId = asset("sample.heic").getId().toString();
        assertEquals(401, http.send(HttpRequest.newBuilder(uri("/photo/" + heicId + "/thumb?token=" + token)).GET().build(),
                HttpResponse.BodyHandlers.ofByteArray()).statusCode());
        assertEquals(403, http.send(HttpRequest.newBuilder(uri("/photo-upload/token?token=" + token))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(json(Map.of("deviceId", "phone-1")))).build(),
                HttpResponse.BodyHandlers.ofByteArray()).statusCode());
        assertEquals(401, http.send(HttpRequest.newBuilder(uri("/photo-upload/check"))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString("{}")).build(), HttpResponse.BodyHandlers.ofByteArray()).statusCode());
    }

    // ---- helpers ---------------------------------------------------------------------------------

    private PhotoAssetEntity asset(String fileName) {
        return assetRepository.findAll().stream().filter(a -> a.getFileName().equals(fileName)).findFirst()
                .orElseThrow(() -> new AssertionError("no asset " + fileName));
    }

    private UserEntity user(String token) {
        return userRepository.findByExternalId(
                UUID.nameUUIDFromBytes(token.getBytes(StandardCharsets.UTF_8)).toString()).orElseThrow();
    }

    private int bucketsOf(String token) throws Exception {
        return graphql(token, "{ photoTimelineBuckets { month count } }").path("photoTimelineBuckets").size();
    }

    private static int bucket(JsonNode buckets, String month) {
        for (JsonNode bucket : buckets) {
            if (month.equals(bucket.path("month").asString())) {
                return bucket.path("count").asInt();
            }
        }
        return 0;
    }

    private static List<String> strings(JsonNode array) {
        List<String> result = new ArrayList<>();
        array.forEach(node -> result.add(node.asString()));
        return result;
    }

    private URI uri(String path) {
        return URI.create("http://localhost:" + port + path);
    }

    private JsonNode graphql(String token, String query) throws Exception {
        HttpResponse<byte[]> response = post(token, "/graphql", json(Map.of("query", query)));
        assertEquals(200, response.statusCode());
        JsonNode root = body(response);
        assertTrue(root.path("errors").isMissingNode() || root.path("errors").isEmpty(),
                () -> "GraphQL errors for " + query + ": " + root.path("errors"));
        return root.path("data");
    }

    private HttpResponse<byte[]> get(String token, String path) throws Exception {
        return http.send(HttpRequest.newBuilder(uri(path)).header("Authorization", "Bearer " + token).GET().build(),
                HttpResponse.BodyHandlers.ofByteArray());
    }

    private HttpResponse<byte[]> getWithHeader(String token, String path, String name, String value) throws Exception {
        return http.send(HttpRequest.newBuilder(uri(path)).header("Authorization", "Bearer " + token)
                .header(name, value).GET().build(), HttpResponse.BodyHandlers.ofByteArray());
    }

    private HttpResponse<byte[]> post(String token, String path, String jsonBody) throws Exception {
        return http.send(HttpRequest.newBuilder(uri(path)).header("Authorization", "Bearer " + token)
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(jsonBody)).build(), HttpResponse.BodyHandlers.ofByteArray());
    }

    private HttpResponse<byte[]> postBytes(String token, String path, byte[] bytes) throws Exception {
        return http.send(HttpRequest.newBuilder(uri(path)).header("Authorization", "Bearer " + token)
                .header("Content-Type", "application/octet-stream")
                .POST(HttpRequest.BodyPublishers.ofByteArray(bytes)).build(), HttpResponse.BodyHandlers.ofByteArray());
    }

    private static JsonNode body(HttpResponse<byte[]> response) {
        assertTrue(response.statusCode() < 500, () -> "server error: " + new String(response.body(), StandardCharsets.UTF_8));
        return JSON.readTree(response.body());
    }

    private static String json(Object value) {
        return JSON.writeValueAsString(value);
    }

    private static String sha256(byte[] bytes) throws Exception {
        return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes));
    }

    private static void writeJpeg(Path file, int width, int height) throws IOException {
        BufferedImage image = new BufferedImage(width, height, BufferedImage.TYPE_INT_RGB);
        for (int x = 0; x < width; x++) {
            for (int y = 0; y < height; y++) {
                // Not symmetric, and different per size: every fixture hashes differently.
                image.setRGB(x, y, ((x * 255 / width) << 16) | ((y * 255 / height) << 8) | ((width + height) % 256));
            }
        }
        ImageIO.write(image, "jpg", file.toFile());
    }

    private static void writeClip(Path file, int seconds) throws Exception {
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=15",
                "-t", String.valueOf(seconds), "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart",
                file.toString());
    }

    private static boolean runs(String... command) {
        try {
            return new ProcessBuilder(command).redirectErrorStream(true)
                    .redirectOutput(ProcessBuilder.Redirect.DISCARD).start().waitFor() == 0;
        } catch (IOException e) {
            return false;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return false;
        }
    }

    private static void run(String... command) throws Exception {
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        String output = new String(process.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        if (process.waitFor() != 0) {
            throw new IllegalStateException(String.join(" ", command) + " failed: " + output);
        }
    }

    private static void deleteRecursively(Path dir) throws IOException {
        if (!Files.exists(dir)) {
            return;
        }
        try (Stream<Path> walk = Files.walk(dir)) {
            for (Path path : walk.sorted(Comparator.reverseOrder()).toList()) {
                Files.deleteIfExists(path);
            }
        }
    }
}
