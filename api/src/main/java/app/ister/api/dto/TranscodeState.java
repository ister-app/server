package app.ister.api.dto;

import app.ister.transcoder.TranscodeStateService.RenditionState;

import java.util.List;

/**
 * Everything about the HLS output of one media file: what the answering node has on disk and in
 * the shared tmp store, plus the passes of any node that run for it or ended recently.
 */
public record TranscodeState(String mediaFileId, String nodeName, boolean localFiles, boolean sharedTmp,
                             boolean masterPlaylist, String legacyTiming, int viewers,
                             List<RenditionState> renditions,
                             List<ServerActivityEvent.TranscodePass> running,
                             List<ServerActivityEvent.EndedTranscodePass> ended) {
}
