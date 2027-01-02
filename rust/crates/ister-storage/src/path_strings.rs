//! Path helpers that work on both local paths and `s3://` uris. Both use `/` as the separator,
//! so the scanners and path parsers can stay string-based instead of needing a
//! [`std::path::Path`], which cannot represent an object key.

use std::borrow::Cow;

/// A path of this computer in the one form the helpers here and the stored paths know: with `/`
/// between its parts. Every path that comes from the system or from a person goes through this
/// before it is kept or compared.
///
/// Windows writes `C:\Films\a.mkv` and reads `C:/Films/a.mkv` just as well, so there the one
/// becomes the other. Anywhere else a backslash is an ordinary character of a name and the
/// path is left as it is.
pub fn portable(path: &str) -> Cow<'_, str> {
    if cfg!(windows) && path.contains('\\') { Cow::Owned(path.replace('\\', "/")) } else { Cow::Borrowed(path) }
}

/// The last path segment (`/a/b/c.mkv` → `c.mkv`); the input itself when it has no separator.
pub fn file_name(path: &str) -> &str {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

/// The parent (`/a/b/c.mkv` → `/a/b`); `None` when there is none.
pub fn parent(path: &str) -> Option<&str> {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let idx = trimmed.rfind('/')?;
    // keep the scheme+bucket for s3://bucket/key and the root slash for /file
    if idx == 0 {
        return Some("/");
    }
    let parent = &trimmed[..idx];
    if parent.ends_with(":/") { None } else { Some(parent) }
}

/// `base + "/" + child` without doubling the separator.
pub fn join(base: &str, child: &str) -> String {
    if base.is_empty() {
        return child.to_string();
    }
    if child.is_empty() {
        return base.to_string();
    }
    let base_slash = base.ends_with('/');
    let child_slash = child.starts_with('/');
    if base_slash && child_slash {
        return format!("{base}{}", &child[1..]);
    }
    if base_slash || child_slash {
        return format!("{base}{child}");
    }
    format!("{base}/{child}")
}

/// Whether `path` lies under `root` (or equals it).
pub fn is_under(root: &str, path: &str) -> bool {
    if path == root {
        return true;
    }
    if root.ends_with('/') { path.starts_with(root) } else { path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/')) }
}

/// A local path with single separators and no trailing one: the form stored paths are recorded
/// in. Two writers of the same file must record the same string, because rows are found again
/// by comparing paths as text.
pub fn normalized(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut previous_slash = false;
    for c in path.chars() {
        if c == '/' {
            if !previous_slash {
                out.push(c);
            }
            previous_slash = true;
        } else {
            out.push(c);
            previous_slash = false;
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// What makes a configuration value blank: the Unicode space separators without the
/// non-breaking ones, plus the ASCII control separators.
fn is_whitespace(c: char) -> bool {
    match c {
        '\u{a0}' | '\u{2007}' | '\u{202f}' => false,
        '\u{1c}'..='\u{1f}' => true,
        _ => c.is_whitespace(),
    }
}

pub(crate) fn is_blank(value: &str) -> bool {
    value.chars().all(is_whitespace)
}

pub(crate) fn strip(value: &str) -> &str {
    value.trim_matches(is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_store::ObjectRef;
    use crate::source_uris;

    #[test]
    fn file_name_and_parent_work_for_local_paths_and_s3_uris() {
        assert_eq!(file_name("/disk/Show (2024)/s01e01.mkv"), "s01e01.mkv");
        assert_eq!(file_name("s3://bucket/media/Show (2024)/s01e01.mkv"), "s01e01.mkv");
        assert_eq!(file_name("file.mkv"), "file.mkv");

        assert_eq!(parent("/disk/Show (2024)/s01e01.mkv"), Some("/disk/Show (2024)"));
        assert_eq!(parent("s3://bucket/media/Show (2024)/s01e01.mkv"), Some("s3://bucket/media/Show (2024)"));
        assert_eq!(parent("/file"), Some("/"));
        assert_eq!(parent("s3://bucket/file"), Some("s3://bucket"));
        assert_eq!(parent("file"), None);
    }

    #[test]
    fn a_path_of_this_computer_is_kept_with_slashes() {
        assert_eq!(portable("/disk/Show (2024)/s01e01.mkv"), "/disk/Show (2024)/s01e01.mkv");
        if cfg!(windows) {
            assert_eq!(portable(r"C:\Films\a.mkv"), "C:/Films/a.mkv");
        } else {
            assert_eq!(portable(r"/disk/a\b.mkv"), r"/disk/a\b.mkv");
        }
    }

    #[test]
    fn join_never_doubles_the_separator() {
        assert_eq!(join("/cache/", "a.jpg"), "/cache/a.jpg");
        assert_eq!(join("/cache", "a.jpg"), "/cache/a.jpg");
        assert_eq!(join("/cache/", "/a.jpg"), "/cache/a.jpg");
        assert_eq!(join("s3://b/p", "a.jpg"), "s3://b/p/a.jpg");
    }

    #[test]
    fn is_under_matches_the_root_and_its_children_only() {
        assert!(is_under("/disk", "/disk/a"));
        assert!(is_under("/disk/", "/disk/a"));
        assert!(is_under("/disk", "/disk"));
        assert!(!is_under("/disk", "/disk2/a"));
    }

    #[test]
    fn object_ref_round_trips() {
        let r = ObjectRef::parse("s3://bucket/media/Show (2024)/s01e01.mkv").unwrap();
        assert_eq!(r.bucket, "bucket");
        assert_eq!(r.key, "media/Show (2024)/s01e01.mkv");
        assert_eq!(r.file_name(), "s01e01.mkv");
        assert_eq!(r.uri(), "s3://bucket/media/Show (2024)/s01e01.mkv");

        assert!(ObjectRef::parse("s3://bucket").unwrap().key.is_empty());
        assert_eq!(ObjectRef::new("bucket", "").uri(), "s3://bucket");
        assert!(!ObjectRef::is_s3_uri("/disk/a"));
        assert!(matches!(ObjectRef::parse("/disk/a"), Err(crate::StorageError::InvalidArgument(_))));
    }

    #[test]
    fn source_uris_keep_s3_and_prefix_local_paths() {
        assert_eq!(source_uris::of("/disk/a.mkv"), "file:///disk/a.mkv");
        assert_eq!(source_uris::of("s3://b/a.mkv"), "s3://b/a.mkv");
    }

    #[test]
    fn a_normalized_path_has_single_separators_and_no_trailing_one() {
        assert_eq!(normalized("/cache//a/b.jpg"), "/cache/a/b.jpg");
        assert_eq!(normalized("/cache/a/"), "/cache/a");
        assert_eq!(normalized("/"), "/");
        assert_eq!(normalized("/cache/a.jpg"), "/cache/a.jpg");
    }

    #[test]
    fn blank_is_empty_or_whitespace_only() {
        assert!(is_blank(""));
        assert!(is_blank("  \t"));
        assert!(!is_blank(" a "));
        assert_eq!(strip("  photos \n"), "photos");
    }
}
