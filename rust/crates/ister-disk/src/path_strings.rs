//! Path helpers that work on both local paths and `s3://` uris. Both use `/` as the separator,
//! so the scanners and path parsers stay string-based: an object key is not a filesystem path.

/// The last path segment (`/a/b/c.mkv` → `c.mkv`); the input itself when it has no separator.
pub fn file_name(path: &str) -> &str {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    trimmed.rfind('/').map_or(trimmed, |idx| &trimmed[idx + 1..])
}

/// The parent (`/a/b/c.mkv` → `/a/b`); `None` when there is none.
pub fn parent(path: &str) -> Option<&str> {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let idx = trimmed.rfind('/')?;
    // keep the root slash for /file
    if idx == 0 {
        return Some("/");
    }
    let parent = &trimmed[..idx];
    // the bucket of s3://bucket has no parent
    if parent.ends_with(":/") { None } else { Some(parent) }
}

/// `base + "/" + child` without doubling the separator.
pub fn join(base: &str, child: &str) -> String {
    if base.is_empty() {
        return child.to_owned();
    }
    if child.is_empty() {
        return base.to_owned();
    }
    match (base.ends_with('/'), child.starts_with('/')) {
        (true, true) => format!("{base}{}", &child[1..]),
        (true, false) | (false, true) => format!("{base}{child}"),
        (false, false) => format!("{base}/{child}"),
    }
}

/// Whether `path` lies under `root` (or equals it).
pub fn is_under(root: &str, path: &str) -> bool {
    if path == root {
        return true;
    }
    if root.ends_with('/') {
        path.starts_with(root)
    } else {
        path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
    }
}

/// `root` with exactly one trailing separator, the prefix every path below it starts with.
pub(crate) fn root_prefix(root: &str) -> String {
    if root.ends_with('/') { root.to_owned() } else { format!("{root}/") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_and_parent_work_for_local_paths_and_s3_uris() {
        assert_eq!("s01e01.mkv", file_name("/disk/Show (2024)/s01e01.mkv"));
        assert_eq!("s01e01.mkv", file_name("s3://bucket/media/Show (2024)/s01e01.mkv"));
        assert_eq!("file.mkv", file_name("file.mkv"));
        assert_eq!(Some("/disk/Show (2024)"), parent("/disk/Show (2024)/s01e01.mkv"));
        assert_eq!(Some("s3://bucket/media/Show (2024)"), parent("s3://bucket/media/Show (2024)/s01e01.mkv"));
        assert_eq!(Some("/"), parent("/file"));
        assert_eq!(Some("s3://bucket"), parent("s3://bucket/file"));
        assert_eq!(None, parent("file"));
        assert_eq!(None, parent("s3://bucket"));
    }

    #[test]
    fn join_never_doubles_the_separator() {
        assert_eq!("/cache/a.jpg", join("/cache/", "a.jpg"));
        assert_eq!("/cache/a.jpg", join("/cache", "a.jpg"));
        assert_eq!("/cache/a.jpg", join("/cache/", "/a.jpg"));
        assert_eq!("s3://b/p/a.jpg", join("s3://b/p", "a.jpg"));
        assert_eq!("b", join("", "b"));
        assert_eq!("a", join("a", ""));
    }

    #[test]
    fn is_under_matches_the_root_and_its_children_only() {
        assert!(is_under("/disk", "/disk/a"));
        assert!(is_under("/disk/", "/disk/a"));
        assert!(is_under("/disk", "/disk"));
        assert!(!is_under("/disk", "/disk2/a"));
    }
}
