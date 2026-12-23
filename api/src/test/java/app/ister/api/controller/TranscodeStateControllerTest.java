package app.ister.api.controller;

import app.ister.api.dto.TranscodeState;
import app.ister.core.eventdata.TranscodeActivityStatusData;
import app.ister.core.status.TranscodeActivityRegistry;
import app.ister.transcoder.TranscodeStateService;
import org.junit.jupiter.api.Test;

import java.time.Instant;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

class TranscodeStateControllerTest {

    private final TranscodeStateService stateService = mock(TranscodeStateService.class);
    private final TranscodeActivityRegistry registry = new TranscodeActivityRegistry();
    private final TranscodeStateController controller = new TranscodeStateController(stateService, registry);

    @Test
    void theFilesOfThisNodeAreJoinedWithThePassesOfEveryNodeForThatFile() {
        UUID id = UUID.randomUUID();
        String other = UUID.randomUUID().toString();
        when(stateService.stateOf(id)).thenReturn(new TranscodeStateService.FileState(id.toString(), "node-a", true,
                false, true, null, 1, List.of(new TranscodeStateService.RenditionState("video_720p", true, false, 10, 4,
                null, List.of(new TranscodeStateService.SegmentRange(4, 9)), List.of(4)))));
        registry.update(new TranscodeActivityStatusData("node-b", Instant.now(),
                List.of(new TranscodeActivityStatusData.TranscodePass(id.toString(), "a.mkv", "video_720p", false, Instant.now()),
                        new TranscodeActivityStatusData.TranscodePass(other, "b.mkv", "video_720p", false, Instant.now())),
                new TranscodeActivityStatusData.Capacity(2, 2, 4, 0),
                List.of(TranscodeActivityStatusData.EndedPass.builder().mediaFileId(id.toString()).quality("audio_1_192k")
                                .startedAt(Instant.now()).endedAt(Instant.now()).outcome("FAILED").reason("stalled").build(),
                        TranscodeActivityStatusData.EndedPass.builder().mediaFileId(other).quality("video_720p")
                                .startedAt(Instant.now()).endedAt(Instant.now()).outcome("FINISHED").build())));

        TranscodeState state = controller.transcodeState(id);

        assertEquals("node-a", state.nodeName());
        assertEquals(1, state.viewers());
        assertEquals(1, state.renditions().size());
        assertEquals(1, state.running().size());
        assertEquals("node-b", state.running().getFirst().nodeName());
        assertEquals(1, state.ended().size());
        assertEquals("stalled", state.ended().getFirst().reason());
    }
}
