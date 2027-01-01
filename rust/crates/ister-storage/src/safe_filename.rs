//! Filenames that are resolved against a directory on disk. Restricted to a safe charset (no
//! path separators or `..`) so a request path variable can never escape the directory it is
//! resolved against.

use crate::{Result, StorageError};

/// The given filename, unchanged; an error when it contains anything outside `[a-zA-Z0-9._-]`
/// or a `..` sequence.
pub fn require(filename: &str) -> Result<&str> {
    let safe = !filename.is_empty()
        && filename.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !filename.contains("..");
    if safe { Ok(filename) } else { Err(StorageError::InvalidArgument(format!("Invalid filename: {filename}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_safe_filenames() {
        for filename in ["seg_video_720p_00001.ts", "master.m3u8", "subtitle-1.srt", "a"] {
            assert_eq!(require(filename).unwrap(), filename);
        }
    }

    #[test]
    fn rejects_unsafe_filenames() {
        for filename in ["", "../etc/passwd", "..", "a/b.ts", "a\\b.ts", "seg%2F.ts", "a b.ts", "..hidden"] {
            assert!(matches!(require(filename), Err(StorageError::InvalidArgument(_))), "{filename}");
        }
    }
}
