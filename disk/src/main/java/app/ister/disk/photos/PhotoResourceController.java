package app.ister.disk.photos;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.PhotoAssetEntity;
import app.ister.core.enums.PhotoKind;
import app.ister.core.photos.PhotoPaths;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.PhotoAssetRepository;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LocalCopy;
import app.ister.core.storage.ObjectStat;
import app.ister.disk.ImageThumbnailCache;
import app.ister.disk.http.ByteRanges;
import app.ister.disk.http.ByteRanges.Range;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.http.ContentDisposition;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.servlet.mvc.method.annotation.StreamingResponseBody;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.FileTime;
import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * The bytes of a photo, on the node that owns its directory:
 * <ul>
 *   <li>{@code /photo/{id}/thumb?width=} — a JPEG cut from the stored preview, snapped to a width
 *       bucket; what grids and the first paint of the viewer use.</li>
 *   <li>{@code /photo/{id}/full} — the picture at full resolution in a format every client
 *       decodes: the file itself for JPEG/PNG/WebP/GIF, a rendered JPEG for HEIC, RAW and TIFF.</li>
 *   <li>{@code /photo/{id}/original} — the untouched file, as a download, with Range.</li>
 *   <li>{@code /photo/{id}/motion} — the clip of a live photo (Apple's second file, or the mp4
 *       embedded in a Google motion photo), with Range.</li>
 * </ul>
 * A video itself streams through the regular {@code /hls/{mediaFileId}} pipeline.
 *
 * <p>Who may see a photo is decided before a request gets here
 * ({@code MediaAccessEnforcementFilter} on {@code /photo/{id}}); a denied photo answers 404 there.
 * Everything is immutable by id — a photo's bytes never change — so responses are cached for a year.
 */
@Slf4j
@RestController
public class PhotoResourceController {

    /** The artwork buckets plus two for full-screen viewing; mirrored by the player's sizing table. */
    static final int[] WIDTH_BUCKETS = {160, 240, 320, 480, 640, 960, 1280, 1920};
    private static final String CACHE_IMMUTABLE = "private, max-age=31536000, immutable";
    private static final String ACCEPT_RANGES_BYTES = "bytes";

    private final PhotoAssetRepository photoAssetRepository;
    private final DirectoryRepository directoryRepository;
    private final FileAccess fileAccess;
    private final LocalCopy localCopy;
    private final ImageThumbnailCache imageThumbnailCache;
    private final PhotoPreviewService previewService;
    private final Path fullDir;
    private final ConcurrentHashMap<Path, Object> locks = new ConcurrentHashMap<>();

    public PhotoResourceController(PhotoAssetRepository photoAssetRepository, DirectoryRepository directoryRepository,
                                   FileAccess fileAccess, LocalCopy localCopy, ImageThumbnailCache imageThumbnailCache,
                                   PhotoPreviewService previewService,
                                   @Value("${app.ister.server.tmp-dir}") String tmpDir) {
        this.photoAssetRepository = photoAssetRepository;
        this.directoryRepository = directoryRepository;
        this.fileAccess = fileAccess;
        this.localCopy = localCopy;
        this.imageThumbnailCache = imageThumbnailCache;
        this.previewService = previewService;
        // Under the thumbnail directory on purpose: its idle sweep then also takes rendered
        // full-size JPEGs nobody looked at for a while.
        this.fullDir = Path.of(tmpDir, ImageThumbnailCache.THUMBNAIL_DIR);
    }

    @GetMapping("/photo/{id}/thumb")
    public ResponseEntity<StreamingResponseBody> thumb(@PathVariable UUID id,
                                                       @RequestParam(required = false) Integer width,
                                                       @RequestHeader(value = HttpHeaders.IF_NONE_MATCH, required = false) String ifNoneMatch)
            throws IOException {
        Optional<PhotoAssetEntity> found = photoAssetRepository.findById(id);
        if (found.isEmpty() || found.get().getPreviewPath() == null || found.get().getPreviewDirectoryEntityId() == null) {
            return ResponseEntity.notFound().build();
        }
        PhotoAssetEntity asset = found.get();
        Integer bucket = bucketFor(width);
        String etag = "\"%s-w%s\"".formatted(signature(asset), bucket == null ? "p" : bucket);
        if (etag.equals(ifNoneMatch)) {
            return ResponseEntity.status(HttpStatus.NOT_MODIFIED).eTag(etag)
                    .header(HttpHeaders.CACHE_CONTROL, CACHE_IMMUTABLE).build();
        }
        DirectoryEntity previewDirectory = directoryRepository.findById(asset.getPreviewDirectoryEntityId()).orElse(null);
        if (previewDirectory == null) {
            return ResponseEntity.notFound().build();
        }
        if (bucket != null) {
            Optional<ImageThumbnailCache.Thumbnail> thumbnail = imageThumbnailCache.thumbnail(asset.getId(),
                    signature(asset), () -> fileAccess.open(previewDirectory, asset.getPreviewPath()), bucket);
            if (thumbnail.isPresent()) {
                Path file = thumbnail.get().path();
                return image(etag, thumbnail.get().contentType(), Files.size(file), () -> Files.newInputStream(file));
            }
        }
        // No bucket asked for, or the preview is already that narrow: the preview itself.
        Optional<ObjectStat> stat = fileAccess.stat(previewDirectory, asset.getPreviewPath());
        if (stat.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        return image(etag, MediaType.IMAGE_JPEG, stat.get().size(),
                () -> fileAccess.open(previewDirectory, asset.getPreviewPath()));
    }

    @GetMapping("/photo/{id}/full")
    public ResponseEntity<StreamingResponseBody> full(@PathVariable UUID id,
                                                      @RequestHeader(value = HttpHeaders.IF_NONE_MATCH, required = false) String ifNoneMatch)
            throws IOException {
        Optional<Located> located = locate(id);
        if (located.isEmpty() || located.get().asset().getKind() == PhotoKind.VIDEO) {
            return ResponseEntity.notFound().build();
        }
        PhotoAssetEntity asset = located.get().asset();
        String etag = "\"%s-full\"".formatted(signature(asset));
        if (etag.equals(ifNoneMatch)) {
            return ResponseEntity.status(HttpStatus.NOT_MODIFIED).eTag(etag)
                    .header(HttpHeaders.CACHE_CONTROL, CACHE_IMMUTABLE).build();
        }
        if (PhotoPaths.browserDecodable(asset.getPath())) {
            long size = asset.getMotionOffset() != null ? asset.getMotionOffset() : located.get().stat().size();
            return image(etag, MediaType.parseMediaType(PhotoPaths.mimeTypeOf(asset.getPath())), size,
                    () -> bounded(fileAccess.open(located.get().directory(), asset.getPath()), size));
        }
        Optional<Path> rendered = renderedFull(located.get());
        if (rendered.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        Path file = rendered.get();
        return image(etag, MediaType.IMAGE_JPEG, Files.size(file), () -> Files.newInputStream(file));
    }

    @GetMapping("/photo/{id}/original")
    public ResponseEntity<StreamingResponseBody> original(@PathVariable UUID id,
                                                          @RequestHeader(value = HttpHeaders.RANGE, required = false) String rangeHeader)
            throws IOException {
        Optional<Located> located = locate(id);
        if (located.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        PhotoAssetEntity asset = located.get().asset();
        return ranged(located.get().directory(), asset.getPath(), 0, located.get().stat().size(),
                PhotoPaths.mimeTypeOf(asset.getPath()), rangeHeader, asset.getFileName());
    }

    @GetMapping("/photo/{id}/motion")
    public ResponseEntity<StreamingResponseBody> motion(@PathVariable UUID id,
                                                        @RequestHeader(value = HttpHeaders.RANGE, required = false) String rangeHeader)
            throws IOException {
        Optional<Located> located = locate(id);
        if (located.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        PhotoAssetEntity asset = located.get().asset();
        if (asset.getMotionOffset() != null && asset.getMotionLength() != null) {
            return ranged(located.get().directory(), asset.getPath(), asset.getMotionOffset(), asset.getMotionLength(),
                    "video/mp4", rangeHeader, null);
        }
        List<PhotoAssetEntity> clips = photoAssetRepository.findByLiveParentId(asset.getId());
        if (clips.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        Optional<Located> clip = locate(clips.getFirst());
        if (clip.isEmpty()) {
            return ResponseEntity.notFound().build();
        }
        return ranged(clip.get().directory(), clip.get().asset().getPath(), 0, clip.get().stat().size(),
                PhotoPaths.mimeTypeOf(clip.get().asset().getPath()), rangeHeader, null);
    }

    // ---- plumbing ------------------------------------------------------------------------------

    private record Located(PhotoAssetEntity asset, DirectoryEntity directory, ObjectStat stat) {
    }

    @FunctionalInterface
    private interface Opener {
        InputStream open() throws IOException;
    }

    private Optional<Located> locate(UUID id) throws IOException {
        Optional<PhotoAssetEntity> asset = photoAssetRepository.findById(id);
        return asset.isEmpty() ? Optional.empty() : locate(asset.get());
    }

    private Optional<Located> locate(PhotoAssetEntity asset) throws IOException {
        Optional<DirectoryEntity> directory = directoryRepository.findById(asset.getDirectoryEntityId());
        if (directory.isEmpty()) {
            return Optional.empty();
        }
        return fileAccess.stat(directory.get(), asset.getPath())
                .map(stat -> new Located(asset, directory.get(), stat));
    }

    /** The rendered full-size JPEG of a format clients cannot decode, generated once and kept while it is used. */
    private Optional<Path> renderedFull(Located located) throws IOException {
        String id = located.asset().getId().toString();
        Path target = fullDir.resolve(id.substring(0, 2)).resolve(id + "-" + signature(located.asset()) + "-full.jpg");
        if (touch(target)) {
            return Optional.of(target);
        }
        synchronized (locks.computeIfAbsent(target, _ -> new Object())) {
            if (touch(target)) {
                return Optional.of(target);
            }
            try (LocalCopy.Handle local = localCopy.of(located.directory(), located.asset().getPath())) {
                Path rendered = previewService.fullSizeJpeg(local.path());
                Files.createDirectories(target.getParent());
                Files.move(rendered, target, StandardCopyOption.REPLACE_EXISTING);
                return Optional.of(target);
            } catch (IOException e) {
                log.warn("Cannot render {} at full size: {}", located.asset().getPath(), e.getMessage());
                return Optional.empty();
            } finally {
                locks.remove(target);
            }
        }
    }

    private static boolean touch(Path file) {
        if (!Files.exists(file)) {
            return false;
        }
        try {
            Files.setLastModifiedTime(file, FileTime.fromMillis(System.currentTimeMillis()));
        } catch (IOException _) {
            // only costs the file its place in the idle sweep
        }
        return true;
    }

    private static ResponseEntity<StreamingResponseBody> image(String etag, MediaType contentType, long size, Opener opener) {
        return ResponseEntity.ok()
                .eTag(etag)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_IMMUTABLE)
                .contentType(contentType)
                .contentLength(size)
                .body(output -> {
                    try (InputStream in = opener.open()) {
                        in.transferTo(output);
                    }
                });
    }

    /** {@code length} bytes of a file starting at {@code base}, honouring a single Range within them. */
    private ResponseEntity<StreamingResponseBody> ranged(DirectoryEntity directory, String path, long base, long length,
                                                         String contentType, String rangeHeader, String downloadName) {
        Range range = ByteRanges.parseRange(rangeHeader, length);
        ResponseEntity.BodyBuilder response = ResponseEntity
                .status(range != null ? HttpStatus.PARTIAL_CONTENT : HttpStatus.OK)
                .header(HttpHeaders.ACCEPT_RANGES, ACCEPT_RANGES_BYTES)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_IMMUTABLE)
                .contentType(MediaType.parseMediaType(contentType));
        if (downloadName != null) {
            response.header(HttpHeaders.CONTENT_DISPOSITION, ContentDisposition.attachment()
                    .filename(downloadName, StandardCharsets.UTF_8).build().toString());
        }
        long start = base + (range == null ? 0 : range.start());
        long count = range == null ? length : range.length();
        if (range != null) {
            response.header(HttpHeaders.CONTENT_RANGE, "bytes %d-%d/%d".formatted(range.start(), range.end(), length));
        }
        return response.contentLength(count).body(output -> {
            try (InputStream in = fileAccess.open(directory, path)) {
                ByteRanges.skipFully(in, start);
                ByteRanges.copy(in, output, count);
            }
        });
    }

    /** The first {@code size} bytes of a stream: the still of a motion photo without its embedded clip. */
    private static InputStream bounded(InputStream in, long size) {
        return new InputStream() {
            private long remaining = size;

            @Override
            public int read() throws IOException {
                if (remaining <= 0) {
                    return -1;
                }
                int b = in.read();
                if (b >= 0) {
                    remaining--;
                }
                return b;
            }

            @Override
            public int read(byte[] buffer, int offset, int length) throws IOException {
                if (remaining <= 0) {
                    return -1;
                }
                int read = in.read(buffer, offset, (int) Math.min(length, remaining));
                if (read > 0) {
                    remaining -= read;
                }
                return read;
            }

            @Override
            public void close() throws IOException {
                in.close();
            }
        };
    }

    /** Changes whenever the bytes do; part of every ETag and derived file name. */
    private static String signature(PhotoAssetEntity asset) {
        return asset.getSha256() != null ? asset.getSha256().substring(0, 16) : Long.toHexString(asset.getSize());
    }

    static Integer bucketFor(Integer width) {
        if (width == null || width <= 0 || width > WIDTH_BUCKETS[WIDTH_BUCKETS.length - 1]) {
            return null;
        }
        for (int bucket : WIDTH_BUCKETS) {
            if (width <= bucket) {
                return bucket;
            }
        }
        return null;
    }
}
