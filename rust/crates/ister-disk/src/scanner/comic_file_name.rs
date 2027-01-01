//! A comic volume's file name → identity name, position in the series and display title.
//!
//! The documented convention is `Volume 27.cbz` / `Vol 3 - Subtitle.pdf` / `Issue 8.cbz` inside
//! a series directory, but the parser is deliberately tolerant of common wild patterns:
//! `attackontitan_vol27.pdf`, `rickandmorty2023_issue8.pdf`, `something#12.cbz`, underscores or
//! spaces, any casing.
//!
//! The identity name is the base name minus a trailing `-N` dedupe suffix, so `...part2.pdf`
//! and `...part2-1.pdf` (a re-download of the same volume) and the pdf/cbz/epub versions of one
//! volume all converge on a single volume row.

use std::sync::LazyLock;

use regex::Regex;

use crate::text;

// "vol 27", "vol.27", "volume27", "attackontitan_vol27"; fractions allowed (calibre-style 1.5).
// A word boundary doesn't cut it: '_' is a word character, so "_vol27" has no boundary; what
// must NOT match is a letter directly before it ("evolution"), which `find_not_after_letter`
// checks.
static VOLUME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i-u)vol(?:ume)?[ ._-]*([0-9]+(?:\.[0-9]+)?)"));
static ISSUE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i-u)issue[ ._-]*([0-9]+)"));
static HASH_NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"#([0-9]+)"));
/// A trailing "-N": a filesystem dedupe suffix on a re-downloaded file ("...part2-1").
static DEDUPE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| pattern(r"-[0-9]+$"));
static LEADING_SEPARATORS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[ ._-]+"));
static BLANKS: LazyLock<Regex> = LazyLock::new(|| pattern(&format!("{}+", text::WS)));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the file name patterns are constants and compile")
}

/// What a comic file name says.
#[derive(Debug, Clone, PartialEq)]
pub struct ComicName {
    /// The base name without extension and dedupe suffix; becomes the volume's `name`.
    pub identity_name: String,
    /// The volume/issue number, or `None` when none could be parsed (orders last).
    pub number: Option<f64>,
    /// The clean display title ("Volume 27", "Issue 8", or the subtitle).
    pub display_title: String,
}

/// `basename`: the file name without its extension.
pub fn parse(basename: &str) -> ComicName {
    let identity = strip_dedupe_suffix(text::strip(basename));

    if let Some((end, digits)) = find_not_after_letter(&VOLUME, identity) {
        let number = decimal(digits);
        let title = subtitle_after(identity, end).unwrap_or_else(|| format!("Volume {}", format_number(number)));
        return ComicName { identity_name: identity.to_owned(), number: Some(number), display_title: title };
    }
    if let Some((end, digits)) = find_issue(identity) {
        let number = decimal(digits);
        let title = subtitle_after(identity, end).unwrap_or_else(|| format!("Issue {}", format_number(number)));
        return ComicName { identity_name: identity.to_owned(), number: Some(number), display_title: title };
    }
    let digits_start = trailing_digits_start(identity);
    if digits_start > 0 && digits_start < identity.len() {
        let digits = &identity[digits_start..];
        return ComicName {
            identity_name: identity.to_owned(),
            number: Some(decimal(digits)),
            display_title: format!("{} {}", humanize(&identity[..digits_start]), digits),
        };
    }
    ComicName { identity_name: identity.to_owned(), number: None, display_title: humanize(identity) }
}

/// ASCII digits with at most one dot between them always read as a number.
fn decimal(digits: &str) -> f64 {
    digits.parse().expect("digits, optionally a dot and more digits, are a decimal number")
}

/// The first match that does not directly follow an ASCII letter: where it ends, and its number.
fn find_not_after_letter<'a>(regex: &Regex, name: &'a str) -> Option<(usize, &'a str)> {
    first_not_after_letter(regex, name).map(|(_, end, digits)| (end, digits))
}

fn first_not_after_letter<'a>(regex: &Regex, name: &'a str) -> Option<(usize, usize, &'a str)> {
    let mut from = 0;
    while from <= name.len() {
        let captures = regex.captures_at(name, from)?;
        let whole = captures.get(0)?;
        let after_letter = name[..whole.start()].chars().next_back().is_some_and(|c| c.is_ascii_alphabetic());
        if !after_letter {
            return Some((whole.start(), whole.end(), captures.get(1)?.as_str()));
        }
        // The pattern starts with an ASCII letter, so the next position is a character boundary.
        from = whole.start() + 1;
    }
    None
}

/// "issue 8" (not after a letter) or "#8", whichever comes first.
fn find_issue(name: &str) -> Option<(usize, &str)> {
    let issue = first_not_after_letter(&ISSUE, name);
    let hash = HASH_NUMBER
        .captures(name)
        .and_then(|c| Some((c.get(0)?.start(), c.get(0)?.end(), c.get(1)?.as_str())));
    let first = match (issue, hash) {
        (Some(issue), Some(hash)) => Some(if hash.0 < issue.0 { hash } else { issue }),
        (issue, hash) => issue.or(hash),
    };
    first.map(|(_, end, digits)| (end, digits))
}

/// Start of the trailing digit run ("fairytail 3", "chapter12"), or the length when the name
/// does not end in a digit.
fn trailing_digits_start(value: &str) -> usize {
    value.len() - value.bytes().rev().take_while(u8::is_ascii_digit).count()
}

/// Strips a trailing "-N" only when what remains still carries a digit: then the "-N" was a
/// dedupe suffix on a re-download ("...part2-1"), not the volume identity itself. "issue8" has
/// no dash and "x-23" (no other digit) both stay untouched.
fn strip_dedupe_suffix(basename: &str) -> &str {
    match DEDUPE_SUFFIX.find(basename) {
        Some(suffix) if basename[..suffix.start()].chars().any(is_digit) => &basename[..suffix.start()],
        _ => basename,
    }
}

/// A decimal digit of any script. Approximated for the non-ASCII ones: letter and other
/// numbers (Roman numerals, fractions) count too.
fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric())
}

/// The tokens after the number ("..._vol1_thespaceshakesagapart1" → "thespaceshakesagapart1").
fn subtitle_after(name: &str, end: usize) -> Option<String> {
    let rest = LEADING_SEPARATORS.replace(&name[end..], "");
    let rest = text::strip(&rest);
    if rest.is_empty() { None } else { Some(humanize(rest)) }
}

/// Underscores to spaces, collapse whitespace; keeps the original casing otherwise.
fn humanize(value: &str) -> String {
    let spaced = value.replace('_', " ");
    text::strip(&BLANKS.replace_all(&spaced, " ")).to_owned()
}

/// "27.0" reads as "27"; a genuine fraction ("1.5") stays.
fn format_number(number: f64) -> String {
    if number == number.floor() {
        // saturates for a number no volume has
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}
