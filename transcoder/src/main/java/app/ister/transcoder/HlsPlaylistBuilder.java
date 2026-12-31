package app.ister.transcoder;

import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;
import org.springframework.stereotype.Component;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.stream.Collectors;

/**
 * Builds M3U8 playlist content — no I/O, no FFmpeg, no database access.
 */
@Component
public class HlsPlaylistBuilder {

    private static final String EXT_M3U8 = ".m3u8";

    /**
     * Marks which generation of the segment grid a cached playlist was written
     * with. Players ignore unknown {@code #EXT-} tags; the server treats a cached
     * playlist without the current tag as absent and regenerates it, so a cache
     * directory written before the grid was trimmed per stream repairs itself on
     * the next request instead of serving a segment nobody has forever.
     */
    static final String GRID_TAG = "#EXT-X-ISTER-GRID:3";
    /**
     * Marks a rendition whose passes may begin at any segment (see {@link SeekRecipe}). Its
     * absence means the only pass there is starts at the first segment, so a request for a
     * later one waits for that pass instead of asking for its own.
     */
    static final String SEEK_TAG = "#EXT-X-ISTER-SEEK:1";

    /** Adds {@link #SEEK_TAG} to a stream playlist. */
    static String withSeekTag(String playlist) {
        return playlist.contains(SEEK_TAG) ? playlist
                : playlist.replace(GRID_TAG + "\n", GRID_TAG + "\n" + SEEK_TAG + "\n");
    }
    /**
     * Same idea for the master playlist: a cached master written before a
     * generation bump is regenerated on the next request. Bump it whenever the
     * master's content changes for an unchanged request (generation 2 dropped
     * the SRT subtitle renditions, generation 4 names the codecs a variant really holds,
     * generation 5 gives re-encoded variants Dolby Digital when that was asked).
     */
    static final String MASTER_TAG = "#EXT-X-ISTER-MASTER:6";
    private static final String PREFIX_STREAM_SUB = "stream_sub_";
    private static final String PREFIX_STREAM_AUDIO = "stream_audio_";
    private static final String TAG_M3U = "#EXTM3U\n";
    private static final String TAG_VERSION = "#EXT-X-VERSION:6\n";
    private static final String PREFIX_STREAM_VIDEO = "stream_video_";
    /**
     * The label of what is copied into fragmented MP4: {@code stream_video_fmp4.m3u8} with
     * {@code seg_video_fmp4_NNNNN.m4s}, {@code stream_audio_2_fmp4.m3u8} with
     * {@code seg_audio_2_fmp4_NNNNN.m4s}. It is the copy quality in another container, not a
     * quality of its own.
     */
    static final String FMP4_LABEL = "fmp4";
    /** What the initialization segment of a rendition in fragmented MP4 has behind the prefix of its segments. */
    static final String FMP4_INIT_SUFFIX = "init.mp4";
    /** The initialization segment of the copied video in fragmented MP4, the {@code EXT-X-MAP} of its playlist. */
    static final String FMP4_INIT = "seg_video_fmp4_init.mp4";

    // Picture-based subtitles never get a rendition in the master playlist: they
    // cannot become WebVTT/SRT. The player fetches PGS/VobSub as sprite sheets
    // instead (HlsBitmapSubtitleService); DVB is not served at all.
    private static final Set<String> IMAGE_SUBTITLE_CODECS =
            Set.of("dvd_subtitle", "dvdsub", "hdmv_pgs_subtitle", "pgssub", "dvb_subtitle");

    @FunctionalInterface
    interface SegmentNamer {
        String name(double start, double duration, int index);
    }

    static boolean isImageSubtitle(MediaFileStreamEntity s) {
        return s.getCodecName() != null
                && IMAGE_SUBTITLE_CODECS.contains(s.getCodecName().toLowerCase());
    }

    /** Codecs ffprobe reports for embedded cover art (attached pictures). */
    private static final java.util.Set<String> ARTWORK_CODECS = java.util.Set.of("mjpeg", "png", "bmp", "gif", "webp");

    /**
     * Embedded cover art in music files is stored as a VIDEO stream by the analyzer;
     * treating it as playable video makes a FLAC advertise (and FFmpeg attempt) video
     * transcodes of its album cover. Every "does this file have video" decision must
     * go through this filter.
     */
    static boolean isRealVideoStream(MediaFileStreamEntity s) {
        return s.getCodecType() == StreamCodecType.VIDEO
                && (s.getCodecName() == null
                    || !ARTWORK_CODECS.contains(s.getCodecName().toLowerCase(java.util.Locale.ROOT)));
    }

    /**
     * Builds the master.m3u8 content for the given media file.
     *
     * @param direct    include the stream-copy (direct) quality variant
     * @param transcode include the re-encoded (720p + 480p) quality variants
     */
    public String buildMasterPlaylist(MediaFileEntity mediaFile, boolean direct, boolean transcode, SubtitleFormat subtitleFormat) {
        return buildMasterPlaylist(mediaFile, direct, transcode, subtitleFormat, false);
    }

    /**
     * @param copyAudio give the re-encoded video variants the audio as it is in the file (the
     *                  copy group) instead of AAC. For a player that hands Dolby or DTS sound
     *                  to a receiver, which only decodes it when it arrives untouched. Has no
     *                  effect on a file without video.
     */
    public String buildMasterPlaylist(MediaFileEntity mediaFile, boolean direct, boolean transcode,
                                      SubtitleFormat subtitleFormat, boolean copyAudio) {
        return buildMasterPlaylist(mediaFile, direct, transcode, subtitleFormat, copyAudio, false);
    }

    /**
     * @param convertAudio give the stream-copy (direct) video variant AAC audio instead of the
     *                     audio as it is in the file. For a player that plays the video untouched
     *                     but cannot decode the sound of the file, like DTS on an Apple device:
     *                     the picture keeps its resolution and only the sound is converted. Has
     *                     no effect without {@code direct} or on a file without video.
     */
    public String buildMasterPlaylist(MediaFileEntity mediaFile, boolean direct, boolean transcode,
                                      SubtitleFormat subtitleFormat, boolean copyAudio, boolean convertAudio) {
        return buildMasterPlaylist(mediaFile, direct, transcode, subtitleFormat, copyAudio, convertAudio, false);
    }

    /**
     * @param fmp4 give the stream-copy (direct) video variant in fragmented MP4 instead of MPEG-TS,
     *             where the video can be held that way (see {@link HlsCodecs#fmp4Tag}). For a
     *             player that needs what MPEG-TS has no agreed place for, like Dolby Vision, or
     *             that takes HEVC in no other form, like the players of Apple. The sound and the
     *             re-encoded variants stay MPEG-TS.
     */
    public String buildMasterPlaylist(MediaFileEntity mediaFile, boolean direct, boolean transcode,
                                      SubtitleFormat subtitleFormat, boolean copyAudio, boolean convertAudio,
                                      boolean fmp4) {
        return buildMasterPlaylist(mediaFile, direct, transcode, subtitleFormat, copyAudio, convertAudio, fmp4, null);
    }

    /**
     * Marks a master playlist whose video has a subtitle burned in, with the id of that stream.
     * Players ignore it; it is there for whoever reads the playlist to see what it costs.
     */
    static final String BURN_IN_TAG = "#EXT-X-ISTER-BURN-IN:";

    /**
     * @param burnSubtitle the subtitle stream to draw into the picture, or null. With it the
     *                     master holds the re-encoded variants only — a copied video cannot be
     *                     drawn on, so {@code direct} and {@code fmp4} have no meaning — and no
     *                     subtitle renditions: the one subtitle is in the picture already. See
     *                     {@link BurnIn}: this is the last resort of a player that cannot show
     *                     subtitles itself.
     */
    @SuppressWarnings("java:S107") // one request, described once
    public String buildMasterPlaylist(MediaFileEntity mediaFile, boolean direct, boolean transcode,
                                      SubtitleFormat subtitleFormat, boolean copyAudio, boolean convertAudio,
                                      boolean fmp4, java.util.UUID burnSubtitle) {
        return buildMasterPlaylist(mediaFile, MasterRequest.builder().direct(direct).transcode(transcode)
                .subtitleFormat(subtitleFormat).copyAudio(copyAudio).convertAudio(convertAudio).fmp4(fmp4)
                .burnSubtitle(burnSubtitle).build());
    }

    /** The sound renditions a variant can point at; each audio stream of the file has one in every group. */
    enum AudioGroup {
        /** The sound as it is in the file. */
        COPY("copy"),
        /** Sound every player that decodes Dolby Digital plays, with its channels: see {@link #qualityOf}. */
        AC3("ac3"),
        AAC("192k");

        private final String id;

        AudioGroup(String label) {
            this.id = "audio-" + label;
        }

        String id() {
            return id;
        }

        /**
         * What an audio stream is served as in this group. In {@link #AC3} a stream such a player
         * reads as it is stays that way; only the others are converted.
         *
         * @param fmp4Audio the player takes Dolby Digital Plus in fragmented MP4
         */
        AudioQuality qualityOf(MediaFileStreamEntity stream, boolean fmp4Audio) {
            if (this == AAC) return AudioQuality.Q192K;
            if (fmp4Audio && HlsCodecs.fmp4Audio(stream)) return AudioQuality.COPY_FMP4;
            return this == COPY || HlsCodecs.readFromMpegTs(stream) ? AudioQuality.COPY : AudioQuality.AC3;
        }
    }

    /** The group the copied video points at. */
    static AudioGroup groupOfCopy(MasterRequest request) {
        if (!request.convertAudio()) return AudioGroup.COPY;
        return request.convertToAc3() ? AudioGroup.AC3 : AudioGroup.AAC;
    }

    /** The group the re-encoded variants point at; Dolby Digital only where no copied video is beside them. */
    static AudioGroup groupOfEncoded(MasterRequest request) {
        if (request.copyAudio()) return AudioGroup.COPY;
        return !request.direct() && request.convertAudio() && request.convertToAc3() ? AudioGroup.AC3 : AudioGroup.AAC;
    }

    /**
     * Whether a master has a 1080p variant: for who asked for it, of a file that has more to show
     * than 720p does.
     */
    static boolean offersFullHd(MasterRequest request, List<MediaFileStreamEntity> streams) {
        MasterRequest effective = request.effective();
        return effective.fullHd() && effective.transcode() && streams.stream()
                .filter(HlsPlaylistBuilder::isRealVideoStream)
                .findFirst()
                .filter(video -> video.getWidth() > 1280 || video.getHeight() > 720)
                .isPresent();
    }

    /** The groups a master with video holds, the one of its first variant first. */
    static Set<AudioGroup> groupsOf(MasterRequest request) {
        Set<AudioGroup> groups = new LinkedHashSet<>();
        if (request.direct()) groups.add(groupOfCopy(request));
        if (request.transcode()) groups.add(groupOfEncoded(request));
        return groups;
    }

    static String audioPlaylistName(MediaFileStreamEntity stream, AudioQuality quality) {
        return PREFIX_STREAM_AUDIO + stream.getStreamIndex() + "_" + quality.getLabel() + EXT_M3U8;
    }

    /** The audio stream a player is to start with: the one asked for, else the first; null without any. */
    private static MediaFileStreamEntity startingAudio(List<MediaFileStreamEntity> audioStreams, MasterRequest request) {
        return audioStreams.stream()
                .filter(s -> request.defaultAudio() != null && request.defaultAudio().equals(s.getId()))
                .findFirst()
                .orElse(audioStreams.isEmpty() ? null : audioStreams.getFirst());
    }

    /**
     * Builds the master playlist a player asked for. Whether the file can be given in fragmented
     * MP4 is for the caller to know, who takes it out of the request when it cannot.
     */
    public String buildMasterPlaylist(MediaFileEntity mediaFile, MasterRequest asked) {
        MasterRequest request = asked.effective();
        SubtitleFormat subtitleFormat = request.subtitleFormat();
        java.util.UUID burnSubtitle = request.burnSubtitle();
        List<MediaFileStreamEntity> streams = mediaFile.getMediaFileStreamEntity();

        MediaFileStreamEntity videoStream = streams.stream()
                .filter(HlsPlaylistBuilder::isRealVideoStream)
                .findFirst()
                .orElse(null);

        List<MediaFileStreamEntity> audioStreams = streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.AUDIO)
                .toList();

        // An extracted SRT carries the stream_index of the embedded subtitle it came from;
        // listing both would offer the same subtitle twice, so the embedded one is dropped.
        Set<Integer> extractedIndexes = streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE)
                .map(MediaFileStreamEntity::getStreamIndex)
                .collect(Collectors.toSet());
        List<MediaFileStreamEntity> subtitleStreams = streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE
                        || (s.getCodecType() == StreamCodecType.SUBTITLE
                        && !isImageSubtitle(s)
                        && !extractedIndexes.contains(s.getStreamIndex())))
                .toList();

        // Without video there is no variant to give other sound than its own: copyAudio and
        // convertAudio have no meaning there.
        if (videoStream == null) {
            request = request.toBuilder().copyAudio(false).convertAudio(false).convertToAc3(false).build();
        }
        MediaFileStreamEntity startingAudio = startingAudio(audioStreams, request);
        StringBuilder sb = new StringBuilder();
        sb.append(TAG_M3U);
        sb.append(TAG_VERSION);
        sb.append(MASTER_TAG).append("\n");
        if (burnSubtitle != null) {
            sb.append(BURN_IN_TAG).append(burnSubtitle).append("\n");
        }
        sb.append("\n");

        // SRT is the format the native (mpv-based) players ask for, and those
        // side-load the whole-file sub_{id}.srt themselves. Advertising the SRT
        // renditions in the master was only ever noise for them: ffmpeg's HLS
        // demuxer rejects .srt as a segment ("not in allowed_segment_extensions",
        // one error pair per track), and when an ffmpeg version does accept them
        // the in-manifest tracks win the language preference over the side-loaded
        // ones and double every cue on seek. Web asks for WEBVTT and does use
        // the renditions. The stream_sub_*_srt.m3u8 playlists stay served for
        // players that still hold an old master.
        List<MediaFileStreamEntity> advertisedSubtitles =
                subtitleFormat == SubtitleFormat.SRT || burnSubtitle != null ? List.of() : subtitleStreams;
        appendAudioMediaEntries(sb, audioStreams, startingAudio, request);
        appendSubtitleMediaEntries(sb, advertisedSubtitles, subtitleFormat);
        if (videoStream != null) {
            appendVideoVariants(sb, request, offersFullHd(request, streams), videoStream, startingAudio, advertisedSubtitles);
        } else if (startingAudio != null) {
            appendAudioOnlyVariants(sb, startingAudio, request);
        }

        return sb.toString();
    }

    /**
     * The renditions of every group. The transcoded variants (720p and 480p) share a single group
     * so that ABR switching does not reset hls.js's audio SourceBuffer.
     */
    private static void appendAudioMediaEntries(StringBuilder sb, List<MediaFileStreamEntity> audioStreams,
                                                MediaFileStreamEntity startingAudio, MasterRequest request) {
        List<String> names = renditionNames(audioStreams);
        boolean firstGroup = true;
        for (AudioGroup group : groupsOf(request)) {
            for (int ai = 0; ai < audioStreams.size(); ai++) {
                MediaFileStreamEntity as = audioStreams.get(ai);
                String lang = as.getLanguage() != null ? as.getLanguage() : "und";
                sb.append(String.format(
                        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"%s\",LANGUAGE=\"%s\",NAME=\"%s\",DEFAULT=%s,AUTOSELECT=YES,URI=\"%s\"%n",
                        group.id(), lang, names.get(ai), firstGroup && as == startingAudio ? "YES" : "NO",
                        audioPlaylistName(as, group.qualityOf(as, request.fmp4Audio()))));
            }
            firstGroup = false;
        }
    }

    /**
     * The NAME of each rendition: its title, or its language when it has none. HLS wants every
     * NAME in a group to be different, and AVPlayer refuses a master in which two are alike, so:
     * <ul>
     * <li>a title that tracks of several languages carry gets its language behind it
     * ("TrueHD 5.1 (eng)", "TrueHD 5.1 (fre)"): a Blu-ray rip names the mix of every language
     * the same;</li>
     * <li>renditions that then still share a name get a running number ("AC3 Stereo 1",
     * "AC3 Stereo 2"): a DVD rip carries the main mix and the commentary as two "AC3 Stereo"
     * English tracks, which no menu can tell apart and which hls.js matches by name + language
     * when it re-selects a track after an audio-group switch.</li>
     * </ul>
     * Both follow the list order, so a name is the same in every group and across master
     * rebuilds.
     */
    static List<String> renditionNames(List<MediaFileStreamEntity> streams) {
        List<String> languages = streams.stream()
                .map(s -> s.getLanguage() != null ? s.getLanguage() : "und")
                .toList();
        List<String> titles = new ArrayList<>(streams.size());
        Map<String, Set<String>> languagesOfTitle = new HashMap<>();
        for (int i = 0; i < streams.size(); i++) {
            String title = streams.get(i).getTitle() != null ? streams.get(i).getTitle() : languages.get(i);
            titles.add(title);
            languagesOfTitle.computeIfAbsent(title, t -> new HashSet<>()).add(languages.get(i));
        }
        List<String> bases = new ArrayList<>(streams.size());
        for (int i = 0; i < streams.size(); i++) {
            String title = titles.get(i);
            bases.add(languagesOfTitle.get(title).size() > 1 ? title + " (" + languages.get(i) + ")" : title);
        }
        Map<String, Integer> seen = new HashMap<>();
        Set<String> used = new HashSet<>();
        List<String> names = new ArrayList<>(streams.size());
        for (String base : bases) {
            int nth = seen.merge(base, 1, Integer::sum);
            String name = Collections.frequency(bases, base) > 1 ? base + " " + nth : base;
            // A track may be called what another became ("AC3 Stereo 1" beside two "AC3 Stereo").
            while (!used.add(name)) {
                name = base + " " + (++nth);
            }
            names.add(name);
        }
        return names;
    }

    private void appendSubtitleMediaEntries(StringBuilder sb, List<MediaFileStreamEntity> subtitleStreams,
                                             SubtitleFormat subtitleFormat) {
        // Subtitle tracks (text-based only — image-based subtitles are skipped)
        if (subtitleStreams.isEmpty()) return;
        String formatLabel = subtitleFormat.name().toLowerCase();
        sb.append("\n");
        List<String> names = renditionNames(subtitleStreams);
        for (int i = 0; i < subtitleStreams.size(); i++) {
            MediaFileStreamEntity ss = subtitleStreams.get(i);
            String lang = ss.getLanguage() != null ? ss.getLanguage() : "und";
            String name = names.get(i);
            String subPlaylist = PREFIX_STREAM_SUB + ss.getId() + "_" + formatLabel + EXT_M3U8;
            sb.append(String.format(
                    "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"%s\",NAME=\"%s\",DEFAULT=NO,AUTOSELECT=%s,FORCED=NO,URI=\"%s\"%n",
                    lang, name, i == 0 ? "YES" : "NO", subPlaylist));
        }
    }

    private record Variant(VideoQuality quality, long bandwidth, int width, int height) {
    }

    private static List<Variant> variantsOf(MasterRequest request, boolean fullHd, MediaFileStreamEntity video) {
        List<Variant> variants = new ArrayList<>();
        if (request.direct()) {
            variants.add(new Variant(VideoQuality.COPY, 8_000_000, video.getWidth(), video.getHeight()));
        }
        if (fullHd) variants.add(new Variant(VideoQuality.Q1080P, 5_000_000, 1920, 1080));
        if (request.transcode()) {
            variants.add(new Variant(VideoQuality.Q720P, 2_000_000, 1280, 720));
            variants.add(new Variant(VideoQuality.Q480P, 1_000_000, 854, 480));
        }
        return variants;
    }

    /** What the playlist and the segments of a variant are called after. */
    private static String labelOf(VideoQuality quality, MasterRequest request, boolean fmp4) {
        if (request.burnSubtitle() != null) {
            return BurnIn.label(quality, request.burnSubtitle());
        }
        return fmp4 && quality == VideoQuality.COPY ? FMP4_LABEL : quality.getLabel();
    }

    private void appendVideoVariants(StringBuilder sb, MasterRequest request, boolean fullHd, MediaFileStreamEntity video,
                                      MediaFileStreamEntity startingAudio,
                                      List<MediaFileStreamEntity> subtitleStreams) {
        boolean fmp4 = request.fmp4() && HlsCodecs.fmp4Tag(video) != null;
        String subtitleAttr = subtitleStreams.isEmpty() ? "" : ",SUBTITLES=\"subs\"";
        String frameRate = HlsCodecs.frameRate(video);
        sb.append("\n");
        for (Variant variant : variantsOf(request, fullHd, video)) {
            boolean copyVideo = variant.quality() == VideoQuality.COPY;
            AudioGroup audioGroup = copyVideo ? groupOfCopy(request) : groupOfEncoded(request);
            sb.append(String.format(Locale.ROOT, "#EXT-X-STREAM-INF:BANDWIDTH=%d,RESOLUTION=%dx%d",
                    variant.bandwidth(), variant.width(), variant.height()));
            appendAttribute(sb, "FRAME-RATE", frameRate, false);
            String videoCodec = copyVideo ? HlsCodecs.video(video) : HlsCodecs.ENCODED_VIDEO;
            // In MPEG-TS nothing plays these, so they are not named there as if something did.
            if (copyVideo && !fmp4 && HlsCodecs.fmp4Only(video)) videoCodec = null;
            appendAttribute(sb, "CODECS", codecsOf(videoCodec, startingAudio,
                    startingAudio == null ? null : audioGroup.qualityOf(startingAudio, request.fmp4Audio())), true);
            if (copyVideo) {
                appendAttribute(sb, "SUPPLEMENTAL-CODECS", HlsCodecs.supplemental(video), true);
                appendAttribute(sb, "VIDEO-RANGE", HlsCodecs.range(video), false);
            }
            sb.append(",AUDIO=\"").append(audioGroup.id()).append('"').append(subtitleAttr).append("\n");
            sb.append(PREFIX_STREAM_VIDEO).append(labelOf(variant.quality(), request, fmp4)).append(EXT_M3U8).append("\n");
        }
    }

    /** One attribute of a variant, left out when there is nothing to say for it. */
    private static void appendAttribute(StringBuilder sb, String name, String value, boolean quoted) {
        if (value == null) return;
        sb.append(',').append(name).append('=');
        if (quoted) {
            sb.append('"').append(value).append('"');
        } else {
            sb.append(value);
        }
    }

    /**
     * The {@code CODECS} of a variant: its video and the sound a player starts with. The other audio streams of the group are not named. A file commonly holds a
     * lossless track beside one every device plays, and a player drops a variant as a whole on
     * the first codec it does not know — the picture as it is would be lost to a track nobody
     * chose. Null when either of the two has no known name.
     */
    private static String codecsOf(String video, MediaFileStreamEntity startingAudio, AudioQuality servedAs) {
        if (video == null) return null;
        if (startingAudio == null) return video;
        String audio = HlsCodecs.audio(startingAudio, servedAs);
        return audio == null ? null : video + "," + audio;
    }

    /**
     * For audio-only content (no video stream), the variants are the audio playlists themselves:
     * without an EXT-X-STREAM-INF HLS players won't know what to play.
     */
    private static void appendAudioOnlyVariants(StringBuilder sb, MediaFileStreamEntity startingAudio,
                                                MasterRequest request) {
        sb.append("\n");
        for (AudioGroup group : groupsOf(request)) {
            sb.append(String.format("#EXT-X-STREAM-INF:BANDWIDTH=%d,CODECS=\"mp4a.40.2\",AUDIO=\"%s\"%n",
                    group == AudioGroup.COPY ? 256_000 : 192_000, group.id()));
            sb.append(audioPlaylistName(startingAudio, group.qualityOf(startingAudio, request.fmp4Audio()))).append("\n");
        }
    }

    /**
     * Which stream a playlist filename belongs to. Kept next to the dispatch in
     * {@link #buildStreamPlaylist} on purpose: the two parse the same filenames,
     * and a grid built for the wrong role is exactly how a playlist and its pass
     * drift apart.
     */
    static StreamRole roleOf(String streamFilename) {
        if (streamFilename.startsWith(PREFIX_STREAM_VIDEO)) {
            String quality = streamFilename.replace(PREFIX_STREAM_VIDEO, "").replace(EXT_M3U8, "");
            return quality.equals(VideoQuality.COPY.getLabel()) || quality.equals(FMP4_LABEL)
                    ? StreamRole.videoCopy()
                    : StreamRole.videoEncode();
        }
        if (streamFilename.startsWith(PREFIX_STREAM_AUDIO)) {
            String part = streamFilename.replace(PREFIX_STREAM_AUDIO, "").replace(EXT_M3U8, "");
            return StreamRole.audio(Integer.parseInt(part.substring(0, part.lastIndexOf('_'))));
        }
        if (streamFilename.startsWith(PREFIX_STREAM_SUB)) {
            return StreamRole.subtitle();
        }
        throw new IllegalArgumentException("Unknown stream filename: " + streamFilename);
    }

    /**
     * @param endTime end of this stream — the last segment runs to here. Not the
     *                container duration: a stream that ends earlier would get a
     *                final segment its pass never writes.
     */
    public String buildStreamPlaylist(String streamFilename, List<Double> keyframes, double endTime) {
        double totalDuration = endTime;
        if (streamFilename.startsWith(PREFIX_STREAM_VIDEO)) {
            String quality = streamFilename.replace(PREFIX_STREAM_VIDEO, "").replace(EXT_M3U8, "");
            if (quality.equals(FMP4_LABEL)) {
                return buildFmp4VideoPlaylist(keyframes, totalDuration);
            }
            return buildVodPlaylist(keyframes, totalDuration,
                    (start, dur, idx) -> String.format(Locale.ROOT, "seg_video_%s_%05d.ts", quality, idx));
        }
        if (streamFilename.startsWith(PREFIX_STREAM_AUDIO)) {
            String part = streamFilename.replace(PREFIX_STREAM_AUDIO, "").replace(EXT_M3U8, "");
            int sep = part.lastIndexOf('_');
            int audioIdx = Integer.parseInt(part.substring(0, sep));
            String bitrate = part.substring(sep + 1);
            if (bitrate.equals(FMP4_LABEL)) {
                String prefix = "seg_audio_" + audioIdx + "_" + FMP4_LABEL + "_";
                return buildVodPlaylist(keyframes, totalDuration,
                        (start, dur, idx) -> String.format(Locale.ROOT, "%s%05d.m4s", prefix, idx),
                        "#EXT-X-MAP:URI=\"" + prefix + FMP4_INIT_SUFFIX + "\"\n");
            }
            // Copy audio is segmented like every other quality. It used to be advertised as a
            // single whole-file segment, but generating that one giant .ts blocked the first
            // request for minutes on long files and starved the client's audio stream while
            // video segments raced ahead (buffer bloat, underruns, reconnect-from-0 loops).
            return buildVodPlaylist(keyframes, totalDuration,
                    (start, dur, idx) -> String.format(Locale.ROOT, "seg_audio_%d_%s_%05d.ts", audioIdx, bitrate, idx));
        }
        if (streamFilename.startsWith(PREFIX_STREAM_SUB)) {
            if (streamFilename.endsWith("_srt" + EXT_M3U8)) {
                String subtitleId = streamFilename.replace(PREFIX_STREAM_SUB, "").replace("_srt" + EXT_M3U8, "");
                return buildSingleSegmentPlaylist(totalDuration, "sub_" + subtitleId + ".srt");
            }
            // _webvtt.m3u8
            String subtitleId = streamFilename.replace(PREFIX_STREAM_SUB, "").replace("_webvtt" + EXT_M3U8, "");
            return buildVodPlaylist(keyframes, totalDuration,
                    (start, dur, idx) -> String.format(Locale.ROOT, "seg_sub_%s_%05d.vtt", subtitleId, idx));
        }
        throw new IllegalArgumentException("Unknown stream filename: " + streamFilename);
    }

    /** The playlist of the copied video in fragmented MP4: every segment needs {@link #FMP4_INIT} before it. */
    String buildFmp4VideoPlaylist(List<Double> keyframes, double totalDuration) {
        return buildVodPlaylist(keyframes, totalDuration,
                (start, dur, idx) -> String.format(Locale.ROOT, "seg_video_%s_%05d.m4s", FMP4_LABEL, idx),
                "#EXT-X-MAP:URI=\"" + FMP4_INIT + "\"\n");
    }

    String buildVodPlaylist(List<Double> keyframes, double totalDuration, SegmentNamer namer) {
        return buildVodPlaylist(keyframes, totalDuration, namer, "");
    }

    private String buildVodPlaylist(List<Double> keyframes, double totalDuration, SegmentNamer namer, String map) {
        if (keyframes.isEmpty()) {
            throw new IllegalStateException("No keyframes found");
        }

        int numSegs = keyframes.size();
        double[] durations = new double[numSegs];
        double maxDuration = 0;

        for (int i = 0; i < numSegs; i++) {
            double start = keyframes.get(i);
            double dur = (i + 1 < numSegs)
                    ? keyframes.get(i + 1) - start
                    : totalDuration - start;
            durations[i] = dur;
            if (dur > maxDuration) maxDuration = dur;
        }

        int targetDuration = (int) Math.ceil(maxDuration);

        StringBuilder sb = new StringBuilder();
        sb.append(TAG_M3U);
        sb.append(TAG_VERSION);
        sb.append(GRID_TAG).append("\n");
        sb.append("#EXT-X-TARGETDURATION:").append(targetDuration).append("\n");
        sb.append("#EXT-X-MEDIA-SEQUENCE:0\n");
        sb.append("#EXT-X-PLAYLIST-TYPE:VOD\n");
        sb.append(map);
        sb.append("\n");

        for (int i = 0; i < numSegs; i++) {
            sb.append(String.format(Locale.ROOT, "#EXTINF:%.6f,%n", durations[i]));
            sb.append(namer.name(keyframes.get(i), durations[i], i)).append("\n");
        }
        sb.append("#EXT-X-ENDLIST\n");
        return sb.toString();
    }

    String buildSingleSegmentPlaylist(double totalDuration, String segmentFilename) {
        int targetDuration = (int) Math.ceil(totalDuration);
        return TAG_M3U +
                TAG_VERSION +
                GRID_TAG + "\n" +
                "#EXT-X-TARGETDURATION:" + targetDuration + "\n" +
                "#EXT-X-MEDIA-SEQUENCE:0\n" +
                "#EXT-X-PLAYLIST-TYPE:VOD\n" +
                "\n" +
                String.format(Locale.ROOT, "#EXTINF:%.6f,%n", totalDuration) +
                segmentFilename + "\n" +
                "#EXT-X-ENDLIST\n";
    }
}
