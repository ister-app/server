//! Splits an `artist` tag into the primary artist and its featured guests, so a track credited
//! as "Blu Cantrell ft. Sean Paul" lands on both artists' pages instead of creating a third one.
//!
//! Only "feat."/"ft."/"featuring" is split on. An ampersand is never a split: "Simon &
//! Garfunkel", "Mumford & Sons" and "Nick & Simon" are single acts and nothing in the tag tells
//! them apart from a collaboration; inventing an artist is worse than missing a credit. Within
//! the featured part the context is unambiguous, so "feat. A & B" does yield two guests.

use std::sync::LazyLock;

use regex::Regex;

use crate::text;

// The whitespace and bracket runs around a separator are trimmed by hand, so the patterns hold
// no repetition at all.
static FEATURING: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i-u)\b(?:featuring|feat|ft)\b\.?"));
static GUEST_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i-u)[,&/+]|\band\b"));
// The separators of a collaboration credit: "A & B", "A, B", "A / B", "A + B", and the ";"
// ffprobe joins a multi-valued artist tag with. "&" and "+" need spaces around them, so "R&B"
// or "Florence+the Machine" never come apart here.
static COLLABORATION_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!(r"{ws}&{ws}|{ws}\+{ws}|[,;/]", ws = text::WS)));
// Everything that can stand between two artists of one credit. Which of them really do is only
// known when the number of artists is; the strong ones are never part of a name.
static CREDIT_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)(?P<strong>;|(?-u:\b)(?:featuring|feat|ft|with|versus|vs)(?-u:\b)\.?)|,{ws}(?:and|&){ws}|[,/]|{ws}(?:&|\+|x|×|and){ws}",
        ws = text::WS
    ))
});
/// Every way to pick among this many separators is tried, so the number is kept small.
const MAX_WEAK_SEPARATORS: usize = 10;
static MUSICBRAINZ_ID: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i-u)\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b"));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the tag patterns are constants and compile")
}

/// The primary artist and its featured guests; the guest list is empty for a plain tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credits {
    /// `None` for an empty tag.
    pub primary: Option<String>,
    pub featured: Vec<String>,
}

pub fn parse(tag: Option<&str>) -> Credits {
    let Some(tag) = tag.filter(|t| !text::is_blank(t)) else {
        return Credits { primary: None, featured: Vec::new() };
    };
    let cleaned = text::strip(tag);
    let plain = || Credits { primary: Some(cleaned.to_owned()), featured: Vec::new() };
    let Some(featuring) = FEATURING.find(cleaned) else {
        return plain();
    };
    let primary = strip_separators(&cleaned[..featuring.start()]);
    if primary.is_empty() {
        // A tag that is nothing but "feat. X" carries no primary artist at all.
        return plain();
    }
    let guest_part = strip_separators(&cleaned[featuring.end()..]);
    let featured = GUEST_SEPARATOR
        .split(guest_part)
        .map(text::strip)
        .filter(|name| !name.is_empty() && !text::eq_ignore_case(name, primary))
        .map(str::to_owned)
        .collect();
    Credits { primary: Some(primary.to_owned()), featured }
}

/// Strips the whitespace and brackets that surround a separator: "Robin Schulz (" → "Robin Schulz".
fn strip_separators(part: &str) -> &str {
    part.trim_matches(|c: char| text::is_whitespace(c) || matches!(c, '(' | '[' | ')' | ']'))
}

/// The performers a primary artist would stand for if it were a collaboration: "Victoria Justice
/// & Elizabeth Gillies" → both names. This only splits; whether the credit really is two people
/// is the caller's call ("Mumford & Sons" splits just the same here). A name without a
/// separator, or with an empty part, comes back as the single name.
pub fn collaborators(primary: Option<&str>) -> Vec<String> {
    let Some(primary) = primary.filter(|p| !text::is_blank(p)) else {
        return Vec::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for part in COLLABORATION_SEPARATOR.split(primary) {
        let name = text::strip(part);
        if name.is_empty() {
            return vec![text::strip(primary).to_owned()];
        }
        if !parts.iter().any(|known| text::eq_ignore_case(known, name)) {
            parts.push(name.to_owned());
        }
    }
    parts
}

/// How many different artists a MusicBrainz artist id tag names, whatever the ids are joined with.
pub fn count_musicbrainz_ids(tag: Option<&str>) -> usize {
    let Some(tag) = tag else {
        return 0;
    };
    let mut ids: Vec<String> = MUSICBRAINZ_ID.find_iter(tag).map(|id| id.as_str().to_ascii_lowercase()).collect();
    ids.sort();
    ids.dedup();
    ids.len()
}

/// The names in an `ARTISTS` tag, which taggers such as Picard write next to `artist` with one
/// value per artist. Empty when the tag names fewer than two, or when it contradicts the number
/// of MusicBrainz ids (`artists`, below two when the file does not tell).
pub fn listed_artists(tag: Option<&str>, artists: usize) -> Vec<String> {
    let Some(tag) = tag else {
        return Vec::new();
    };
    let mut names = values(tag, ";");
    // ID3v2.3 joins with a slash; "AC/DC" makes that readable only when the number is known.
    if artists > 1 && names.len() != artists {
        names = values(tag, "/");
    }
    if names.len() > 1 && (artists < 2 || names.len() == artists) { names } else { Vec::new() }
}

fn values(tag: &str, separator: &str) -> Vec<String> {
    tag.split(separator).map(text::strip).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

/// Every way to read a credit as exactly `artists` names. "Mumford & Sons with Hozier" by two
/// artists can only be split on "with"; "Tyler, The Creator & Kali Uchis" by two has two
/// readings, and the caller has to know the artists to choose. Empty when the credit does not
/// hold that many names.
pub fn split_into(credit: &str, artists: usize) -> Vec<Vec<String>> {
    // (start, end, strong)
    let separators: Vec<(usize, usize, bool)> = CREDIT_SEPARATOR
        .captures_iter(credit)
        .filter_map(|c| c.get(0).map(|whole| (whole.start(), whole.end(), c.name("strong").is_some())))
        .collect();
    let weak: Vec<usize> = (0..separators.len()).filter(|&i| !separators[i].2).collect();
    let strong = separators.len() - weak.len();
    let Some(weak_needed) = artists.checked_sub(1 + strong) else {
        return Vec::new();
    };
    if weak_needed > weak.len() || weak.len() > MAX_WEAK_SEPARATORS {
        return Vec::new();
    }

    let mut readings = Vec::new();
    for chosen in 0u32..(1 << weak.len()) {
        if chosen.count_ones() as usize != weak_needed {
            continue;
        }
        let used = separators.iter().enumerate().filter(|(index, separator)| {
            separator.2 || weak.iter().position(|w| w == index).is_some_and(|bit| chosen >> bit & 1 == 1)
        });
        let names = cut(credit, used.map(|(_, separator)| (separator.0, separator.1)));
        if names.iter().all(|name| !name.is_empty()) {
            readings.push(names);
        }
    }
    readings
}

fn cut(credit: &str, separators: impl Iterator<Item = (usize, usize)>) -> Vec<String> {
    let mut names = Vec::new();
    let mut from = 0;
    for (start, end) in separators {
        names.push(strip_separators(&credit[from..start]).to_owned());
        from = end;
    }
    names.push(strip_separators(&credit[from..]).to_owned());
    names
}

/// The primary artist of a tag, or `None` when the tag is empty.
pub fn primary(tag: Option<&str>) -> Option<String> {
    parse(tag).primary
}
