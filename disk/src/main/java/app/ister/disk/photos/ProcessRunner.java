package app.ister.disk.photos;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.List;
import java.util.concurrent.TimeUnit;

/**
 * Runs an external tool (exiftool, vipsthumbnail) and hands back its stdout. The photo formats are
 * decoded out of process on purpose: the production artifact is a GraalVM native image, where
 * AWT/ImageIO only works through hand-kept JNI hints and has no HEIC, RAW or EXIF support at all.
 */
final class ProcessRunner {

    private ProcessRunner() {
    }

    /**
     * @throws IOException when the tool cannot be started, exits non-zero or outlives {@code timeout}
     */
    static String run(List<String> command, Duration timeout) throws IOException {
        Process process = new ProcessBuilder(command).redirectErrorStream(false).start();
        ByteArrayOutputStream stdout = new ByteArrayOutputStream();
        ByteArrayOutputStream stderr = new ByteArrayOutputStream();
        // Both pipes are drained concurrently: a tool that fills one while we block on the other hangs.
        Thread errReader = Thread.ofPlatform().daemon().start(() -> drain(process.getErrorStream(), stderr));
        Thread outReader = Thread.ofPlatform().daemon().start(() -> drain(process.getInputStream(), stdout));
        try {
            if (!process.waitFor(timeout.toMillis(), TimeUnit.MILLISECONDS)) {
                process.destroyForcibly();
                throw new IOException(command.getFirst() + " did not finish within " + timeout);
            }
            outReader.join(5_000);
            errReader.join(5_000);
        } catch (InterruptedException e) {
            process.destroyForcibly();
            Thread.currentThread().interrupt();
            throw new IOException(command.getFirst() + " was interrupted", e);
        }
        if (process.exitValue() != 0) {
            String error = stderr.toString(StandardCharsets.UTF_8).strip();
            if (error.length() > 500) {
                error = error.substring(0, 500);
            }
            throw new IOException(command.getFirst() + " exited with " + process.exitValue()
                    + (error.isEmpty() ? "" : ": " + error));
        }
        return stdout.toString(StandardCharsets.UTF_8);
    }

    private static void drain(InputStream in, ByteArrayOutputStream into) {
        try (in) {
            in.transferTo(into);
        } catch (IOException _) {
            // the process went away; what was read is what there is
        }
    }
}
