---
description: "How Ister's FFmpeg-based HLS transcoding works: lazy segments, continuous passes that can begin at any segment, background pre-transcoding and multi-node segment uploads."
---

# Transcoding

Streaming is HLS, produced by FFmpeg (via Jaffree) in the transcoder module. `HlsService` +
`HlsTranscodeService` coordinate playlist building and the FFmpeg processes. See the [transcode-flow
diagram](../diagrams/transcode-flow.md); three triggers feed the same queue: interactive playback,
the periodic pre-transcode task, and the play-queue prefetch.

## Playlists up-front, segments lazy

A `GET .../master.m3u8` cache miss sends `TRANSCODE_REQUESTED`; `HandleTranscodeRequested` →
`generateAllPlaylists` writes the master and per-stream `.m3u8` files to `tmpDir/{mediaFileId}/`,
while the HTTP thread polls until they exist. Segments are only produced when asked for: a `.ts`
request for a segment that does not exist sends `TRANSCODE_PASS_REQUESTED` — for a pass that begins
at that segment, unless a running pass is about to get there (see the request side, below).

A waiting viewer re-sends its `TRANSCODE_REQUESTED` after half the timeout. While the first one is
still being worked on (the first keyframe scan of a big file without a usable index takes minutes), such a duplicate is
dropped at once instead of waiting on a second listener thread: the consumers of the transcode
queues are shared by all files, so duplicates that wait would stall every other playback start. A
stream playlist is put in place under a per-file lock that looks again whether it is current, so two
threads that built the same playlist never take each other's result for an older generation.

## Continuous passes, from any segment

A quality level is produced by **continuous FFmpeg passes** (`-f segment -segment_times`), never by
one process per segment: an encoder that is restarted for every segment resets its timestamps, and
for AAC that is ~21 ms of drift at every boundary. What a pass does not have to do is start at the
beginning of the file. A viewer who resumes at minute sixty gets a pass that **begins at that
segment**; the segments it writes are the same files a pass from zero would have written, so two
viewers at different positions still share them.

That equality is the whole design, and `SeekRecipe` is where it is made. Every pass obeys one rule:
*segment `i` begins at the first packet at or after `grid[i]` minus 50 ms, in the source's own
timeline, and no pass shifts its timestamps.* Three properties of FFmpeg shape the arguments:

- `-segment_times` is measured from the first packet the muxer is given, not from zero, so every
  list is `grid[i] − firstWritten`.
- With `-ss` before the input FFmpeg rebases timestamps to the seek point; `-initial_offset` puts
  them back, and for a stream copy `-copypriorss 0` drops what the demuxer returns before the seek
  point. Both muxers are told `avoid_negative_ts=disabled`: left alone, FFmpeg moves each stream by
  a different amount (the reorder delay of the video, the priming of the audio), which used to
  leave a copied video with B-frames ~80 ms behind its audio.
- The AAC encoder puts its frames on a 1024-sample grid counted from where decoding began. A pass
  from halfway therefore starts decoding *on that grid*, two frames early, and lets the priming
  packet and those warm-up frames fall into a throwaway segment `k−1` that is never delivered.

`HlsSeekPassFfmpegTest` runs the real FFmpeg and compares, packet by packet, a pass from halfway
with one from zero — re-encoded and copied video, re-encoded and copied audio, audio that starts
later than the video, AAC in MP4. `HlsRangePlaybackFfmpegTest` drives the whole chain as a player
would. Three guards keep the recipes away from where they were not established:

- **FFmpeg 9 or newer.** On 6.1 a re-encoded video pass from halfway sits 37 ms beside the pass
  from zero. The server therefore **does not start** on an older (or unidentifiable) FFmpeg:
  `FfmpegVersionGuard` (core) fails the application context with a message naming the version it
  found. `FFMPEG_VERSION_CHECK=false` starts it anyway, and every pass then begins at zero, as
  before; that is for CI on a distribution FFmpeg. Both images ship Fedora's FFmpeg; the CI job `transcoder-ffmpeg` runs the
  transcoder tests on it and fails if the seek tests skip.
- **Only files that can be entered halfway** (`HlsTranscodeService.isSeekable`): Matroska/WebM or
  the MP4 family, container and video starting at zero, every audio track starting inside the first
  segment. An MPEG-TS source, for one, keeps its pass from zero. The stream playlists carry the
  verdict as `#EXT-X-ISTER-SEEK:1`, so the node that serves a viewer knows it without probing.
- **Every pass checks itself.** The first segment a pass delivers must start where its recipe said
  (±2 ms). If not, the pass fails, the file is marked `legacy_timing`, its segments are removed and
  it is produced from zero from then on.

`app.ister.transcoder.hls.seek-start` switches the behaviour: `all` (default), `video` (audio
always starts at zero) or `off`.

### Work directory and delivery

A pass writes into its own `tmp/{id}/.pass-{uuid}/` (`PassWorkDir`). FFmpeg closes segment `i`
before it opens `i+1`, so the moment `i+1` appears, `i` is moved — atomically — next to the
playlists. A file in the cache directory is therefore always whole: nothing infers from a file size
that stopped changing whether FFmpeg is done with it. A stopped or crashed pass leaves no half
segment behind, an existing segment is never overwritten, and a pass stops as soon as the next
segment is already there, belongs to another running pass, or lies beyond the range it was asked
for. Leftover work directories are removed at startup.

This includes the `copy` (direct-play) qualities: video is stream-copied and cut on the same grid
the playlists advertise (see the next section for where that grid stops), and copy audio keeps any MPEG-TS-native codec (AAC, MP3,
AC-3, E-AC-3, DTS including DTS-HD, TrueHD) untouched, falling back to AAC only for codecs MPEG-TS cannot carry. A player
that hands Dolby or DTS sound to a receiver needs it that way, also when the video has to be
re-encoded: with `copyAudio=true` on `master.m3u8` the 720p and 480p variants point at the copy
audio group instead of the AAC one. The other way round, a player that shows the video as it is
but cannot decode the sound of the file (DTS on an Apple device) asks for `convertAudio=true`:
the copy variant then points at the AAC group, so the picture keeps its resolution and only the
sound is converted. TrueHD can only be entered on its sync packets, a few
milliseconds apart, so a copy pass that starts halfway begins on one of those. Copy audio
used to be advertised as a single whole-file segment generated on demand; on long files that
blocked the first request for minutes and starved the client's audio stream while video segments
raced ahead. Video passes also set `omit_video_pes_length=0`: without explicit PES lengths the
final PES packet of every segment is unbounded, and a client reading segments back to back flags
it corrupt on each boundary — a decode hiccup every few seconds.

### What the master playlist says a variant holds

A player decides from the master playlist whether it can play a variant, before it asks for a
segment. The copy variant therefore names what the analysis stored for the file
(`HlsCodecs`, [chapter 2](02-scanning-and-analysis.md#video-format)): `CODECS` with the video as
it is (`avc1.640029`, `hvc1.2.4.L153.B0`, `mp4v.61` for the MPEG-2 of a DVD rip) and the sound a
player starts with, `FRAME-RATE`, `VIDEO-RANGE` (`SDR`, `PQ`, `HLG`), and `SUPPLEMENTAL-CODECS`
for the Dolby Vision that lies over a picture every player can show (profile 8). The 720p and
480p variants name H.264 and AAC, which is what they are encoded as. A player that cannot decode
the file passes the copy variant over for those, where it used to try it and fail: until master
generation 4 every variant was called `avc1.640028,mp4a.40.2`.

Three limits are deliberate. Only one audio stream is named, the first or the one asked for with
`defaultAudio`: a file commonly holds a
lossless track beside one every device plays, and a player drops a variant as a whole on the
first codec it does not know. A codec without an agreed name leaves `CODECS` out, so the player
finds out from the stream. And a file analyzed before the format was stored names its codec with
the usual profile, without range and frame rate, until the scan has read them.

### Sound for a television and its receiver

The browser of a television plays Dolby sound and hands it to the receiver, but it plays neither
DTS nor TrueHD, and the player in the page (hls.js) reads only AAC, MP3 and AC-3 out of MPEG-TS.
Three parameters of `master.m3u8` are for such a player:

- **`convertAudio=true&convertAudioTo=ac3`**: the copy variant points at the group `audio-ac3`,
  in which only what has to be is converted. AAC, MP3 and AC-3 tracks stay as they are
  (`stream_audio_<n>_copy`), every other one becomes Dolby Digital at 640 kbit/s
  (`stream_audio_<n>_ac3`) with the channels it has: stereo stays stereo, 7.1 becomes 5.1. A server
  from before this ignores `convertAudioTo` and answers with `audio-192k`, by which a player tells
  the two apart. Beside a copy variant the re-encoded ones keep AAC.
- **`fmp4Audio=true`**: Dolby Digital Plus (and the Atmos in it) that is passed on as it is comes in
  fragmented MP4, the only form hls.js reads it in: `stream_audio_<n>_fmp4.m3u8`, with
  `seg_audio_<n>_fmp4_init.mp4` as its `EXT-X-MAP`. Other sound stays MPEG-TS. As for the video
  below, only a file that can be entered halfway is given this way. Together with
  `convertAudioTo=ac3` the track is not converted.
- **`defaultAudio=<stream id>`**: the rendition that is `DEFAULT=YES`, and the sound `CODECS` names.
  An id the file has no audio stream for is ignored, and the first track is the default.

An AC-3 pass may begin halfway like an AAC one, on the encoder's own grid of 1536 samples
(`SeekRecipe.ac3Encode`).

### A player that cannot show the video as it is

Such a player asks for `direct=false&transcode=true`, and may still ask for as much of the file as
it plays:

- **`maxHeight=1080`** adds a 1080p variant (5 Mbit/s) above the 720p one, for a file that is larger
  than 720p. It is never there unasked, never made ahead, and not for a burned-in subtitle: on the
  CPU it costs about twice what 720p does. A server from before this ignores it and stops at 720p.
- **`convertAudio=true&convertAudioTo=ac3`** without `direct` gives the re-encoded variants the group
  `audio-ac3` described above, so that a film in a video format the player lacks keeps its surround
  sound.

A picture in HDR (`smpte2084` or `arib-std-b67`) is tone mapped to BT.709 when it is re-encoded
(`ToneMap`): the variants are 8-bit H.264, which a player shows as an ordinary picture, and
untouched the colours of HDR come out washed out. FFmpeg does this on the CPU, after scaling down,
with the `zscale` and `tonemap` filters; with `nvdec` the decoding and the scaling stay on the GPU.
Without those filters the picture is as it was before, and the log says so. The picture of Dolby
Vision profile 5 is not mapped: it has colours of its own, that only a decoder of Dolby Vision reads.

### The copied video in fragmented MP4

MPEG-TS has no agreed place for what Dolby Vision tells with each picture nor for AV1 and VP9 at
all, and the players of Apple take HEVC in fragmented MP4 only. With `fmp4=true` on `master.m3u8` the copy variant
points at `stream_video_fmp4.m3u8`: the same video, on the same grid, as
`seg_video_fmp4_NNNNN.m4s` behind one initialization segment (`seg_video_fmp4_init.mp4`, the
`EXT-X-MAP` of the playlist). The sound and the re-encoded variants stay MPEG-TS. It is given
for H.264, HEVC, AV1 and VP9 in a file that can be entered halfway; any other file answers with the
MPEG-TS copy, as does a server that does not know the parameter. Of AV1 and VP9 no player reads
that copy, so whoever asks has to see `stream_video_fmp4.m3u8` in the answer, and otherwise ask for
converted video. AV1 with Dolby Vision over no ordinary picture is never given this way.

- **One timeline.** The MPEG-TS muxer delays every timestamp by 1.4 seconds; the MP4 pass adds
  the same (`-initial_offset`), writes no edit list and lets each fragment say where it lies
  (`frag_discont`), so a picture sits at the very moment it has in MPEG-TS and plays beside the
  MPEG-TS audio renditions. `HlsFmp4PassFfmpegTest` holds the two against each other.
- **Segments without a header.** FFmpeg's segment muxer writes every segment as a file of its
  own, `ftyp` and `moov` included. `PassWorkDir` delivers a segment from its first `moof` on, so
  a pass from halfway writes byte for byte what a pass from zero writes.
- **The header does not wait for a pass.** A player asks for the initialization segment before
  its first segment; it is made on the spot from the first picture of the file, so it never sets
  a pass going at the wrong place.
- **`hvc1`, unless the file cannot.** `hvc1` (and `dvh1` for Dolby Vision profile 5) promise the
  parameter sets in the header. A file that keeps them with its pictures only — a remux of a
  stream — gets `hev1` (`dvhe`), for header and pass alike.

Scheduled pre-transcoding does not produce this rendition; it is written when a player asks.

## The grid stops where the stream stops

The cut grid comes from the video keyframes, but each stream ends somewhere else. The segment muxer
cuts at the first keyframe at or after each requested time, so a cut with nothing left to cut at
produces no file — and a playlist that advertised it was promising something no request could ever be
answered with. Two shapes occur in practice: audio commonly ends before the container does (ordinary
in mkv), and the last cut of a video copy can land on the very last keyframe, where whether it still
splits depends on timestamp rounding and the cut tolerance.

Trimming such a boundary costs nothing. The grid feeds the FFmpeg pass as well as the playlist, so
the segment is not orphaned — the previous one runs to the end of the stream instead, and a packet
count over a trimmed grid shows every packet of the source still present.

`SegmentGrid` is therefore built per stream and per role: `HlsTranscodeService.gridFor` measures
where that stream ends — the video packet scan reports both the last keyframe (for a copy) and the
end of the last packet (for a re-encode), and the audio streams together get one extra ffprobe that
reads only the final 30 seconds through `-read_intervals`. That probe, like the one that looks up
the packet a halfway audio copy begins on, reads **every** stream and filters on `stream_index`: with
`-select_streams` ffprobe discards the video stream, and a Matroska file can only be seeked in by
its video index — the "seek" then reads the file from its first byte (nine minutes per audio stream
on a 74 GB film). Both probes are stopped after `seek-probe-timeout-ms` (default 30 s). Boundaries that would leave less than a quarter of a second
are dropped, and the last `#EXTINF` follows the measured end rather than the container duration. A
probe that cannot measure falls back to the container duration and trims nothing, so a failing probe
can never shorten a playlist. Remote inputs are never probed this way: they are read over
`/mediaFile/{id}/download`, which serves no byte ranges, so a seeking probe would degrade into
streaming the whole file across the network.

The playlist and the pass both go through `gridFor` with the same arguments, so what is advertised
and what is produced cannot drift apart. As a net for the cases the measurement cannot reach, the
segments a finished pass produced are counted before its done marker is written and the playlist is
cut back to them; that also repairs cache directories written before this existed. A segment a
completed pass never wrote answers 404, not 503 — it is not coming back, and "try again" made
clients retry for hours.

The visible consequence: for such a file the playlist can end a fraction of a second, and for audio a
second or so, before the container duration says. No media is lost — the final segment carries it —
only the advertised duration is now the honest one.

A scan of every video packet takes as long as reading the file: minutes for a film on a network
mount, nine of them for a 74 GB one. So for a **Matroska file on local storage** the grid comes
from the file's own index first (`FfprobeService.cueVideoTiming`): `mkvextract` reads the **Cues**
of the video track in a fraction of a second, and one FFprobe with a handful of read intervals adds
what the Cues do not tell — the first keyframe, the last keyframe and the end of the last packet —
and looks up the last cue and three in between to check that they are keyframes of the first video
stream as FFmpeg times it. The Cues need not name every keyframe, so such a grid can cut in other
places than a packet scan would; a segment begins on a keyframe either way. Whatever does not hold
up means the packet scan as before: no `mkvextract` (`app.ister.server.mkvextract`), another
container, a remote or S3 input, no Cues, Cues more than 15 s apart or ending more than 60 s before
the file does, a cue that is no keyframe. Because the two can differ, a file whose stream playlists
are already in the tmp dir without a stored grid keeps the packet scan.

Either way the answer is kept: `media_file_keyframe_grid` (V56) holds it per media file, tied to the
file's size, and `KeyframeGridStore` reads it back before FFprobe is asked. It is a cache: an
unreachable database or a row of a replaced file means "scan". Playlists written by an older
generation (`#EXT-X-ISTER-GRID`) are regenerated, and the segments written for them are removed
first — generation 3 stopped shifting timestamps, and a rendition must not mix both timelines.

## Concurrency

`transcodeExecutor` is a fixed pool sized by `app.ister.transcoder.hls.max-concurrent-passes`
(default 4), additionally bounded by the `concurrentFileSlots`
semaphore (`max-concurrent-files`, default 2). A pass holds a thread for the entire file duration.
Pre-transcoding competes for the same pool, so it is easy to starve interactive playback — which is
why background work is throttled and preemptible (below).

An interactive pass that **copies** its stream (`video_copy`, `video_fmp4`, `audio_<n>_copy`) does
not take a thread of that pool: it runs on `copyExecutor`, which is unbounded but for the file
slots. A copy costs next to no CPU, and the copied video a viewer waits for must not queue behind
the encodes of renditions a player merely opened. Background copies stay in the bounded pool, where
their budget holds them back.

### The request side: waiting without holding anything

A playlist or segment request that arrives before the transcoder has produced the file parks in
a poll loop for up to `master-playlist-timeout-ms` / `segment-timeout-ms`.

For a segment, `HlsService.segmentOrWait` also decides what it waits *for*. `RangePlanner` (one per
rendition) sees only which segments exist and which passes this node knows of, and measures how
fast those advance by watching their segments arrive — the same evidence whether the pass runs in
this process, on a helper or on another node. If the nearest pass below the requested segment will
be there within `seek-wait-seconds` (default 8), the request waits; otherwise it asks for a pass
over `[requested segment, next existing segment)`. The decision is retaken every two seconds, so a
pass that died or stopped just short is replaced. A pass whose viewer has moved on — no request for
its stretch for 15 s while another pass of the rendition is being asked for — stops itself.

Two things keep the waiting cheap:

- **No database connection during the wait.** `HlsService` reads its entities in short read-only
  transactions and hands plain values to the loops, and the HLS paths (plus the node-to-node
  `/mediaFile/{id}/download` streams) are excluded from open-in-view in `OpenInViewConfig`.
  With the default open-in-view wiring the request's Hibernate session, and with it a pooled JDBC
  connection, lived until the response was written, so every waiting player cost one of the pool's
  connections. `HlsWaitConnectionIntegrationTest` samples the Hikari pool during such a wait and
  fails if a connection is held.
- **No platform thread either.** `spring.threads.virtual.enabled` is on (`core.yaml`, fixed when
  the native image is built because it drives bean conditions): Tomcat,
  the RabbitMQ listeners and the schedulers run on virtual threads, so a parked request is a
  parked continuation rather than one of Tomcat's 200 threads. Java 25 does not pin a virtual
  thread inside `synchronized`, so the monitors the transcoder holds around ffmpeg runs need no
  special treatment. One thing virtual threads must not change: with them enabled Spring Boot
  would run every GraphQL resolver on the application task executor, off the request thread
  and therefore without its open-in-view session. `GraphQlControllerConfig` (api) defines the
  controller configurer without that executor, so resolvers keep running on the request thread.
  A second rule follows from the native image: GraalVM's virtual-thread poller can leave a blocking
  socket read parked for its whole timeout although the data has arrived (oracle/graal #13787), so
  every outgoing HTTP call, the JWKS fetch of Spring Security included, goes through the JDK HTTP
  client (`JdkHttpClients` in core), which does its I/O on its own platform thread.

### A pass stops for its viewer

An interactive pass does not run to the end of its file regardless. `ViewerDemand` gives every such
pass three reasons to stop, each with its own setting under `app.ister.transcoder.hls`:

| Setting | Default | The pass stops when |
|---|---|---|
| `max-lead-seconds` | 600 | it is this far (in media time) ahead of the furthest viewer |
| `idle-stop-seconds` | 30 | there has been no sign of a viewer for this long |
| `pause-stop-seconds` | 600 | its viewer has been paused for this long (after which `idle-stop-seconds` runs) |

There is a fourth, without a setting: a rendition of which **no more than two segments next to
each other were asked for** was only opened, not played, and its pass stops 30 s of media past
them (`ViewerDemand.PROBE_LEAD_SECONDS`), whoever watches the file. FFmpeg's HLS demuxer, and so
mpv, reads the first segment of *every* rendition a master playlist names, and already asks for
the second, before it plays one of them; those passes used to run on for `max-lead-seconds` each and kept the rendition that is played
waiting for a thread. A player that does go on with the rendition has half a minute to play while
the look-ahead (below) starts the next stretch. It is off when `max-lead-seconds` is 0, because
then nothing looks ahead.

A value of 0 switches that reason off. Two things count as a sign of a viewer: a **playback
session** that has the media file open (the `updatePlayQueue` heartbeats, known on every node
through the status fan-out, with the viewer's position), and a **segment request** on the node that
serves the viewer. A session ends 60 s after its last heartbeat, or at once when the player calls
the `endPlayback(playQueueId)` mutation as it closes — that is what makes clicking away free the
CPU within half a minute. A node that has seen neither for a pass (it transcodes for a viewer of
another node whose player sends no heartbeats) cannot tell a viewer from none and lets the pass
run, as before.

Stopping never loses anything: the segments that were written stay, and a pass can begin at any
segment. To keep a viewer from running into the end of what a held-back pass wrote, the request
side looks ahead: with every segment it serves, `HlsService.lookAhead` plans the first missing
segment within half of `max-lead-seconds` as if it had been asked for, giving a pass that is already
on its way the time the viewer needs to get there. Only passes that can be entered halfway
(`#EXT-X-ISTER-SEEK`) are stopped this way; background (pre-transcode) passes have no viewer and are
stopped by preemption only.

## Pre-transcoding and background priority

`PRE_TRANSCODE_RECENTLY_WATCHED` (per disk, every 15 minutes) reads the continue-watching entries
([chapter 5](05-continue-watching-and-status.md)) — exactly the items users will play next, plus the
episode after, so autoplay never stalls — and sends `TRANSCODE_REQUESTED` with `preTranscode=true`.
Files without analyzed streams are first sent back through `MEDIA_FILE_FOUND`.

Pre-transcode passes are narrowed by `PassFilter` from the settings of the users who pulled the file
in: only audio streams in a preferred language (`user_settings.preferred_audio_languages`, falling
back to `app.ister.languages`) and only video variants up to `max_video_height`. It never produces
the 64k audio bitrate — `HlsPlaylistBuilder` folds that group into 192k, so no master playlist ever
references it. Interactive playback uses `PassFilter.none()`: it must be able to serve any track a
player asks for, and starts passes lazily anyway. A finished background pass pulls in the next
pending pass of the same file; otherwise a budget-dropped pass would wait for the next pre-transcode
cycle.

A pre-transcode also knows where the viewer left off: `PreTranscodeTarget.resumeMilliseconds` (the
latest unfinished watch status of the users that pulled the file in) travels in
`TranscodeRequestedData`, and the passes begin at the segment holding that position. The part the
viewer is about to watch is done first; what lies before it is filled in afterwards.

Background passes (`background=true`) run only on spare capacity (`max-background-files`,
`max-background-passes`) and are **preempted** — FFmpeg stopped, the event discarded; the
scheduler/prefetch will resend — as soon as interactive playback needs a slot or thread. Background
FFmpeg additionally runs under OS niceness (`app.ister.server.background-nice`, default 10, 0 = off; the same `BackgroundFfmpeg` wrapper serves the analysis handlers in disk) via a wrapper
script generated at startup, falling back to normal priority when `nice` is missing. A rendition
gets its `done_<segmentPrefix>` marker when every segment its playlist lists exists, whichever
passes wrote them; only that marker (not the mere presence of segments) lets a later pre-transcode
skip it. Only a pass that ran to the end of the file may shorten a playlist — a rendition assembled
from several passes has holes that are simply not written yet. The marker is also what keeps the in-memory record of a
finished pass honest: a re-analysis wipes the cache dir from the disk module, which cannot reach
that record, so a completed pass whose marker is gone is forgotten and restarted on the next
segment request instead of answering "segment not produced" until a restart.

## Crop detection and transcoding

File analysis detects baked-in black bars and stores the crop rectangle on the video's
`MediaFileStreamEntity` ([chapter 2](02-scanning-and-analysis.md)). The transcoder
**deliberately does not** apply it: no FFmpeg pass adds a crop filter, and streams are
transcoded with the bars intact. Cropping is the client's job — the player reads the rectangle
from the GraphQL crop fields, scales it to the decoded dimensions of whatever it is playing
(direct play or any HLS variant, which may be downscaled) and applies it as mpv `video-crop`.

That split avoids three server-side problems at once: the COPY variant (`-c:v copy`) can never
be filtered, so a server-side crop would make ABR switches between COPY and a transcoded
variant jump in framing; a server-side crop without a matching client contract would be applied
twice; and the advertised `RESOLUTION` values in the master playlist would have to be recomputed
per variant. The known limitation of the client-side design is the web player, which has no mpv
and shows the bars — the only place a server-side crop would ever add value.

## Bitmap subtitles

Blu-ray (PGS) and DVD (VobSub) subtitles are pictures, not text. They are never OCR'd, and
burned in only for a player that asks for that as its last resort
([below](#burned-in-subtitles-last-resort)): the server hands the pictures themselves to the player, which draws them in an
overlay above the video. Switching or changing a subtitle therefore never touches a transcoded
segment, and what the viewer sees is exactly what the disc shipped.

`HlsBitmapSubtitleService` produces, per bitmap stream, a cue index plus a few sprite sheets in
the file's transcode tmp dir:

- `bsub_{streamId}.json` — `{version, width, height, sheets[], cues[]}`; a cue is
  `{s, e, x, y, w, h, sheet, sx, sy, forced}`: start/end in milliseconds, position and size on
  the `width`×`height` subtitle canvas, and the sprite's corner inside sheet number `sheet`.
- `bsub_{streamId}_{NN}.png` — RGBA sheets, shelf-packed in display order (height capped at
  2048 px), so a player only ever needs the sheet around the playhead.
- `bsub_{streamId}.gen` — generation marker (`BITMAP_GENERATION`); bump it when the parsers or
  the format change and stale artifacts are regenerated on the next request.

Generation is **lazy and cheap**. FFmpeg decodes nothing: one run copies the packets of *all*
bitmap streams of the file out (`-c:s copy`, PGS as `.sup`, VobSub as `.mks` → `mkvextract` →
`.idx`/`.sub`), and the pure-Java `PgsParser`/`VobSubParser` in `transcoder/.../bitmapsub/` do
the rest — a few seconds for a 40-minute Blu-ray episode, dominated by reading the container
once. `PngEncoder` writes the sheets by hand (`Deflater` + CRC32): ImageIO's PNG writer has no
JNI hints in the native image, and nothing here needs AWT. Generation is kicked off in the
background (a virtual thread, not a transcode slot) when the playlists of a file are
pre-generated, and the `GET /hls/{mediaFileId}/bsub_…` endpoints generate on a miss, under a
per-file lock. With a shared tmp store the artifacts are published there and read through like
segments. Because they live in the tmp dir they age out with the rest of the transcode cache —
no database row, no cache-directory file.

Cue times are **raw**: they sit on the same zero-based timeline as the player's position, since
the packet copy rebases to the container start just like the transcode passes do. The
`SUBTITLE_OFFSET_MS` shift of the WebVTT/SRT renditions compensates an MPEG-TS muxer detail and
does not apply here. `dvb_subtitle` has no parser and is not served this way.

## Burned-in subtitles (last resort)

**A client should not use this.** A subtitle belongs in the player: text as WebVTT/SRT, pictures
as the sprite sheets above. Burning in exists only for a player that can do neither — a
television that plays a bare HLS URL, a cast target, a third-party app — and it is the most
expensive way to show a subtitle the server has:

- the video is **encoded in full, once per subtitle and per quality**; nothing is shared with
  the ordinary renditions or with another subtitle of the same film;
- the copied video cannot take part (a stream copy is never filtered), so the viewer gets
  **720p or 480p H.264 at most** — never the original picture, 4K, HDR or Dolby Vision;
- picking another subtitle, or switching it off, **starts a new encode** and a new playback;
- **nothing is made ahead of time**: pre-transcoding and play-queue prefetch never produce a
  burned-in rendition, so every start waits for the encoder;
- every such viewer holds one of the four pass threads and a file slot for as long as they
  watch, on the CPU even on a server with hardware decoding.

The order a client should try: (1) the `SUBTITLES` renditions of the master playlist or the
side-loaded `sub_{id}.srt`, (2) `bsub_{streamId}.json` + sprite sheets in an overlay of its own,
(3) only then `burnSubtitle`.

A client asks with `GET /hls/{mediaFileId}/master.m3u8?burnSubtitle=<subtitle stream id>`. That
master holds the re-encoded variants only (`direct`, `transcode`, `convertAudio` and `fmp4` are
ignored, `copyAudio` still applies), no `SUBTITLES` group, and the tag
`#EXT-X-ISTER-BURN-IN:<streamId>`. 400 when the stream is not a subtitle of that file, 409 when
the server's FFmpeg cannot draw it. `getServerInfo { burnInTextSubtitles burnInBitmapSubtitles }`
tells a client beforehand. There is no switch: burning in comes with the re-encoded variants,
as far as the FFmpeg build goes (text needs the `subtitles` filter, i.e. libass, plus a font —
both images ship fontconfig and Noto Sans; pictures need only `overlay`).

A burned-in rendition is an ordinary re-encoded rendition under a label of its own,
`720p-burn-<streamId>` (`BurnIn`): `stream_video_720p-burn-<id>.m3u8`,
`seg_video_720p-burn-<id>_NNNNN.ts`, pass key `<mediaFileId>_video_720p-burn-<id>`. The label
holds no underscore, because segment names are split on those. Grid, work directory, range
passes, `ViewerDemand`, uploads to another node and the tmp cleanup therefore treat it like any
other rendition, and it plays beside the ordinary audio renditions. A node that predates this
does not know the label and dead-letters the pass request: upgrade helpers with the owner.

What the pass does differs per kind (`HlsTranscodeService.addBurnInVideo`):

- **Text** (SRT, ASS/SSA, mov_text, an external `.srt`) is rendered by libass in the filter
  chain, at the resolution of the source and then scaled down with it. The subtitle stream is
  first copied out of the source into `burn_{streamId}.mkv` in the tmp dir — once, nothing
  decoded, **with the fonts the file carries**, so ASS styling, positions and typefaces
  survive. (Handing the source itself to the filter would make every pass read the whole film
  before its first picture.) An external SRT is copied to `burn_{streamId}.srt`: its own path
  may hold anything a filter graph trips over. An SRT that was *extracted* from an embedded
  ASS/SSA stream stands for that stream (`BurnIn.resolve`): the player only knows the SRT,
  the embedded stream has the styling. The first start of such a rendition takes as long as
  reading the file once.
- **Pictures** (PGS, VobSub, DVB) are a second input of a filter graph: the subtitle stream of
  the source the pass reads anyway is overlaid on the video (`overlay`), its canvas brought to
  the width of the video and centred. Nothing is extracted.

Both run on frames in system memory: VAAPI keeps its `format=nv12,hwupload` at the end of the
chain, NVDEC decodes in software for these passes (`HardwareAccel.softwareInputArgs` /
`softwareScaleFilter`).

**Passes that begin halfway** keep the recipe of `SeekRecipe` untouched. With `-ss` the pictures
reach the filter with the clock at zero while the subtitle counts from the start of the film,
so for text the chain is `setpts=PTS+round(seek/TB),subtitles=…,setpts=PTS-round(seek/TB)`: a
whole number of ticks forward and back, every picture leaves with the timestamp it came in
with. For pictures one thing is lost: a subtitle that was **already on screen** where the pass
begins is not known to it and is missing until the next one appears — the same as in any player
after a seek, but here it stays in that segment for whoever watches it next.
`HlsBurnInFfmpegTest` proves all of this on the real FFmpeg (subtitle in the picture at the
right time, same packet times as the pass from zero); never change these filters without it.

## Retention

Two separate sweeps clean the transcode cache, steered by different properties:

- **`HlsTranscodeService.cleanupOldFiles`** runs every 15 minutes. It removes a cache dir only when
  every file in it has been untouched for `app.ister.transcoder.hls.cache-retention-hours` (default
  2) **and** the dir's `keep_until` deadline (the highest `keepUntilEpochMillis` ever received) has
  passed. Play-queue prefetch sends now + `app.ister.server.prefetch.keep-hours` (default 24 h); the
  periodic pre-transcode sends +30 min and refreshes it every 15 minutes as long as the entry
  qualifies. One exemption: a dir holding **nothing but `.m3u8` playlists** is kept permanently —
  those are the scan-time playlists for music, a few KB that make first play instant. The exemption
  is deliberately that narrow: a dir with extracted subtitles or other leftovers but no `.ts` still
  ages out.
- **`TmpTranscodeCleanupScheduler`** runs daily (cron `app.ister.server.cache-cleanup.cron`) and
  handles what the first sweep cannot see: **orphans** — dirs whose media file no longer exists in
  the database — are removed unconditionally, and idle dirs with no active FFmpeg pass are removed
  after `app.ister.server.cache-cleanup.min-age` (default 24 h). It ignores `keep_until`, and obeys
  the shared `app.ister.server.cache-cleanup.dry-run` flag (default `true` — it only logs until
  switched off).

## Seeing what the passes do

Three things make the transcoder visible without reading logs:

- **Progress and capacity on the status exchange.** `TranscodeActivityPublisher` publishes, next
  to which passes run, each pass's start segment, highest delivered segment and segment count,
  the node's capacity (`HlsTranscodeService.capacity()`: file slots and pass threads in use, and
  the passes waiting for either) and its recently ended passes. A change in which passes run,
  what ended or the capacity is published at once; progress alone every 10 s; an idle node
  repeats itself every 5 minutes, so a node that started later still learns it is there.
- **Why a pass ended.** `runPass` is the one place every pass ends, and it records an
  `EndedPassView` there: `FINISHED` (the end of the file, of its range, or a segment that was
  already there), `STOPPED` (the reason from `ViewerDemand` or the abandon rule), `PREEMPTED`, or
  `FAILED` with FFmpeg's message. The pass loop (`PassWatch`) reports into the bookkeeping of the
  pass on its own thread through a `ThreadLocal`. A node keeps its last 20; a background pass
  that was dropped before it ran (no budget) is not among them. `TranscodeActivityRegistry`
  keeps each node's capacity and ended passes apart from the running ones, because an idle node
  drops out of the latter.
- **The files of one media file.** The admin query `transcodeState(mediaFileId)`
  (`TranscodeStateService`) reads the answering node's tmp directory and the shared tmp store:
  per rendition the seek tag, the done marker, segments advertised against present, the holes,
  and the start segments of the passes queued or running there; plus the `legacy_timing` marker
  with its reason and the number of viewers. It writes nothing and starts nothing. The passes in
  its answer (`running`, `ended`) come from the registry and so cover every node.

The new fields ride on the existing `TranscodeActivityStatusData`, not on a new message type: a
status type an older node does not know has no handler there and would dead-letter on its status
queue during a rolling upgrade, while an unknown field is simply ignored.

## Multi-node

Transcode queues are directory-scoped (`TranscoderQueueNamingConfig` over `DirectoryQueueNames`,
[chapter 1](01-event-system.md)), so a transcode runs on the node that owns the source file — or
on a helper node that lists the directory under `app.ister.helper.disks` with the `TRANSCODE` job,
which consumes the same queues. When the node that transcodes is not the one serving the playback,
a watcher thread uploads each delivered segment to the owner via `POST /transcode/upload/{id}/{fileName}`
(`FileController`, which writes to a temporary file and moves it into place: there too a segment
exists only when it is whole). Several passes can work on one rendition; their watchers share one
record of what was shipped. When the source itself is remote, `MediaFileInputResolver` feeds FFmpeg the
owner's tokenized `/mediaFile/{id}/download` URL instead of a local path; that endpoint serves byte
ranges, so FFmpeg's seeks and the transcoder's stream-end probes stay cheap. An `EXTERNAL_SUBTITLE`
stream's path is owner-local too (cache directory or a sidecar `.srt`), so a remote transcoder
fetches it once through `/mediaFileStream/{id}/download` into the file's transcode cache dir.

An S3 directory has no owner: any attached node may consume the transcode queues, and the node
the client talks to is not necessarily the one running the pass. `TranscodeRequestedData` and
`TranscodePassRequestedData` therefore carry `requestingNodeUrl`; a transcoding node pushes to
that node when it is another one (`SegmentUploadCoordinator.uploadTarget`, the class that owns the
push targets and the segment watcher), which reuses the helper-to-owner segment push.

With `app.ister.server.tmp-s3-connection` set, the push target becomes the cluster-shared
`TmpStore` (`S3TmpStore`, `tmp/{mediaFileId}/…`) instead: the watcher publishes delivered segments,
playlists and — last, after the pass — the done marker. The read side is a read-through: every
`HlsService` lookup checks the local tmp dir first and then pulls the missing playlist, marker or
segment from the store into it (`SharedTmpReadThrough.syncFromShared`), so the encoder-side
invariants (done markers, `keep_until`, the local sweeps) are untouched and
`HlsController` keeps serving real files. The segment wait loop pulls from the store twice a
second while it waits, so a segment produced elsewhere is found the same way a local one is. The tmp cleanup also sweeps the store, one node per run under an advisory lock;
re-analysis (`deleteHlsCache`) drops the published directory too.


