package app.ister.transcoder;

import app.ister.core.status.PlaybackSessionRegistry;
import app.ister.core.status.PlaybackSessionRegistry.Viewer;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicLong;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

class ViewerDemandTest {

    private static final String PREFIX = "seg_video_720p_";
    /** Segments of 6 seconds: segment n begins at 6n. */
    private static final int SEGMENTS = 1200;

    @TempDir
    Path tempDir;

    private final AtomicLong now = new AtomicLong(1_000_000);
    private final UUID mediaFileId = UUID.randomUUID();
    private PlaybackSessionRegistry sessions;
    private ViewerDemand demand;
    private Path cacheDir;

    @BeforeEach
    void setUp() throws IOException {
        sessions = mock(PlaybackSessionRegistry.class);
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of());
        demand = new ViewerDemand(sessions, now::get);
        cacheDir = Files.createDirectory(tempDir.resolve(mediaFileId.toString()));
        StringBuilder playlist = new StringBuilder("#EXTM3U\n#EXT-X-ISTER-GRID:3\n");
        for (int i = 0; i < SEGMENTS; i++) {
            playlist.append("#EXTINF:6.000000,\n").append(String.format("seg_video_720p_%05d.ts%n", i));
        }
        Files.writeString(cacheDir.resolve("stream_video_720p.m3u8"), playlist.append("#EXT-X-ENDLIST\n"));
    }

    private void seconds(long seconds) {
        now.addAndGet(seconds * 1000);
    }

    private void watching(long positionSeconds) {
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of(new Viewer(positionSeconds * 1000, Duration.ZERO)));
    }

    private void pausedFor(long positionSeconds, Duration paused) {
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of(new Viewer(positionSeconds * 1000, paused)));
    }

    @Test
    void readsTheSegmentStartsFromThePlaylist() {
        assertArrayEquals(new double[]{0.0, 2.5, 6.5}, ViewerDemand.parseStarts(List.of(
                "#EXTM3U", "#EXTINF:2.500000,", "a.ts", "#EXTINF:4.000000,", "b.ts", "#EXTINF:1.0,", "c.ts", "#EXT-X-ENDLIST")));
        assertEquals(60.0, demand.startOf(cacheDir, PREFIX, 10));
        assertTrue(Double.isNaN(demand.startOf(cacheDir, PREFIX, SEGMENTS)));
        assertTrue(Double.isNaN(demand.startOf(cacheDir, "seg_video_480p_", 0)), "a rendition without a playlist");
    }

    @Test
    void aPassRunsOnWhileItsViewerWatches() {
        watching(0);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        for (int minute = 0; minute < 30; minute++) {
            seconds(60);
            watching(minute * 60L);
            // The pass keeps a comfortable distance: five minutes ahead of the viewer.
            assertNull(watch.reasonToStop((minute * 60 + 300) / 6));
        }
    }

    @Test
    void aPassStopsWhenItIsTenMinutesAheadOfItsViewer() {
        watching(120);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(100), "600 s into the file, 480 s ahead");
        seconds(2);
        assertNull(watch.reasonToStop(120), "exactly ten minutes ahead");
        seconds(2);
        assertNotNull(watch.reasonToStop(121));
    }

    @Test
    void theFurthestViewerDecidesHowFarAPassMayGo() {
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of(
                new Viewer(60_000, Duration.ZERO), new Viewer(3_000_000, Duration.ZERO)));
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(590), "ahead of the first viewer by far, but 540 s ahead of the second");
        seconds(2);
        assertNotNull(watch.reasonToStop(602));
    }

    @Test
    void aSegmentRequestCountsAsAViewerPosition() {
        // A player that sends no heartbeats: all this node knows is what it asks for.
        demand.requested(cacheDir, PREFIX, 48);
        demand.requested(cacheDir, PREFIX, 50);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(150), "300 s requested, 900 s being written");
        seconds(2);
        assertNotNull(watch.reasonToStop(151));
    }

    @Test
    void aPassStopsHalfAMinuteAfterItsViewerLeft() {
        watching(60);
        demand.requested(cacheDir, PREFIX, 10);
        demand.requested(cacheDir, PREFIX, 12);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(20));

        // The player reports that it closed: the session is gone at once.
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of());
        seconds(10);
        assertNull(watch.reasonToStop(25), "its last request is ten seconds old: it may just be changing episodes");
        seconds(25);
        assertNotNull(watch.reasonToStop(30));
    }

    @Test
    void aViewerWhoComesBackInTimeKeepsThePass() {
        watching(60);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(20));
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of());
        seconds(20);
        assertNull(watch.reasonToStop(25));
        watching(80);
        seconds(20);
        assertNull(watch.reasonToStop(30));
        seconds(20);
        assertNull(watch.reasonToStop(35));
    }

    @Test
    void aShortPauseKeepsThePassALongOneEndsIt() {
        pausedFor(60, Duration.ofMinutes(5));
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(20));

        pausedFor(60, Duration.ofMinutes(10));
        seconds(10);
        assertNull(watch.reasonToStop(25), "the grace period after the last sign of a viewer still runs");
        seconds(30);
        assertNotNull(watch.reasonToStop(30));
    }

    @Test
    void aNodeThatNeverSawTheViewerLeavesThePassAlone() {
        // It transcodes for a viewer who talks to another node and whose player sends no
        // heartbeats: no session, no request here. That is not the same as nobody watching.
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        for (int i = 0; i < 20; i++) {
            seconds(60);
            assertNull(watch.reasonToStop(i * 50));
        }
    }

    @Test
    void aRenditionThatWasOnlyLookedAtStopsHalfAMinuteOfMediaOn() {
        // mpv reads the first segment of every rendition of the master and asks for the second
        // ahead of time, and plays one of them.
        watching(0);
        demand.requested(cacheDir, PREFIX, 0);
        demand.requested(cacheDir, PREFIX, 1);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(6), "30 s on: what a player needs to go on with it");
        seconds(2);
        assertEquals("only opened, not played", watch.reasonToStop(7));
    }

    @Test
    void aRenditionThatIsPlayedIsNotTakenForOneThatWasLookedAt() {
        watching(0);
        demand.requested(cacheDir, PREFIX, 0);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(3));
        demand.requested(cacheDir, PREFIX, 1);
        demand.requested(cacheDir, PREFIX, 2);
        seconds(2);
        assertNull(watch.reasonToStop(60), "the player went on past the segments it opened with");
        // Asking for the same segments once more is still looking, whoever asks.
        demand.requested(cacheDir, "seg_audio_1_copy_", 0);
        demand.requested(cacheDir, "seg_audio_1_copy_", 1);
        demand.requested(cacheDir, "seg_audio_1_copy_", 0);
        assertNull(demand.watch(cacheDir, PREFIX).reasonToStop(60), "another rendition's requests are its own");
    }

    @Test
    void lookingAgainLongAfterwardsStartsAfresh() {
        watching(0);
        demand.requested(cacheDir, PREFIX, 0);
        demand.requested(cacheDir, PREFIX, 2);
        seconds(3600);
        // The next evening the player opens the file again and looks at this rendition only.
        demand.requested(cacheDir, PREFIX, 0);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNotNull(watch.reasonToStop(10));
    }

    @Test
    void anOldRequestIsNoSignOfAViewerForAPassThatBeginsNow() {
        demand.requested(cacheDir, PREFIX, 3);
        seconds(3600);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        seconds(120);
        assertNull(watch.reasonToStop(500));
    }

    @Test
    void everyReasonCanBeSwitchedOff() {
        ReflectionTestUtils.setField(demand, "maxLeadSeconds", 0L);
        ReflectionTestUtils.setField(demand, "idleStopSeconds", 0L);
        ReflectionTestUtils.setField(demand, "pauseStopSeconds", 0L);
        assertEquals(0.0, demand.lookAheadSeconds());
        watching(0);
        ViewerDemand.Watch watch = demand.watch(cacheDir, PREFIX);
        assertNull(watch.reasonToStop(1000), "no limit on the lead");
        pausedFor(0, Duration.ofHours(5));
        seconds(60);
        assertNull(watch.reasonToStop(1000), "a pause never ends it");
        when(sessions.viewersOf(mediaFileId)).thenReturn(List.of());
        seconds(3600);
        assertNull(watch.reasonToStop(1000), "nor does leaving");
        demand.requested(cacheDir, PREFIX, 0);
        seconds(2);
        assertNull(watch.reasonToStop(1000), "nor that it was only looked at: nothing would look ahead for the player");
    }

    @Test
    void aCacheDirectoryThatIsNotAMediaFileIsLeftAlone() throws IOException {
        Path other = Files.createDirectory(tempDir.resolve("not-a-uuid"));
        ViewerDemand.Watch watch = demand.watch(other, PREFIX);
        seconds(3600);
        assertNull(watch.reasonToStop(5));
    }
}
