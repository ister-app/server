package app.ister.transcoder;

import app.ister.core.EventHandlingException;
import app.ister.core.enums.EventType;
import app.ister.core.enums.SubtitleFormat;
import app.ister.core.eventdata.TranscodeRequestedData;
import app.ister.transcoder.config.TranscoderQueueNamingConfig;
import app.ister.transcoder.events.HandleTranscodeRequested;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;

import java.io.IOException;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyBoolean;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class HandleTranscodeRequestedTest {

    @Mock
    private MediaFileSubjects mediaFileSubjects;

    @InjectMocks
    private HandleTranscodeRequested handler;

    @Mock
    private HlsService hlsService;

    @Mock
    private HlsTranscodeService transcodeService;

    @Mock
    private TranscoderQueueNamingConfig transcoderQueueNamingConfig;

    @BeforeEach
    void playlistsAreGenerated() throws IOException {
        lenient().when(hlsService.generateAllPlaylists(any(), any(MasterRequest.class), any()))
                .thenReturn(true);
    }

    @Test
    void aDuplicateOfARunningRequestStartsNoPasses() throws IOException {
        UUID id = UUID.randomUUID();
        when(hlsService.generateAllPlaylists(id, MasterRequest.builder().direct(false).transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null)).thenReturn(false);

        handler.handle(TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(true)
                .keepUntilEpochMillis(42L)
                .build());

        verify(transcodeService).extendKeepUntil(id, 42L);
        verify(hlsService, never()).startAllPasses(any(), anyBoolean(), anyBoolean(), any(), any());
    }

    @Test
    void handles() {
        assertEquals(EventType.TRANSCODE_REQUESTED, handler.handles());
    }

    @Test
    void listenerThrowsOnWrongEventType() {
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.MEDIA_FILE_FOUND)
                .build();
        assertThrows(IllegalArgumentException.class, () -> handler.listener(data));
    }

    @Test
    void listenerWithCorrectEventTypeCallsHandle() throws Exception {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(false)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .build();
        handler.listener(data);
        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(true).transcode(false)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null);
    }

    @Test
    void passesOnThatTheAudioIsToBeConverted() throws IOException {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(false)
                .subtitleFormat(SubtitleFormat.SRT)
                .convertAudio(true)
                .build();
        handler.listener(data);
        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(true).transcode(false)
                .subtitleFormat(SubtitleFormat.SRT).convertAudio(true).build(), null);
    }

    @Test
    void passesOnHowTheAudioIsWanted() throws IOException {
        UUID id = UUID.randomUUID();
        UUID track = UUID.randomUUID();
        handler.listener(TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(false)
                .subtitleFormat(SubtitleFormat.SRT)
                .convertAudio(true)
                .convertAudioTo("ac3")
                .fmp4Audio(true)
                .defaultAudioStreamId(track)
                .build());
        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(true).transcode(false)
                .subtitleFormat(SubtitleFormat.SRT).convertAudio(true).convertToAc3(true).fmp4Audio(true)
                .defaultAudio(track).build(), null);
    }

    @Test
    void passesOnThatTheAudioIsToBeCopied() throws IOException {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.SRT)
                .copyAudio(true)
                .build();
        handler.listener(data);
        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(false).transcode(true)
                .subtitleFormat(SubtitleFormat.SRT).copyAudio(true).build(), null);
    }

    @Test
    void handleSucceeds() throws Exception {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(false)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .build();

        assertDoesNotThrow(() -> handler.handle(data));
        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(true).transcode(false)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null);
    }

    @Test
    void handleThrowsWhenGeneratePlaylistsThrows() throws Exception {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(false)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .build();

        doThrow(new IOException("ffprobe failure")).when(hlsService).generateAllPlaylists(any(), any(MasterRequest.class), any());

        assertThrows(EventHandlingException.class, () -> handler.handle(data));
    }

    @Test
    void preTranscodeTrueStartsAllPassesWhenNoneActive() throws Exception {
        UUID id = UUID.randomUUID();
        when(transcodeService.hasAnyActiveOrCompletedPassForFile(id)).thenReturn(false);

        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(true)
                .build();

        handler.handle(data);

        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(false).transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null);
        verify(hlsService).startAllPasses(id, false, true, PassFilter.preTranscode(null, null), null);
    }

    @Test
    void preTranscodePassesTheUsersLanguagesAndQualityCapOn() {
        UUID id = UUID.randomUUID();
        when(transcodeService.hasAnyActiveOrCompletedPassForFile(id)).thenReturn(false);

        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(true)
                .audioLanguages(List.of("nld", "eng"))
                .maxVideoHeight(480)
                .resumeMilliseconds(1_800_000L)
                .build();

        handler.handle(data);

        // ...and where they left off, so that part of the file is transcoded first.
        verify(hlsService).startAllPasses(id, false, true,
                PassFilter.preTranscode(List.of("nld", "eng"), 480), 1_800_000L);
    }

    @Test
    void preTranscodeTrueSkipsPassesWhenAlreadyActive() throws Exception {
        UUID id = UUID.randomUUID();
        when(transcodeService.hasAnyActiveOrCompletedPassForFile(id)).thenReturn(true);

        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(true)
                .build();

        handler.handle(data);

        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(false).transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null);
        verify(hlsService, never()).startAllPasses(any(), anyBoolean(), anyBoolean());
    }

    @Test
    void keepUntilIsWrittenWhenPresent() {
        UUID id = UUID.randomUUID();
        long keepUntil = System.currentTimeMillis() + 3_600_000;
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .keepUntilEpochMillis(keepUntil)
                .build();

        handler.handle(data);

        verify(transcodeService).extendKeepUntil(id, keepUntil);
    }

    @Test
    void keepUntilIsNotWrittenWhenAbsent() {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .build();

        handler.handle(data);

        verify(transcodeService, never()).extendKeepUntil(any(), anyLong());
    }

    @Test
    void preTranscodeFalseDoesNotStartPasses() throws Exception {
        UUID id = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(false)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .preTranscode(false)
                .build();

        handler.handle(data);

        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(false).transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT).build(), null);
        verify(hlsService, never()).startAllPasses(any(), anyBoolean(), anyBoolean());
    }

    @Test
    void passesOnTheSubtitleThatIsToBeBurnedIn() throws IOException {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        TranscodeRequestedData data = TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(id)
                .direct(true)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .burnSubtitleStreamId(subtitleId)
                .build();

        handler.handle(data);

        verify(hlsService).generateAllPlaylists(id, MasterRequest.builder().direct(true).transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT).burnSubtitle(subtitleId).build(), null);
    }
}
