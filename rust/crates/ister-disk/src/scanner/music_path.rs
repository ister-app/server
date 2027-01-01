//! The layout of a MUSIC library, relative to its root:
//!
//! ```text
//!   {root}/{Artist Name}/
//!   {root}/{Artist Name}/{Album Name (optional year)}/
//!   {root}/{Artist Name}/{Album Name (optional year)}/NN - Track Title.flac
//!   {root}/{Artist Name}/artist.nfo
//!   {root}/{Artist Name}/artist.jpg
//!   {root}/{Artist Name}/{Album Name}/album.nfo
//!   {root}/{Artist Name}/{Album Name}/cover.jpg
//! ```

use std::sync::LazyLock;

use regex::Regex;

use crate::path_strings::root_prefix;
use crate::text;
use crate::types::{DirType, FileType};

static NAME_AND_YEAR: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"^(.*?){ws}*\(([0-9]{{4}})\){ws}*$", ws = text::WS)));
static TRACK_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^([0-9]+)(?:[-./ \t\n\x0B\x0C\r].*)?$"));
// A CD holds at most 99 tracks, so "15-405" is track 15 with the title "405", not disc 15.
static DISC_TRACK: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^([0-9]+)[-./]([0-9]{1,2})(?:[-./ \t\n\x0B\x0C\r].*)?$"));

const AUDIO_EXTENSIONS: [&str; 8] = ["mp3", "flac", "aac", "opus", "ogg", "wav", "m4a", "wma"];
const IMAGE_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const ARTIST_IMAGE_NAMES: [&str; 4] = ["artist", "folder", "background", "thumb"];
const ALBUM_IMAGE_NAMES: [&str; 2] = ["cover", "folder"];
const FORMAT_SUFFIXES: [&str; 16] = [
    " FLAC", " MP3", " AAC", " WAV", " OGG", " OPUS", " WMA", " M4A", " (FLAC)", " (MP3)", " (AAC)", " (WAV)",
    " [FLAC]", " [MP3]", " [AAC]", " [WAV]",
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the path patterns are constants and compile")
}

/// What a path in a music library is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicPathObject {
    pub artist_name: Option<String>,
    pub artist_year: i32,
    pub album_name: Option<String>,
    pub album_year: i32,
    pub track_number: i32,
    pub disc_number: i32,
    pub dir_type: DirType,
    pub file_type: FileType,
    /// `{root}/{Album (year)}/NN - Track.flac`: no artist folder, the first level is the album.
    pub flat_album_structure: bool,
}

impl MusicPathObject {
    fn empty() -> Self {
        Self {
            artist_name: None,
            artist_year: 0,
            album_name: None,
            album_year: 0,
            track_number: 0,
            disc_number: 1,
            dir_type: DirType::None,
            file_type: FileType::None,
            flat_album_structure: false,
        }
    }

    /// Guesses whether the path is a directory from its last segment: no dot means directory.
    /// Only for callers that don't know; an artist like "R.E.M." defeats the guess, so use
    /// [`MusicPathObject::parse`] whenever the caller knows what the path points at.
    pub fn guess(library_root: &str, current_path: &str) -> Self {
        Self::parse(library_root, current_path, !text::last_segment_has_extension(current_path))
    }

    /// `directory`: whether `current_path` itself is a directory (a file's parent segments
    /// always are).
    pub fn parse(library_root: &str, current_path: &str, directory: bool) -> Self {
        let mut object = Self::empty();
        let root = root_prefix(library_root);
        let Some(relative) = current_path.strip_prefix(root.as_str()) else {
            return object;
        };
        if relative.is_empty() {
            return object;
        }
        let parts: Vec<&str> = relative.split('/').collect();
        match parts.len() {
            1 => object.parse_one_level(&parts, directory),
            2 => object.parse_two_levels(&parts, directory),
            _ => object.parse_three_plus_levels(&parts, directory),
        }
        object
    }

    fn parse_one_level(&mut self, parts: &[&str], directory: bool) {
        if directory {
            self.artist_name = Some(artist_name(parts[0]));
            self.artist_year = year(parts[0]);
            self.dir_type = DirType::Artist;
        }
    }

    fn parse_two_levels(&mut self, parts: &[&str], directory: bool) {
        let artist = artist_name(parts[0]);
        let item = parts[1];
        if directory {
            // parts[0] is a genuine artist directory here, so a trailing (YYYY) is the artist's year.
            self.artist_year = year(parts[0]);
            self.album_name = Some(album_name(item, Some(&artist)));
            self.album_year = album_year(item);
            self.dir_type = DirType::Album;
        } else {
            self.dir_type = DirType::Artist;
            self.set_file_type_for_artist_file(item);
            let name = text::without_extension(item).to_lowercase();
            let is_album_image =
                self.file_type == FileType::Image && ALBUM_IMAGE_NAMES.iter().any(|n| name.contains(n));
            if self.file_type == FileType::Audio || is_album_image {
                self.album_name = Some(album_name(parts[0], None));
                self.album_year = album_year(parts[0]);
                self.flat_album_structure = true;
            }
        }
        self.artist_name = Some(artist);
    }

    fn parse_three_plus_levels(&mut self, parts: &[&str], directory: bool) {
        let artist = artist_name(parts[0]);
        self.artist_year = year(parts[0]);
        self.album_name = Some(album_name(parts[1], Some(&artist)));
        self.album_year = album_year(parts[1]);
        self.artist_name = Some(artist);
        self.dir_type = DirType::Album;
        if !directory {
            self.set_file_type_for_album_file(parts[parts.len() - 1]);
        }
    }

    fn set_file_type_for_artist_file(&mut self, file_name: &str) {
        let ext = text::extension(file_name).to_lowercase();
        let ext = ext.as_str();
        let name = text::without_extension(file_name).to_lowercase();
        if IMAGE_EXTENSIONS.contains(&ext)
            && (ARTIST_IMAGE_NAMES.iter().any(|n| name.contains(n)) || ALBUM_IMAGE_NAMES.iter().any(|n| name.contains(n)))
        {
            self.file_type = FileType::Image;
        } else if ext == "nfo" && name == "artist" {
            self.file_type = FileType::Nfo;
        } else if AUDIO_EXTENSIONS.contains(&ext) {
            self.file_type = FileType::Audio;
            self.parse_track_info(file_name);
        }
    }

    fn set_file_type_for_album_file(&mut self, file_name: &str) {
        let ext = text::extension(file_name).to_lowercase();
        let ext = ext.as_str();
        let name = text::without_extension(file_name).to_lowercase();
        if AUDIO_EXTENSIONS.contains(&ext) {
            self.file_type = FileType::Audio;
            self.parse_track_info(file_name);
        } else if IMAGE_EXTENSIONS.contains(&ext) && ALBUM_IMAGE_NAMES.iter().any(|n| name.contains(n)) {
            self.file_type = FileType::Image;
        } else if ext == "nfo" && name == "album" {
            self.file_type = FileType::Nfo;
        }
    }

    fn parse_track_info(&mut self, file_name: &str) {
        let name = text::without_extension(file_name);
        // Disc/track format: "1/01 - Title" or "1-01 - Title"
        if let Some(captures) = DISC_TRACK.captures(name)
            && let (Some(disc), Some(track)) = (number(&captures[1]), number(&captures[2]))
        {
            self.disc_number = disc;
            self.track_number = track;
            return;
        }
        // Plain track number at the start: "01 - Title" or "01. Title"
        if let Some(track) = TRACK_NUMBER.captures(name).and_then(|c| number(&c[1])) {
            self.track_number = track;
            return;
        }
        // Fallback: any " - " segment that starts with a number ("Artist - 20 - Title")
        for segment in text::split_dropping_trailing_empty(name, " - ") {
            if let Some(candidate) = TRACK_NUMBER.captures(text::trim(segment)).and_then(|c| number(&c[1]))
                && candidate > 0
                && candidate < 1000
            {
                self.track_number = candidate;
                return;
            }
        }
        // track_number stays 0: the audio tags correct it later
    }

    /// The disc a file name stands for once the tags have told its track number. "03-7 rings"
    /// reads as disc 3, track 7; when the tag says track 3, the first number was the track all
    /// along and the name holds no disc.
    pub fn disc_number_for_track(path: &str, track_number: i32) -> i32 {
        let mut file = Self::empty();
        file.parse_track_info(path.rfind('/').map_or(path, |slash| &path[slash + 1..]));
        let disc_is_the_track = file.disc_number == track_number && file.track_number != track_number;
        if disc_is_the_track { 1 } else { file.disc_number }
    }
}

fn number(digits: &str) -> Option<i32> {
    digits.parse().ok()
}

fn album_name(dir_name: &str, artist_to_strip: Option<&str>) -> String {
    // The format may come before the year as well as after it.
    let name = without_format(dir_name);
    let mut base = match NAME_AND_YEAR.captures(name) {
        Some(captures) => without_format(captures.get(1).map_or("", |m| m.as_str())),
        None => name,
    };
    // Strip a leading "ArtistName - " prefix if present
    if let Some(artist) = artist_to_strip
        && let Some(rest) = base.strip_prefix(artist).and_then(|rest| rest.strip_prefix(" - "))
    {
        base = text::trim(rest);
    }
    if base.is_empty() { text::trim(dir_name).to_owned() } else { base.to_owned() }
}

/// Strips one known format (case-insensitive) from the end; any other addition is part of the name.
fn without_format(name: &str) -> &str {
    let trimmed = text::trim(name);
    for suffix in FORMAT_SUFFIXES {
        let Some(cut) = trimmed.len().checked_sub(suffix.len()) else {
            continue;
        };
        if trimmed.is_char_boundary(cut) && trimmed[cut..].eq_ignore_ascii_case(suffix) {
            return text::trim(&trimmed[..cut]);
        }
    }
    trimmed
}

fn album_year(dir_name: &str) -> i32 {
    year(without_format(dir_name))
}

fn year(name: &str) -> i32 {
    NAME_AND_YEAR.captures(name).and_then(|c| number(&c[2])).unwrap_or(0)
}

/// Strips an optional trailing "(YYYY)" from an artist directory name ("Ariana Grande (1993)"),
/// keeping the plain name so name-based matching and dedup are unaffected.
fn artist_name(dir_name: &str) -> String {
    match NAME_AND_YEAR.captures(dir_name) {
        Some(captures) => text::strip(&captures[1]).to_owned(),
        None => dir_name.to_owned(),
    }
}
