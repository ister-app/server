package app.ister.disk.photos;

import app.ister.core.config.S3Properties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.PhotoKind;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LocalCopy;
import app.ister.core.storage.ObjectStoreRegistry;
import app.ister.disk.ImageThumbnailCache;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.core.io.InputStreamSource;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.web.servlet.mvc.method.annotation.StreamingResponseBody;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoResourceControllerTest {

    private static final String SHA = "0123456789abcdef".repeat(4);
    private static final String SIGNATURE = "0123456789abcdef";
    private static final String CACHE_IMMUTABLE = "private, max-age=31536000, immutable";

    @TempDir
    Path tmp;

    @Mock
    private PhotoAssetRepository photoAssetRepository;
    @Mock
    private DirectoryRepository directoryRepository;
    @Mock
    private ImageThumbnailCache imageThumbnailCache;
    @Mock
    private PhotoPreviewService previewService;

    private PhotoResourceController subject;
    private DirectoryEntity library;
    private DirectoryEntity cache;

    @BeforeEach
    void setUp() throws IOException {
        // Real file access on LOCAL paths: the registry is only asked for s3:// paths.
        ObjectStoreRegistry registry = mock(ObjectStoreRegistry.class);
        subject = new PhotoResourceController(photoAssetRepository, directoryRepository, new FileAccess(registry),
                new LocalCopy(registry, new S3Properties(), tmp.resolve("tmp").toString()), imageThumbnailCache,
                previewService, tmp.resolve("tmp").toString());
        library = directory("photos");
        cache = directory("cache");
    }

    private DirectoryEntity directory(String name) throws IOException {
        DirectoryEntity directory = DirectoryEntity.builder().name(name)
                .path(Files.createDirectories(tmp.resolve(name)).toString()).build();
        directory.setId(UUID.randomUUID());
        return directory;
    }

    /** A photo on disk, known to the repositories. */
    private PhotoAssetEntity asset(String fileName, PhotoKind kind, String content) throws IOException {
        PhotoAssetEntity asset = unrequested(fileName, kind, content);
        when(photoAssetRepository.findById(asset.getId())).thenReturn(Optional.of(asset));
        return asset;
    }

    /** A photo on disk that is reached through another row, never by its own id. */
    private PhotoAssetEntity unrequested(String fileName, PhotoKind kind, String content) throws IOException {
        Path file = Files.writeString(tmp.resolve("photos").resolve(fileName), content);
        PhotoAssetEntity asset = PhotoAssetEntity.builder().directoryEntityId(library.getId()).path(file.toString())
                .fileName(fileName).kind(kind).size(content.length()).sha256(SHA).build();
        asset.setId(UUID.randomUUID());
        return asset;
    }

    private void libraryKnown() {
        when(directoryRepository.findById(library.getId())).thenReturn(Optional.of(library));
    }

    private void withPreview(PhotoAssetEntity asset, String content) throws IOException {
        Path preview = Files.writeString(tmp.resolve("cache").resolve(asset.getId() + ".jpg"), content);
        asset.setPreviewPath(preview.toString());
        asset.setPreviewDirectoryEntityId(cache.getId());
    }

    private static String body(ResponseEntity<StreamingResponseBody> response) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        response.getBody().writeTo(out);
        return out.toString(StandardCharsets.UTF_8);
    }

    // ---- buckets -------------------------------------------------------------------------------

    @Test
    void aWidthSnapsUpToItsBucket() {
        assertThat(PhotoResourceController.bucketFor(1)).isEqualTo(160);
        assertThat(PhotoResourceController.bucketFor(160)).isEqualTo(160);
        assertThat(PhotoResourceController.bucketFor(161)).isEqualTo(240);
        assertThat(PhotoResourceController.bucketFor(700)).isEqualTo(960);
        assertThat(PhotoResourceController.bucketFor(1920)).isEqualTo(1920);
    }

    @Test
    void noWidthOrOneOutsideTheBucketsMeansThePreviewItself() {
        assertThat(PhotoResourceController.bucketFor(null)).isNull();
        assertThat(PhotoResourceController.bucketFor(0)).isNull();
        assertThat(PhotoResourceController.bucketFor(-5)).isNull();
        assertThat(PhotoResourceController.bucketFor(1921)).isNull();
    }

    // ---- thumb ---------------------------------------------------------------------------------

    @Test
    void thumbIs404ForAnUnknownPhotoAndForOneWithoutAPreview() throws IOException {
        UUID unknown = UUID.randomUUID();
        when(photoAssetRepository.findById(unknown)).thenReturn(Optional.empty());
        PhotoAssetEntity unread = asset("unread.jpg", PhotoKind.IMAGE, "bytes");

        assertThat(subject.thumb(unknown, 320, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(subject.thumb(unread.getId(), 320, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        verifyNoInteractions(imageThumbnailCache);
    }

    @Test
    void thumbServesTheCachedThumbnailOfTheWidthBucket() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "original");
        withPreview(asset, "the preview");
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));
        Path thumbnail = Files.writeString(tmp.resolve("thumb.webp"), "thumbnail");
        when(imageThumbnailCache.thumbnail(eq(asset.getId()), eq(SIGNATURE), any(InputStreamSource.class), eq(320)))
                .thenAnswer(call -> {
                    // the cache cuts the thumbnail from the stored preview
                    try (var in = call.<InputStreamSource>getArgument(2).getInputStream()) {
                        assertThat(new String(in.readAllBytes(), StandardCharsets.UTF_8)).isEqualTo("the preview");
                    }
                    return Optional.of(new ImageThumbnailCache.Thumbnail(thumbnail, MediaType.parseMediaType("image/webp")));
                });

        ResponseEntity<StreamingResponseBody> response = subject.thumb(asset.getId(), 300, null);

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(response.getHeaders().getETag()).isEqualTo("\"" + SIGNATURE + "-w320\"");
        assertThat(response.getHeaders().getCacheControl()).isEqualTo(CACHE_IMMUTABLE);
        assertThat(response.getHeaders().getContentType()).isEqualTo(MediaType.parseMediaType("image/webp"));
        assertThat(response.getHeaders().getContentLength()).isEqualTo("thumbnail".length());
        assertThat(body(response)).isEqualTo("thumbnail");
    }

    @Test
    void thumbFallsBackToThePreviewWhenItIsAlreadyThatNarrow() throws IOException {
        PhotoAssetEntity asset = asset("small.jpg", PhotoKind.IMAGE, "original");
        withPreview(asset, "the preview");
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));
        when(imageThumbnailCache.thumbnail(any(), any(), any(InputStreamSource.class), eq(1920))).thenReturn(Optional.empty());

        ResponseEntity<StreamingResponseBody> response = subject.thumb(asset.getId(), 1900, null);

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(response.getHeaders().getContentType()).isEqualTo(MediaType.IMAGE_JPEG);
        assertThat(response.getHeaders().getContentLength()).isEqualTo("the preview".length());
        assertThat(body(response)).isEqualTo("the preview");
    }

    @Test
    void thumbWithoutAWidthIsThePreviewUnderItsOwnETag() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "original");
        // a photo that was never hashed: the size stands in for the signature
        asset.setSha256(null);
        asset.setSize(255);
        withPreview(asset, "the preview");
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));

        ResponseEntity<StreamingResponseBody> response = subject.thumb(asset.getId(), null, "\"something-else\"");

        assertThat(response.getHeaders().getETag()).isEqualTo("\"ff-wp\"");
        assertThat(body(response)).isEqualTo("the preview");
        verifyNoInteractions(imageThumbnailCache);
    }

    @Test
    void thumbAnswers304WhenTheClientHasThatBucket() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "original");
        withPreview(asset, "the preview");

        ResponseEntity<StreamingResponseBody> response = subject.thumb(asset.getId(), 240, "\"" + SIGNATURE + "-w240\"");

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.NOT_MODIFIED);
        assertThat(response.getHeaders().getETag()).isEqualTo("\"" + SIGNATURE + "-w240\"");
        assertThat(response.getHeaders().getCacheControl()).isEqualTo(CACHE_IMMUTABLE);
        assertThat(response.getBody()).isNull();
        verifyNoInteractions(directoryRepository, imageThumbnailCache);
    }

    @Test
    void thumbIs404WhenThePreviewDirectoryOrFileIsGone() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "original");
        withPreview(asset, "the preview");
        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.empty());

        assertThat(subject.thumb(asset.getId(), null, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);

        when(directoryRepository.findById(cache.getId())).thenReturn(Optional.of(cache));
        Files.delete(Path.of(asset.getPreviewPath()));
        assertThat(subject.thumb(asset.getId(), null, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
    }

    // ---- full ----------------------------------------------------------------------------------

    @Test
    void fullServesAFormatBrowsersDecodeAsTheFileItself() throws IOException {
        PhotoAssetEntity asset = asset("a.png", PhotoKind.IMAGE, "png bytes");
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.full(asset.getId(), null);

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(response.getHeaders().getETag()).isEqualTo("\"" + SIGNATURE + "-full\"");
        assertThat(response.getHeaders().getCacheControl()).isEqualTo(CACHE_IMMUTABLE);
        assertThat(response.getHeaders().getContentType()).isEqualTo(MediaType.IMAGE_PNG);
        assertThat(response.getHeaders().getContentLength()).isEqualTo("png bytes".length());
        assertThat(body(response)).isEqualTo("png bytes");
        verifyNoInteractions(previewService);
    }

    @Test
    void fullOfAMotionPhotoStopsWhereTheEmbeddedClipStarts() throws IOException {
        PhotoAssetEntity asset = asset("PXL_1.MP.jpg", PhotoKind.LIVE, "STILL" + "embedded-mp4");
        asset.setMotionOffset(5L);
        asset.setMotionLength(12L);
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.full(asset.getId(), null);

        assertThat(response.getHeaders().getContentLength()).isEqualTo(5);
        assertThat(body(response)).isEqualTo("STILL");
    }

    @Test
    void fullAnswers304OnAMatchingETag() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "jpeg");
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.full(asset.getId(), "\"" + SIGNATURE + "-full\"");

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.NOT_MODIFIED);
        assertThat(response.getBody()).isNull();
    }

    @Test
    void fullOfAFormatBrowsersCannotDecodeIsRenderedOnceAndKept() throws IOException {
        PhotoAssetEntity asset = asset("a.heic", PhotoKind.IMAGE, "heic bytes");
        libraryKnown();
        when(previewService.fullSizeJpeg(Path.of(asset.getPath())))
                .thenAnswer(_ -> Files.writeString(tmp.resolve("rendered-" + UUID.randomUUID() + ".jpg"), "rendered jpeg"));

        ResponseEntity<StreamingResponseBody> first = subject.full(asset.getId(), null);
        ResponseEntity<StreamingResponseBody> second = subject.full(asset.getId(), null);

        assertThat(first.getHeaders().getContentType()).isEqualTo(MediaType.IMAGE_JPEG);
        assertThat(first.getHeaders().getContentLength()).isEqualTo("rendered jpeg".length());
        assertThat(body(first)).isEqualTo("rendered jpeg");
        assertThat(body(second)).isEqualTo("rendered jpeg");
        verify(previewService).fullSizeJpeg(any()); // once
        // kept under the thumbnail directory, so its idle sweep takes it too
        String id = asset.getId().toString();
        assertThat(tmp.resolve("tmp").resolve(ImageThumbnailCache.THUMBNAIL_DIR).resolve(id.substring(0, 2))
                .resolve(id + "-" + SIGNATURE + "-full.jpg")).hasContent("rendered jpeg");
    }

    @Test
    void fullIs404WhenTheFileCannotBeRendered() throws IOException {
        PhotoAssetEntity asset = asset("broken.dng", PhotoKind.IMAGE, "not a raw file");
        libraryKnown();
        when(previewService.fullSizeJpeg(any())).thenThrow(new IOException("vipsthumbnail exited with 1"));

        assertThat(subject.full(asset.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
    }

    @Test
    void fullIs404ForAVideoAnUnknownPhotoAndAFileThatIsGone() throws IOException {
        PhotoAssetEntity video = asset("clip.mp4", PhotoKind.VIDEO, "video");
        PhotoAssetEntity gone = asset("gone.jpg", PhotoKind.IMAGE, "jpeg");
        Files.delete(Path.of(gone.getPath()));
        UUID unknown = UUID.randomUUID();
        when(photoAssetRepository.findById(unknown)).thenReturn(Optional.empty());
        libraryKnown();

        assertThat(subject.full(video.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(subject.full(gone.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(subject.full(unknown, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
    }

    // ---- original ------------------------------------------------------------------------------

    @Test
    void originalIsTheUntouchedFileAsADownload() throws IOException {
        PhotoAssetEntity asset = asset("Vakantie foto.heic", PhotoKind.IMAGE, "0123456789");
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.original(asset.getId(), null);

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(response.getHeaders().getFirst(HttpHeaders.ACCEPT_RANGES)).isEqualTo("bytes");
        assertThat(response.getHeaders().getContentType()).isEqualTo(MediaType.parseMediaType("image/heic"));
        assertThat(response.getHeaders().getContentLength()).isEqualTo(10);
        assertThat(response.getHeaders().getContentDisposition().isAttachment()).isTrue();
        assertThat(response.getHeaders().getContentDisposition().getFilename()).isEqualTo("Vakantie foto.heic");
        assertThat(response.getHeaders().getFirst(HttpHeaders.CONTENT_RANGE)).isNull();
        assertThat(body(response)).isEqualTo("0123456789");
    }

    @Test
    void originalHonoursARange() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "0123456789");
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.original(asset.getId(), "bytes=2-5");

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.PARTIAL_CONTENT);
        assertThat(response.getHeaders().getFirst(HttpHeaders.CONTENT_RANGE)).isEqualTo("bytes 2-5/10");
        assertThat(response.getHeaders().getContentLength()).isEqualTo(4);
        assertThat(body(response)).isEqualTo("2345");
    }

    @Test
    void originalIs404WhenTheDirectoryRowIsGone() throws IOException {
        PhotoAssetEntity asset = asset("a.jpg", PhotoKind.IMAGE, "jpeg");
        when(directoryRepository.findById(library.getId())).thenReturn(Optional.empty());

        assertThat(subject.original(asset.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
    }

    // ---- motion --------------------------------------------------------------------------------

    @Test
    void motionOfAGoogleMotionPhotoIsTheMp4EmbeddedInTheStill() throws IOException {
        PhotoAssetEntity asset = asset("PXL_1.MP.jpg", PhotoKind.LIVE, "STILL" + "embedded-mp4");
        asset.setMotionOffset(5L);
        asset.setMotionLength(12L);
        libraryKnown();

        ResponseEntity<StreamingResponseBody> whole = subject.motion(asset.getId(), null);
        ResponseEntity<StreamingResponseBody> part = subject.motion(asset.getId(), "bytes=9-");

        assertThat(whole.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(whole.getHeaders().getContentType()).isEqualTo(MediaType.parseMediaType("video/mp4"));
        assertThat(whole.getHeaders().getContentLength()).isEqualTo(12);
        assertThat(whole.getHeaders().getFirst(HttpHeaders.CONTENT_DISPOSITION)).isNull();
        assertThat(body(whole)).isEqualTo("embedded-mp4");
        // a range counts within the clip, not within the file
        assertThat(part.getStatusCode()).isEqualTo(HttpStatus.PARTIAL_CONTENT);
        assertThat(part.getHeaders().getFirst(HttpHeaders.CONTENT_RANGE)).isEqualTo("bytes 9-11/12");
        assertThat(body(part)).isEqualTo("mp4");
    }

    @Test
    void motionOfAnAppleLivePhotoIsItsClipFile() throws IOException {
        PhotoAssetEntity still = asset("IMG_1.heic", PhotoKind.LIVE, "still");
        PhotoAssetEntity clip = unrequested("IMG_1.mov", PhotoKind.VIDEO, "quicktime clip");
        when(photoAssetRepository.findByLiveParentId(still.getId())).thenReturn(List.of(clip));
        libraryKnown();

        ResponseEntity<StreamingResponseBody> response = subject.motion(still.getId(), null);

        assertThat(response.getStatusCode()).isEqualTo(HttpStatus.OK);
        assertThat(response.getHeaders().getContentType()).isEqualTo(MediaType.parseMediaType("video/quicktime"));
        assertThat(response.getHeaders().getContentLength()).isEqualTo("quicktime clip".length());
        assertThat(body(response)).isEqualTo("quicktime clip");
    }

    @Test
    void motionIs404ForAPlainPhotoAndWhenTheClipFileIsGone() throws IOException {
        PhotoAssetEntity plain = asset("plain.jpg", PhotoKind.IMAGE, "jpeg");
        when(photoAssetRepository.findByLiveParentId(plain.getId())).thenReturn(List.of());
        PhotoAssetEntity still = asset("IMG_2.heic", PhotoKind.LIVE, "still");
        PhotoAssetEntity clip = PhotoAssetEntity.builder().directoryEntityId(library.getId())
                .path(tmp.resolve("photos/IMG_2.mov").toString()).fileName("IMG_2.mov").kind(PhotoKind.VIDEO).build();
        when(photoAssetRepository.findByLiveParentId(still.getId())).thenReturn(List.of(clip));
        UUID unknown = UUID.randomUUID();
        when(photoAssetRepository.findById(unknown)).thenReturn(Optional.empty());
        libraryKnown();

        assertThat(subject.motion(plain.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(subject.motion(still.getId(), null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(subject.motion(unknown, null).getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
    }
}
