package app.ister.transcoder;

import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;

import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.*;
import java.util.zip.CRC32;

public class Ref {
    static PrintStream out;
    static final Random rnd = new Random(20270101L);

    public static String esc(String s) {
        if (s == null) return "~";
        return s.replace("\\", "\\\\").replace("\n", "\\n").replace("\t", "\\t").replace("\r", "\\r");
    }
    static String bits(double d) { return Long.toHexString(Double.doubleToRawLongBits(d)); }
    static String bits(List<Double> l) {
        if (l == null) return "~";
        StringBuilder sb = new StringBuilder("[");
        for (double d : l) sb.append(bits(d)).append(',');
        return sb.append(']').toString();
    }
    public static long crc(String s) { CRC32 c = new CRC32(); c.update(s.getBytes(StandardCharsets.UTF_8)); return c.getValue(); }
    static void line(Object... parts) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < parts.length; i++) { if (i > 0) sb.append('\t'); sb.append(parts[i]); }
        out.print(sb.append('\n'));
    }

    public static void main(String[] args) throws Exception {
        out = new PrintStream(args[0], StandardCharsets.UTF_8);
        fmt(); streams(); streamPlaylists(); recipes(); trims(); filters();
        app.ister.transcoder.bitmapsub.RefBitmap.run(out, rnd);
        out.close();
    }

    static void fmt() {
        List<Double> values = new ArrayList<>(List.of(0.0, -0.0, 0.5, 1.5, 2.5, 0.125, 0.375, 1.0005, 2.675, 1e-7, 123456789.123456789,
                24000.0 / 1001, 30000.0 / 1001, 0.0005, 0.0015, 0.9995, 9.9999995, 1e15 + 0.3, -0.0004, -0.5, -1.5, 0.0000005,
                0.0000015, 0.0000025, 1e22, 1.0E-10, 4.35, 8.345, 1.005, 0.045, 1.4, 1024.0 / 48000, 59.94005994005994, 5e-324,
                1.7976931348623157E308, 0.49999999999999994, 2.5000000000000004, 1e16, 123456.7890125, 0.1 + 0.2));
        for (int i = 0; i < 1500; i++) {
            double v = switch (i % 5) {
                case 0 -> rnd.nextDouble() * 10000;
                case 1 -> rnd.nextInt(100000) / 1000.0 + 0.0005;
                case 2 -> rnd.nextInt(10000000) / 1000000.0 + 0.0000005;
                case 3 -> rnd.nextInt(1000) + 0.5;
                default -> (rnd.nextDouble() - 0.5) * Math.pow(10, rnd.nextInt(20) - 8);
            };
            values.add(v);
        }
        // Values with few bits behind the point for their size: two shortest rows of digits can name them.
        for (int i = 0; i < 400; i++) {
            int intBits = 10 + rnd.nextInt(41);
            int places = 2 + rnd.nextInt(Math.max(1, 51 - intBits));
            double whole = Math.scalb(1.0, intBits) + rnd.nextLong(1L << intBits);
            double v = whole + (2 * rnd.nextLong(1L << (places - 1)) + 1) / Math.scalb(1.0, places);
            values.add(i % 7 == 0 ? -v : v);
        }
        for (double v : values) {
            line("fmt", bits(v), String.format(Locale.ROOT, "%.0f", v), String.format(Locale.ROOT, "%.3f", v), String.format(Locale.ROOT, "%.6f", v));
        }
    }

    static final String[] VCODECS = {"h264", "hevc", "mpeg2video", "av1", "vp9", "theora", "mpeg4", "vc1", "H264", null, "mjpeg", "png"};
    static final String[] PROFILES = {null, "High", "Main", "Main 10", "Baseline", "Constrained Baseline", "High 10", "Rext", "Profile 0", "Profile 2", "Simple", "weird"};
    static final Integer[] LEVELS = {null, 41, 40, 31, 153, 150, 8, -99, 0, 255, 256, 30, 120, 51, 13, 5};
    static final String[] PIX = {null, "yuv420p", "yuv420p10le", "yuv422p", "yuv444p12le", "yuv420p12le"};
    static final String[] TRANSFER = {null, "bt709", "smpte2084", "arib-std-b67", "unknown", "smpte170m"};
    static final String[] ACODECS = {"aac", "ac3", "eac3", "dts", "truehd", "flac", "mp3", "opus", "vorbis", "mp2", "pcm_s16le", "AC3", null, "alac"};
    static final String[] LANGS = {null, "eng", "nld", "fre", "jpn", ""};
    static final String[] TITLES = {null, "English", "AC3 5.1", "Stereo", "Commentary \"director\"", "", "Nederlands"};
    static final String[] SCODECS = {"subrip", "ass", "hdmv_pgs_subtitle", "dvd_subtitle", "mov_text", "srt", "subtitle srt", "dvb_subtitle", "PGSSUB", null, "webvtt", "dvdsub", "pgssub"};

    static <T> T pick(T[] a) { return a[rnd.nextInt(a.length)]; }

    static MediaFileStreamEntity randomStream(int index, int kind) {
        var b = MediaFileStreamEntity.builder().id(new UUID(rnd.nextLong(), rnd.nextLong())).streamIndex(index).path("");
        MediaFileStreamEntity s;
        if (kind == 0) {
            int[][] sizes = {{1920, 1080}, {3840, 2160}, {1280, 720}, {720, 576}, {1920, 800}, {0, 0}, {1921, 1081}, {854, 480}};
            int[] size = sizes[rnd.nextInt(sizes.length)];
            s = b.codecType(rnd.nextInt(12) == 0 ? StreamCodecType.VIDEO_NOT_PICTURE : StreamCodecType.VIDEO).codecName(pick(VCODECS)).width(size[0]).height(size[1]).build();
            s.setProfile(pick(PROFILES)); s.setLevel(pick(LEVELS)); s.setPixFmt(pick(PIX)); s.setColorTransfer(pick(TRANSFER));
            Double[] rates = {null, 24000.0 / 1001, 25.0, 30000.0 / 1001, 60.0, 0.0, -1.0, 23.9765, Double.NaN};
            s.setFrameRate(pick(rates));
            if (rnd.nextInt(3) == 0) {
                Integer[] dvp = {5, 8, 7, 4, null, 10}; Integer[] dvl = {6, 9, null, 13}; Integer[] dvc = {0, 1, 2, 4, 6, null};
                s.setDvProfile(pick(dvp)); s.setDvLevel(pick(dvl)); s.setDvCompatibility(pick(dvc));
            }
        } else if (kind == 1) {
            s = b.codecType(StreamCodecType.AUDIO).codecName(pick(ACODECS)).width(0).height(0).language(pick(LANGS)).title(pick(TITLES)).build();
        } else {
            s = b.codecType(rnd.nextInt(3) == 0 ? StreamCodecType.EXTERNAL_SUBTITLE : StreamCodecType.SUBTITLE).codecName(pick(SCODECS))
                    .width(0).height(0).language(pick(LANGS)).title(pick(TITLES)).build();
        }
        return s;
    }

    static String spec(MediaFileStreamEntity s) {
        return String.join("|", s.getId().toString(), "" + s.getStreamIndex(), s.getCodecType().name(), esc(s.getCodecName()),
                "" + s.getWidth(), "" + s.getHeight(), esc(s.getLanguage()), esc(s.getTitle()), esc(s.getProfile()),
                s.getLevel() == null ? "~" : "" + s.getLevel(), esc(s.getPixFmt()), esc(s.getColorTransfer()),
                s.getFrameRate() == null ? "~" : bits(s.getFrameRate()),
                s.getDvProfile() == null ? "~" : "" + s.getDvProfile(), s.getDvLevel() == null ? "~" : "" + s.getDvLevel(),
                s.getDvCompatibility() == null ? "~" : "" + s.getDvCompatibility());
    }

    static void streams() {
        HlsPlaylistBuilder builder = new HlsPlaylistBuilder();
        for (int set = 0; set < 150; set++) {
            List<MediaFileStreamEntity> streams = new ArrayList<>();
            int index = 0;
            int videos = set % 7 == 0 ? 0 : (set % 11 == 0 ? 2 : 1);
            for (int i = 0; i < videos; i++) streams.add(randomStream(index++, 0));
            int audios = set % 13 == 0 ? 0 : 1 + rnd.nextInt(5);
            for (int i = 0; i < audios; i++) streams.add(randomStream(index++, 1));
            int subs = rnd.nextInt(5);
            for (int i = 0; i < subs; i++) {
                MediaFileStreamEntity sub = randomStream(index, 2);
                // An extracted copy shares the index of the stream it came from.
                if (sub.getCodecType() == StreamCodecType.SUBTITLE || rnd.nextBoolean()) index++;
                streams.add(sub);
            }
            if (set % 5 == 0) Collections.shuffle(streams, rnd);
            StringBuilder sb = new StringBuilder();
            for (MediaFileStreamEntity s : streams) sb.append(spec(s)).append(';');
            line("streams", set, sb);
            for (int i = 0; i < streams.size() && set < 120; i++) {
                MediaFileStreamEntity s = streams.get(i);
                StringBuilder a = new StringBuilder();
                for (AudioQuality q : AudioQuality.values()) a.append(esc(HlsCodecs.audio(s, q))).append(',');
                line("codec", set, i, esc(HlsCodecs.video(s)), esc(HlsCodecs.supplemental(s)), esc(HlsCodecs.range(s)),
                        esc(HlsCodecs.frameRate(s)), esc(HlsCodecs.fmp4Tag(s)), HlsCodecs.fmp4Only(s), HlsCodecs.readFromMpegTs(s),
                        HlsCodecs.fmp4Audio(s), a, HlsPlaylistBuilder.isImageSubtitle(s), HlsPlaylistBuilder.isRealVideoStream(s));
            }
            MediaFileEntity file = MediaFileEntity.builder().path("/test/video.mkv").size(0).directoryEntityId(UUID.randomUUID())
                    .mediaFileStreamEntity(streams).build();
            int requests = set < 1 ? 512 : 3;
            for (int r = 0; r < requests; r++) {
                int f = set < 1 ? r : rnd.nextInt(1024);
                UUID burn = null, def = null;
                if ((f & 256) != 0) burn = rnd.nextInt(4) == 0 || streams.isEmpty() ? new UUID(1, 2) : streams.get(rnd.nextInt(streams.size())).getId();
                if ((f & 512) != 0) def = rnd.nextInt(4) == 0 || streams.isEmpty() ? new UUID(3, 4) : streams.get(rnd.nextInt(streams.size())).getId();
                MasterRequest request = new MasterRequest((f & 1) != 0, (f & 2) != 0, (f & 4) != 0 ? SubtitleFormat.SRT : SubtitleFormat.WEBVTT,
                        (f & 8) != 0, (f & 16) != 0, (f & 32) != 0, (f & 64) != 0, (f & 128) != 0, rnd.nextInt(3) == 0, burn, def);
                String master = builder.buildMasterPlaylist(file, request);
                boolean full = set < 1 ? r % 97 == 0 : r == 0 && set % 4 == 0;
                line("master", set, f, request.fullHd(), burn == null ? "~" : burn, def == null ? "~" : def, request.cacheFilename(),
                        crc(master), full ? esc(master) : "-");
            }
            List<String> names = HlsPlaylistBuilder.renditionNames(streams);
            line("names", set, esc(String.join("\n", names)));
        }
    }

    static List<Double> grid(int n) {
        List<Double> starts = new ArrayList<>();
        double t = rnd.nextInt(4) == 0 ? rnd.nextInt(3000) / 1000.0 : 0.0;
        double frame = pick(new Double[]{1001.0 / 24000, 0.04, 1001.0 / 30000, 1.0 / 60});
        for (int i = 0; i < n; i++) {
            starts.add(t);
            t += frame * (1 + rnd.nextInt(250));
        }
        return starts;
    }

    static void streamPlaylists() {
        HlsPlaylistBuilder builder = new HlsPlaylistBuilder();
        UUID id = new UUID(0x1234567890abcdefL, 0x0fedcba098765432L);
        String[] names = {"stream_video_copy.m3u8", "stream_video_720p.m3u8", "stream_video_480p.m3u8", "stream_video_1080p.m3u8",
                "stream_video_fmp4.m3u8", "stream_video_720p-burn-" + id + ".m3u8", "stream_audio_1_copy.m3u8", "stream_audio_12_192k.m3u8",
                "stream_audio_0_64k.m3u8", "stream_audio_3_ac3.m3u8", "stream_audio_3_fmp4.m3u8", "stream_sub_" + id + "_srt.m3u8",
                "stream_sub_" + id + "_webvtt.m3u8", "stream_unknown_foo.m3u8", "stream_audio_x_copy.m3u8", "stream_audio_copy.m3u8",
                "master.m3u8", "stream_video_.m3u8", "stream_sub_x.m3u8", "stream_audio_1_2_copy.m3u8", "stream_video_copy", ""};
        for (String name : names) {
            for (int g = 0; g < 4; g++) {
                List<Double> starts = g == 3 ? List.of() : grid(1 + rnd.nextInt(g == 0 ? 1 : 10));
                double end = starts.isEmpty() ? 10.0 : starts.getLast() + rnd.nextInt(9000) / 1000.0 + 0.0005;
                String result, role;
                try { result = esc(builder.buildStreamPlaylist(name, starts, end)); } catch (RuntimeException e) { result = "ERR " + esc(e.getMessage()); }
                try { role = HlsPlaylistBuilder.roleOf(name).toString(); } catch (RuntimeException e) { role = "ERR " + esc(e.getMessage()); }
                line("stream", esc(name), bits(starts), bits(end), result, role, esc(HlsPlaylistBuilder.withSeekTag(result)));
            }
        }
        for (double d : new double[]{90.0, 60.5, 0.0, 0.4999, 1e-9, 7200.123456789, Double.NaN}) {
            line("single", bits(d), esc(builder.buildSingleSegmentPlaylist(d, "sub_abc.srt")));
        }
    }

    static String recipe(SeekRecipe r) {
        return String.join("\t", bits(r.seekTo()), "" + r.dropPriorPackets(), bits(r.initialOffset()), bits(r.segmentTimes()),
                bits(r.forceKeyFrames()), "" + r.startNumber(), "" + r.firstValidIndex(), bits(r.expectedFirstPts()), "" + r.seeks(),
                SeekRecipe.format(r.segmentTimes()));
    }

    static void recipes() {
        for (int i = 0; i < 80; i++) {
            List<Double> starts = grid(1 + rnd.nextInt(12));
            double end = starts.getLast() + 0.3 + rnd.nextInt(9000) / 1000.0;
            SegmentGrid grid = new SegmentGrid(starts, end);
            int k = rnd.nextInt(starts.size() + 1) - 1;
            double p = rnd.nextInt(3) == 0 ? 0.0 : rnd.nextInt(2000) / 1000.0 - 0.5;
            line("recipe", bits(starts), bits(end), k, bits(p),
                    recipe(SeekRecipe.video(grid, k, true, p)), recipe(SeekRecipe.video(grid, k, false, p)),
                    recipe(SeekRecipe.audioCopy(grid, k, p)), recipe(SeekRecipe.aacEncode(grid, k, p)), recipe(SeekRecipe.ac3Encode(grid, k, p)),
                    bits(SeekRecipe.firstAacFrame(starts.get(Math.max(k, 0)), p)), bits(grid.cutTimes()), grid.segmentCount());
        }
    }

    static void trims() {
        for (int i = 0; i < 150; i++) {
            List<Double> starts = i % 9 == 0 ? List.of() : grid(1 + rnd.nextInt(12));
            double last = starts.isEmpty() ? 35.0 : starts.getLast();
            Double[] ends = {Double.NaN, 0.0, -1.0, last + 0.1, last + 0.25, last + 0.2499, last + 5, last - 0.01, last, last / 2, last + 0.26, 1e-3};
            double a = pick(ends), b = pick(ends), c = pick(ends);
            SegmentGrid three = SegmentGrid.trim(starts, a, c);
            SegmentGrid four = SegmentGrid.trim(starts, a, b, c);
            line("trim", bits(starts), bits(a), bits(b), bits(c), bits(three.starts()), bits(three.end()), bits(four.starts()), bits(four.end()));
        }
    }

    static void filters() {
        for (VideoQuality q : new VideoQuality[]{VideoQuality.Q720P, VideoQuality.Q480P, VideoQuality.Q1080P}) {
            for (String hw : new String[]{"none", "vaapi", "nvdec", "VAAPI", "NvDec", "", "qsv"}) {
                for (String transfer : new String[]{null, "smpte2084", "arib-std-b67", "bt709"}) {
                    String toneMap = ToneMap.filterFor(transfer);
                    HardwareAccel h = HardwareAccel.fromString(hw);
                    line("scale", q.getLabel(), esc(hw), esc(transfer), esc(toneMap), esc(VideoEncoding.scaleFilter(q, hw, toneMap)),
                            esc(VideoEncoding.softwareScaleFilter(q, hw, toneMap)), esc(String.join(" ", h.inputArgs("/dev/dri/renderD128"))),
                            esc(String.join(" ", h.softwareInputArgs("/dev/dri/renderD128"))), esc(h.encoder()), esc(h.preset()));
                }
            }
        }
        String[] paths = {"/tmp/ister/abc/burn_x.mkv", "/tmp/it's a [test], ok; yes\\no/burn.mkv", "/media/Film: The (2020)/sub=1.srt", "C:\\x\\y.srt", "/a b/c%d.mkv"};
        for (String path : paths) {
            line("escape", esc(path), esc(BurnIn.escape(path)));
            for (double seek : new double[]{Double.NaN, 0.0, -3.0, 12.5, 1234.567891, 0.0000004, 5400.0415}) {
                line("textfilter", esc(path), bits(seek), esc(BurnIn.textFilter(Path.of(path), seek)));
            }
        }
        UUID id = new UUID(7, 9);
        for (Integer width : new Integer[]{null, 0, -5, 1920, 3840, 720}) {
            for (String chain : new String[]{"scale=1280:720", "format=nv12,hwupload,scale_vaapi=w=854:h=480"}) {
                BurnIn.Source source = new BurnIn.Source(id, true, 3, width);
                line("bitmapgraph", width == null ? "~" : width, esc(chain), esc(BurnIn.bitmapFilterGraph(source, chain)));
            }
        }
        for (VideoQuality q : VideoQuality.values()) {
            String label = BurnIn.label(q, id);
            String quality, stream;
            try { quality = BurnIn.qualityOf(label).name(); } catch (RuntimeException e) { quality = "ERR"; }
            try { stream = String.valueOf(BurnIn.streamIdOf(label)); } catch (RuntimeException e) { stream = "ERR"; }
            line("burnlabel", label, BurnIn.isBurnLabel(label), quality, stream);
        }
        for (String label : new String[]{"720p", "copy", "720p-burn-", "720p-burn-xyz", "nope-burn-" + id, "480p-burn-" + id + "-burn-" + id, ""}) {
            String quality, stream;
            try { quality = BurnIn.qualityOf(label).name(); } catch (RuntimeException e) { quality = "ERR"; }
            try { stream = String.valueOf(BurnIn.streamIdOf(label)); } catch (RuntimeException e) { stream = "ERR"; }
            line("burnlabel", esc(label), BurnIn.isBurnLabel(label), quality, stream);
        }
    }
}
