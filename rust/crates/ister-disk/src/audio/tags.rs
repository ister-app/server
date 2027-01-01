//! What the tags of an audio file say about its track: numbers, title, artist, album, date.

use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

use super::probe::AudioTags;
use crate::{path_strings, text};

static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$"));
/// The "01 - " a file name starts with.
static LEADING_TRACK_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"^[0-9]+{ws}*-{ws}*", ws = text::WS)));
static TRAILING_YEAR: LazyLock<Regex> = LazyLock::new(|| pattern(r"\([0-9]{4}\)$"));
static PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| pattern(r"[[:punct:]]+"));
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| pattern(&format!("{}+", text::WS)));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the tag patterns are constants and compile")
}

/// The track number of the `track` tag; 0 when there is none or it is not a number.
pub fn track_number(tags: &AudioTags) -> i32 {
    number(tags.first(&["track", "TRACK", "tracknumber", "TRACKNUMBER"]))
}

/// The disc number of the `disc` tag; 0 when there is none or it is not a number.
pub fn disc_number(tags: &AudioTags) -> i32 {
    number(tags.first(&["disc", "DISC", "discnumber", "DISCNUMBER"]))
}

/// "3" or "3/12" (number/total).
fn number(tag: Option<&str>) -> i32 {
    let Some(tag) = tag.filter(|tag| !text::is_blank(tag)) else {
        return 0;
    };
    let value = tag.split_once('/').map_or(tag, |(value, _total)| value);
    text::trim(value).parse().unwrap_or(0)
}

/// The title tag, else the file name without its extension and leading track number.
pub fn title(tags: &AudioTags, path: &str) -> Option<String> {
    tags.first(&["title", "TITLE"]).map(str::to_owned).or_else(|| title_from_file_name(path))
}

pub fn title_from_file_name(path: &str) -> Option<String> {
    let file_name = path_strings::file_name(path);
    let stem = match file_name.rfind('.') {
        Some(dot) if dot > 0 => &file_name[..dot],
        _ => file_name,
    };
    let title = LEADING_TRACK_NUMBER.replace(stem, "");
    (!text::is_blank(&title)).then(|| text::strip(&title).to_owned())
}

pub fn description(tags: &AudioTags) -> Option<String> {
    tags.first(&["comment", "COMMENT"]).map(str::to_owned)
}

pub fn album_title(tags: &AudioTags) -> Option<String> {
    stripped(tags.first(&["album", "ALBUM"]))
}

pub fn artist(tags: &AudioTags) -> Option<String> {
    stripped(tags.first(&["artist", "ARTIST"]))
}

pub fn genre(tags: &AudioTags) -> Option<String> {
    stripped(tags.first(&["genre", "GENRE"]))
}

fn stripped(tag: Option<&str>) -> Option<String> {
    tag.filter(|tag| !text::is_blank(tag)).map(|tag| text::strip(tag).to_owned())
}

/// The `date` tag as a date: a full ISO date, else the first of January of its leading year.
pub fn release_date(tags: &AudioTags) -> Option<NaiveDate> {
    let tag = text::strip(tags.first(&["date", "DATE", "year", "YEAR"]).filter(|tag| !text::is_blank(tag))?);
    if ISO_DATE.is_match(tag)
        && let Ok(date) = NaiveDate::parse_from_str(tag, "%Y-%m-%d")
    {
        return Some(date);
    }
    let year: String = tag.chars().take(4).collect();
    NaiveDate::from_ymd_opt(year.parse().ok()?, 1, 1)
}

/// Whether a tag title and a folder-derived album name are the same name. A folder cannot hold
/// every character a title can ("200 KM/H …" becomes "200 KM_H …"), so the comparison ignores
/// the separators a rename tends to replace, plus case and a trailing "(YYYY)".
pub fn names_the_same_album(tag_title: Option<&str>, album_name: &str) -> bool {
    tag_title.is_some_and(|title| normalize_album_name(title) == normalize_album_name(album_name))
}

fn normalize_album_name(name: &str) -> String {
    let name = name.trim_end_matches(text::is_whitespace);
    let name = TRAILING_YEAR.replace(name, "");
    let name = PUNCTUATION.replace_all(&name, " ");
    let name = WHITESPACE.replace_all(&name, " ");
    text::strip(&name).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> AudioTags {
        AudioTags::new(pairs.iter().copied())
    }

    #[test]
    fn numbers_come_from_any_spelling_and_drop_the_total() {
        assert_eq!(track_number(&tags(&[("track", "3")])), 3);
        assert_eq!(track_number(&tags(&[("TRACKNUMBER", " 7 /12")])), 7);
        assert_eq!(track_number(&tags(&[("tracknumber", "A1")])), 0);
        assert_eq!(track_number(&tags(&[("track", "  ")])), 0);
        assert_eq!(track_number(&tags(&[])), 0);
        assert_eq!(disc_number(&tags(&[("DISC", "2/2")])), 2);
        assert_eq!(disc_number(&tags(&[("discnumber", "1")])), 1);
        assert_eq!(disc_number(&tags(&[("track", "4")])), 0);
    }

    #[test]
    fn the_title_falls_back_to_the_file_name() {
        assert_eq!(title(&tags(&[("TITLE", "Song")]), "/m/01 - Track.flac").as_deref(), Some("Song"));
        assert_eq!(title(&tags(&[]), "/music/Artist/Album/01 - Track.flac").as_deref(), Some("Track"));
        assert_eq!(title(&tags(&[]), "s3://b/music/Artist/Album/12-  Two Words.mp3").as_deref(), Some("Two Words"));
        assert_eq!(title(&tags(&[]), "/m/Loose.mp3").as_deref(), Some("Loose"));
        assert_eq!(title(&tags(&[]), "/m/.hidden").as_deref(), Some(".hidden"));
        assert_eq!(title(&tags(&[]), "/m/01 - .mp3"), None);
    }

    #[test]
    fn text_tags_are_stripped_and_blank_ones_ignored() {
        let all = tags(&[("ARTIST", " Anouk "), ("album", "  "), ("GENRE", "Rock"), ("COMMENT", " as is ")]);
        assert_eq!(artist(&all).as_deref(), Some("Anouk"));
        assert_eq!(album_title(&all), None);
        assert_eq!(genre(&all).as_deref(), Some("Rock"));
        assert_eq!(description(&all).as_deref(), Some(" as is "));
    }

    #[test]
    fn a_date_is_a_full_date_or_the_first_day_of_its_year() {
        let date = |value: &str| release_date(&tags(&[("date", value)]));
        assert_eq!(date("2010"), NaiveDate::from_ymd_opt(2010, 1, 1));
        assert_eq!(date(" 2010-05-17 "), NaiveDate::from_ymd_opt(2010, 5, 17));
        assert_eq!(date("2010-05"), NaiveDate::from_ymd_opt(2010, 1, 1));
        assert_eq!(date("2010-13-40"), NaiveDate::from_ymd_opt(2010, 1, 1));
        assert_eq!(date("May 2010"), None);
        assert_eq!(date(" "), None);
        assert_eq!(release_date(&tags(&[("YEAR", "1999")])), NaiveDate::from_ymd_opt(1999, 1, 1));
        assert_eq!(release_date(&tags(&[])), None);
    }

    #[test]
    fn a_tag_names_the_folder_when_only_the_separators_differ() {
        assert!(names_the_same_album(Some("200 KM/H In The Wrong Lane"), "200 KM_H In The Wrong Lane"));
        assert!(names_the_same_album(Some("Album (2010)"), "album"));
        assert!(!names_the_same_album(Some("What's  Going On "), "Whats Going On"));
        assert!(names_the_same_album(Some("What's Going On"), "What s going on"));
        assert!(!names_the_same_album(Some("Numb"), "Artist"));
        assert!(!names_the_same_album(None, "Artist"));
    }
}
