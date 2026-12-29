package app.ister.transcoder;

import lombok.Getter;

import java.util.List;

@Getter
public enum AudioQuality {
    COPY("copy", null),
    Q192K("192k", "192k"),
    Q64K("64k", "64k"),
    /** Dolby Digital with the channels of the source, up to 5.1: for a player that hands it to a receiver. */
    AC3("ac3", "640k"),
    /** The copy quality in fragmented MP4 instead of MPEG-TS, see {@link HlsPlaylistBuilder#FMP4_LABEL}. */
    COPY_FMP4(HlsPlaylistBuilder.FMP4_LABEL, null);

    /**
     * The qualities that go with the video qualities, in the order of {@link VideoQuality}: copy,
     * 720p, 480p. The others are only made for a player that asks for them.
     */
    static final List<AudioQuality> BESIDE_VIDEO = List.of(COPY, Q192K, Q64K);

    private final String label;
    /** Bitrate of the encoder, null for stream copy. */
    private final String bitrate;

    AudioQuality(String label, String bitrate) {
        this.label = label;
        this.bitrate = bitrate;
    }

    public static AudioQuality fromLabel(String label) {
        for (AudioQuality q : values()) {
            if (q.label.equals(label)) return q;
        }
        throw new IllegalArgumentException("Unknown audio quality: " + label);
    }
}
