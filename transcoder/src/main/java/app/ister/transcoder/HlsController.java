package app.ister.transcoder;

import app.ister.core.enums.SubtitleFormat;
import app.ister.core.utils.SafeFilename;
import lombok.RequiredArgsConstructor;
import org.springframework.core.io.FileSystemResource;
import org.springframework.core.io.Resource;
import org.springframework.http.HttpHeaders;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;

import java.io.IOException;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.UUID;
import java.util.stream.Collectors;

@RestController
@RequiredArgsConstructor
public class HlsController {

    // RFC 8216 §4: the registered HLS type. ffmpeg's demuxer warns on anything
    // else ("mime type is not rfc8216 compliant"); hls.js and AVPlayer accept both.
    private static final String M3U8_CONTENT_TYPE = "application/vnd.apple.mpegurl";
    private static final String TS_CONTENT_TYPE = "video/MP2T";
    private static final String FMP4_CONTENT_TYPE = "video/iso.segment";
    private static final String VTT_CONTENT_TYPE = "text/vtt;charset=utf-8";
    private static final String CACHE_CONTROL_2H = "public, max-age=7200";

    private final HlsService hlsService;

    /**
     * @param direct    include the stream-copy (direct) quality variant (default: true)
     * @param transcode include the re-encoded 720p and 480p quality variants (default: true)
     * @param copyAudio give those re-encoded variants the audio as it is in the file instead of
     *                  AAC, for a player that passes Dolby or DTS sound on to a receiver
     *                  (default: false)
     * @param convertAudio give the stream-copy (direct) variant AAC audio instead of the audio as
     *                  it is in the file, for a player that shows the video untouched but cannot
     *                  decode the sound of the file (default: false)
     * @param convertAudioTo with {@code convertAudio}: {@code ac3} asks for Dolby Digital with the
     *                  channels of the source, up to 5.1, for a player that hands it to a receiver.
     *                  Only what has to be is converted: a track in AAC, MP3 or AC-3 stays as it
     *                  is. The audio group is then called {@code audio-ac3}, by which a player
     *                  tells it was understood. Without {@code direct} it is the sound of the
     *                  re-encoded variants. Anything else is AAC stereo (default)
     * @param fmp4      give the stream-copy (direct) video in fragmented MP4 instead of MPEG-TS,
     *                  where the video can be held that way: what Dolby Vision needs, and HEVC on
     *                  the players of Apple. Sound and re-encoded variants stay MPEG-TS
     *                  (default: false)
     * @param fmp4Audio give Dolby Digital Plus that is passed on as it is in fragmented MP4 too, for a
     *                  player that does not read it out of MPEG-TS, like hls.js. Its playlist is then
     *                  {@code stream_audio_<n>_fmp4.m3u8}. Other sound stays MPEG-TS (default: false)
     * @param maxHeight the most lines a re-encoded variant may have. The rule is 720; from 1080 on
     *                  there is a 1080p variant too, for a file that is larger than 720p. Costly on
     *                  the CPU, so only for a player that cannot play the video as it is and has the
     *                  screen for it
     * @param defaultAudio the id of the audio stream to start with: that one is {@code DEFAULT=YES}
     *                  and named in {@code CODECS}. The first one when it is left out, or when the
     *                  file has no such audio stream
     * @param burnSubtitle <b>last resort</b>: the id of a subtitle stream to draw into the picture,
     *                  for a player that can show neither the WebVTT/SRT renditions nor the bitmap
     *                  sprite sheets ({@code bsub_…}). The master then holds the re-encoded 720p
     *                  and 480p variants only and no subtitle renditions; {@code direct},
     *                  {@code transcode}, {@code convertAudio} and {@code fmp4} are ignored. Costly:
     *                  a full video encode per subtitle and quality, never the original picture,
     *                  nothing made ahead, a new encode on every change of subtitle. A player
     *                  that can draw subtitles itself must not use it. 400 when the stream is no
     *                  subtitle of this file, 409 when this server's FFmpeg cannot burn it in
     * @param token     stream token for authentication (appended to all URIs in the playlist)
     */
    @SuppressWarnings("java:S107") // one request parameter per stream setting
    @GetMapping("/hls/{mediaFileId}/master.m3u8")
    public ResponseEntity<String> getMasterPlaylist(
            @PathVariable UUID mediaFileId,
            @RequestParam(defaultValue = "true") boolean direct,
            @RequestParam(defaultValue = "true") boolean transcode,
            @RequestParam(defaultValue = "WEBVTT") SubtitleFormat subtitleFormat,
            @RequestParam(defaultValue = "false") boolean copyAudio,
            @RequestParam(defaultValue = "false") boolean convertAudio,
            @RequestParam(required = false) String convertAudioTo,
            @RequestParam(defaultValue = "false") boolean fmp4,
            @RequestParam(defaultValue = "false") boolean fmp4Audio,
            @RequestParam(required = false) Integer maxHeight,
            @RequestParam(required = false) UUID defaultAudio,
            @RequestParam(required = false) UUID burnSubtitle,
            @RequestParam(required = false) String token) throws IOException {
        String content = hlsService.getMasterPlaylist(mediaFileId, new MasterRequest(direct, transcode, subtitleFormat,
                copyAudio, convertAudio, MasterRequest.isAc3(convertAudioTo), fmp4, fmp4Audio,
                MasterRequest.isFullHd(maxHeight), burnSubtitle, defaultAudio));
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, M3U8_CONTENT_TYPE)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(appendTokenToUris(content, token));
    }

    @GetMapping("/hls/{mediaFileId}/{streamFilename:.+\\.m3u8}")
    public ResponseEntity<String> getStreamPlaylist(
            @PathVariable UUID mediaFileId,
            @PathVariable String streamFilename,
            @RequestParam(required = false) String token) throws IOException {
        String content = hlsService.getStreamPlaylist(mediaFileId, SafeFilename.require(streamFilename));
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, M3U8_CONTENT_TYPE)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(appendTokenToUris(content, token));
    }

    /**
     * Segments are returned as a {@link FileSystemResource} rather than an
     * {@code InputStreamResource} on purpose. Spring skips range handling for the latter
     * (see {@code AbstractMessageConverterMethodProcessor#isResourceType}), so the response
     * carried no {@code Accept-Ranges} header and answered every {@code Range} request with the
     * whole body.
     * <p>
     * ffmpeg reads that as a non-seekable connection — it only clears {@code is_streamed} when it
     * sees {@code Accept-Ranges: bytes}, a known length is not enough. Reconnecting after a
     * network error mid-segment then restarts the segment at offset <em>0</em> instead of the
     * current one ({@code http_read_stream}: {@code target = h->is_streamed ? 0 : s->off}) and
     * feeds those bytes to the demuxer a second time. The picture jumps back a few seconds and
     * replays while the audio rendition, on its own connection, runs on undisturbed.
     * <p>
     * With a real file resource Spring advertises {@code Accept-Ranges: bytes} and serves 206
     * responses, so a reconnect resumes where it left off.
     */
    @GetMapping("/hls/{mediaFileId}/{segmentFilename:.+\\.ts}")
    public ResponseEntity<Resource> getTsSegment(
            @PathVariable UUID mediaFileId,
            @PathVariable String segmentFilename) throws IOException {
        SafeFilename.require(segmentFilename);
        Path filePath;
        if (segmentFilename.startsWith("seg_video_")) {
            filePath = hlsService.getVideoSegment(mediaFileId, segmentFilename);
        } else {
            filePath = hlsService.getAudioSegment(mediaFileId, segmentFilename);
        }
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, TS_CONTENT_TYPE)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(filePath));
    }

    /** A segment in fragmented MP4; a file resource for the reason given above. */
    @GetMapping("/hls/{mediaFileId}/{segmentFilename:seg_(?:video|audio)_.+\\.m4s}")
    public ResponseEntity<Resource> getFmp4Segment(
            @PathVariable UUID mediaFileId,
            @PathVariable String segmentFilename) throws IOException {
        SafeFilename.require(segmentFilename);
        Path filePath = segmentFilename.startsWith("seg_video_")
                ? hlsService.getVideoSegment(mediaFileId, segmentFilename)
                : hlsService.getAudioSegment(mediaFileId, segmentFilename);
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, FMP4_CONTENT_TYPE)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(filePath));
    }

    /** The initialization segment the playlist of the copied video in fragmented MP4 names in its {@code EXT-X-MAP}. */
    @GetMapping("/hls/{mediaFileId}/" + HlsPlaylistBuilder.FMP4_INIT)
    public ResponseEntity<Resource> getFmp4Init(@PathVariable UUID mediaFileId) throws IOException {
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, "video/mp4")
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(hlsService.getFmp4Init(mediaFileId)));
    }

    /** The same for an audio stream in fragmented MP4. */
    @GetMapping("/hls/{mediaFileId}/seg_audio_{streamIndex:\\d+}_" + HlsPlaylistBuilder.FMP4_LABEL + "_"
            + HlsPlaylistBuilder.FMP4_INIT_SUFFIX)
    public ResponseEntity<Resource> getFmp4AudioInit(@PathVariable UUID mediaFileId,
                                                     @PathVariable int streamIndex) throws IOException {
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, "audio/mp4")
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(hlsService.getFmp4AudioInit(mediaFileId, streamIndex)));
    }

    @GetMapping("/hls/{mediaFileId}/{segmentFilename:.+\\.vtt}")
    public ResponseEntity<String> getVttSegment(
            @PathVariable UUID mediaFileId,
            @PathVariable String segmentFilename) throws IOException {
        String content = hlsService.getSubtitleSegment(mediaFileId, SafeFilename.require(segmentFilename));
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, VTT_CONTENT_TYPE)
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(content);
    }

    @GetMapping("/hls/{mediaFileId}/{filename:.+\\.srt}")
    public ResponseEntity<Resource> getSrtSubtitle(
            @PathVariable UUID mediaFileId,
            @PathVariable String filename) throws IOException {
        Path filePath = hlsService.getSrtSubtitle(mediaFileId, SafeFilename.require(filename));
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, "application/x-subrip")
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(filePath));
    }

    /**
     * Bitmap subtitles (PGS/VobSub) for the player's own overlay: the cue index
     * {@code bsub_{streamId}.json} and the sprite sheets it names.
     */
    @GetMapping("/hls/{mediaFileId}/{filename:bsub_.+\\.(?:json|png)}")
    public ResponseEntity<Resource> getBitmapSubtitleFile(
            @PathVariable UUID mediaFileId,
            @PathVariable String filename) throws IOException {
        Path filePath = hlsService.getBitmapSubtitleFile(mediaFileId, SafeFilename.require(filename));
        return ResponseEntity.ok()
                .header(HttpHeaders.CONTENT_TYPE, filename.endsWith(".png") ? "image/png" : "application/json")
                .header(HttpHeaders.CACHE_CONTROL, CACHE_CONTROL_2H)
                .body(new FileSystemResource(filePath));
    }

    /**
     * Appends {@code ?token=<token>} to every URI in an M3U8 playlist:
     * - Standalone URI lines (segment filenames)
     * - {@code URI="..."} attributes embedded in #EXT-X-MEDIA tags
     * The cached playlist on disk stays clean; the token is only injected in the HTTP response.
     */
    private String appendTokenToUris(String content, String token) {
        if (token == null || token.isBlank()) {
            return content;
        }
        return Arrays.stream(content.split("\n"))
                .map(line -> {
                    if (line.isBlank()) return line;
                    if (line.startsWith("#")) {
                        // Inject token into URI="..." attributes (e.g. EXT-X-MEDIA, EXT-X-SESSION-DATA)
                        return line.replaceAll("URI=\"([^\"]+)\"", "URI=\"$1?token=" + token + "\"");
                    }
                    // Standalone segment/playlist filename
                    return line + "?token=" + token;
                })
                .collect(Collectors.joining("\n"));
    }
}
