//! Validates client-supplied paths that end up inside a library directory. It has to accept
//! what real media is called (spaces, parentheses, unicode), so it rejects by rule instead of
//! whitelisting a charset: nothing that can leave the directory, nothing the scanner would
//! skip, nothing a filesystem on the other end cannot store.

use unicode_normalization::UnicodeNormalization;

use crate::path_strings;
use crate::text;

const MAX_SEGMENT_BYTES: usize = 255;
const WINDOWS_RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why a path is not stored. The message is shown to the admin who picked the folder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidPath(pub String);

/// The path NFC-normalized, `/`-separated, without leading or trailing separator; an error when
/// it is empty or any segment is unacceptable.
pub fn require_relative(relative_path: Option<&str>) -> Result<String, InvalidPath> {
    let normalized = optional_relative(relative_path)?;
    if normalized.is_empty() {
        return Err(InvalidPath("Empty path".to_owned()));
    }
    Ok(normalized)
}

/// As [`require_relative`], but `None`/blank is allowed and means "the directory root" (`""`).
pub fn optional_relative(relative_path: Option<&str>) -> Result<String, InvalidPath> {
    let Some(relative_path) = relative_path.filter(|path| !text::is_blank(path)) else {
        return Ok(String::new());
    };
    if relative_path.contains('\\') {
        return Err(InvalidPath(format!("Backslash in path: {relative_path}")));
    }
    if relative_path.starts_with('/') {
        return Err(InvalidPath(format!("Absolute path: {relative_path}")));
    }
    let trimmed = relative_path.strip_suffix('/').unwrap_or(relative_path);
    let segments: Result<Vec<String>, InvalidPath> = trimmed.split('/').map(require_segment).collect();
    Ok(segments?.join("/"))
}

/// One path segment (a file or folder name), NFC-normalized; an error when it could escape the
/// directory, would be skipped by the scanner (leading dot) or cannot be stored portably.
pub fn require_segment(segment: &str) -> Result<String, InvalidPath> {
    if segment.is_empty() {
        return Err(InvalidPath("Empty path segment".to_owned()));
    }
    let name: String = segment.nfc().collect();
    if name.starts_with('.') {
        // covers "." and "..", and the scanner never descends into a dot-prefixed name
        return Err(InvalidPath(format!("Path segment starts with a dot: {segment}")));
    }
    // A trailing dot stays legal: "R.E.M." is a real artist folder.
    if name.ends_with(' ') || name.starts_with(' ') {
        return Err(InvalidPath(format!("Path segment starts or ends with a space: {segment}")));
    }
    if name.chars().any(|c| c == '/' || c == '\\' || c < '\u{20}' || c == '\u{7f}') {
        return Err(InvalidPath(format!("Illegal character in path segment: {segment}")));
    }
    if name.len() > MAX_SEGMENT_BYTES {
        return Err(InvalidPath(format!("Path segment too long: {segment}")));
    }
    let stem = name.find('.').map_or(name.as_str(), |dot| &name[..dot]).to_lowercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        return Err(InvalidPath(format!("Reserved name: {segment}")));
    }
    Ok(name)
}

/// Joins a validated relative path onto a directory path (local or `s3://`) and asserts the
/// result still lies inside it. The containment check cannot fail after [`require_relative`];
/// it is here so that a future change to the rules above fails closed.
pub fn resolve(directory_path: &str, relative_path: &str) -> Result<String, InvalidPath> {
    let target = path_strings::join(directory_path, &require_relative(Some(relative_path))?);
    if !path_strings::is_under(directory_path, &target) || target == directory_path {
        return Err(InvalidPath(format!("Path escapes the directory: {relative_path}")));
    }
    Ok(target)
}
