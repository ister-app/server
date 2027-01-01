//! Builds M3U8 playlist content — no I/O, no FFmpeg, no database access.

use std::collections::{HashMap, HashSet};

use ister_wire::enums::SubtitleFormat;

use crate::master_request::subtitle_format_name;
use crate::{AudioQuality, MasterRequest, Stream, StreamCodecType, StreamRole, VideoQuality, burn_in, hls_codecs, java_fmt};

const EXT_M3U8: &str = ".m3u8";

/// Marks which generation of the segment grid a cached playlist was written with. Players
/// ignore unknown `#EXT-` tags; the server treats a cached playlist without the current tag as
/// absent and regenerates it, so a cache directory written before the grid was trimmed per
/// stream repairs itself on the next request instead of serving a segment nobody has forever.
pub const GRID_TAG: &str = "#EXT-X-ISTER-GRID:3";

/// Marks a rendition whose passes may begin at any segment (see [`crate::seek_recipe`]). Its
/// absence means the only pass there is starts at the first segment, so a request for a later
/// one waits for that pass instead of asking for its own.
pub const SEEK_TAG: &str = "#EXT-X-ISTER-SEEK:1";

/// Same idea as [`GRID_TAG`] for the master playlist: a cached master written before a
/// generation bump is regenerated on the next request. Bump it whenever the master's content
/// changes for an unchanged request (generation 2 dropped the SRT subtitle renditions,
/// generation 4 names the codecs a variant really holds, generation 5 gives re-encoded variants
/// Dolby Digital when that was asked).
pub const MASTER_TAG: &str = "#EXT-X-ISTER-MASTER:6";

/// Marks a master playlist whose video has a subtitle burned in, with the id of that stream.
/// Players ignore it; it is there for whoever reads the playlist to see what it costs.
pub const BURN_IN_TAG: &str = "#EXT-X-ISTER-BURN-IN:";

const PREFIX_STREAM_SUB: &str = "stream_sub_";
const PREFIX_STREAM_AUDIO: &str = "stream_audio_";
const PREFIX_STREAM_VIDEO: &str = "stream_video_";
const TAG_M3U: &str = "#EXTM3U\n";
const TAG_VERSION: &str = "#EXT-X-VERSION:6\n";

/// The label of what is copied into fragmented MP4: `stream_video_fmp4.m3u8` with
/// `seg_video_fmp4_NNNNN.m4s`, `stream_audio_2_fmp4.m3u8` with `seg_audio_2_fmp4_NNNNN.m4s`. It
/// is the copy quality in another container, not a quality of its own.
pub const FMP4_LABEL: &str = "fmp4";
/// What the initialization segment of a rendition in fragmented MP4 has behind the prefix of its segments.
pub const FMP4_INIT_SUFFIX: &str = "init.mp4";
/// The initialization segment of the copied video in fragmented MP4, the `EXT-X-MAP` of its playlist.
pub const FMP4_INIT: &str = "seg_video_fmp4_init.mp4";

// Picture-based subtitles never get a rendition in the master playlist: they cannot become
// WebVTT/SRT. The player fetches PGS/VobSub as sprite sheets instead; DVB is not served at all.
const IMAGE_SUBTITLE_CODECS: [&str; 5] = ["dvd_subtitle", "dvdsub", "hdmv_pgs_subtitle", "pgssub", "dvb_subtitle"];

/// Codecs ffprobe reports for embedded cover art (attached pictures).
const ARTWORK_CODECS: [&str; 5] = ["mjpeg", "png", "bmp", "gif", "webp"];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PlaylistError {
    #[error("Unknown stream filename: {0}")]
    UnknownStreamFilename(String),
    #[error("No audio stream index in stream filename: {0}")]
    NoAudioIndex(String),
    #[error("No keyframes found")]
    NoKeyframes,
}

/// Adds [`SEEK_TAG`] to a stream playlist.
pub fn with_seek_tag(playlist: &str) -> String {
    if playlist.contains(SEEK_TAG) {
        return playlist.to_string();
    }
    playlist.replace(&format!("{GRID_TAG}\n"), &format!("{GRID_TAG}\n{SEEK_TAG}\n"))
}

pub fn is_image_subtitle(stream: &Stream) -> bool {
    stream.codec_name.is_some() && IMAGE_SUBTITLE_CODECS.contains(&stream.codec().as_str())
}

/// Embedded cover art in music files is stored as a VIDEO stream by the analyzer; treating it
/// as playable video makes a FLAC advertise (and FFmpeg attempt) video transcodes of its album
/// cover. Every "does this file have video" decision must go through this filter.
pub fn is_real_video_stream(stream: &Stream) -> bool {
    stream.codec_type == StreamCodecType::Video
        && (stream.codec_name.is_none() || !ARTWORK_CODECS.contains(&stream.codec().as_str()))
}

/// The sound renditions a variant can point at; each audio stream of the file has one in every group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioGroup {
    /// The sound as it is in the file.
    Copy,
    /// Sound every player that decodes Dolby Digital plays, with its channels: see [`Self::quality_of`].
    Ac3,
    Aac,
}

impl AudioGroup {
    /// The `GROUP-ID`. A player recognises an older server by these, so they are an interface.
    pub fn id(self) -> &'static str {
        match self {
            Self::Copy => "audio-copy",
            Self::Ac3 => "audio-ac3",
            Self::Aac => "audio-192k",
        }
    }

    /// What an audio stream is served as in this group. In [`AudioGroup::Ac3`] a stream such a
    /// player reads as it is stays that way; only the others are converted.
    ///
    /// `fmp4_audio`: the player takes Dolby Digital Plus in fragmented MP4.
    pub fn quality_of(self, stream: &Stream, fmp4_audio: bool) -> AudioQuality {
        if self == Self::Aac {
            return AudioQuality::Q192k;
        }
        if fmp4_audio && hls_codecs::fmp4_audio(stream) {
            return AudioQuality::CopyFmp4;
        }
        if self == Self::Copy || hls_codecs::read_from_mpeg_ts(stream) { AudioQuality::Copy } else { AudioQuality::Ac3 }
    }
}

/// The group the copied video points at.
pub fn group_of_copy(request: &MasterRequest) -> AudioGroup {
    if !request.convert_audio {
        return AudioGroup::Copy;
    }
    if request.convert_to_ac3 { AudioGroup::Ac3 } else { AudioGroup::Aac }
}

/// The group the re-encoded variants point at; Dolby Digital only where no copied video is beside them.
pub fn group_of_encoded(request: &MasterRequest) -> AudioGroup {
    if request.copy_audio {
        return AudioGroup::Copy;
    }
    if !request.direct && request.convert_audio && request.convert_to_ac3 { AudioGroup::Ac3 } else { AudioGroup::Aac }
}

/// Whether a master has a 1080p variant: for who asked for it, of a file that has more to show
/// than 720p does.
pub fn offers_full_hd(request: &MasterRequest, streams: &[Stream]) -> bool {
    let effective = request.effective();
    effective.full_hd
        && effective.transcode
        && streams
            .iter()
            .find(|stream| is_real_video_stream(stream))
            .is_some_and(|video| video.width > 1280 || video.height > 720)
}

/// The groups a master with video holds, the one of its first variant first.
pub fn groups_of(request: &MasterRequest) -> Vec<AudioGroup> {
    let mut groups = Vec::with_capacity(2);
    if request.direct {
        groups.push(group_of_copy(request));
    }
    if request.transcode && !groups.contains(&group_of_encoded(request)) {
        groups.push(group_of_encoded(request));
    }
    groups
}

pub fn audio_playlist_name(stream: &Stream, quality: AudioQuality) -> String {
    format!("{PREFIX_STREAM_AUDIO}{}_{}{EXT_M3U8}", stream.stream_index, quality.label())
}

/// The audio stream a player is to start with: the one asked for, else the first; `None`
/// without any. An index into `audio_streams`.
fn starting_audio(audio_streams: &[&Stream], request: &MasterRequest) -> Option<usize> {
    audio_streams
        .iter()
        .position(|stream| request.default_audio == Some(stream.id))
        .or(if audio_streams.is_empty() { None } else { Some(0) })
}

/// Builds the master playlist a player asked for, of the file with these streams. Whether the
/// file can be given in fragmented MP4 is for the caller to know, who takes it out of the
/// request when it cannot.
pub fn build_master_playlist(streams: &[Stream], asked: &MasterRequest) -> String {
    let mut request = asked.effective();
    let subtitle_format = request.subtitle_format;
    let burn_subtitle = request.burn_subtitle;

    let video_stream = streams.iter().find(|stream| is_real_video_stream(stream));
    let audio_streams: Vec<&Stream> = streams.iter().filter(|s| s.codec_type == StreamCodecType::Audio).collect();

    // An extracted SRT carries the stream_index of the embedded subtitle it came from; listing
    // both would offer the same subtitle twice, so the embedded one is dropped.
    let extracted_indexes: HashSet<i32> = streams
        .iter()
        .filter(|s| s.codec_type == StreamCodecType::ExternalSubtitle)
        .map(|s| s.stream_index)
        .collect();
    let subtitle_streams: Vec<&Stream> = streams
        .iter()
        .filter(|s| {
            s.codec_type == StreamCodecType::ExternalSubtitle
                || (s.codec_type == StreamCodecType::Subtitle
                    && !is_image_subtitle(s)
                    && !extracted_indexes.contains(&s.stream_index))
        })
        .collect();

    // Without video there is no variant to give other sound than its own: copy_audio and
    // convert_audio have no meaning there.
    if video_stream.is_none() {
        request.copy_audio = false;
        request.convert_audio = false;
        request.convert_to_ac3 = false;
    }
    let starting = starting_audio(&audio_streams, &request);
    let mut sb = String::new();
    sb.push_str(TAG_M3U);
    sb.push_str(TAG_VERSION);
    sb.push_str(MASTER_TAG);
    sb.push('\n');
    if let Some(burn_subtitle) = burn_subtitle {
        sb.push_str(&format!("{BURN_IN_TAG}{burn_subtitle}\n"));
    }
    sb.push('\n');

    // SRT is the format the native (mpv-based) players ask for, and those side-load the
    // whole-file sub_{id}.srt themselves. Advertising the SRT renditions in the master was only
    // ever noise for them: ffmpeg's HLS demuxer rejects .srt as a segment ("not in
    // allowed_segment_extensions", one error pair per track), and when an ffmpeg version does
    // accept them the in-manifest tracks win the language preference over the side-loaded ones
    // and double every cue on seek. Web asks for WEBVTT and does use the renditions. The
    // stream_sub_*_srt.m3u8 playlists stay served for players that still hold an old master.
    let advertised_subtitles: &[&Stream] =
        if subtitle_format == SubtitleFormat::Srt || burn_subtitle.is_some() { &[] } else { &subtitle_streams };
    append_audio_media_entries(&mut sb, &audio_streams, starting, &request);
    append_subtitle_media_entries(&mut sb, advertised_subtitles, subtitle_format);
    let starting_stream = starting.map(|index| audio_streams[index]);
    if let Some(video) = video_stream {
        let full_hd = offers_full_hd(&request, streams);
        append_video_variants(&mut sb, &request, full_hd, video, starting_stream, !advertised_subtitles.is_empty());
    } else if let Some(starting_stream) = starting_stream {
        append_audio_only_variants(&mut sb, starting_stream, &request);
    }
    sb
}

/// The renditions of every group. The transcoded variants (720p and 480p) share a single group
/// so that ABR switching does not reset hls.js's audio SourceBuffer.
fn append_audio_media_entries(sb: &mut String, audio_streams: &[&Stream], starting: Option<usize>, request: &MasterRequest) {
    let names = rendition_names(audio_streams);
    let mut first_group = true;
    for group in groups_of(request) {
        for (index, stream) in audio_streams.iter().enumerate() {
            let language = stream.language.as_deref().unwrap_or("und");
            sb.push_str(&format!(
                "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"{}\",LANGUAGE=\"{}\",NAME=\"{}\",DEFAULT={},AUTOSELECT=YES,URI=\"{}\"\n",
                group.id(),
                language,
                names[index],
                if first_group && starting == Some(index) { "YES" } else { "NO" },
                audio_playlist_name(stream, group.quality_of(stream, request.fmp4_audio)),
            ));
        }
        first_group = false;
    }
}

/// The NAME of each rendition: its title, or its language when it has none. HLS wants every
/// NAME in a group to be different, and AVPlayer refuses a master in which two are alike, so:
///
/// - a title that tracks of several languages carry gets its language behind it ("TrueHD 5.1
///   (eng)", "TrueHD 5.1 (fre)"): a Blu-ray rip names the mix of every language the same;
/// - renditions that then still share a name get a running number ("AC3 Stereo 1", "AC3 Stereo
///   2"): a DVD rip carries the main mix and the commentary as two "AC3 Stereo" English tracks,
///   which no menu can tell apart and which hls.js matches by name + language when it
///   re-selects a track after an audio-group switch.
///
/// Both follow the list order, so a name is the same in every group and across master rebuilds.
pub fn rendition_names(streams: &[&Stream]) -> Vec<String> {
    let languages: Vec<&str> = streams.iter().map(|s| s.language.as_deref().unwrap_or("und")).collect();
    let titles: Vec<&str> = streams.iter().zip(&languages).map(|(s, language)| s.title.as_deref().unwrap_or(language)).collect();
    let mut languages_of_title: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (title, language) in titles.iter().zip(&languages) {
        languages_of_title.entry(title).or_default().insert(language);
    }
    let bases: Vec<String> = titles
        .iter()
        .zip(&languages)
        .map(|(title, language)| {
            if languages_of_title[title].len() > 1 { format!("{title} ({language})") } else { title.to_string() }
        })
        .collect();
    let mut seen: HashMap<&str, u32> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut names = Vec::with_capacity(streams.len());
    for base in &bases {
        let nth = seen.entry(base).or_insert(0);
        *nth += 1;
        let mut nth = *nth;
        let shared = bases.iter().filter(|other| *other == base).count() > 1;
        let mut name = if shared { format!("{base} {nth}") } else { base.clone() };
        // A track may be called what another became ("AC3 Stereo 1" beside two "AC3 Stereo").
        while !used.insert(name.clone()) {
            nth += 1;
            name = format!("{base} {nth}");
        }
        names.push(name);
    }
    names
}

fn append_subtitle_media_entries(sb: &mut String, subtitle_streams: &[&Stream], subtitle_format: SubtitleFormat) {
    // Subtitle tracks (text-based only — image-based subtitles are skipped)
    if subtitle_streams.is_empty() {
        return;
    }
    let format_label = subtitle_format_name(subtitle_format).to_lowercase();
    sb.push('\n');
    let names = rendition_names(subtitle_streams);
    for (index, stream) in subtitle_streams.iter().enumerate() {
        let language = stream.language.as_deref().unwrap_or("und");
        sb.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"{}\",NAME=\"{}\",DEFAULT=NO,AUTOSELECT={},FORCED=NO,URI=\"{PREFIX_STREAM_SUB}{}_{format_label}{EXT_M3U8}\"\n",
            language,
            names[index],
            if index == 0 { "YES" } else { "NO" },
            stream.id,
        ));
    }
}

struct Variant {
    quality: VideoQuality,
    bandwidth: i64,
    width: i32,
    height: i32,
}

fn variants_of(request: &MasterRequest, full_hd: bool, video: &Stream) -> Vec<Variant> {
    let mut variants = Vec::new();
    if request.direct {
        variants.push(Variant { quality: VideoQuality::Copy, bandwidth: 8_000_000, width: video.width, height: video.height });
    }
    if full_hd {
        variants.push(Variant { quality: VideoQuality::Q1080p, bandwidth: 5_000_000, width: 1920, height: 1080 });
    }
    if request.transcode {
        variants.push(Variant { quality: VideoQuality::Q720p, bandwidth: 2_000_000, width: 1280, height: 720 });
        variants.push(Variant { quality: VideoQuality::Q480p, bandwidth: 1_000_000, width: 854, height: 480 });
    }
    variants
}

/// What the playlist and the segments of a variant are called after.
fn label_of(quality: VideoQuality, request: &MasterRequest, fmp4: bool) -> String {
    if let Some(burn_subtitle) = request.burn_subtitle {
        return burn_in::label(quality, burn_subtitle);
    }
    if fmp4 && quality == VideoQuality::Copy { FMP4_LABEL.to_string() } else { quality.label().to_string() }
}

fn append_video_variants(
    sb: &mut String,
    request: &MasterRequest,
    full_hd: bool,
    video: &Stream,
    starting_audio: Option<&Stream>,
    subtitles: bool,
) {
    let fmp4 = request.fmp4 && hls_codecs::fmp4_tag(video).is_some();
    let subtitle_attr = if subtitles { ",SUBTITLES=\"subs\"" } else { "" };
    let frame_rate = hls_codecs::frame_rate(video);
    sb.push('\n');
    for variant in variants_of(request, full_hd, video) {
        let copy_video = variant.quality == VideoQuality::Copy;
        let audio_group = if copy_video { group_of_copy(request) } else { group_of_encoded(request) };
        sb.push_str(&format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={},RESOLUTION={}x{}",
            variant.bandwidth, variant.width, variant.height
        ));
        append_attribute(sb, "FRAME-RATE", frame_rate.as_deref(), false);
        let mut video_codec = if copy_video { hls_codecs::video(video) } else { Some(hls_codecs::ENCODED_VIDEO.to_string()) };
        // In MPEG-TS nothing plays these, so they are not named there as if something did.
        if copy_video && !fmp4 && hls_codecs::fmp4_only(video) {
            video_codec = None;
        }
        let served_as = starting_audio.map(|audio| (audio, audio_group.quality_of(audio, request.fmp4_audio)));
        append_attribute(sb, "CODECS", codecs_of(video_codec, served_as).as_deref(), true);
        if copy_video {
            append_attribute(sb, "SUPPLEMENTAL-CODECS", hls_codecs::supplemental(video).as_deref(), true);
            append_attribute(sb, "VIDEO-RANGE", hls_codecs::range(video), false);
        }
        sb.push_str(&format!(",AUDIO=\"{}\"{subtitle_attr}\n", audio_group.id()));
        sb.push_str(&format!("{PREFIX_STREAM_VIDEO}{}{EXT_M3U8}\n", label_of(variant.quality, request, fmp4)));
    }
}

/// One attribute of a variant, left out when there is nothing to say for it.
fn append_attribute(sb: &mut String, name: &str, value: Option<&str>, quoted: bool) {
    let Some(value) = value else { return };
    if quoted {
        sb.push_str(&format!(",{name}=\"{value}\""));
    } else {
        sb.push_str(&format!(",{name}={value}"));
    }
}

/// The `CODECS` of a variant: its video and the sound a player starts with. The other audio
/// streams of the group are not named. A file commonly holds a lossless track beside one every
/// device plays, and a player drops a variant as a whole on the first codec it does not know —
/// the picture as it is would be lost to a track nobody chose. `None` when either of the two
/// has no known name.
fn codecs_of(video: Option<String>, starting_audio: Option<(&Stream, AudioQuality)>) -> Option<String> {
    let video = video?;
    let Some((stream, served_as)) = starting_audio else { return Some(video) };
    hls_codecs::audio(stream, served_as).map(|audio| format!("{video},{audio}"))
}

/// For audio-only content (no video stream), the variants are the audio playlists themselves:
/// without an EXT-X-STREAM-INF HLS players won't know what to play.
fn append_audio_only_variants(sb: &mut String, starting_audio: &Stream, request: &MasterRequest) {
    sb.push('\n');
    for group in groups_of(request) {
        sb.push_str(&format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={},CODECS=\"mp4a.40.2\",AUDIO=\"{}\"\n",
            if group == AudioGroup::Copy { 256_000 } else { 192_000 },
            group.id()
        ));
        sb.push_str(&audio_playlist_name(starting_audio, group.quality_of(starting_audio, request.fmp4_audio)));
        sb.push('\n');
    }
}

/// `stream_audio_<index>_<quality>.m3u8` in its two parts.
fn audio_parts(stream_filename: &str) -> Result<(i32, String), PlaylistError> {
    let part = stream_filename.replace(PREFIX_STREAM_AUDIO, "").replace(EXT_M3U8, "");
    let no_index = || PlaylistError::NoAudioIndex(stream_filename.to_string());
    let (index, quality) = part.rsplit_once('_').ok_or_else(no_index)?;
    Ok((index.parse().map_err(|_| no_index())?, quality.to_string()))
}

/// Which stream a playlist filename belongs to. Kept next to the dispatch in
/// [`build_stream_playlist`] on purpose: the two parse the same filenames, and a grid built for
/// the wrong role is exactly how a playlist and its pass drift apart.
pub fn role_of(stream_filename: &str) -> Result<StreamRole, PlaylistError> {
    if stream_filename.starts_with(PREFIX_STREAM_VIDEO) {
        let quality = stream_filename.replace(PREFIX_STREAM_VIDEO, "").replace(EXT_M3U8, "");
        return Ok(if quality == VideoQuality::Copy.label() || quality == FMP4_LABEL {
            StreamRole::VideoCopy
        } else {
            StreamRole::VideoEncode
        });
    }
    if stream_filename.starts_with(PREFIX_STREAM_AUDIO) {
        return Ok(StreamRole::Audio(audio_parts(stream_filename)?.0));
    }
    if stream_filename.starts_with(PREFIX_STREAM_SUB) {
        return Ok(StreamRole::Subtitle);
    }
    Err(PlaylistError::UnknownStreamFilename(stream_filename.to_string()))
}

/// The playlist of one rendition.
///
/// `end_time` is the end of this stream — the last segment runs to here. Not the container
/// duration: a stream that ends earlier would get a final segment its pass never writes.
pub fn build_stream_playlist(stream_filename: &str, keyframes: &[f64], end_time: f64) -> Result<String, PlaylistError> {
    let total_duration = end_time;
    if stream_filename.starts_with(PREFIX_STREAM_VIDEO) {
        let quality = stream_filename.replace(PREFIX_STREAM_VIDEO, "").replace(EXT_M3U8, "");
        if quality == FMP4_LABEL {
            return build_fmp4_video_playlist(keyframes, total_duration);
        }
        return build_vod_playlist(keyframes, total_duration, |_, _, index| format!("seg_video_{quality}_{index:05}.ts"));
    }
    if stream_filename.starts_with(PREFIX_STREAM_AUDIO) {
        let (audio_index, bitrate) = audio_parts(stream_filename)?;
        if bitrate == FMP4_LABEL {
            let prefix = format!("seg_audio_{audio_index}_{FMP4_LABEL}_");
            return vod_playlist(
                keyframes,
                total_duration,
                |_, _, index| format!("{prefix}{index:05}.m4s"),
                &format!("#EXT-X-MAP:URI=\"{prefix}{FMP4_INIT_SUFFIX}\"\n"),
            );
        }
        // Copy audio is segmented like every other quality. It used to be advertised as a
        // single whole-file segment, but generating that one giant .ts blocked the first
        // request for minutes on long files and starved the client's audio stream while video
        // segments raced ahead (buffer bloat, underruns, reconnect-from-0 loops).
        return build_vod_playlist(keyframes, total_duration, |_, _, index| {
            format!("seg_audio_{audio_index}_{bitrate}_{index:05}.ts")
        });
    }
    if stream_filename.starts_with(PREFIX_STREAM_SUB) {
        let srt_suffix = format!("_srt{EXT_M3U8}");
        if stream_filename.ends_with(&srt_suffix) {
            let subtitle_id = stream_filename.replace(PREFIX_STREAM_SUB, "").replace(&srt_suffix, "");
            return Ok(build_single_segment_playlist(total_duration, &format!("sub_{subtitle_id}.srt")));
        }
        // _webvtt.m3u8
        let subtitle_id = stream_filename.replace(PREFIX_STREAM_SUB, "").replace(&format!("_webvtt{EXT_M3U8}"), "");
        return build_vod_playlist(keyframes, total_duration, |_, _, index| format!("seg_sub_{subtitle_id}_{index:05}.vtt"));
    }
    Err(PlaylistError::UnknownStreamFilename(stream_filename.to_string()))
}

/// The playlist of the copied video in fragmented MP4: every segment needs [`FMP4_INIT`] before it.
pub fn build_fmp4_video_playlist(keyframes: &[f64], total_duration: f64) -> Result<String, PlaylistError> {
    vod_playlist(
        keyframes,
        total_duration,
        |_, _, index| format!("seg_video_{FMP4_LABEL}_{index:05}.m4s"),
        &format!("#EXT-X-MAP:URI=\"{FMP4_INIT}\"\n"),
    )
}

/// A playlist with one segment per keyframe; `namer` gets the start, the duration and the index
/// of a segment.
pub fn build_vod_playlist(
    keyframes: &[f64],
    total_duration: f64,
    namer: impl Fn(f64, f64, usize) -> String,
) -> Result<String, PlaylistError> {
    vod_playlist(keyframes, total_duration, namer, "")
}

fn vod_playlist(
    keyframes: &[f64],
    total_duration: f64,
    namer: impl Fn(f64, f64, usize) -> String,
    map: &str,
) -> Result<String, PlaylistError> {
    if keyframes.is_empty() {
        return Err(PlaylistError::NoKeyframes);
    }
    let durations: Vec<f64> = keyframes
        .iter()
        .enumerate()
        .map(|(i, start)| keyframes.get(i + 1).copied().unwrap_or(total_duration) - start)
        .collect();
    let mut max_duration = 0.0;
    for duration in &durations {
        if *duration > max_duration {
            max_duration = *duration;
        }
    }

    let mut sb = String::new();
    sb.push_str(TAG_M3U);
    sb.push_str(TAG_VERSION);
    sb.push_str(GRID_TAG);
    sb.push('\n');
    sb.push_str(&format!("#EXT-X-TARGETDURATION:{}\n", target_duration(max_duration)));
    sb.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
    sb.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
    sb.push_str(map);
    sb.push('\n');
    for (index, (start, duration)) in keyframes.iter().zip(&durations).enumerate() {
        sb.push_str(&format!("#EXTINF:{},\n", java_fmt::fixed(*duration, 6)));
        sb.push_str(&namer(*start, *duration, index));
        sb.push('\n');
    }
    sb.push_str("#EXT-X-ENDLIST\n");
    Ok(sb)
}

pub fn build_single_segment_playlist(total_duration: f64, segment_filename: &str) -> String {
    format!(
        "{TAG_M3U}{TAG_VERSION}{GRID_TAG}\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n\n#EXTINF:{},\n{segment_filename}\n#EXT-X-ENDLIST\n",
        target_duration(total_duration),
        java_fmt::fixed(total_duration, 6),
    )
}

/// The whole number of seconds no segment is longer than; a duration that is no number counts as zero.
fn target_duration(longest: f64) -> i32 {
    longest.ceil() as i32
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::{StreamCodecType, burn_in, pass_work_dir};
    use uuid::Uuid;

    const WEBVTT: SubtitleFormat = SubtitleFormat::Webvtt;
    const SRT: SubtitleFormat = SubtitleFormat::Srt;

    fn master(streams: &[Stream], direct: bool, transcode: bool, format: SubtitleFormat) -> String {
        build_master_playlist(streams, &MasterRequest::new(direct, transcode, format))
    }

    fn video_stream(index: i32, width: i32, height: i32) -> Stream {
        Stream { width, height, ..Stream::new(Uuid::new_v4(), index, StreamCodecType::Video, Some("h264")) }
    }

    fn audio_stream(index: i32, language: Option<&str>, title: Option<&str>) -> Stream {
        Stream {
            language: language.map(str::to_string),
            title: title.map(str::to_string),
            ..Stream::new(Uuid::new_v4(), index, StreamCodecType::Audio, Some("aac"))
        }
    }

    fn subtitle_stream(
        id: Uuid,
        index: i32,
        language: Option<&str>,
        title: Option<&str>,
        codec_name: &str,
        codec_type: StreamCodecType,
    ) -> Stream {
        Stream {
            language: language.map(str::to_string),
            title: title.map(str::to_string),
            ..Stream::new(id, index, codec_type, Some(codec_name))
        }
    }

    fn video(codec: &str, profile: Option<&str>, level: Option<i32>, pix_fmt: &str, transfer: Option<&str>) -> Stream {
        Stream {
            width: 3840,
            height: 2160,
            profile: profile.map(str::to_string),
            level,
            pix_fmt: Some(pix_fmt.to_string()),
            color_transfer: transfer.map(str::to_string),
            frame_rate: Some(24000.0 / 1001.0),
            ..Stream::new(Uuid::new_v4(), 0, StreamCodecType::Video, Some(codec))
        }
    }

    fn audio(codec: &str) -> Stream {
        Stream {
            language: Some("eng".to_string()),
            title: Some("English".to_string()),
            ..Stream::new(Uuid::new_v4(), 1, StreamCodecType::Audio, Some(codec))
        }
    }

    fn track(index: i32, codec: &str) -> Stream {
        Stream {
            language: Some("eng".to_string()),
            title: Some(codec.to_string()),
            ..Stream::new(Uuid::new_v4(), index, StreamCodecType::Audio, Some(codec))
        }
    }

    fn as_it_is() -> MasterRequest {
        MasterRequest::new(true, false, SRT)
    }

    fn converted() -> MasterRequest {
        MasterRequest::new(false, true, SRT)
    }

    fn disc() -> Vec<Stream> {
        vec![
            video("hevc", Some("Main 10"), Some(153), "yuv420p10le", Some("smpte2084")),
            track(1, "truehd"),
            track(2, "ac3"),
            track(3, "eac3"),
            track(4, "dts"),
            track(5, "aac"),
        ]
    }

    /// The `#EXT-X-STREAM-INF` line of a variant: the one before its playlist.
    fn variant_of<'a>(master: &'a str, playlist: &str) -> &'a str {
        let lines: Vec<&str> = master.split('\n').collect();
        (1..lines.len())
            .find(|i| lines[*i] == playlist)
            .map(|i| lines[i - 1])
            .unwrap_or_else(|| panic!("{playlist} not in\n{master}"))
    }

    fn rendition_of<'a>(master: &'a str, playlist: &str) -> &'a str {
        master
            .lines()
            .find(|l| l.starts_with("#EXT-X-MEDIA") && l.contains(&format!("URI=\"{playlist}\"")))
            .unwrap_or_else(|| panic!("{playlist} not in\n{master}"))
    }

    fn count(text: &str, substring: &str) -> usize {
        text.matches(substring).count()
    }

    fn film() -> Vec<Stream> {
        vec![video_stream(0, 1920, 1080), audio_stream(1, Some("eng"), Some("English"))]
    }

    /// A film whose audio track has no title, with the subtitles given.
    fn film_with(subtitles: Vec<Stream>) -> Vec<Stream> {
        let mut streams = vec![video_stream(0, 1920, 1080), audio_stream(1, Some("eng"), None)];
        streams.extend(subtitles);
        streams
    }

    // ========== build_master_playlist ==========

    #[test]
    fn build_master_playlist_direct_only_contains_copy_variant() {
        let result = master(&film(), true, false, WEBVTT);

        assert!(result.contains("#EXTM3U"));
        assert!(result.contains("stream_video_copy.m3u8"));
        assert!(!result.contains("stream_video_720p.m3u8"));
        assert!(!result.contains("stream_video_480p.m3u8"));
        assert!(result.contains("audio-copy"));
    }

    #[test]
    fn build_master_playlist_transcode_only_contains_720p_and_480p() {
        let result = master(&film(), false, true, WEBVTT);

        assert!(!result.contains("stream_video_copy.m3u8"));
        assert!(result.contains("stream_video_720p.m3u8"));
        assert!(result.contains("stream_video_480p.m3u8"));
        // 720p and 480p share the same audio group (192k)
        assert!(result.contains("audio-192k"));
        assert!(!result.contains("audio-64k"));
    }

    #[test]
    fn build_master_playlist_with_a_burned_in_subtitle_holds_the_re_encoded_variants_only() {
        let subtitle_id = Uuid::new_v4();
        let mut streams = film();
        streams.push(subtitle_stream(subtitle_id, 2, Some("nld"), Some("Nederlands"), "subrip", StreamCodecType::Subtitle));

        // direct, convertAudio and fmp4 have no meaning beside a subtitle in the picture
        let request = MasterRequest {
            convert_audio: true,
            fmp4: true,
            burn_subtitle: Some(subtitle_id),
            ..MasterRequest::new(true, false, WEBVTT)
        };
        let result = build_master_playlist(&streams, &request);

        assert!(result.contains(&format!("{BURN_IN_TAG}{subtitle_id}")));
        assert!(result.contains(&format!("stream_video_720p-burn-{subtitle_id}.m3u8")));
        assert!(result.contains(&format!("stream_video_480p-burn-{subtitle_id}.m3u8")));
        assert!(!result.contains("stream_video_copy"));
        assert!(!result.contains("stream_video_fmp4"));
        assert!(!result.contains("stream_video_720p.m3u8"));
        // The subtitle is in the picture: none is offered beside it.
        assert!(!result.contains("TYPE=SUBTITLES"));
        assert!(!result.contains("SUBTITLES=\"subs\""));
        // The sound is that of the ordinary re-encoded variants.
        assert!(result.contains("stream_audio_1_192k.m3u8"));
        assert_eq!(2, count(&result, "AUDIO=\"audio-192k\""));
    }

    #[test]
    fn the_stream_playlist_of_a_burned_in_variant_names_its_own_segments() {
        let label = burn_in::label(VideoQuality::Q720p, Uuid::new_v4());
        let name = format!("stream_video_{label}.m3u8");

        let result = build_stream_playlist(&name, &[0.0, 5.0], 10.0).unwrap();

        assert!(result.contains(&format!("seg_video_{label}_00001.ts")));
        assert_eq!(Ok(StreamRole::VideoEncode), role_of(&name));
    }

    #[test]
    fn build_master_playlist_copy_audio_gives_the_re_encoded_variants_the_copy_group() {
        let result = build_master_playlist(&film(), &MasterRequest { copy_audio: true, ..MasterRequest::new(false, true, SRT) });

        assert!(!result.contains("stream_video_copy.m3u8"));
        assert!(result.contains("stream_video_720p.m3u8"));
        assert!(result.contains("stream_video_480p.m3u8"));
        // The audio is the one of the file, for a receiver to decode: no AAC group is offered.
        assert!(result.contains("stream_audio_1_copy.m3u8"));
        assert!(result.contains("DEFAULT=YES"));
        assert!(!result.contains("audio-192k"));
        assert_eq!(2, count(&result, "AUDIO=\"audio-copy\""));
    }

    #[test]
    fn build_master_playlist_convert_audio_gives_the_copy_variant_the_aac_group() {
        let result =
            build_master_playlist(&film(), &MasterRequest { convert_audio: true, ..MasterRequest::new(true, false, SRT) });

        // The picture is the one of the file; only the sound is converted, for a player that
        // cannot decode what the file holds.
        assert!(result.contains("stream_video_copy.m3u8"));
        assert!(!result.contains("stream_video_720p.m3u8"));
        assert!(result.contains("stream_audio_1_192k.m3u8"));
        assert!(result.contains("DEFAULT=YES"));
        assert!(!result.contains("audio-copy"));
        assert_eq!(1, count(&result, "AUDIO=\"audio-192k\""));
    }

    #[test]
    fn build_master_playlist_convert_audio_with_both_keeps_one_aac_group() {
        let result =
            build_master_playlist(&film(), &MasterRequest { convert_audio: true, ..MasterRequest::new(true, true, SRT) });

        assert_eq!(1, count(&result, "#EXT-X-MEDIA:TYPE=AUDIO"));
        assert_eq!(3, count(&result, "AUDIO=\"audio-192k\""));
        assert!(!result.contains("audio-copy"));
    }

    #[test]
    fn build_master_playlist_convert_audio_changes_nothing_without_direct_or_video() {
        let video = film();
        assert_eq!(
            master(&video, false, true, SRT),
            build_master_playlist(&video, &MasterRequest { convert_audio: true, ..MasterRequest::new(false, true, SRT) })
        );

        let sound = vec![audio_stream(0, Some("eng"), Some("English"))];
        assert_eq!(
            master(&sound, true, true, SRT),
            build_master_playlist(&sound, &MasterRequest { convert_audio: true, ..MasterRequest::new(true, true, SRT) })
        );
    }

    #[test]
    fn build_master_playlist_copy_audio_with_both_keeps_one_copy_group() {
        let result = build_master_playlist(&film(), &MasterRequest { copy_audio: true, ..MasterRequest::new(true, true, SRT) });

        assert_eq!(1, count(&result, "#EXT-X-MEDIA:TYPE=AUDIO"));
        assert_eq!(3, count(&result, "AUDIO=\"audio-copy\""));
        assert!(!result.contains("audio-192k"));
    }

    #[test]
    fn build_master_playlist_copy_audio_changes_nothing_without_video() {
        let sound = vec![audio_stream(0, Some("eng"), Some("English"))];

        assert_eq!(
            master(&sound, false, true, SRT),
            build_master_playlist(&sound, &MasterRequest { copy_audio: true, ..MasterRequest::new(false, true, SRT) })
        );
    }

    #[test]
    fn build_master_playlist_both_contains_all_variants() {
        let result = master(&film(), true, true, WEBVTT);

        assert!(result.contains("stream_video_copy.m3u8"));
        assert!(result.contains("stream_video_720p.m3u8"));
        assert!(result.contains("stream_video_480p.m3u8"));
    }

    #[test]
    fn build_master_playlist_includes_text_subtitles() {
        let sub_id = Uuid::new_v4();
        let sub = subtitle_stream(sub_id, 2, Some("nld"), Some("Nederlands"), "subrip", StreamCodecType::Subtitle);

        let result = master(&film_with(vec![sub]), true, false, WEBVTT);

        assert!(result.contains("TYPE=SUBTITLES"));
        assert!(result.contains("GROUP-ID=\"subs\""));
        assert!(result.contains(&format!("stream_sub_{sub_id}_webvtt.m3u8")));
        assert!(result.contains("SUBTITLES=\"subs\""));
        assert!(result.contains("LANGUAGE=\"nld\""));
    }

    #[test]
    fn build_master_playlist_excludes_image_subtitles() {
        let img_sub = subtitle_stream(Uuid::new_v4(), 2, Some("nld"), Some("NL"), "dvd_subtitle", StreamCodecType::Subtitle);

        let result = master(&film_with(vec![img_sub]), true, false, WEBVTT);

        assert!(!result.contains("TYPE=SUBTITLES"));
        assert!(!result.contains("SUBTITLES=\"subs\""));
    }

    #[test]
    fn build_master_playlist_srt_subtitle_format() {
        let sub = subtitle_stream(Uuid::new_v4(), 2, Some("eng"), Some("English"), "subrip", StreamCodecType::Subtitle);

        let result = master(&film_with(vec![sub]), true, false, SRT);

        // Native players side-load sub_{id}.srt themselves; ffmpeg rejects .srt
        // as an HLS segment, so the renditions are not advertised.
        assert!(!result.contains("TYPE=SUBTITLES"));
        assert!(!result.contains("SUBTITLES=\"subs\""));
        assert!(!result.contains("_srt.m3u8"));
        assert!(result.contains("#EXT-X-STREAM-INF"));
    }

    #[test]
    fn build_master_playlist_carries_master_generation_tag() {
        let result = master(&film_with(vec![]), true, false, WEBVTT);

        assert!(result.contains(MASTER_TAG));
    }

    #[test]
    fn build_master_playlist_external_subtitle_is_included() {
        let ext_sub = subtitle_stream(Uuid::new_v4(), -1, Some("eng"), Some("English"), "srt", StreamCodecType::ExternalSubtitle);

        let result = master(&film_with(vec![ext_sub]), true, false, WEBVTT);

        assert!(result.contains("TYPE=SUBTITLES"));
    }

    #[test]
    fn build_master_playlist_drops_embedded_subtitle_when_extracted_copy_exists() {
        let embedded_id = Uuid::new_v4();
        let extracted_id = Uuid::new_v4();
        let embedded = subtitle_stream(embedded_id, 2, Some("eng"), None, "subrip", StreamCodecType::Subtitle);
        let extracted = subtitle_stream(extracted_id, 2, Some("eng"), None, "subtitle srt", StreamCodecType::ExternalSubtitle);

        let result = master(&film_with(vec![embedded, extracted]), true, false, WEBVTT);

        assert!(result.contains(&format!("stream_sub_{extracted_id}_webvtt.m3u8")));
        assert!(!result.contains(&format!("stream_sub_{embedded_id}_webvtt.m3u8")));
    }

    #[test]
    fn build_master_playlist_keeps_embedded_subtitle_with_different_index_than_external() {
        let embedded_id = Uuid::new_v4();
        let external_id = Uuid::new_v4();
        let embedded = subtitle_stream(embedded_id, 2, Some("eng"), None, "subrip", StreamCodecType::Subtitle);
        let external = subtitle_stream(external_id, 3, Some("nld"), None, "subtitle srt", StreamCodecType::ExternalSubtitle);

        let result = master(&film_with(vec![embedded, external]), true, false, WEBVTT);

        assert!(result.contains(&format!("stream_sub_{embedded_id}_webvtt.m3u8")));
        assert!(result.contains(&format!("stream_sub_{external_id}_webvtt.m3u8")));
    }

    #[test]
    fn build_master_playlist_subtitle_falls_back_to_lang_when_no_title() {
        let sub = subtitle_stream(Uuid::new_v4(), 2, Some("nld"), None, "subrip", StreamCodecType::Subtitle);

        let result = master(&film_with(vec![sub]), true, false, WEBVTT);

        assert!(result.contains("NAME=\"nld\""));
    }

    #[test]
    fn build_master_playlist_falls_back_to_und_for_null_language() {
        let sub = subtitle_stream(Uuid::new_v4(), 2, None, None, "subrip", StreamCodecType::Subtitle);

        let result = master(&film_with(vec![sub]), true, false, WEBVTT);

        assert!(result.contains("LANGUAGE=\"und\""));
    }

    #[test]
    fn build_master_playlist_uses_source_resolution_for_copy_variant() {
        let streams = vec![video_stream(0, 1280, 720), audio_stream(1, Some("eng"), None)];
        let result = master(&streams, true, false, WEBVTT);

        assert!(result.contains("RESOLUTION=1280x720"));
    }

    #[test]
    fn build_master_playlist_no_video_stream_omits_video_variants() {
        let result = master(&[audio_stream(1, Some("eng"), None)], true, false, WEBVTT);

        assert!(!result.contains("RESOLUTION="));
        assert!(result.contains("EXT-X-MEDIA:TYPE=AUDIO"));
    }

    #[test]
    fn build_master_playlist_audio_only_includes_stream_inf() {
        let result = master(&[audio_stream(0, Some("eng"), Some("English"))], true, false, WEBVTT);

        assert!(result.contains("#EXT-X-STREAM-INF:"));
        assert!(result.contains("stream_audio_0_copy.m3u8"));
        assert!(!result.contains("RESOLUTION="));
    }

    #[test]
    fn build_master_playlist_audio_only_transcode_includes_stream_inf() {
        let result = master(&[audio_stream(0, Some("eng"), Some("English"))], false, true, WEBVTT);

        assert!(result.contains("#EXT-X-STREAM-INF:"));
        assert!(result.contains("stream_audio_0_192k.m3u8"));
        assert!(!result.contains("stream_audio_0_64k.m3u8")); // deduplicated
    }

    #[test]
    fn build_master_playlist_first_audio_is_default() {
        let streams = vec![
            video_stream(0, 1920, 1080),
            audio_stream(1, Some("eng"), Some("English")),
            audio_stream(2, Some("nld"), Some("Dutch")),
        ];

        let result = master(&streams, true, false, WEBVTT);

        // First audio track in first group should be DEFAULT=YES
        let first_default = result.find("DEFAULT=YES").unwrap();
        let first_no = result.find("DEFAULT=NO").unwrap();
        assert!(first_default < first_no);
    }

    #[test]
    fn build_master_playlist_numbers_renditions_sharing_name_and_language() {
        // A DVD rip: main mix and commentary are both "AC3 Stereo" / eng.
        let streams = vec![
            video_stream(0, 720, 576),
            audio_stream(1, Some("eng"), Some("AC3 Stereo")),
            audio_stream(2, Some("fre"), Some("AC3 Stereo")),
            audio_stream(3, Some("eng"), Some("AC3 Stereo")),
        ];

        let result = master(&streams, true, true, WEBVTT);

        // Same number in both groups, pointing at the same source stream.
        assert_eq!(2, count(&result, "LANGUAGE=\"eng\",NAME=\"AC3 Stereo (eng) 1\""));
        assert_eq!(2, count(&result, "LANGUAGE=\"eng\",NAME=\"AC3 Stereo (eng) 2\""));
        assert!(result.contains("NAME=\"AC3 Stereo (eng) 2\",DEFAULT=NO,AUTOSELECT=YES,URI=\"stream_audio_3_copy"));
        // The only one of its language: no number, but told apart from the English ones.
        assert!(result.contains("LANGUAGE=\"fre\",NAME=\"AC3 Stereo (fre)\""));
    }

    #[test]
    fn rendition_names_differ_within_a_group() {
        // A Blu-ray rip: every language has a "TrueHD 5.1", English also two "AC3 5.1".
        let streams = [
            audio_stream(1, Some("eng"), Some("TrueHD 5.1")),
            audio_stream(2, Some("eng"), Some("AC3 5.1")),
            audio_stream(3, Some("eng"), Some("AC3 5.1")),
            audio_stream(4, Some("fre"), Some("TrueHD 5.1")),
            audio_stream(5, Some("fre"), Some("AC3 5.1")),
            audio_stream(6, Some("jpn"), Some("Stereo")),
            audio_stream(7, Some("eng"), Some("AC3 5.1 (eng) 1")),
        ];

        let names = rendition_names(&streams.iter().collect::<Vec<_>>());

        assert_eq!(
            vec![
                "TrueHD 5.1 (eng)",
                "AC3 5.1 (eng) 1",
                "AC3 5.1 (eng) 2",
                "TrueHD 5.1 (fre)",
                "AC3 5.1 (fre)",
                "Stereo",
                "AC3 5.1 (eng) 1 2"
            ],
            names
        );
        assert_eq!(names.len(), names.iter().collect::<HashSet<_>>().len());
    }

    #[test]
    fn build_master_playlist_numbers_untitled_subtitles_of_one_language() {
        let streams = film_with(vec![
            subtitle_stream(Uuid::new_v4(), 2, Some("eng"), None, "subrip", StreamCodecType::Subtitle),
            subtitle_stream(Uuid::new_v4(), 3, Some("eng"), None, "subrip", StreamCodecType::Subtitle),
            subtitle_stream(Uuid::new_v4(), 4, Some("nld"), None, "subrip", StreamCodecType::Subtitle),
        ]);

        let result = master(&streams, true, false, WEBVTT);

        assert!(result.contains("LANGUAGE=\"eng\",NAME=\"eng 1\""));
        assert!(result.contains("LANGUAGE=\"eng\",NAME=\"eng 2\""));
        assert!(result.contains("LANGUAGE=\"nld\",NAME=\"nld\""));
    }

    #[test]
    fn build_master_playlist_first_subtitle_is_autoselect() {
        let streams = film_with(vec![
            subtitle_stream(Uuid::new_v4(), 2, Some("eng"), Some("English"), "subrip", StreamCodecType::Subtitle),
            subtitle_stream(Uuid::new_v4(), 3, Some("nld"), Some("Dutch"), "subrip", StreamCodecType::Subtitle),
        ]);

        let result = master(&streams, true, false, WEBVTT);

        assert!(result.contains("AUTOSELECT=YES"));
        assert!(result.contains("AUTOSELECT=NO"));
    }

    // ========== build_stream_playlist ==========

    #[test]
    fn build_stream_playlist_video_uses_keyframed_segments() {
        let result = build_stream_playlist("stream_video_720p.m3u8", &[0.0, 5.0, 10.0], 15.0).unwrap();

        assert!(result.contains("seg_video_720p_00000.ts"));
        assert!(result.contains("seg_video_720p_00001.ts"));
        assert!(result.contains("seg_video_720p_00002.ts"));
        assert!(result.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn build_stream_playlist_copy_video_uses_keyframed_segments() {
        let result = build_stream_playlist("stream_video_copy.m3u8", &[0.0, 4.0, 8.0], 12.0).unwrap();

        assert!(result.contains("seg_video_copy_00000.ts"));
        assert!(result.contains("seg_video_copy_00001.ts"));
    }

    #[test]
    fn build_stream_playlist_audio_copy_uses_keyframed_segments() {
        // Copy audio is segmented like every other quality: a single whole-file segment
        // blocked the first request for minutes and starved the client's audio stream.
        let result = build_stream_playlist("stream_audio_1_copy.m3u8", &[0.0, 4.0, 8.0], 12.0).unwrap();

        assert!(result.contains("seg_audio_1_copy_00000.ts"));
        assert!(result.contains("seg_audio_1_copy_00001.ts"));
        assert!(result.contains("#EXT-X-ENDLIST"));
        assert_eq!(3, count(&result, "#EXTINF:"));
    }

    #[test]
    fn build_stream_playlist_audio_transcoded_uses_keyframed_segments() {
        let result = build_stream_playlist("stream_audio_2_192k.m3u8", &[0.0, 5.0], 10.0).unwrap();

        assert!(result.contains("seg_audio_2_192k_00000.ts"));
        assert!(result.contains("seg_audio_2_192k_00001.ts"));
    }

    #[test]
    fn build_stream_playlist_sub_srt_returns_single_segment() {
        let subtitle_id = Uuid::new_v4();
        let result = build_stream_playlist(&format!("stream_sub_{subtitle_id}_srt.m3u8"), &[0.0], 45.0).unwrap();

        assert!(result.contains(&format!("sub_{subtitle_id}.srt")));
        assert_eq!(1, count(&result, "#EXTINF:"));
    }

    #[test]
    fn build_stream_playlist_sub_web_vtt_uses_keyframed_segments() {
        let subtitle_id = Uuid::new_v4();
        let result =
            build_stream_playlist(&format!("stream_sub_{subtitle_id}_webvtt.m3u8"), &[0.0, 5.0, 10.0], 15.0).unwrap();

        assert!(result.contains(&format!("seg_sub_{subtitle_id}_00000.vtt")));
        assert!(result.contains(&format!("seg_sub_{subtitle_id}_00001.vtt")));
        assert!(result.contains(&format!("seg_sub_{subtitle_id}_00002.vtt")));
    }

    #[test]
    fn build_stream_playlist_unknown_filename_throws() {
        assert_eq!(
            Err(PlaylistError::UnknownStreamFilename("stream_unknown_foo.m3u8".to_string())),
            build_stream_playlist("stream_unknown_foo.m3u8", &[0.0], 10.0)
        );
    }

    // ========== build_vod_playlist ==========

    #[test]
    fn build_vod_playlist_single_keyframe() {
        let result = build_vod_playlist(&[0.0], 10.0, |_, _, i| format!("seg_{i}.ts")).unwrap();

        assert!(result.contains("#EXTM3U"));
        assert!(result.contains("#EXT-X-VERSION:6"));
        assert!(result.contains("#EXT-X-TARGETDURATION:10"));
        assert!(result.contains("#EXTINF:10.000000,"));
        assert!(result.contains("seg_0.ts"));
        assert!(result.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn build_vod_playlist_multiple_keyframes_have_correct_durations() {
        let result = build_vod_playlist(&[0.0, 4.0, 7.0], 10.0, |_, _, i| format!("seg_{i}.ts")).unwrap();

        assert!(result.contains("#EXTINF:4.000000,")); // 4-0
        assert!(result.contains("#EXTINF:3.000000,")); // 7-4
        assert!(result.contains("#EXTINF:3.000000,")); // 10-7
        assert!(result.contains("#EXT-X-TARGETDURATION:4")); // max = 4
    }

    #[test]
    fn build_vod_playlist_empty_keyframes_throws() {
        assert_eq!(Err(PlaylistError::NoKeyframes), build_vod_playlist(&[], 10.0, |_, _, i| format!("seg_{i}.ts")));
    }

    #[test]
    fn build_vod_playlist_has_media_sequence_zero() {
        let result = build_vod_playlist(&[0.0], 5.0, |_, _, _| "s.ts".to_string()).unwrap();

        assert!(result.contains("#EXT-X-MEDIA-SEQUENCE:0"));
    }

    #[test]
    fn build_vod_playlist_has_vod_playlist_type() {
        let result = build_vod_playlist(&[0.0], 5.0, |_, _, _| "s.ts".to_string()).unwrap();

        assert!(result.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
    }

    #[test]
    fn build_vod_playlist_target_duration_is_ceiled() {
        // Segments: 4.5s and 5.5s → max=5.5 → ceil=6
        let result = build_vod_playlist(&[0.0, 4.5], 10.0, |_, _, i| format!("s_{i}.ts")).unwrap();

        assert!(result.contains("#EXT-X-TARGETDURATION:6"));
    }

    // ========== build_single_segment_playlist ==========

    #[test]
    fn build_single_segment_playlist_has_correct_structure() {
        let result = build_single_segment_playlist(90.0, "sub_abc.srt");

        assert!(result.contains("#EXTM3U"));
        assert!(result.contains("#EXT-X-VERSION:6"));
        assert!(result.contains("#EXT-X-TARGETDURATION:90"));
        assert!(result.contains("#EXTINF:90.000000,"));
        assert!(result.contains("sub_abc.srt"));
        assert!(result.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn build_single_segment_playlist_duration_is_ceiled() {
        let result = build_single_segment_playlist(60.5, "file.srt");

        assert!(result.contains("#EXT-X-TARGETDURATION:61"));
    }

    // ========== what the file holds ==========

    #[test]
    fn build_master_playlist_treats_embedded_cover_art_as_audio_only() {
        // A FLAC/MP3 with embedded cover art has an mjpeg VIDEO stream; it must get the
        // audio-only variants, not video variants (FFmpeg cannot transcode the artwork).
        let cover_art =
            Stream { width: 500, height: 500, ..Stream::new(Uuid::new_v4(), 1, StreamCodecType::Video, Some("mjpeg")) };
        let streams = vec![audio_stream(0, Some("eng"), None), cover_art];

        let result = master(&streams, true, true, WEBVTT);

        assert!(!result.contains("stream_video_"), "cover art must not produce video variants");
        assert!(result.contains("stream_audio_0_"), "audio-only variants expected");
    }

    #[test]
    fn the_copy_variant_names_what_the_file_holds() {
        let streams = vec![video("h264", Some("High"), Some(41), "yuv420p", Some("bt709")), audio("eac3")];
        let master = master(&streams, true, true, WEBVTT);

        let copy = variant_of(&master, "stream_video_copy.m3u8");
        assert!(copy.contains("CODECS=\"avc1.640029,ec-3\""), "{copy}");
        assert!(copy.contains("FRAME-RATE=23.976"), "{copy}");
        assert!(copy.contains("VIDEO-RANGE=SDR"), "{copy}");
        let encoded = variant_of(&master, "stream_video_720p.m3u8");
        assert!(encoded.contains("CODECS=\"avc1.640028,mp4a.40.2\""), "{encoded}");
        assert!(!encoded.contains("VIDEO-RANGE"), "{encoded}");
    }

    #[test]
    fn a_dvd_rip_is_not_called_h264() {
        let streams = vec![video("mpeg2video", Some("Main"), Some(8), "yuv420p", None), audio("ac3")];
        let master = master(&streams, true, true, WEBVTT);

        let copy = variant_of(&master, "stream_video_copy.m3u8");
        assert!(copy.contains("CODECS=\"mp4v.61,ac-3\""), "{copy}");
        assert!(!copy.contains("avc1"), "{copy}");
        assert!(variant_of(&master, "stream_video_480p.m3u8").contains("avc1.640028,mp4a.40.2"));
    }

    #[test]
    fn a_codec_without_a_name_leaves_the_codecs_out() {
        let streams = vec![video("theora", None, None, "yuv420p", None), audio("aac")];
        let master = master(&streams, true, false, WEBVTT);

        assert!(!variant_of(&master, "stream_video_copy.m3u8").contains("CODECS"), "{master}");
    }

    #[test]
    fn sound_that_mpeg_ts_cannot_carry_is_named_as_the_aac_it_becomes() {
        let streams = vec![video("h264", Some("Main"), Some(31), "yuv420p", None), audio("flac")];
        let master = master(&streams, true, false, WEBVTT);

        assert!(variant_of(&master, "stream_video_copy.m3u8").contains("CODECS=\"avc1.4D001F,mp4a.40.2\""), "{master}");
    }

    #[test]
    fn converted_sound_of_the_copy_variant_is_named_aac() {
        let streams = vec![video("h264", Some("High"), Some(40), "yuv420p", None), audio("dts")];
        let master =
            build_master_playlist(&streams, &MasterRequest { convert_audio: true, ..MasterRequest::new(true, false, WEBVTT) });

        assert!(variant_of(&master, "stream_video_copy.m3u8").contains("CODECS=\"avc1.640028,mp4a.40.2\""), "{master}");
    }

    #[test]
    fn hdr_and_dolby_vision_are_told() {
        let hevc = Stream {
            dv_profile: Some(8),
            dv_level: Some(6),
            dv_compatibility: Some(1),
            ..video("hevc", Some("Main 10"), Some(153), "yuv420p10le", Some("smpte2084"))
        };
        let master = master(&[hevc, audio("truehd")], true, false, WEBVTT);
        let copy = variant_of(&master, "stream_video_copy.m3u8");

        assert!(copy.contains("CODECS=\"hvc1.2.4.L153.B0,mlpa\""), "{copy}");
        assert!(copy.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.06/db1p\""), "{copy}");
        assert!(copy.contains("VIDEO-RANGE=PQ"), "{copy}");
    }

    #[test]
    fn dolby_vision_without_a_picture_for_other_players_is_the_codec_itself() {
        let hevc = Stream {
            dv_profile: Some(5),
            dv_level: Some(6),
            dv_compatibility: Some(0),
            ..video("hevc", Some("Main 10"), Some(150), "yuv420p10le", Some("unknown"))
        };
        let master = master(&[hevc, audio("eac3")], true, false, WEBVTT);
        let copy = variant_of(&master, "stream_video_copy.m3u8");

        assert!(copy.contains("CODECS=\"dvh1.05.06,ec-3\""), "{copy}");
        assert!(!copy.contains("SUPPLEMENTAL-CODECS"), "{copy}");
        assert!(copy.contains("VIDEO-RANGE=PQ"), "{copy}");
    }

    #[test]
    fn a_file_analysed_before_the_format_was_stored_keeps_what_can_be_said() {
        let master = master(&film(), true, false, WEBVTT);
        let copy = variant_of(&master, "stream_video_copy.m3u8");

        assert!(copy.contains("CODECS=\"avc1.640028,mp4a.40.2\""), "{copy}");
        assert!(!copy.contains("VIDEO-RANGE"), "{copy}");
        assert!(!copy.contains("FRAME-RATE"), "{copy}");
    }

    #[test]
    fn fragmented_mp4_is_given_for_the_copied_video_only() {
        let file = vec![video("hevc", Some("Main 10"), Some(153), "yuv420p10le", Some("smpte2084")), audio("eac3")];

        let master = build_master_playlist(&file, &MasterRequest { fmp4: true, ..MasterRequest::new(true, true, WEBVTT) });

        assert!(master.contains("stream_video_fmp4.m3u8"), "{master}");
        assert!(!master.contains("stream_video_copy.m3u8"), "{master}");
        assert!(master.contains("stream_video_720p.m3u8"), "{master}");
        assert!(variant_of(&master, "stream_video_fmp4.m3u8").contains("CODECS=\"hvc1.2.4.L153.B0,ec-3\""), "{master}");
    }

    #[test]
    fn fragmented_mp4_is_not_given_for_a_video_it_cannot_hold() {
        let file = vec![video("mpeg2video", Some("Main"), Some(8), "yuv420p", None), audio("ac3")];

        let master = build_master_playlist(&file, &MasterRequest { fmp4: true, ..MasterRequest::new(true, false, WEBVTT) });

        assert!(master.contains("stream_video_copy.m3u8"), "{master}");
        assert!(!master.contains("fmp4"), "{master}");
    }

    #[test]
    fn av1_and_vp9_are_named_in_fragmented_mp4_only() {
        for codec in ["av1", "vp9"] {
            let file = vec![video(codec, None, Some(-99), "yuv420p10le", Some("smpte2084")), audio("ac3")];

            let asked = build_master_playlist(&file, &MasterRequest { fmp4: true, ..MasterRequest::new(true, false, WEBVTT) });
            let variant = variant_of(&asked, "stream_video_fmp4.m3u8");
            assert!(variant.contains(if codec == "av1" { "CODECS=\"av01.0." } else { "CODECS=\"vp09.02." }), "{asked}");
            assert!(variant.contains("VIDEO-RANGE=PQ"), "{asked}");

            let unasked = master(&file, true, false, WEBVTT);
            assert!(!variant_of(&unasked, "stream_video_copy.m3u8").contains("CODECS"), "{unasked}");
        }
    }

    #[test]
    fn the_playlist_of_fragmented_mp4_names_its_header_and_its_segments() {
        let playlist = build_stream_playlist("stream_video_fmp4.m3u8", &[0.0, 4.0], 9.5).unwrap();

        assert!(playlist.contains("#EXT-X-MAP:URI=\"seg_video_fmp4_init.mp4\""), "{playlist}");
        assert!(playlist.contains("seg_video_fmp4_00000.m4s\n"), "{playlist}");
        assert!(playlist.contains("seg_video_fmp4_00001.m4s\n"), "{playlist}");
        assert!(!playlist.contains(".ts"), "{playlist}");
        assert!(playlist.find("#EXT-X-MAP").unwrap() < playlist.find("#EXTINF").unwrap(), "{playlist}");
        assert_eq!(Ok(StreamRole::VideoCopy), role_of("stream_video_fmp4.m3u8"));
    }

    // ========== sound for a television ==========

    #[test]
    fn sound_converted_to_ac3_is_only_what_a_television_does_not_read() {
        let master =
            build_master_playlist(&disc(), &MasterRequest { convert_audio: true, convert_to_ac3: true, ..as_it_is() });

        for playlist in [
            "stream_audio_1_ac3.m3u8",
            "stream_audio_2_copy.m3u8",
            "stream_audio_3_ac3.m3u8",
            "stream_audio_4_ac3.m3u8",
            "stream_audio_5_copy.m3u8",
        ] {
            assert!(rendition_of(&master, playlist).contains("GROUP-ID=\"audio-ac3\""), "{master}");
        }
        let copy = variant_of(&master, "stream_video_copy.m3u8");
        assert!(copy.contains("AUDIO=\"audio-ac3\""), "{copy}");
        assert!(copy.contains("CODECS=\"hvc1.2.4.L153.B0,ac-3\""), "{copy}");
        // The group tells a player that it was understood, and older ones look for these two.
        assert!(!master.contains("audio-copy"), "{master}");
        assert!(!master.contains("audio-192k"), "{master}");
    }

    #[test]
    fn converting_to_ac3_needs_converting_at_all() {
        assert_eq!(
            build_master_playlist(&disc(), &as_it_is()),
            build_master_playlist(&disc(), &MasterRequest { convert_to_ac3: true, ..as_it_is() })
        );
    }

    #[test]
    fn the_re_encoded_variants_keep_their_aac_beside_ac3() {
        let request = MasterRequest { transcode: true, convert_audio: true, convert_to_ac3: true, ..as_it_is() };
        let master = build_master_playlist(&disc(), &request);

        assert!(variant_of(&master, "stream_video_copy.m3u8").contains("AUDIO=\"audio-ac3\""), "{master}");
        assert!(variant_of(&master, "stream_video_720p.m3u8").contains("AUDIO=\"audio-192k\""), "{master}");
        assert_eq!(1, count(&master, "DEFAULT=YES"), "{master}");
    }

    #[test]
    fn re_encoded_variants_alone_can_have_dolby_digital() {
        let master =
            build_master_playlist(&disc(), &MasterRequest { convert_audio: true, convert_to_ac3: true, ..converted() });

        assert!(variant_of(&master, "stream_video_720p.m3u8").contains("AUDIO=\"audio-ac3\""), "{master}");
        rendition_of(&master, "stream_audio_2_copy.m3u8");
        rendition_of(&master, "stream_audio_4_ac3.m3u8");
        assert!(!master.contains("audio-192k"), "{master}");
        // Sound as it is in the file, for a receiver, goes before it.
        let copied = build_master_playlist(
            &disc(),
            &MasterRequest { copy_audio: true, convert_audio: true, convert_to_ac3: true, ..converted() },
        );
        assert!(variant_of(&copied, "stream_video_720p.m3u8").contains("AUDIO=\"audio-copy\""), "{copied}");
    }

    #[test]
    fn a_1080p_variant_is_only_there_when_asked_for_and_of_use() {
        let film = disc();
        let full_hd = || MasterRequest { full_hd: true, ..converted() };
        assert!(!build_master_playlist(&film, &converted()).contains("1080p"));
        let master = build_master_playlist(&film, &full_hd());
        let variant = variant_of(&master, "stream_video_1080p.m3u8");
        assert!(variant.contains("RESOLUTION=1920x1080") && variant.contains("CODECS=\"avc1.640028"), "{variant}");
        assert!(master.find("stream_video_1080p").unwrap() < master.find("stream_video_720p").unwrap(), "{master}");
        // Nothing is re-encoded for the file as it is, nor for a burned-in subtitle at that size.
        assert!(!build_master_playlist(&film, &MasterRequest { full_hd: true, ..as_it_is() }).contains("1080p"));
        let burned = MasterRequest { burn_subtitle: Some(Uuid::new_v4()), ..full_hd() };
        assert!(!build_master_playlist(&film, &burned).contains("1080p"));
        let small = Stream { width: 1280, height: 720, ..Stream::new(Uuid::new_v4(), 0, StreamCodecType::Video, Some("av1")) };
        assert!(!build_master_playlist(&[small], &full_hd()).contains("1080p"));
        assert_eq!("master_d0_t1_sSRT_h1080.m3u8", full_hd().cache_filename());
    }

    #[test]
    fn dolby_digital_plus_comes_in_fragmented_mp4_when_asked_for() {
        let copied = build_master_playlist(&disc(), &MasterRequest { fmp4_audio: true, ..as_it_is() });
        assert!(!rendition_of(&copied, "stream_audio_3_fmp4.m3u8").is_empty());
        assert!(!rendition_of(&copied, "stream_audio_1_copy.m3u8").is_empty());
        assert!(!rendition_of(&copied, "stream_audio_2_copy.m3u8").is_empty());

        let converted = build_master_playlist(
            &disc(),
            &MasterRequest { convert_audio: true, convert_to_ac3: true, fmp4_audio: true, ..as_it_is() },
        );
        assert!(!rendition_of(&converted, "stream_audio_3_fmp4.m3u8").is_empty());
        assert!(!rendition_of(&converted, "stream_audio_1_ac3.m3u8").is_empty());
    }

    #[test]
    fn the_track_asked_for_is_the_default_and_named_in_the_codecs() {
        let disc = disc();
        let ac3 = disc[2].id;

        let master = build_master_playlist(&disc, &MasterRequest { default_audio: Some(ac3), ..as_it_is() });

        assert!(rendition_of(&master, "stream_audio_2_copy.m3u8").contains("DEFAULT=YES"), "{master}");
        assert_eq!(1, count(&master, "DEFAULT=YES"), "{master}");
        assert!(variant_of(&master, "stream_video_copy.m3u8").contains("CODECS=\"hvc1.2.4.L153.B0,ac-3\""), "{master}");
        // One that is not there leaves the first.
        assert_eq!(
            build_master_playlist(&disc, &as_it_is()),
            build_master_playlist(&disc, &MasterRequest { default_audio: Some(Uuid::new_v4()), ..as_it_is() })
        );
    }

    #[test]
    fn the_playlist_of_sound_in_fragmented_mp4_names_its_header_and_its_segments() {
        let playlist = build_stream_playlist("stream_audio_3_fmp4.m3u8", &[0.0, 4.0], 9.5).unwrap();

        assert!(playlist.contains("#EXT-X-MAP:URI=\"seg_audio_3_fmp4_init.mp4\""), "{playlist}");
        assert!(playlist.contains("seg_audio_3_fmp4_00001.m4s\n"), "{playlist}");
        assert!(!playlist.contains(".ts"), "{playlist}");
        assert_eq!(Ok(StreamRole::Audio(3)), role_of("stream_audio_3_fmp4.m3u8"));
        assert!(pass_work_dir::is_fmp4_init("seg_audio_3_fmp4_init.mp4"));
        assert_eq!(Some(1), pass_work_dir::index_of("seg_audio_3_fmp4_00001.m4s", "seg_audio_3_fmp4_"));
    }

    #[test]
    fn every_way_of_asking_has_its_own_cache_entry() {
        let track = Uuid::new_v4();
        // Known to nodes of an earlier version: these names may not change.
        assert_eq!("master_d1_t0_sSRT.m3u8", as_it_is().cache_filename());
        assert_eq!(
            "master_d1_t0_sSRT_aconv_fmp4.m3u8",
            MasterRequest { convert_audio: true, fmp4: true, ..as_it_is() }.cache_filename()
        );
        assert_eq!(
            format!("master_d1_t0_sSRT_aconv_ac3_afmp4_a-{track}.m3u8"),
            MasterRequest { convert_audio: true, convert_to_ac3: true, fmp4_audio: true, default_audio: Some(track), ..as_it_is() }
                .cache_filename()
        );
    }
}
