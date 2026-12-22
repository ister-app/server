package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.ffprobe.FFprobe;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import com.github.kokorin.jaffree.ffprobe.Format;
import com.github.kokorin.jaffree.ffprobe.Packet;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class FfprobeServiceTest {

    @InjectMocks
    private FfprobeService ffprobeService;

    @Mock
    private Jaffree jaffree;

    private FFprobe ffprobe;
    private FFprobeResult ffprobeResult;

    @BeforeEach
    void setUp() {
        ffprobe = mock(FFprobe.class, RETURNS_SELF);
        ffprobeResult = mock(FFprobeResult.class);
        when(jaffree.getFFPROBE()).thenReturn(ffprobe);
        lenient().when(ffprobe.execute()).thenReturn(ffprobeResult);
    }

    @Test
    void theStreamEndsComeFromOneProbeThatDeselectsNothing() {
        when(ffprobe.executeAsync()).thenReturn(CompletableFuture.completedFuture(ffprobeResult));
        Packet video = packetOf(0, 99.0f, 0.5f);
        Packet audioEarly = packetOf(1, 97.0f, 0.5f);
        Packet audioLast = packetOf(1, 98.0f, 0.5f);
        Packet otherAudio = packetOf(2, 95.0f, 0.25f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(audioLast, video, audioEarly, otherAudio));

        Map<Integer, Double> ends = ffprobeService.getStreamEnds("/test/video.mkv", 100.0);

        assertEquals(Map.of(0, 99.5, 1, 98.5, 2, 95.25), ends);
        verify(ffprobe).setReadIntervals("70.000%+30");
        // ffprobe discards a deselected stream, and without the video stream a Matroska file
        // cannot be seeked in: the probe would read the whole file.
        verify(ffprobe, never()).setSelectStreams(anyString());
        verify(ffprobe, times(1)).executeAsync();
    }

    @Test
    void aFailingEndProbeCostsOnlyTheTrim() {
        when(ffprobe.executeAsync()).thenReturn(CompletableFuture.failedFuture(new IllegalStateException("boom")));

        assertEquals(Map.of(), ffprobeService.getStreamEnds("/test/video.mkv", 100.0));
    }

    @Test
    void thePacketLookupHalfwayAFileReadsEveryStreamAndPicksItsOwn() {
        when(ffprobe.executeAsync()).thenReturn(CompletableFuture.completedFuture(ffprobeResult));
        Packet video = packetOf(0, 50.0f, 0.04f);
        Packet tooEarly = packetOf(3, 49.9f, 0.03f);
        Packet wanted = packetOf(3, 50.01f, 0.03f);
        Packet later = packetOf(3, 50.04f, 0.03f);
        Packet otherAudio = packetOf(2, 50.0f, 0.03f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(tooEarly, video, otherAudio, later, wanted));

        assertEquals(50.01f, ffprobeService.firstPacketAtOrAfter("/test/video.mkv", 3, 50.0), 1e-9);
        verify(ffprobe, never()).setSelectStreams(anyString());
    }

    @Test
    void theFirstPacketOfAStreamNeedsNoSeekAndMaySelectIt() {
        Packet first = packetOf(3, 0.012f, 0.03f);
        Packet second = packetOf(3, 0.044f, 0.03f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(first, second));

        assertEquals(0.012f, ffprobeService.firstPacketAtOrAfter("/test/video.mkv", 3, -1.0), 1e-9);
        verify(ffprobe).setSelectStreams("3");
        verify(ffprobe, never()).executeAsync();
    }

    private static Packet packetOf(int streamIndex, float ptsTime, float durationTime) {
        Packet packet = mock(Packet.class);
        lenient().when(packet.getStreamIndex()).thenReturn(streamIndex);
        lenient().when(packet.getPtsTime()).thenReturn(ptsTime);
        lenient().when(packet.getDurationTime()).thenReturn(durationTime);
        return packet;
    }

    @Test
    void getKeyframesFiltersNonKeyframePackets() {
        Packet keyframe = packet("K_", 0.0f);
        Packet nonKeyframe = packet("__", 1.0f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(keyframe, nonKeyframe));

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertEquals(1, result.size());
        assertEquals(0.0, result.get(0));
    }

    @Test
    void getKeyframesEnforcesTwoSecondGap() {
        // Three keyframes: 0s, 1s (too close), 3s (ok)
        Packet kf0 = packet("K_", 0.0f);
        Packet kf1 = packet("K_", 1.0f);
        Packet kf3 = packet("K_", 3.0f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(kf0, kf1, kf3));

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertEquals(2, result.size());
        assertEquals(0.0, result.get(0));
        assertEquals(3.0, result.get(1));
    }

    @Test
    void getKeyframesExactlyTwoSecondsApartIsIncluded() {
        Packet kf0 = packet("K_", 0.0f);
        Packet kf2 = packet("K_", 2.0f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(kf0, kf2));

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertEquals(2, result.size());
        assertEquals(2.0, result.get(1));
    }

    @Test
    void getKeyframesSkipsPacketsWithNullFlags() {
        Packet nullFlags = packet(null, 0.0f);
        Packet validKf = packet("K_", 5.0f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(nullFlags, validKf));

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertEquals(1, result.size());
        assertEquals(5.0, result.get(0));
    }

    @Test
    void getKeyframesSkipsPacketsWithNullPtsTime() {
        Packet nullPts = packet("K_", null);
        Packet validKf = packet("K_", 3.0f);
        when(ffprobeResult.getPackets()).thenReturn(List.of(nullPts, validKf));

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertEquals(1, result.size());
        assertEquals(3.0, result.get(0));
    }

    @Test
    void getKeyframesReturnsEmptyListWhenNoPackets() {
        when(ffprobeResult.getPackets()).thenReturn(List.of());

        List<Double> result = ffprobeService.getKeyframes("/test/video.mkv");

        assertTrue(result.isEmpty());
    }

    @Test
    void getTotalDurationReturnsFormatDuration() {
        Format format = mock(Format.class);
        when(ffprobeResult.getFormat()).thenReturn(format);
        when(format.getDuration()).thenReturn(3723.5f);

        double result = ffprobeService.getTotalDuration("/test/video.mkv");

        assertEquals(3723.5, result, 0.001);
    }

    @Test
    void getTotalDurationReturnsZeroWhenNullDuration() {
        Format format = mock(Format.class);
        when(ffprobeResult.getFormat()).thenReturn(format);
        when(format.getDuration()).thenReturn(null);

        double result = ffprobeService.getTotalDuration("/test/video.mkv");

        assertEquals(0.0, result);
    }

    private Packet packet(String flags, Float ptsTime) {
        Packet p = mock(Packet.class);
        when(p.getFlags()).thenReturn(flags);
        when(p.getPtsTime()).thenReturn(ptsTime);
        return p;
    }
}
