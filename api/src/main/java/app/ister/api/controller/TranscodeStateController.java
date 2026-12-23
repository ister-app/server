package app.ister.api.controller;

import app.ister.api.dto.ServerActivityEvent;
import app.ister.api.dto.TranscodeState;
import app.ister.core.status.TranscodeActivityRegistry;
import app.ister.transcoder.TranscodeStateService;
import lombok.RequiredArgsConstructor;
import org.springframework.graphql.data.method.annotation.Argument;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.stereotype.Controller;

import java.util.UUID;

/**
 * Admin view on the HLS output of one media file, for "why does this not play": the files are
 * those of the node that answers (and of the shared tmp store), the passes those of every node.
 */
@Controller
@RequiredArgsConstructor
public class TranscodeStateController {

    private final TranscodeStateService transcodeStateService;
    private final TranscodeActivityRegistry transcodeActivityRegistry;

    @QueryMapping
    @PreAuthorize("hasRole('admin')")
    public TranscodeState transcodeState(@Argument UUID mediaFileId) {
        TranscodeStateService.FileState files = transcodeStateService.stateOf(mediaFileId);
        String id = mediaFileId.toString();
        return new TranscodeState(id, files.nodeName(), files.localFiles(), files.sharedTmp(), files.masterPlaylist(),
                files.legacyTiming(), files.viewers(), files.renditions(),
                transcodeActivityRegistry.nodesSnapshot().stream()
                        .flatMap(node -> node.getPasses().stream()
                                .filter(pass -> id.equals(pass.getMediaFileId()))
                                .map(pass -> ServerActivityEvent.TranscodePass.from(node.getNodeName(), pass)))
                        .toList(),
                ServerStatusController.endedTranscodes(transcodeActivityRegistry).stream()
                        .filter(pass -> id.equals(pass.mediaFileId()))
                        .toList());
    }
}
