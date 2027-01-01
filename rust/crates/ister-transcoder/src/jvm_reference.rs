//! Replays what the JVM implementation answered for a few thousand inputs, most of them random,
//! and asks the same of this crate. The file is written by `tests/jvm-reference/generate.sh`;
//! a line is a kind, the inputs and what the JVM said, tab-separated.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use ister_wire::enums::SubtitleFormat;
use uuid::Uuid;

use crate::bitmapsub::{BitmapSubtitle, pgs, sprite_sheet, vobsub};
use crate::{
    AudioQuality, HardwareAccel, MasterRequest, SeekRecipe, SegmentGrid, Stream, StreamCodecType, StreamRole, VideoQuality,
    burn_in, hls_codecs, java_fmt, playlist, seek_recipe, tone_map, video_encoding,
};

const NAN_BITS: &str = "7ff8000000000000";

fn unescape(value: &str) -> Option<String> {
    if value == "~" {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    Some(out)
}

fn escape(value: Option<&str>) -> String {
    match value {
        None => "~".to_string(),
        Some(value) => value.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t").replace('\r', "\\r"),
    }
}

fn text(value: &str) -> String {
    unescape(value).unwrap_or_default()
}

fn number(bits: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(bits, 16).unwrap())
}

fn optional<T: std::str::FromStr>(value: &str) -> Option<T> {
    if value == "~" { None } else { value.parse().ok() }
}

fn numbers(list: &str) -> Vec<f64> {
    list.trim_matches(['[', ']']).split(',').filter(|bits| !bits.is_empty()).map(number).collect()
}

fn bits(value: f64) -> String {
    format!("{:x}", value.to_bits())
}

fn bits_of(values: &[f64]) -> String {
    let mut out = String::from("[");
    for value in values {
        let _ = write!(out, "{},", bits(*value));
    }
    out + "]"
}

fn crc(text: &str) -> String {
    crc32fast::hash(text.as_bytes()).to_string()
}

fn pixels_crc(argb: &[u32]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    for pixel in argb {
        hasher.update(&pixel.to_be_bytes());
    }
    hasher.finalize()
}

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
}

fn stream(spec: &str) -> Stream {
    let f: Vec<&str> = spec.split('|').collect();
    Stream {
        id: f[0].parse().unwrap(),
        stream_index: f[1].parse().unwrap(),
        codec_type: StreamCodecType::from_column(f[2]),
        codec_name: unescape(f[3]),
        width: f[4].parse().unwrap(),
        height: f[5].parse().unwrap(),
        path: String::new(),
        language: unescape(f[6]),
        title: unescape(f[7]),
        profile: unescape(f[8]),
        level: optional(f[9]),
        pix_fmt: unescape(f[10]),
        color_transfer: unescape(f[11]),
        frame_rate: (f[12] != "~").then(|| number(f[12])),
        dv_profile: optional(f[13]),
        dv_level: optional(f[14]),
        dv_compatibility: optional(f[15]),
    }
}

fn recipe(r: &SeekRecipe) -> String {
    [
        r.seek_to.map_or(NAN_BITS.to_string(), bits),
        r.drop_prior_packets.to_string(),
        r.initial_offset.map_or(NAN_BITS.to_string(), bits),
        bits_of(&r.segment_times),
        r.force_key_frames.as_deref().map_or("~".to_string(), bits_of),
        r.start_number.to_string(),
        r.first_valid_index.to_string(),
        bits(r.expected_first_pts),
        r.seeks().to_string(),
        seek_recipe::format_times(&r.segment_times),
    ]
    .join("\t")
}

fn role(name: &str) -> String {
    let (kind, index) = match playlist::role_of(name) {
        Ok(StreamRole::VideoCopy) => ("VIDEO_COPY", -1),
        Ok(StreamRole::VideoEncode) => ("VIDEO_ENCODE", -1),
        Ok(StreamRole::Audio(index)) => ("AUDIO", index),
        Ok(StreamRole::Subtitle) => ("SUBTITLE", -1),
        Err(e) => return format!("ERR {e}"),
    };
    format!("StreamRole[kind={kind}, audioStreamIndex={index}]")
}

fn quality_name(quality: VideoQuality) -> &'static str {
    match quality {
        VideoQuality::Copy => "COPY",
        VideoQuality::Q720p => "Q720P",
        VideoQuality::Q480p => "Q480P",
        VideoQuality::Q1080p => "Q1080P",
    }
}

fn quality(label: &str) -> VideoQuality {
    VideoQuality::from_label(label).unwrap()
}

fn dump(subtitle: &BitmapSubtitle) -> String {
    let mut out = format!("{}x{}", subtitle.width, subtitle.height);
    for cue in &subtitle.cues {
        let _ = write!(out, ";{cue}#{}", pixels_crc(&cue.argb));
    }
    out
}

/// What a damaged stream gave is kept in full only when it is short.
fn damaged_dump(op: &str, dump: String) -> String {
    if op == "id" || dump.len() < 100 { dump } else { format!("crc:{}", crc(&dump)) }
}

/// The bytes of a subtitle stream after `op`: as they are, cut off, or with bytes replaced.
fn damaged(base: &[u8], op: &str) -> Vec<u8> {
    let mut data = base.to_vec();
    if let Some(cut) = op.strip_prefix("cut:") {
        data.truncate(cut.parse().unwrap());
    } else if let Some(sets) = op.strip_prefix("set:") {
        for set in sets.split(':') {
            let (pos, value) = set.split_once('=').unwrap();
            data[pos.parse::<usize>().unwrap()] = value.parse().unwrap();
        }
    }
    data
}

fn sheets(subtitle: &BitmapSubtitle, base_name: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut pictures = String::new();
    let mut index = String::new();
    for file in sprite_sheet::write(subtitle, dir.path(), base_name).unwrap() {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with(".png") {
            let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&file).unwrap())).read_info().unwrap();
            let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut rgba).unwrap();
            let argb: Vec<u32> = rgba.chunks_exact(4).map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect();
            let _ = write!(pictures, "{name}:{}x{}:{},", info.width, info.height, pixels_crc(&argb));
        } else {
            index = escape(Some(&std::fs::read_to_string(&file).unwrap()));
        }
    }
    format!("{pictures}\t{index}")
}

#[derive(Default)]
struct Replay {
    streams: HashMap<String, Vec<Stream>>,
    pgs: HashMap<String, Vec<u8>>,
    vob: HashMap<String, (Vec<String>, Vec<u8>)>,
}

impl Replay {
    /// What the JVM answered for the inputs of a line and what this crate answers, in the same
    /// form; `None` for a line that only gives inputs to later ones.
    fn answer(&mut self, f: &[&str]) -> Option<(String, String)> {
        let (from, answer) = match f[0] {
            "fmt" => {
                let v = number(f[1]);
                (2, [java_fmt::fixed(v, 0), java_fmt::fixed(v, 3), java_fmt::fixed(v, 6)].join("\t"))
            }
            "streams" => {
                self.streams.insert(f[1].to_string(), f[2].split(';').filter(|s| !s.is_empty()).map(stream).collect());
                return None;
            }
            "codec" => {
                let s = &self.streams[f[1]][f[2].parse::<usize>().unwrap()];
                let audio: String = [AudioQuality::Copy, AudioQuality::Q192k, AudioQuality::Q64k, AudioQuality::Ac3, AudioQuality::CopyFmp4]
                    .iter()
                    .map(|quality| escape(hls_codecs::audio(s, *quality)) + ",")
                    .collect();
                let answers = [
                    escape(hls_codecs::video(s).as_deref()),
                    escape(hls_codecs::supplemental(s).as_deref()),
                    escape(hls_codecs::range(s)),
                    escape(hls_codecs::frame_rate(s).as_deref()),
                    escape(hls_codecs::fmp4_tag(s)),
                    hls_codecs::fmp4_only(s).to_string(),
                    hls_codecs::read_from_mpeg_ts(s).to_string(),
                    hls_codecs::fmp4_audio(s).to_string(),
                    audio,
                    playlist::is_image_subtitle(s).to_string(),
                    playlist::is_real_video_stream(s).to_string(),
                ];
                (3, answers.join("\t"))
            }
            "master" => {
                let flags: u32 = f[2].parse().unwrap();
                let on = |bit: u32| flags & bit != 0;
                let request = MasterRequest {
                    direct: on(1),
                    transcode: on(2),
                    subtitle_format: if on(4) { SubtitleFormat::Srt } else { SubtitleFormat::Webvtt },
                    copy_audio: on(8),
                    convert_audio: on(16),
                    convert_to_ac3: on(32),
                    fmp4: on(64),
                    fmp4_audio: on(128),
                    full_hd: f[3] == "true",
                    burn_subtitle: optional::<Uuid>(f[4]),
                    default_audio: optional::<Uuid>(f[5]),
                };
                let master = playlist::build_master_playlist(&self.streams[f[1]], &request);
                let whole = if f[8] == "-" { "-".to_string() } else { escape(Some(&master)) };
                (6, [request.cache_filename(), crc(&master), whole].join("\t"))
            }
            "names" => {
                let streams: Vec<&Stream> = self.streams[f[1]].iter().collect();
                (2, escape(Some(&playlist::rendition_names(&streams).join("\n"))))
            }
            "stream" => {
                let name = text(f[1]);
                let built = match playlist::build_stream_playlist(&name, &numbers(f[2]), number(f[3])) {
                    Ok(built) => escape(Some(&built)),
                    Err(e) => format!("ERR {e}"),
                };
                // What went wrong is worded by each implementation; that it went wrong is the answer.
                let said = |answer: &str| if answer.starts_with("ERR") { "ERR".to_string() } else { answer.to_string() };
                let seek_tagged = escape(Some(&playlist::with_seek_tag(f[4])));
                let actual = [said(&built), said(&role(&name)), seek_tagged].join("\t");
                return Some(([said(f[4]), said(f[5]), f[6].to_string()].join("\t"), actual));
            }
            "single" => (2, escape(Some(&playlist::build_single_segment_playlist(number(f[1]), "sub_abc.srt")))),
            "recipe" => {
                let starts = numbers(f[1]);
                let grid = SegmentGrid::new(starts.clone(), number(f[2]));
                let k: i32 = f[3].parse().unwrap();
                let p = number(f[4]);
                let answers = [
                    recipe(&SeekRecipe::video(&grid, k, true, p)),
                    recipe(&SeekRecipe::video(&grid, k, false, p)),
                    recipe(&SeekRecipe::audio_copy(&grid, k, p)),
                    recipe(&SeekRecipe::aac_encode(&grid, k, p)),
                    recipe(&SeekRecipe::ac3_encode(&grid, k, p)),
                    bits(seek_recipe::first_aac_frame(starts[k.max(0) as usize], p)),
                    bits_of(grid.cut_times()),
                    grid.segment_count().to_string(),
                ];
                (5, answers.join("\t"))
            }
            "trim" => {
                let starts = numbers(f[1]);
                let (a, b, c) = (number(f[2]), number(f[3]), number(f[4]));
                let three = SegmentGrid::trim(&starts, a, c);
                let four = SegmentGrid::trim_to(&starts, a, b, c);
                (5, [bits_of(&three.starts), bits(three.end), bits_of(&four.starts), bits(four.end)].join("\t"))
            }
            "scale" => {
                let (q, hw, transfer) = (quality(f[1]), text(f[2]), unescape(f[3]));
                let tone_map = tone_map::filter_for(transfer.as_deref());
                let accel = HardwareAccel::from_string(&hw);
                let answers = [
                    escape(tone_map.as_deref()),
                    escape(video_encoding::scale_filter(q, &hw, tone_map.as_deref()).as_deref()),
                    escape(video_encoding::software_scale_filter(q, &hw, tone_map.as_deref()).as_deref()),
                    escape(Some(&accel.input_args("/dev/dri/renderD128").join(" "))),
                    escape(Some(&accel.software_input_args("/dev/dri/renderD128").join(" "))),
                    escape(accel.encoder()),
                    escape(accel.preset()),
                ];
                (4, answers.join("\t"))
            }
            "escape" => (2, escape(Some(&burn_in::escape(&text(f[1]))))),
            "textfilter" => {
                let seek = number(f[2]);
                (3, escape(Some(&burn_in::text_filter(Path::new(&text(f[1])), (!seek.is_nan()).then_some(seek)))))
            }
            "bitmapgraph" => {
                let source = burn_in::Source {
                    stream_id: Uuid::from_u64_pair(7, 9),
                    bitmap: true,
                    stream_index: 3,
                    video_width: optional(f[1]),
                };
                (3, escape(Some(&burn_in::bitmap_filter_graph(&source, &text(f[2])))))
            }
            "burnlabel" => {
                let label = text(f[1]);
                let answers = [
                    burn_in::is_burn_label(Some(&label)).to_string(),
                    burn_in::quality_of(&label).map_or("ERR", quality_name).to_string(),
                    match burn_in::stream_id_of(&label) {
                        Ok(Some(id)) => id.to_string(),
                        Ok(None) => "null".to_string(),
                        Err(_) => "ERR".to_string(),
                    },
                ];
                (2, answers.join("\t"))
            }
            "pgsbase" => {
                self.pgs.insert(f[1].to_string(), bytes(f[2]));
                return None;
            }
            "pgs" => (3, damaged_dump(f[2], dump(&pgs::parse(&damaged(&self.pgs[f[1]], f[2]))))),
            "vobbase" => {
                self.vob.insert(f[1].to_string(), (text(f[2]).lines().map(str::to_string).collect(), bytes(f[3])));
                return None;
            }
            "vob" => {
                let (idx, sub) = &self.vob[f[1]];
                let answer = dump(&vobsub::parse(idx.iter().map(String::as_str), &damaged(sub, f[2])).unwrap());
                // Where the JVM never came back there is nothing to compare with; coming back is the point.
                (3, if f[3] == "HANG" { "HANG".to_string() } else { damaged_dump(f[2], answer) })
            }
            "vobidx" => {
                let idx = text(f[1]);
                let parsed = vobsub::parse(idx.split('\n'), &self.vob["0"].1);
                (2, parsed.as_ref().map_or("ERR NumberFormatException".to_string(), |parsed| damaged_dump("", dump(parsed))))
            }
            "sheet" => {
                let subtitle = match f[1] {
                    "pgs" => pgs::parse(&self.pgs[f[2]]),
                    _ => {
                        let (idx, sub) = &self.vob[f[2]];
                        vobsub::parse(idx.iter().map(String::as_str), sub).unwrap()
                    }
                };
                (3, sheets(&subtitle, &format!("bsub_{}{}", &f[1][..1], f[2])))
            }
            other => panic!("a kind of line this replay does not know: {other}"),
        };
        Some((f[from..].join("\t"), answer))
    }
}

#[test]
fn this_crate_answers_as_the_jvm_did() {
    let path = std::env::var("ISTER_JVM_REFERENCE")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/jvm-reference/reference.tsv").to_string());
    let reference = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut replay = Replay::default();
    let mut compared: HashMap<String, usize> = HashMap::new();
    let mut differing: HashMap<String, Vec<String>> = HashMap::new();
    for (number, line) in reference.lines().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        let Some((expected, answer)) = replay.answer(&fields) else { continue };
        *compared.entry(fields[0].to_string()).or_default() += 1;
        if answer != expected {
            let inputs: String = line.chars().take(200).collect();
            let difference = format!("line {}: {inputs}\n{answer}\nINSTEAD OF\n{expected}", number + 1);
            differing.entry(fields[0].to_string()).or_default().push(difference);
        }
    }
    let mut report = String::new();
    for (kind, differences) in &differing {
        let _ = writeln!(report, "\n=== {kind}: {} of {} differ", differences.len(), compared[kind]);
        for difference in differences.iter().take(3) {
            let _ = writeln!(report, "{}", difference.chars().take(3000).collect::<String>());
        }
    }
    assert!(differing.is_empty(), "{report}");
    for kind in ["fmt", "codec", "master", "names", "stream", "recipe", "trim", "scale", "textfilter", "pgs", "vob", "sheet"] {
        assert!(compared.get(kind).is_some_and(|count| *count > 0), "no {kind} line in {path}");
    }
}
