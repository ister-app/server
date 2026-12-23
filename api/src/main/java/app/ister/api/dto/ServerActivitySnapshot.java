package app.ister.api.dto;

import java.util.List;

/**
 * Initial state for the serverActivity/nowPlaying subscriptions.
 *
 * @param transcodeCapacity per node that reported it, how full its transcoder is
 * @param endedTranscodes   the transcode passes that ended most recently on any node, newest first
 */
public record ServerActivitySnapshot(
        List<ServerActivityEvent> nodes,
        List<ServerActivityEvent.QueueStat> queueStats,
        List<ServerActivityEvent.EventFailure> recentFailures,
        List<PlaybackSession> nowPlaying,
        List<ServerActivityEvent.TranscodePass> transcodes,
        List<ServerActivityEvent.TranscodeCapacity> transcodeCapacity,
        List<ServerActivityEvent.EndedTranscodePass> endedTranscodes) {

    public ServerActivitySnapshot(List<ServerActivityEvent> nodes, List<ServerActivityEvent.QueueStat> queueStats,
                                  List<ServerActivityEvent.EventFailure> recentFailures, List<PlaybackSession> nowPlaying,
                                  List<ServerActivityEvent.TranscodePass> transcodes) {
        this(nodes, queueStats, recentFailures, nowPlaying, transcodes, List.of(), List.of());
    }
}
