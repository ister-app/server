package app.ister.core.eventdata;

import app.ister.core.enums.SubtitleFormat;
import lombok.AccessLevel;
import lombok.EqualsAndHashCode;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.experimental.SuperBuilder;

import java.util.List;
import java.util.UUID;

@EqualsAndHashCode(callSuper = true)
@Getter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class TranscodeRequestedData extends MessageData {
    private UUID mediaFileId;
    /**
     * URL of the node the client is talking to. An S3 directory has no owner, so the node that
     * picks up the work pushes the produced segments/playlists here when it is not that node
     * itself. Null (older producers, or local playback) = the transcoding node serves them.
     */
    private String requestingNodeUrl;
    private Boolean direct;
    private Boolean transcode;
    private SubtitleFormat subtitleFormat;
    /**
     * Give the re-encoded video variants the audio as it is in the file instead of AAC.
     * Null (older producers) = no.
     */
    private Boolean copyAudio;
    /**
     * Give the stream-copy (direct) video variant AAC audio instead of the audio as it is in the
     * file. Null (older producers) = no.
     */
    private Boolean convertAudio;
    /**
     * What {@link #convertAudio} converts to: {@code ac3} for Dolby Digital with the channels of
     * the source. Null (the rule, and any message from an older node) = AAC stereo.
     */
    private String convertAudioTo;
    /**
     * Give the stream-copy (direct) video variant in fragmented MP4 instead of MPEG-TS, where the
     * video can be held that way. Null (a message from an older node) counts as false.
     */
    private Boolean fmp4;
    /** Give Dolby Digital Plus that is passed on as it is in fragmented MP4 as well. Null counts as false. */
    private Boolean fmp4Audio;
    /**
     * The most lines of a re-encoded variant the player asked for: 1080 adds a variant of that size.
     * Null (the rule, and any message from an older node) = 720.
     */
    private Integer maxHeight;
    /** The audio stream the player is to start with. Null (also from an older node) = the first. */
    private UUID defaultAudioStreamId;
    /**
     * The subtitle stream to draw into the picture of the re-encoded variants, for a player that
     * cannot show subtitles itself. Null (the rule, and any message from an older node) = none.
     */
    private UUID burnSubtitleStreamId;
    private Boolean preTranscode;
    /** Keep the HLS cache for this media file at least until this moment (epoch millis). */
    private Long keepUntilEpochMillis;
    /**
     * Audio languages worth pre-transcoding, from the settings of the users this request was made
     * for. Null or empty means every audio stream — which is what an interactive request wants.
     */
    private List<String> audioLanguages;
    /** Highest video variant to pre-transcode (720 / 480); null means every variant. */
    private Integer maxVideoHeight;
    /**
     * Pre-transcode only: where the users this request is for left off. The part of the file from
     * there on is transcoded first. Null = from the start.
     */
    private Long resumeMilliseconds;
}
