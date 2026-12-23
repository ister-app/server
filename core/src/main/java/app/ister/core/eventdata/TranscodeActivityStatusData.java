package app.ister.core.eventdata;

import lombok.AllArgsConstructor;
import lombok.Builder;
import lombok.Data;
import lombok.NoArgsConstructor;

import java.time.Instant;
import java.util.List;

/**
 * Periodic snapshot of the FFmpeg transcode passes running on a node, published on the
 * status fan-out exchange. Transcodes run outside the RabbitMQ work queues (see
 * HlsTranscodeService), so without this they would be invisible on the activity screen.
 * Not a Handle-pattern event, so it does not extend MessageData.
 */
@Data
@Builder
@NoArgsConstructor
@AllArgsConstructor
public class TranscodeActivityStatusData {
    private String nodeName;
    private Instant timestamp;
    private List<TranscodePass> passes;
    /** How full the node's transcoder is; null from a node that predates it. */
    private Capacity capacity;
    /** The passes that ended on the node most recently, newest first; null from a node that predates it. */
    private List<EndedPass> ended;

    public TranscodeActivityStatusData(String nodeName, Instant timestamp, List<TranscodePass> passes) {
        this(nodeName, timestamp, passes, null, null);
    }

    @Data
    @Builder
    @NoArgsConstructor
    @AllArgsConstructor
    public static class TranscodePass {
        private String mediaFileId;
        /** Display name of the media file (basename of its path); null when the row is gone. */
        private String title;
        /** The pass's slice of the generation key, e.g. "video_720p" or "audio_0_128k". */
        private String quality;
        private boolean background;
        private Instant startedAt;
        /** Title of the show / movie / album the file belongs to; null when unknown. */
        private String context;
        /** Machine token for the kind of {@link #context} (see ActivitySubjects). */
        private String contextType;
        private String contextId;
        /** The segment the pass was asked to begin at (0 for a pass from the start of the file). */
        private Integer startSegment;
        /** The highest segment the pass delivered so far; null before its first. */
        private Integer lastSegment;
        /** How many segments the pass delivered so far. */
        private Integer segments;

        public TranscodePass(String mediaFileId, String title, String quality, boolean background, Instant startedAt) {
            this(mediaFileId, title, quality, background, startedAt, null, null, null);
        }

        @SuppressWarnings("java:S107") // one field per column of the activity screen
        public TranscodePass(String mediaFileId, String title, String quality, boolean background, Instant startedAt,
                             String context, String contextType, String contextId) {
            this(mediaFileId, title, quality, background, startedAt, context, contextType, contextId, null, null, null);
        }
    }

    /** File slots and pass threads of one node's transcoder: in use against available. */
    @Data
    @Builder
    @NoArgsConstructor
    @AllArgsConstructor
    public static class Capacity {
        /** Files that may be transcoded at the same time (max-concurrent-files). */
        private int fileSlots;
        private int fileSlotsInUse;
        /** FFmpeg passes that may run at the same time. */
        private int passThreads;
        /** Passes that were asked for and wait for a file slot or a thread. */
        private int passesWaiting;
    }

    /** A pass that is over, and why. */
    @Data
    @Builder
    @NoArgsConstructor
    @AllArgsConstructor
    public static class EndedPass {
        private String mediaFileId;
        private String title;
        private String quality;
        private boolean background;
        private Integer startSegment;
        /** The first and the highest segment it delivered; null when it delivered none. */
        private Integer firstSegment;
        private Integer lastSegment;
        private Integer segments;
        private Instant startedAt;
        private Instant endedAt;
        /** FINISHED, STOPPED, PREEMPTED or FAILED. */
        private String outcome;
        /** What stopped it, in words; null when it simply ran to its end. */
        private String reason;
    }
}
