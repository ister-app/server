package app.ister.transcoder;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class PassWorkDirTest {

    private static final String PREFIX = "seg_video_720p_";

    @TempDir
    Path cacheDir;

    private PassWorkDir open(int firstValid, int end, boolean stopAtExisting) throws IOException {
        return new PassWorkDir(cacheDir, PREFIX, firstValid, end, stopAtExisting, _ -> false);
    }

    private static void write(PassWorkDir work, int index, String content) throws IOException {
        Files.writeString(work.dir().resolve(String.format("%s%05d.ts", PREFIX, index)), content);
    }

    private Path delivered(int index) {
        return PassWorkDir.segmentPath(cacheDir, PREFIX, index);
    }

    @Test
    void theSegmentFfmpegIsStillWritingStaysInTheWorkDir() throws IOException {
        PassWorkDir work = open(0, Integer.MAX_VALUE, true);
        write(work, 0, "whole");
        write(work, 1, "half wri");

        assertTrue(work.promoteClosed());

        assertEquals("whole", Files.readString(delivered(0)));
        assertFalse(Files.exists(delivered(1)), "a segment is only delivered once the next one was opened");
        assertEquals(0, work.firstPromoted());
    }

    @Test
    void aSingleFileIsNeverDeliveredWhileThePassRuns() throws IOException {
        PassWorkDir work = open(0, Integer.MAX_VALUE, true);
        write(work, 0, "growing");

        assertTrue(work.promoteClosed());

        assertFalse(Files.exists(delivered(0)));
        assertTrue(work.hasOutput(), "but it does show the pass is alive");
    }

    @Test
    void afterFfmpegExitedTheLastSegmentIsDeliveredToo() throws IOException {
        PassWorkDir work = open(0, Integer.MAX_VALUE, true);
        write(work, 0, "a");
        write(work, 1, "b");

        work.promoteAll();

        assertTrue(Files.exists(delivered(0)));
        assertTrue(Files.exists(delivered(1)));
        assertEquals(1, work.highestPromoted());
    }

    @Test
    void anExistingSegmentIsNeverOverwritten() throws IOException {
        Files.writeString(delivered(3), "first");
        PassWorkDir work = open(0, Integer.MAX_VALUE, false);
        write(work, 3, "second");

        work.promoteAll();

        assertEquals("first", Files.readString(delivered(3)));
    }

    @Test
    void aPassStopsAtASegmentThatIsAlreadyThere() throws IOException {
        Files.writeString(delivered(6), "from another pass");
        PassWorkDir work = open(4, Integer.MAX_VALUE, true);
        write(work, 4, "a");
        write(work, 5, "b");
        write(work, 6, "being written");

        assertFalse(work.promoteClosed(), "segment 6 exists: nothing left for this pass to do");

        assertTrue(Files.exists(delivered(5)));
        assertEquals("from another pass", Files.readString(delivered(6)));
    }

    @Test
    void aPassThatCanOnlyRunFromStartToEndGoesOnThroughWhatExists() throws IOException {
        Files.writeString(delivered(1), "already there");
        PassWorkDir work = open(0, Integer.MAX_VALUE, false);
        write(work, 0, "a");
        write(work, 1, "b");
        write(work, 2, "c");

        assertTrue(work.promoteClosed());
        assertEquals("already there", Files.readString(delivered(1)));
    }

    @Test
    void aPassStopsWhereAnotherRunningPassBegan() throws IOException {
        PassWorkDir work = new PassWorkDir(cacheDir, PREFIX, 0, Integer.MAX_VALUE, true, index -> index == 2);
        write(work, 0, "a");
        write(work, 1, "b");
        write(work, 2, "c");

        assertFalse(work.promoteClosed());
        assertFalse(Files.exists(delivered(2)), "that one is the other pass's to write");
    }

    @Test
    void aPassStopsAtTheEndOfItsRange() throws IOException {
        PassWorkDir work = open(0, 2, true);
        write(work, 0, "a");
        write(work, 1, "b");
        write(work, 2, "c");

        assertFalse(work.promoteClosed());
        assertTrue(Files.exists(delivered(1)));
        assertFalse(Files.exists(delivered(2)));
    }

    @Test
    void theWarmUpSegmentBeforeTheFirstValidIndexIsThrownAway() throws IOException {
        PassWorkDir work = open(5, Integer.MAX_VALUE, true);
        write(work, 4, "priming and warm-up frames");
        write(work, 5, "real");
        write(work, 6, "open");

        assertTrue(work.promoteClosed());

        assertFalse(Files.exists(delivered(4)));
        assertTrue(Files.exists(delivered(5)));
        assertEquals(5, work.firstPromoted());
    }

    @Test
    void emptyFilesAreNotDelivered() throws IOException {
        PassWorkDir work = open(0, Integer.MAX_VALUE, true);
        write(work, 0, "");
        write(work, 1, "x");

        work.promoteAll();

        assertFalse(Files.exists(delivered(0)));
    }

    @Test
    void discardingRemovesWhatWasStillBeingWritten() throws IOException {
        PassWorkDir work = open(0, Integer.MAX_VALUE, true);
        write(work, 0, "half");

        work.discard();

        assertFalse(Files.exists(work.dir()));
        assertFalse(Files.exists(delivered(0)), "a stopped pass leaves no partial segment behind");
    }

    @Test
    void leftoversOfACrashedServerAreRemoved() throws IOException {
        PassWorkDir crashed = open(0, Integer.MAX_VALUE, true);
        write(crashed, 0, "half");
        Files.writeString(delivered(7), "kept");

        PassWorkDir.discardLeftovers(cacheDir);

        assertFalse(Files.exists(crashed.dir()));
        assertTrue(Files.exists(delivered(7)));
    }

    @Test
    void indexesAreReadFromSegmentNamesOfThePrefixOnly() {
        assertEquals(42, PassWorkDir.indexOf("seg_video_720p_00042.ts", PREFIX));
        assertEquals(-1, PassWorkDir.indexOf("seg_video_480p_00042.ts", PREFIX));
        assertEquals(-1, PassWorkDir.indexOf("seg_video_720p_00042.ts.tmp", PREFIX));
        assertEquals(-1, PassWorkDir.indexOf("seg_video_720p_abc.ts", PREFIX));
    }

    private static byte[] box(String type, int length) {
        byte[] box = new byte[length];
        java.nio.ByteBuffer.wrap(box).putInt(length).put(type.getBytes(java.nio.charset.StandardCharsets.US_ASCII));
        return box;
    }

    @Test
    void aSegmentOfFragmentedMp4IsDeliveredWithoutItsHeader() throws IOException {
        PassWorkDir work = new PassWorkDir(cacheDir, PassWorkDir.FMP4_PREFIX, 0, Integer.MAX_VALUE, true, _ -> false);
        java.io.ByteArrayOutputStream file = new java.io.ByteArrayOutputStream();
        file.write(box("ftyp", 24));
        file.write(box("moov", 700));
        file.write(box("moof", 100));
        file.write(box("mdat", 4000));
        Files.write(work.dir().resolve("seg_video_fmp4_00000.m4s"), file.toByteArray());
        Files.write(work.dir().resolve("seg_video_fmp4_00001.m4s"), file.toByteArray());

        work.promoteAll();

        Path delivered = PassWorkDir.segmentPath(cacheDir, PassWorkDir.FMP4_PREFIX, 0);
        assertEquals("seg_video_fmp4_00000.m4s", delivered.getFileName().toString());
        byte[] body = Files.readAllBytes(delivered);
        assertEquals(4100, body.length);
        assertEquals("moof", new String(body, 4, 4, java.nio.charset.StandardCharsets.US_ASCII));
        assertEquals(1, PassWorkDir.indexOf("seg_video_fmp4_00001.m4s", PassWorkDir.FMP4_PREFIX));
        assertEquals(-1, PassWorkDir.indexOf("seg_video_fmp4_init.mp4", PassWorkDir.FMP4_PREFIX));
        assertEquals(-1, PassWorkDir.indexOf("seg_video_fmp4_00001.ts", PassWorkDir.FMP4_PREFIX));
    }

    @Test
    void theHeaderOfAnMp4FileIsWhatComesBeforeItsFirstFragment() throws IOException {
        java.io.ByteArrayOutputStream file = new java.io.ByteArrayOutputStream();
        file.write(box("ftyp", 24));
        file.write(box("moov", 700));
        file.write(box("moof", 100));
        file.write(box("mdat", 4000));
        Path withHeader = Files.write(cacheDir.resolve("init_00000.m4s"), file.toByteArray());
        Path fragmentOnly = Files.write(cacheDir.resolve("no-header.m4s"), box("moof", 100));
        Path noFragment = Files.write(cacheDir.resolve("no-fragment.mp4"), box("ftyp", 24));

        byte[] header = PassWorkDir.header(withHeader);
        assertEquals(724, header.length);
        assertEquals("ftyp", new String(header, 4, 4, java.nio.charset.StandardCharsets.US_ASCII));
        assertEquals(0, PassWorkDir.header(fragmentOnly).length);
        assertEquals(0, PassWorkDir.header(noFragment).length);
    }

    @Test
    void anHvccBoxWithNothingBehindItsFixedPartHoldsNoParameterSets() {
        assertFalse(PassWorkDir.holdsParameterSets(box("hvcC", 31)));
        assertTrue(PassWorkDir.holdsParameterSets(box("hvcC", 120)));
        assertFalse(PassWorkDir.holdsParameterSets(box("avcC", 120)), "no hvcC box at all");
        assertFalse(PassWorkDir.holdsParameterSets(new byte[3]));
    }

    @Test
    void aScratchDirectoryIsForThisProcessAlone() throws IOException {
        Path scratch = PassWorkDir.scratchDirectory("ister-test");
        try {
            assertEquals("rwx------", java.nio.file.attribute.PosixFilePermissions.toString(Files.getPosixFilePermissions(scratch)));
        } finally {
            Files.delete(scratch);
        }
    }

    /**
     * A stopped pass's FFmpeg lives a moment longer than the future it was stopped through says;
     * the directory must not go from under it.
     */
    @Test
    void waitsForAProcessThatStillWritesIntoTheDirectory(@TempDir Path dir) throws Exception {
        Process writer = new ProcessBuilder("sh", "-c", "sleep 1; true", "writer", dir.resolve("seg_%05d.ts").toString())
                .start();
        try {
            PassWorkDir.awaitWriters(dir, 10_000);

            assertFalse(writer.isAlive(), "the directory was given up while its writer was alive");
        } finally {
            writer.destroyForcibly();
        }
    }

    @Test
    void givesUpOnAWriterThatDoesNotStop(@TempDir Path dir) throws Exception {
        Process writer = new ProcessBuilder("sh", "-c", "sleep 30; true", "writer", dir.toString()).start();
        try {
            long begun = System.currentTimeMillis();
            PassWorkDir.awaitWriters(dir, 200);

            assertTrue(System.currentTimeMillis() - begun < 5_000);
            assertTrue(writer.isAlive());
        } finally {
            writer.destroyForcibly();
        }
    }
}
