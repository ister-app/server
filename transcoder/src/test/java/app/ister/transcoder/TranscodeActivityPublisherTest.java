package app.ister.transcoder;

import app.ister.core.entity.MediaFileEntity;
import app.ister.core.status.ActivitySubjects;
import app.ister.core.eventdata.TranscodeActivityStatusData;
import app.ister.core.service.MessageSender;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class TranscodeActivityPublisherTest {

    @Mock
    private HlsTranscodeService transcodeService;

    @Mock
    private MessageSender messageSender;

    @Mock
    private MediaFileSubjects mediaFileSubjects;

    private TranscodeActivityPublisher subject;

    private final UUID mediaFileId = UUID.randomUUID();

    @BeforeEach
    void setUp() {
        subject = new TranscodeActivityPublisher(transcodeService, messageSender, mediaFileSubjects, "node1");
        org.mockito.Mockito.lenient().when(transcodeService.capacity())
                .thenReturn(new HlsTranscodeService.Capacity(2, 1, 4, 1, 0));
    }

    private HlsTranscodeService.RunningPassView pass(String quality) {
        return pass(quality, -1, 0);
    }

    private HlsTranscodeService.RunningPassView pass(String quality, int lastSegment, int segments) {
        return new HlsTranscodeService.RunningPassView(mediaFileId + "_" + quality + "@40", mediaFileId.toString(),
                false, 1000, 40, lastSegment, segments);
    }

    @Test
    void progressAloneIsNotPublishedWithEverySegment() {
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.empty());
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        subject.publishIfChanged();

        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p", 41, 2)));
        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender, times(1)).sendStatus(captor.capture());
        TranscodeActivityStatusData.TranscodePass published = captor.getValue().getPasses().getFirst();
        assertEquals(40, published.getStartSegment());
        assertEquals("video_720p", published.getQuality(), "the range suffix is not part of the quality");
        assertEquals(null, published.getLastSegment(), "nothing delivered yet");
        assertEquals(1, captor.getValue().getCapacity().getFileSlotsInUse());
        assertEquals(2, captor.getValue().getCapacity().getFileSlots());
    }

    @Test
    void anEndedPassIsPublishedAtOnceWithItsReason() {
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.empty());
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        subject.publishIfChanged();

        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of());
        when(transcodeService.recentlyEndedSnapshot()).thenReturn(List.of(new HlsTranscodeService.EndedPassView(
                mediaFileId + "_video_720p@40", mediaFileId.toString(), false, 1000, 9000, 40, 40, 55, 16,
                HlsTranscodeService.EndOutcome.STOPPED, "its viewer left")));
        subject.publishIfChanged();
        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender, times(2)).sendStatus(captor.capture());
        TranscodeActivityStatusData.EndedPass ended = captor.getValue().getEnded().getFirst();
        assertTrue(captor.getValue().getPasses().isEmpty());
        assertEquals("STOPPED", ended.getOutcome());
        assertEquals("its viewer left", ended.getReason());
        assertEquals("video_720p", ended.getQuality());
        assertEquals(40, ended.getStartSegment());
        assertEquals(55, ended.getLastSegment());
        assertEquals(16, ended.getSegments());
    }

    @Test
    void anIdleNodeAnnouncesItsCapacityOnceAndThenStaysSilent() {
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of());

        subject.publishIfChanged();
        subject.publishIfChanged();
        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender, times(1)).sendStatus(captor.capture());
        assertTrue(captor.getValue().getPasses().isEmpty());
        assertEquals(4, captor.getValue().getCapacity().getPassThreads());
    }

    @Test
    void publishesRunningPassesWithTitleAndQuality() {
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.of(
                ActivitySubjects.describe(MediaFileEntity.builder().path("/media/movies/Big Movie (2020).mkv").build())));

        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender).sendStatus(captor.capture());
        TranscodeActivityStatusData.TranscodePass published = captor.getValue().getPasses().getFirst();
        assertEquals("Big Movie (2020).mkv", published.getTitle());
        assertEquals("video_720p", published.getQuality());
        assertEquals("node1", captor.getValue().getNodeName());
    }

    @Test
    void doesNotRepublishUnchangedPassesImmediately() {
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.empty());

        subject.publishIfChanged();
        subject.publishIfChanged();

        verify(messageSender, times(1)).sendStatus(any());
    }

    @Test
    void publishesOneFinalEmptyListWhenTheLastPassFinishes() {
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.empty());
        subject.publishIfChanged();

        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of());
        subject.publishIfChanged();
        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender, times(2)).sendStatus(captor.capture());
        assertTrue(captor.getValue().getPasses().isEmpty());
    }

    @Test
    void aMissingMediaFileRowLeavesTheTitleNull() {
        when(transcodeService.runningPassesSnapshot()).thenReturn(List.of(pass("video_720p")));
        when(mediaFileSubjects.describe(mediaFileId.toString())).thenReturn(Optional.empty());

        subject.publishIfChanged();

        ArgumentCaptor<TranscodeActivityStatusData> captor = ArgumentCaptor.forClass(TranscodeActivityStatusData.class);
        verify(messageSender).sendStatus(captor.capture());
        assertNull(captor.getValue().getPasses().getFirst().getTitle());
    }
}
