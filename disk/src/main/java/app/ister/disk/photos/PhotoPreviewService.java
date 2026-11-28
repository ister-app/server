package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.disk.RasterImageDecoder;
import app.ister.disk.events.mediafilefound.MediaFileFoundCreateBackground;
import io.trbl.blurhash.BlurHash;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import java.awt.image.BufferedImage;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.List;

/**
 * Turns any photo or video into the one thing everything downstream can handle: a plain sRGB JPEG,
 * rotated upright, at most {@code preview-size} on its long edge. libvips does the decoding
 * (JPEG, PNG, WebP, TIFF, HEIC/AVIF through libheif, RAW through LibRaw), streaming and in a
 * fraction of the memory a full decode takes; for a video ffmpeg grabs one frame first.
 */
@Slf4j
@Component
public class PhotoPreviewService {

    private static final Duration TIMEOUT = Duration.ofMinutes(3);
    /** Blur-hash input: the hash is a 4x3 colour grid, more pixels only cost time. */
    private static final int BLUR_SIZE = 32;

    private final PhotoProperties properties;
    private final MediaFileFoundCreateBackground frameGrabber;
    private final String dirOfFfmpeg;
    private final Path tmpDir;

    public PhotoPreviewService(PhotoProperties properties, MediaFileFoundCreateBackground frameGrabber,
                               BackgroundFfmpeg backgroundFfmpeg, @Value("${app.ister.server.tmp-dir}") String tmpDir) {
        this.properties = properties;
        this.frameGrabber = frameGrabber;
        this.dirOfFfmpeg = backgroundFfmpeg.dir();
        this.tmpDir = Path.of(tmpDir);
    }

    /**
     * The preview of an image file, as a temp file the caller moves away or deletes.
     *
     * @throws IOException when the file cannot be decoded (corrupt, or a format this build of
     *                     libvips has no loader for)
     */
    public Path previewOfImage(Path source) throws IOException {
        return resize(source, properties.getPreviewSize(), 85);
    }

    /** The preview of a video: the frame at {@code atMillis}, scaled like a photo's preview. */
    public Path previewOfVideo(String ffmpegInput, long atMillis) throws IOException {
        Files.createDirectories(tmpDir);
        Path frame = Files.createTempFile(tmpDir, "photo-frame-", ".jpg");
        try {
            frameGrabber.createBackground(frame, ffmpegInput, dirOfFfmpeg, atMillis);
            if (Files.size(frame) == 0) {
                throw new IOException("ffmpeg produced no frame for " + ffmpegInput);
            }
            return resize(frame, properties.getPreviewSize(), 85);
        } catch (RuntimeException e) {
            throw new IOException("Cannot grab a frame of " + ffmpegInput + ": " + e.getMessage(), e);
        } finally {
            Files.deleteIfExists(frame);
        }
    }

    /** A full-resolution JPEG of a format browsers cannot show themselves (HEIC, RAW, TIFF). */
    public Path fullSizeJpeg(Path source) throws IOException {
        return resize(source, 0, 90);
    }

    /** The blur-hash of a preview; {@code null} when it cannot be computed (never fatal). */
    public String blurHash(Path preview) {
        Path tiny = null;
        try {
            tiny = resize(preview, BLUR_SIZE, 80);
            BufferedImage image = RasterImageDecoder.read(tiny.toFile());
            return image == null ? null : BlurHash.encode(image);
        } catch (IOException | RuntimeException | LinkageError e) {
            log.debug("No blur-hash for {}: {}", preview, e.getMessage());
            return null;
        } finally {
            deleteQuietly(tiny);
        }
    }

    /**
     * @param longEdge  maximum size of the long edge; never enlarges. 0 = keep the size
     */
    private Path resize(Path source, int longEdge, int quality) throws IOException {
        Files.createDirectories(tmpDir);
        Path target = Files.createTempFile(tmpDir, "photo-preview-", ".jpg");
        // ">" = only shrink. A huge bound stands in for "keep the size": vipsthumbnail always resizes.
        String size = longEdge > 0 ? longEdge + "x" + longEdge + ">" : "100000x100000>";
        try {
            // strip: the derivative carries no EXIF (the rotation is applied, the location must not
            // leak through a thumbnail). keep=icc would bloat every thumbnail; vips converts to sRGB.
            ProcessRunner.run(List.of(properties.getVipsthumbnail(), source.toString(),
                    "--size", size, "--export-profile", "srgb",
                    "-o", target + "[Q=" + quality + ",strip,optimize_coding]"), TIMEOUT);
            if (Files.size(target) == 0) {
                throw new IOException("vipsthumbnail wrote nothing for " + source);
            }
            return target;
        } catch (IOException e) {
            deleteQuietly(target);
            throw e;
        }
    }

    static void deleteQuietly(Path file) {
        if (file == null) {
            return;
        }
        try {
            Files.deleteIfExists(file);
        } catch (IOException _) {
            // a leftover temp file; the tmp sweep takes it
        }
    }
}
