package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.disk.events.mediafilefound.MediaFileFoundCreateBackground;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import javax.imageio.ImageIO;
import java.awt.Color;
import java.awt.Graphics2D;
import java.awt.image.BufferedImage;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.List;
import java.util.stream.Stream;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.junit.jupiter.api.Assumptions.assumeTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.doAnswer;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

/**
 * Everything around the vipsthumbnail call, without vipsthumbnail: a shell script stands in for
 * the binary, records its arguments and "decodes" by copying the source to the target. What
 * libvips itself makes of a file is not this test's business.
 */
@ExtendWith(MockitoExtension.class)
class PhotoPreviewServiceTest {

    private static final String FAKE_VIPSTHUMBNAIL = """
            #!/bin/sh
            here=$(dirname "$0")
            printf '%s\\n' "$@" > "$here/args.txt"
            target="${7%%\\[*}"
            case "$(cat "$here/mode")" in
              fail) echo "no known loader for this file" >&2; exit 1 ;;
              nothing) exit 0 ;;
              *) cp "$1" "$target" ;;
            esac
            """;

    @TempDir
    Path dir;

    private final PhotoProperties properties = new PhotoProperties();
    @Mock
    private MediaFileFoundCreateBackground frameGrabber;
    @Mock
    private BackgroundFfmpeg backgroundFfmpeg;

    private Path tmpDir;
    private Path source;
    private PhotoPreviewService subject;

    @BeforeEach
    void setUp() throws IOException {
        assumeTrue(Files.isExecutable(Path.of("/bin/sh")), "no /bin/sh on this machine");
        Path tool = Files.writeString(dir.resolve("fake-vipsthumbnail"), FAKE_VIPSTHUMBNAIL);
        Files.setPosixFilePermissions(tool, PosixFilePermissions.fromString("rwx------"));
        mode("copy");
        properties.setVipsthumbnail(tool.toString());
        // created on first use
        tmpDir = dir.resolve("tmp/nested");
        source = Files.writeString(dir.resolve("IMG_1.heic"), "decoded picture");
        when(backgroundFfmpeg.dir()).thenReturn("/opt/ffmpeg");
        subject = new PhotoPreviewService(properties, frameGrabber, backgroundFfmpeg, tmpDir.toString());
    }

    private void mode(String mode) throws IOException {
        Files.writeString(dir.resolve("mode"), mode);
    }

    private List<String> toolArguments() throws IOException {
        return Files.readAllLines(dir.resolve("args.txt"));
    }

    private List<String> filesInTmpDir() throws IOException {
        try (Stream<Path> files = Files.list(tmpDir)) {
            return files.map(p -> p.getFileName().toString()).toList();
        }
    }

    @Test
    void thePreviewOfAnImageIsShrunkToThePreviewSizeAndStrippedOfMetadata() throws IOException {
        properties.setPreviewSize(1024);

        Path preview = subject.previewOfImage(source);

        assertThat(preview).hasContent("decoded picture").hasParent(tmpDir);
        assertThat(preview.getFileName().toString()).startsWith("photo-preview-").endsWith(".jpg");
        // ">" = only ever shrink; strip = no EXIF (and no location) in a derivative
        assertThat(toolArguments()).containsExactly(source.toString(), "--size", "1024x1024>",
                "--export-profile", "srgb", "-o", preview + "[Q=85,strip,optimize_coding]");
    }

    @Test
    void theFullSizeJpegKeepsTheSizeAtAHigherQuality() throws IOException {
        Path full = subject.fullSizeJpeg(source);

        assertThat(full).hasContent("decoded picture");
        assertThat(toolArguments()).contains("100000x100000>", full + "[Q=90,strip,optimize_coding]");
    }

    @Test
    void aFileTheToolCannotDecodeFailsAndLeavesNoTempFile() throws IOException {
        mode("fail");

        assertThatThrownBy(() -> subject.previewOfImage(source))
                .isInstanceOf(IOException.class)
                .hasMessageContaining("exited with 1")
                .hasMessageContaining("no known loader for this file");

        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void aToolThatWritesNothingCountsAsAFailure() throws IOException {
        mode("nothing");

        assertThatThrownBy(() -> subject.previewOfImage(source))
                .isInstanceOf(IOException.class)
                .hasMessage("vipsthumbnail wrote nothing for " + source);

        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void aMissingToolIsRecognisableAsSuchAndLeavesNoTempFile() throws IOException {
        properties.setVipsthumbnail(dir.resolve("not-installed").toString());

        // the prefix HandlePhotoFileFound fails the event on, instead of marking the photo undecodable
        assertThatThrownBy(() -> subject.fullSizeJpeg(source))
                .isInstanceOf(IOException.class)
                .hasMessageStartingWith("Cannot run program");

        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void thePreviewOfAVideoIsAGrabbedFrameScaledLikeAPhoto() throws IOException {
        doAnswer(call -> Files.writeString(call.<Path>getArgument(0), "a frame"))
                .when(frameGrabber).createBackground(any(), eq("https://node/mediaFile/1/download"), eq("/opt/ffmpeg"), eq(1_500L));

        Path preview = subject.previewOfVideo("https://node/mediaFile/1/download", 1_500);

        assertThat(preview).hasContent("a frame");
        assertThat(toolArguments()).contains("2048x2048>");
        // the grabbed frame itself is gone, only the preview is left for the caller
        assertThat(filesInTmpDir()).containsExactly(preview.getFileName().toString());
        assertThat(toolArguments().getFirst()).contains("photo-frame-");
    }

    @Test
    void aVideoFfmpegGetsNoFrameOutOfFails() throws IOException {
        // the grabber "succeeds" without writing anything, as ffmpeg does past the end of a clip
        assertThatThrownBy(() -> subject.previewOfVideo("/photos/anna/clip.mov", 1_000))
                .isInstanceOf(IOException.class)
                .hasMessage("ffmpeg produced no frame for /photos/anna/clip.mov");

        verify(frameGrabber).createBackground(any(), eq("/photos/anna/clip.mov"), eq("/opt/ffmpeg"), eq(1_000L));
        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void aFrameGrabThatBlowsUpBecomesAnIoException() throws IOException {
        doThrow(new IllegalStateException("ffmpeg exited with 187"))
                .when(frameGrabber).createBackground(any(), anyString(), anyString(), anyLong());

        assertThatThrownBy(() -> subject.previewOfVideo("/photos/anna/clip.mov", 1_000))
                .isInstanceOf(IOException.class)
                .hasMessage("Cannot grab a frame of /photos/anna/clip.mov: ffmpeg exited with 187")
                .hasCauseInstanceOf(IllegalStateException.class);

        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void theBlurHashIsComputedFromATinyCopyThatIsRemovedAgain() throws IOException {
        BufferedImage image = new BufferedImage(32, 24, BufferedImage.TYPE_INT_RGB);
        Graphics2D graphics = image.createGraphics();
        graphics.setColor(Color.ORANGE);
        graphics.fillRect(0, 0, 16, 24);
        graphics.setColor(Color.BLUE);
        graphics.fillRect(16, 0, 16, 24);
        graphics.dispose();
        Path preview = dir.resolve("preview.jpg");
        ImageIO.write(image, "jpg", preview.toFile());

        String blurHash = subject.blurHash(preview);

        assertThat(blurHash).isNotBlank().hasSizeGreaterThanOrEqualTo(6);
        assertThat(toolArguments()).contains("32x32>");
        assertThat(filesInTmpDir()).isEmpty();
        assertThat(preview).exists();
    }

    @Test
    void aBlurHashThatCannotBeComputedIsNullNeverAnError() throws IOException {
        mode("fail");
        assertThat(subject.blurHash(source)).isNull();

        // decodable by the tool, but what comes out is no image
        mode("copy");
        assertThat(subject.blurHash(source)).isNull();
        assertThat(filesInTmpDir()).isEmpty();
    }

    @Test
    void deleteQuietlyRemovesAFileAndShrugsAtNothing() throws IOException {
        Path file = Files.writeString(dir.resolve("leftover.jpg"), "x");

        PhotoPreviewService.deleteQuietly(file);
        PhotoPreviewService.deleteQuietly(file);
        PhotoPreviewService.deleteQuietly(null);

        assertThat(file).doesNotExist();
    }
}
