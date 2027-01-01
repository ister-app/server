//! The layout of a COMIC library, relative to its root. Comics are series-first, the opposite
//! of the author-first book grammar:
//!
//! ```text
//!   {root}/{Series Name (optional start year)}/
//!   {root}/{Series Name}/Volume 27.cbz            (documented convention)
//!   {root}/{Series Name}/Vol 3 - Subtitle.pdf
//!   {root}/{Series Name}/Issue 8.epub
//!   {root}/{Series Name}/attackontitan_vol27.pdf  (tolerated wild patterns)
//!   {root}/{Series Name}/cover.jpg                (series artwork)
//! ```
//!
//! The "(YYYY)" suffix on the series directory is the series start year, not an author birth
//! year; comics have no author in the path. Anything nested deeper than the series directory is
//! ignored.

use std::sync::LazyLock;

use regex::Regex;

use super::comic_file_name;
use crate::path_strings::root_prefix;
use crate::text;
use crate::types::{DirType, FileType};

/// A trailing "(YYYY)"; the part before the match is the name.
pub(crate) static YEAR_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\(([0-9]{{4}})\){}*$", text::WS)).expect("the year pattern is a constant and compiles")
});

const COMIC_EXTENSIONS: [&str; 3] = ["cbz", "pdf", "epub"];
const IMAGE_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const SERIES_IMAGE_NAMES: [&str; 4] = ["cover", "folder", "poster", "background"];

/// What a path in a comic library is.
#[derive(Debug, Clone, PartialEq)]
pub struct ComicPathObject {
    pub series_name: Option<String>,
    pub start_year: i32,
    /// The volume's identity: see [`comic_file_name::ComicName::identity_name`].
    pub volume_name: Option<String>,
    pub volume_number: Option<f64>,
    pub volume_title: Option<String>,
    /// Lowercase extension of a volume file.
    pub extension: Option<String>,
    pub dir_type: DirType,
    pub file_type: FileType,
}

impl ComicPathObject {
    /// Guesses whether the path is a directory from its last segment: no dot means directory.
    /// Only for callers that don't know; a series like "Dr. Stone" defeats the guess, so use
    /// [`ComicPathObject::parse`] whenever the caller knows what the path points at.
    pub fn guess(library_root: &str, current_path: &str) -> Self {
        Self::parse(library_root, current_path, !text::last_segment_has_extension(current_path))
    }

    /// `directory`: whether `current_path` itself is a directory (a file's parent segments
    /// always are).
    pub fn parse(library_root: &str, current_path: &str, directory: bool) -> Self {
        let mut object = Self {
            series_name: None,
            start_year: 0,
            volume_name: None,
            volume_number: None,
            volume_title: None,
            extension: None,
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
            // A loose file directly under the library root is ignored.
            1 if directory => object.set_series(parts[0]),
            2 => {
                object.set_series(parts[0]);
                // A directory inside a series directory carries no file information.
                if !directory {
                    object.parse_series_file(parts[1]);
                }
            }
            // Deeper nesting is not part of the grammar; the walk never descends into it.
            _ => {}
        }
        object
    }

    fn set_series(&mut self, dir_name: &str) {
        self.series_name = Some(strip_year(dir_name).to_owned());
        self.start_year = parse_year(dir_name);
        self.dir_type = DirType::Series;
    }

    fn parse_series_file(&mut self, file_name: &str) {
        let ext = text::extension(file_name).to_lowercase();
        let base = text::without_extension(file_name);
        if COMIC_EXTENSIONS.contains(&ext.as_str()) {
            let parsed = comic_file_name::parse(base);
            self.file_type = FileType::Comic;
            self.extension = Some(ext);
            self.volume_name = Some(parsed.identity_name);
            self.volume_number = parsed.number;
            self.volume_title = Some(parsed.display_title);
        } else if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            let lower = base.to_lowercase();
            if SERIES_IMAGE_NAMES.iter().any(|n| lower.contains(n)) {
                self.file_type = FileType::Image;
            }
        }
    }
}

/// The name in front of a trailing "(YYYY)".
pub(crate) fn strip_year(name: &str) -> &str {
    match YEAR_SUFFIX.find(name) {
        Some(year) => text::strip(&name[..year.start()]),
        None => text::trim(name),
    }
}

pub(crate) fn parse_year(name: &str) -> i32 {
    YEAR_SUFFIX.captures(name).and_then(|c| c[1].parse().ok()).unwrap_or(0)
}
