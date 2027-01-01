use ister_disk::library_path::{optional_relative, require_relative, require_segment, resolve};

#[test]
fn accepts_real_media_paths() {
    for path in [
        "Show (2019)/Season 01/Show - s01e01.mkv",
        "J.K. Rowling/Harry Potter (1997)/001_Chapter.mp3",
        "R.E.M./Out of Time (1991)/01 - Radio Song.flac",
        "Therapy?/Troublegum/cover.jpg",
        "Am\u{e9}lie (2001).mkv",
    ] {
        assert_eq!(Ok(path.to_owned()), require_relative(Some(path)), "{path}");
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
        assert!(require_relative(Some(path)).is_err(), "{path:?}");
    }
}

#[test]
fn rejects_empty_when_required() {
    assert!(require_relative(Some("")).is_err());
    assert!(require_relative(None).is_err());
}

#[test]
fn empty_optional_path_is_the_root() {
    assert_eq!(Ok(String::new()), optional_relative(None));
    assert_eq!(Ok(String::new()), optional_relative(Some("  ")));
    assert_eq!(Ok("Artist".to_owned()), optional_relative(Some("Artist/")));
}

#[test]
fn normalizes_to_nfc() {
    // "e" + combining acute accent → precomposed "é"
    assert_eq!(Ok("Am\u{e9}lie".to_owned()), require_segment("Ame\u{301}lie"));
}

#[test]
fn rejects_overlong_segment() {
    let overlong = "\u{e9}".repeat(128);
    assert!(require_segment(&overlong).is_err());
}

#[test]
fn resolves_under_local_and_s3_directories() {
    assert_eq!(
        Ok("/media/shows/Show (2019)/s01e01.mkv".to_owned()),
        resolve("/media/shows", "Show (2019)/s01e01.mkv")
    );
    assert_eq!(
        Ok("s3://bucket/shows/Show (2019)/s01e01.mkv".to_owned()),
        resolve("s3://bucket/shows", "Show (2019)/s01e01.mkv")
    );
    assert!(resolve("/media/shows", "../movies/x.mkv").is_err());
}
