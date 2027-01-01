//! The layout of MOVIE and SHOW libraries, read from an absolute path alone:
//!
//! ```text
//!   .../Movie (2024).mkv
//!   .../Show (2024)/Season 01/s01e01.mkv
//!   .../Show (2024)/Season 04/s04e06-e07.mkv      one file, two episodes
//! ```

use std::sync::LazyLock;

use regex::Regex;

use crate::text;
use crate::types::{DirType, FileType};

static MOVIE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s).*/(.*)\(([0-9]{4})\)[a-zA-Z-]*\.[a-zA-Z]+"));
// A show is one path component "Name (YYYY)": the year must end that component (the closing
// bracket is tolerated missing for truncated directory names). A year-like fragment inside a
// file name, such as "Pilot (1080p HD).mp4", must not become a show.
static SHOW: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s).*/([^/]*)\(([0-9]{4})\)?(?:/.*)?$"));
static SEASON: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"season{}+([0-9]{{1,4}})", text::WS)));
static EPISODE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?s)s([0-9]{1,4})e([0-9]{1,4})(?:(?:-e?|e)([0-9]{1,4}))?.*"));
static FILE_TYPE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s).*\.(.*)"));

// A file may hold at most this many consecutive episodes; longer "ranges" are almost certainly
// a mis-parse (e.g. "e06-1080p") and fall back to a single episode.
const MAX_EPISODES_PER_FILE: i32 = 3;
const IMAGE_FILE_TYPES: [&str; 2] = ["jpg", "png"];
const NFO_FILE_TYPES: [&str; 1] = ["nfo"];
const MEDIA_FILE_TYPES: [&str; 6] = ["mkv", "mp4", "webm", "m4v", "flv", "avi"];
const SUBTITLE_FILE_TYPES: [&str; 1] = ["srt"];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the path patterns are constants and compile")
}

/// What a path in a movie or show library is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathObject {
    /// The movie or show name; `None` when the path is neither.
    pub name: Option<String>,
    pub year: i32,
    pub season: i32,
    pub episode: i32,
    /// Last episode of the range for a multi-episode file (s04e06-e07.mkv); equals `episode`
    /// otherwise.
    pub episode_end: i32,
    pub dir_type: DirType,
    pub file_type: FileType,
}

impl PathObject {
    pub fn parse(path: &str) -> Self {
        let mut object = PathObject {
            name: None,
            year: 0,
            season: 0,
            episode: 0,
            episode_end: 0,
            dir_type: DirType::None,
            file_type: FileType::None,
        };
        if object.set_movie(path) {
            object.set_file_type(path);
        } else if object.set_show(path) {
            let lower = path.to_lowercase();
            object.set_season(&lower);
            object.set_episode(&lower);
            object.set_file_type(path);
        }
        object
    }

    fn set_movie(&mut self, path: &str) -> bool {
        self.set_name_and_year(&MOVIE, path, DirType::Movie)
    }

    fn set_show(&mut self, path: &str) -> bool {
        self.set_name_and_year(&SHOW, path, DirType::Show)
    }

    fn set_name_and_year(&mut self, regex: &Regex, path: &str, dir_type: DirType) -> bool {
        let Some(captures) = regex.captures(path) else {
            return false;
        };
        self.name = Some(text::trim(&captures[1]).to_owned());
        self.year = number(&captures[2]);
        self.dir_type = dir_type;
        true
    }

    fn set_season(&mut self, lower_path: &str) {
        if let Some(captures) = SEASON.captures(lower_path) {
            self.season = number(&captures[1]);
            self.dir_type = DirType::Season;
        }
    }

    fn set_episode(&mut self, lower_path: &str) {
        if let Some(captures) = EPISODE.captures(lower_path) {
            self.season = number(&captures[1]);
            self.episode = number(&captures[2]);
            self.episode_end = self.plausible_episode_end(captures.get(3).map(|m| number(m.as_str())));
            self.dir_type = DirType::Episode;
        }
    }

    fn plausible_episode_end(&self, range_end: Option<i32>) -> i32 {
        let Some(end) = range_end else {
            return self.episode;
        };
        if end <= self.episode || end - self.episode >= MAX_EPISODES_PER_FILE {
            tracing::warn!(
                "Ignoring implausible episode range e{}-e{}, treating as single episode",
                self.episode,
                end
            );
            return self.episode;
        }
        end
    }

    /// All episode numbers of the file, in order; a single element for normal files.
    pub fn episodes(&self) -> Vec<i32> {
        (self.episode..=self.episode_end).collect()
    }

    fn set_file_type(&mut self, path: &str) {
        self.file_type = match FILE_TYPE.captures(path) {
            Some(captures) => {
                let extension = captures[1].to_lowercase();
                let extension = extension.as_str();
                if IMAGE_FILE_TYPES.contains(&extension) {
                    FileType::Image
                } else if NFO_FILE_TYPES.contains(&extension) {
                    FileType::Nfo
                } else if MEDIA_FILE_TYPES.contains(&extension) {
                    FileType::Media
                } else if SUBTITLE_FILE_TYPES.contains(&extension) {
                    FileType::Subtitle
                } else {
                    FileType::None
                }
            }
            None => FileType::None,
        };
    }
}

/// At most four ASCII digits, as every pattern above captures them.
fn number(digits: &str) -> i32 {
    digits.parse().expect("one to four ASCII digits fit an i32")
}
