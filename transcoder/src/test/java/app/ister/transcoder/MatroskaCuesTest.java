package app.ister.transcoder;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

/** What is done with mkvextract's answer, with a script in its place: no Matroska tools needed. */
class MatroskaCuesTest {

    @TempDir
    Path dir;

    /** A stand-in for mkvextract: {@code $3} is {@code <track>:<file to write the cues to>}. */
    private String tool(String body) throws IOException {
        Path script = dir.resolve("mkvextract-" + System.nanoTime());
        Files.writeString(script, "#!/bin/sh\nout=\"${3#*:}\"\n" + body + "\n");
        Files.setPosixFilePermissions(script, PosixFilePermissions.fromString("rwx------"));
        return script.toString();
    }

    @Test
    void theCuesOfTheTrackComeBackInOrderAndOnce() throws IOException {
        String tool = tool("""
                [ "$2" = cues ] || exit 2
                [ "${3%%:*}" = 1 ] || exit 2
                printf 'timestamp=00:00:04.000000000 duration=- cluster_position=9 relative_position=1\\n' > "$out"
                printf 'timestamp=00:00:02.500000000 duration=- cluster_position=5 relative_position=1\\n' >> "$out"
                printf 'timestamp=00:00:04.000000000 duration=- cluster_position=9 relative_position=7\\n' >> "$out"
                printf 'timestamp=01:01:01.000000499 duration=- cluster_position=99 relative_position=1\\n' >> "$out"
                printf 'not a cue\\n' >> "$out"
                """);

        assertArrayEquals(new long[]{2_500_000, 4_000_000, 3_661_000_000L}, MatroskaCues.read(tool, "/film.mkv", 1));
    }

    @Test
    void aWarningOfTheToolStillLeavesItsCues() throws IOException {
        String tool = tool("printf 'timestamp=00:00:01.000000000 duration=-\\n' > \"$out\"\nexit 1");

        assertArrayEquals(new long[]{1_000_000}, MatroskaCues.read(tool, "/film.mkv", 0));
    }

    @Test
    void aToolThatFailsOrIsNotThereGivesNoCues() throws IOException {
        String failing = tool("printf 'timestamp=00:00:01.000000000 duration=-\\n' > \"$out\"\nexit 2");

        assertEquals(0, MatroskaCues.read(failing, "/film.mkv", 0).length);
        assertEquals(0, MatroskaCues.read(dir.resolve("no-such-tool").toString(), "/film.mkv", 0).length);
        assertEquals(0, MatroskaCues.read(" ", "/film.mkv", 0).length);
        assertEquals(0, MatroskaCues.read(null, "/film.mkv", 0).length);
    }

    @Test
    void aTrackWithoutCuesGivesNone() throws IOException {
        assertEquals(0, MatroskaCues.read(tool(": > \"$out\""), "/film.mkv", 0).length);
    }

    @Test
    void aMatroskaFileIsKnownByHowItBegins() throws IOException {
        Path matroska = Files.write(dir.resolve("film.mkv"), new byte[]{0x1A, 0x45, (byte) 0xDF, (byte) 0xA3, 1, 2, 3});
        Path mp4 = Files.write(dir.resolve("film.mp4"), new byte[]{0, 0, 0, 0x18, 'f', 't', 'y', 'p'});
        Path tiny = Files.write(dir.resolve("tiny.mkv"), new byte[]{0x1A, 0x45});

        assertTrue(MatroskaCues.isLocalMatroska(matroska.toString()));
        assertFalse(MatroskaCues.isLocalMatroska(mp4.toString()));
        assertFalse(MatroskaCues.isLocalMatroska(tiny.toString()));
        assertFalse(MatroskaCues.isLocalMatroska(dir.resolve("gone.mkv").toString()));
        assertFalse(MatroskaCues.isLocalMatroska(dir.toString()), "a directory");
        assertFalse(MatroskaCues.isLocalMatroska("https://node/mediaFile/1/download"));
        assertFalse(MatroskaCues.isLocalMatroska(null));
    }

    @Test
    void theLongestGapIsBetweenTwoCuesNextToEachOther() {
        assertEquals(0, MatroskaCues.longestGap(new long[0]));
        assertEquals(0, MatroskaCues.longestGap(new long[]{5}));
        assertEquals(7, MatroskaCues.longestGap(new long[]{1, 3, 10, 12}));
        assertArrayEquals(new long[0], MatroskaCues.parse(List.of("", "timestamp=1:2:3")));
    }
}
