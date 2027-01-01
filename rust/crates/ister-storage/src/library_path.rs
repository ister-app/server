//! Client-supplied paths that end up inside a library directory. Unlike
//! [`crate::safe_filename`] this has to accept what real media is called (spaces, parentheses,
//! unicode), so it rejects by rule instead of whitelisting a charset: nothing that can leave the
//! directory, nothing the scanner would skip, nothing a filesystem on the other end cannot store.

use unicode_normalization::UnicodeNormalization;

use crate::path_strings;
use crate::{Result, StorageError};

const MAX_SEGMENT_BYTES: usize = 255;

const WINDOWS_RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

fn invalid(message: String) -> StorageError {
    StorageError::InvalidArgument(message)
}

/// The path NFC-normalized, `/`-separated, without leading or trailing separator; an error when
/// it is empty or any segment is unacceptable.
pub fn require_relative(relative_path: &str) -> Result<String> {
    let normalized = optional_relative(relative_path)?;
    if normalized.is_empty() {
        return Err(invalid("Empty path".to_string()));
    }
    Ok(normalized)
}

/// As [`require_relative`], but blank is allowed and means "the directory root" (`""`).
pub fn optional_relative(relative_path: &str) -> Result<String> {
    if path_strings::is_blank(relative_path) {
        return Ok(String::new());
    }
    if relative_path.contains('\\') {
        return Err(invalid(format!("Backslash in path: {relative_path}")));
    }
    if relative_path.starts_with('/') {
        return Err(invalid(format!("Absolute path: {relative_path}")));
    }
    let trimmed = relative_path.strip_suffix('/').unwrap_or(relative_path);
    let segments = trimmed.split('/').map(require_segment).collect::<Result<Vec<_>>>()?;
    Ok(segments.join("/"))
}

/// One path segment (a file or folder name), NFC-normalized; an error when it could escape the
/// directory, would be skipped by the scanner (leading dot) or cannot be stored portably.
pub fn require_segment(segment: &str) -> Result<String> {
    if segment.is_empty() {
        return Err(invalid("Empty path segment".to_string()));
    }
    let name: String = segment.nfc().collect();
    if name.starts_with('.') {
        // covers "." and "..", and the scanner never descends into a dot-prefixed name
        return Err(invalid(format!("Path segment starts with a dot: {segment}")));
    }
    // A trailing dot stays legal: "R.E.M." is a real artist folder.
    if name.ends_with(' ') || name.starts_with(' ') {
        return Err(invalid(format!("Path segment starts or ends with a space: {segment}")));
    }
    if name.chars().any(|c| c == '/' || c == '\\' || c < '\u{20}' || c == '\u{7f}') {
        return Err(invalid(format!("Illegal character in path segment: {segment}")));
    }
    if name.len() > MAX_SEGMENT_BYTES {
        return Err(invalid(format!("Path segment too long: {segment}")));
    }
    let stem = name.split('.').next().unwrap_or(&name).to_lowercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        return Err(invalid(format!("Reserved name: {segment}")));
    }
    Ok(name)
}

/// Joins a validated relative path onto a directory path (local or `s3://`) and asserts the
/// result still lies inside it. The containment check cannot fail after [`require_relative`],
/// it is here so that a future change to the rules above fails closed.
pub fn resolve(directory_path: &str, relative_path: &str) -> Result<String> {
    let target = path_strings::join(directory_path, &require_relative(relative_path)?);
    if !path_strings::is_under(directory_path, &target) || target == directory_path {
        return Err(invalid(format!("Path escapes the directory: {relative_path}")));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(result: Result<String>) -> bool {
        matches!(result, Err(StorageError::InvalidArgument(_)))
    }

    #[test]
    fn accepts_real_media_paths() {
        for path in [
            "Show (2019)/Season 01/Show - s01e01.mkv",
            "J.K. Rowling/Harry Potter (1997)/001_Chapter.mp3",
            "R.E.M./Out of Time (1991)/01 - Radio Song.flac",
            "Therapy?/Troublegum/cover.jpg",
            "Am\u{e9}lie (2001).mkv",
        ] {
            assert_eq!(require_relative(path).unwrap(), path);
        }
    }

    #[test]
    fn rejects_unsafe_paths() {
        for path in [
            "../etc/passwd",
            "a/../../b",
            "a/./b",
            "/abs/path.mkv",
            "a\\b.mkv",
            "a//b.mkv",
            ".hidden/file.mkv",
            "Show/.ister-upload/x.part",
            "a/b\u{0}.mkv",
            "a/b\n.mkv",
            " leading/file.mkv",
            "trailing /file.mkv",
            "Show/NUL.mkv",
            "con/file.mkv",
        ] {
            assert!(rejected(require_relative(path)), "{path:?}");
        }
    }

    #[test]
    fn rejects_empty_when_required() {
        assert!(rejected(require_relative("")));
    }

    #[test]
    fn empty_optional_path_is_the_root() {
        assert_eq!(optional_relative("").unwrap(), "");
        assert_eq!(optional_relative("  ").unwrap(), "");
        assert_eq!(optional_relative("Artist/").unwrap(), "Artist");
    }

    #[test]
    fn normalizes_to_nfc() {
        // "e" + combining acute accent → precomposed "é"
        assert_eq!(require_segment("Ame\u{301}lie").unwrap(), "Am\u{e9}lie");
    }

    #[test]
    fn rejects_overlong_segment() {
        let overlong = "\u{e9}".repeat(128);
        assert!(rejected(require_segment(&overlong)));
    }

    #[test]
    fn resolves_under_local_and_s3_directories() {
        assert_eq!(
            resolve("/media/shows", "Show (2019)/s01e01.mkv").unwrap(),
            "/media/shows/Show (2019)/s01e01.mkv"
        );
        assert_eq!(
            resolve("s3://bucket/shows", "Show (2019)/s01e01.mkv").unwrap(),
            "s3://bucket/shows/Show (2019)/s01e01.mkv"
        );
        assert!(rejected(resolve("/media/shows", "../movies/x.mkv")));
    }
}
