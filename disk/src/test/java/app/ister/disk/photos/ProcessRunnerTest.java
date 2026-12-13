package app.ister.disk.photos;

import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.List;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/** Runs real, tiny shell commands: the pipes and exit codes are what this class is about. */
class ProcessRunnerTest {

    private static final Duration PLENTY = Duration.ofSeconds(20);

    @BeforeAll
    static void needsAShell() {
        assumeTrue(Files.isExecutable(Path.of("/bin/sh")), "no /bin/sh on this machine");
    }

    private static List<String> sh(String script) {
        return List.of("/bin/sh", "-c", script);
    }

    @Test
    void returnsWhatTheToolWroteToStdout() throws IOException {
        assertThat(ProcessRunner.run(sh("printf 'hello\\nworld'"), PLENTY)).isEqualTo("hello\nworld");
    }

    @Test
    void stderrOfASuccessfulToolIsNotPartOfTheResult() throws IOException {
        assertThat(ProcessRunner.run(sh("echo warning >&2; printf result"), PLENTY)).isEqualTo("result");
    }

    @Test
    void stdoutIsReadAsUtf8() throws IOException {
        assertThat(ProcessRunner.run(sh("printf 'caf\\303\\251'"), PLENTY)).isEqualTo("café");
    }

    @Test
    void aNonZeroExitCarriesTheToolsStderr() {
        assertThatThrownBy(() -> ProcessRunner.run(sh("echo output; echo '  no loader for this file  ' >&2; exit 3"), PLENTY))
                .isInstanceOf(IOException.class)
                .hasMessage("/bin/sh exited with 3: no loader for this file");
    }

    @Test
    void aNonZeroExitWithoutStderrNamesOnlyTheExitCode() {
        assertThatThrownBy(() -> ProcessRunner.run(sh("exit 2"), PLENTY))
                .isInstanceOf(IOException.class)
                .hasMessage("/bin/sh exited with 2");
    }

    @Test
    void aLongErrorIsCutOffAt500Characters() {
        String prefix = "/bin/sh exited with 1: ";

        assertThatThrownBy(() -> ProcessRunner.run(sh("head -c 2000 /dev/zero | tr '\\0' 'e' >&2; exit 1"), PLENTY))
                .isInstanceOf(IOException.class)
                .hasMessage(prefix + "e".repeat(500));
    }

    @Test
    @Timeout(30)
    void aToolThatFillsBothPipesDoesNotHang() throws IOException {
        // Far more than a pipe buffer (64 KiB) on each stream: without concurrent draining this blocks.
        String out = ProcessRunner.run(sh("head -c 300000 /dev/zero | tr '\\0' 'e' >&2; head -c 300000 /dev/zero | tr '\\0' 'o'"), PLENTY);

        assertThat(out).hasSize(300_000).matches("o+");
    }

    @Test
    @Timeout(30)
    void aToolThatOutlivesTheTimeoutIsKilled() {
        long started = System.nanoTime();

        assertThatThrownBy(() -> ProcessRunner.run(List.of("sleep", "20"), Duration.ofMillis(300)))
                .isInstanceOf(IOException.class)
                .hasMessage("sleep did not finish within PT0.3S");

        assertThat(Duration.ofNanos(System.nanoTime() - started)).isLessThan(Duration.ofSeconds(10));
    }

    @Test
    void aToolThatIsNotInstalledFailsWithCannotRunProgram() {
        // HandlePhotoFileFound tells "not installed" from "cannot decode this file" by this prefix.
        assertThatThrownBy(() -> ProcessRunner.run(List.of("/nonexistent/ister-no-such-tool", "--version"), PLENTY))
                .isInstanceOf(IOException.class)
                .hasMessageStartingWith("Cannot run program");
    }

    @Test
    @Timeout(30)
    void anInterruptedWaitKillsTheToolAndKeepsTheInterruptFlag() {
        Thread.currentThread().interrupt();
        try {
            assertThatThrownBy(() -> ProcessRunner.run(List.of("sleep", "20"), PLENTY))
                    .isInstanceOf(IOException.class)
                    .hasMessage("sleep was interrupted")
                    .hasCauseInstanceOf(InterruptedException.class);
            assertThat(Thread.currentThread().isInterrupted()).isTrue();
        } finally {
            // never leak the flag into the next test on this thread
            Thread.interrupted();
        }
    }
}
