//! The layout of a BOOK library, relative to its root:
//!
//! ```text
//!   {root}/{Author Name (optional birth year)}/
//!   {root}/{Author Name}/{Book Name}.epub
//!   {root}/{Author Name}/{Book Name (optional year)}/NNN_Chapter Title.mp3
//!   {root}/{Author Name}/{Book Name}/{Book Name}.epub
//!   {root}/{Author Name}/artist.nfo
//!   {root}/{Author Name}/{Book Name}/album.nfo
//!   {root}/{Author Name}/{Book Name}/cover.jpg
//! ```
//!
//! A trailing "(karaoke)" on an epub or book directory name is stripped from the book name so
//! the read-aloud edition lands on the same book as the plain epub and the audiobook folder. It
//! is only a naming convention: whether an epub actually has media overlays is detected from its
//! contents, never from the file name.
//!
//! Audiobook chapter numbers come from the leading digits of the file name ("000_Title.mp3",
//! "01 - Title.mp3"). They may be zero-based; only the ordering matters.

use std::sync::LazyLock;

use regex::Regex;

use crate::path_strings::root_prefix;
use crate::text;
use crate::types::{DirType, FileType};

static YEAR: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"^(.*?){ws}*\(([0-9]{{4}})\){ws}*$", ws = text::WS)));
static KARAOKE: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"^(.*?){ws}*\((?i:karaoke)\){ws}*$", ws = text::WS)));
static CHAPTER_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^([0-9]{1,4})(?:[-._ \t\n\x0B\x0C\r].*)?$"));

const AUDIO_EXTENSIONS: [&str; 9] = ["mp3", "flac", "aac", "opus", "ogg", "wav", "m4a", "m4b", "wma"];
const IMAGE_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const AUTHOR_IMAGE_NAMES: [&str; 4] = ["artist", "folder", "background", "thumb"];
const BOOK_IMAGE_NAMES: [&str; 2] = ["cover", "folder"];
const EPUB_EXTENSION: &str = "epub";

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the path patterns are constants and compile")
}

/// What a path in a book library is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookPathObject {
    pub author_name: Option<String>,
    pub author_year: i32,
    pub book_name: Option<String>,
    pub book_year: i32,
    pub chapter_number: i32,
    pub dir_type: DirType,
    pub file_type: FileType,
}

impl BookPathObject {
    /// Guesses whether the path is a directory from its last segment: no dot means directory.
    /// Only for callers that don't know; a name like "J.K. Rowling" defeats the guess, so use
    /// [`BookPathObject::parse`] whenever the caller knows what the path points at.
    pub fn guess(library_root: &str, current_path: &str) -> Self {
        Self::parse(library_root, current_path, !text::last_segment_has_extension(current_path))
    }

    /// `directory`: whether `current_path` itself is a directory (a file's parent segments
    /// always are).
    pub fn parse(library_root: &str, current_path: &str, directory: bool) -> Self {
        let mut object = Self {
            author_name: None,
            author_year: 0,
            book_name: None,
            book_year: 0,
            chapter_number: 0,
            dir_type: DirType::None,
            file_type: FileType::None,
        };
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
            self.set_author(parts[0]);
            self.dir_type = DirType::Artist;
        }
    }

    fn parse_two_levels(&mut self, parts: &[&str], directory: bool) {
        self.set_author(parts[0]);
        let item = parts[1];
        if directory {
            // Book directory (audiobook folder, or a folder that also holds an epub).
            self.parse_book_name(item);
            self.dir_type = DirType::Album;
        } else {
            self.dir_type = DirType::Artist;
            if text::extension(item).to_lowercase() == EPUB_EXTENSION {
                self.file_type = FileType::Epub;
                self.parse_book_name(text::without_extension(item));
            } else {
                self.set_file_type_for_author_file(item);
            }
        }
    }

    fn parse_three_plus_levels(&mut self, parts: &[&str], directory: bool) {
        self.set_author(parts[0]);
        self.parse_book_name(parts[1]);
        self.dir_type = DirType::Album;
        if !directory {
            self.set_file_type_for_book_file(parts[parts.len() - 1]);
        }
    }

    fn set_author(&mut self, dir_name: &str) {
        self.author_name = Some(strip_year(dir_name).to_owned());
        self.author_year = year(dir_name);
    }

    fn set_file_type_for_author_file(&mut self, file_name: &str) {
        let ext = text::extension(file_name).to_lowercase();
        let name = text::without_extension(file_name).to_lowercase();
        if IMAGE_EXTENSIONS.contains(&ext.as_str()) && AUTHOR_IMAGE_NAMES.iter().any(|n| name.contains(n)) {
            self.file_type = FileType::Image;
        } else if ext == "nfo" && name == "artist" {
            self.file_type = FileType::Nfo;
        }
    }

    fn set_file_type_for_book_file(&mut self, file_name: &str) {
        let ext = text::extension(file_name).to_lowercase();
        let ext = ext.as_str();
        let name = text::without_extension(file_name).to_lowercase();
        if AUDIO_EXTENSIONS.contains(&ext) {
            self.file_type = FileType::Audio;
            self.chapter_number = CHAPTER_NUMBER
                .captures(text::without_extension(file_name))
                .and_then(|c| c[1].parse().ok())
                .unwrap_or(0);
        } else if ext == EPUB_EXTENSION {
            self.file_type = FileType::Epub;
        } else if IMAGE_EXTENSIONS.contains(&ext) && BOOK_IMAGE_NAMES.iter().any(|n| name.contains(n)) {
            self.file_type = FileType::Image;
        } else if ext == "nfo" && (name == "album" || name == "book") {
            self.file_type = FileType::Nfo;
        }
    }

    /// Book name = the directory/file name minus a trailing "(karaoke)" and "(YYYY)" (in any order).
    fn parse_book_name(&mut self, name: &str) {
        let base = strip_karaoke(name);
        self.book_year = year(base);
        let base = strip_karaoke(strip_year(base));
        self.book_name = Some(if base.is_empty() { text::trim(name) } else { base }.to_owned());
    }
}

fn strip_karaoke(name: &str) -> &str {
    match KARAOKE.captures(name) {
        Some(captures) => text::strip(captures.get(1).map_or("", |m| m.as_str())),
        None => text::trim(name),
    }
}

fn strip_year(name: &str) -> &str {
    match YEAR.captures(name) {
        Some(captures) => text::strip(captures.get(1).map_or("", |m| m.as_str())),
        None => text::trim(name),
    }
}

fn year(name: &str) -> i32 {
    YEAR.captures(name).and_then(|c| c[2].parse().ok()).unwrap_or(0)
}
