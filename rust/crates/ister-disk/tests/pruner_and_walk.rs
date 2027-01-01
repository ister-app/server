use std::fs;

use ister_disk::scanner::{should_descend, walk_local};
use ister_disk::{LibraryType, ScanDirectory};

fn dir(path: &str, library_type: LibraryType) -> ScanDirectory {
    ScanDirectory::new(path, Some(library_type))
}

/// A directory row whose library names no type: the video layout is what is left.
fn shows() -> ScanDirectory {
    ScanDirectory::new("/disk/show", None)
}

#[test]
fn show_dir_will_be_continued() {
    assert!(should_descend(&shows(), "/disk/show/Show (2024)"));
}

#[test]
fn music_artist_dir_will_be_continued() {
    assert!(should_descend(&dir("/disk/music", LibraryType::Music), "/disk/music/Artist"));
}

#[test]
fn book_author_dir_will_be_continued() {
    assert!(should_descend(&dir("/disk/books", LibraryType::Book), "/disk/books/Author"));
}

#[test]
fn book_author_dir_with_dots_in_name_will_be_continued() {
    assert!(should_descend(&dir("/disk/books", LibraryType::Book), "/disk/books/J.K. Rowling"));
}

#[test]
fn music_artist_dir_with_dots_in_name_will_be_continued() {
    assert!(should_descend(&dir("/disk/music", LibraryType::Music), "/disk/music/R.E.M."));
}

#[test]
fn comic_series_dir_with_dots_in_name_will_be_continued() {
    assert!(should_descend(&dir("/disk/comics", LibraryType::Comic), "/disk/comics/Dr. Stone"));
}

#[test]
fn book_dir_outside_library_root_will_be_skipped() {
    assert!(!should_descend(&dir("/disk/books", LibraryType::Book), "/elsewhere/Author"));
}

#[test]
fn the_root_dir_will_return_continue() {
    assert!(should_descend(&shows(), "/disk/show"));
}

#[test]
fn dot_dirs_will_be_skipped() {
    assert!(!should_descend(&shows(), "/disk/show/.tmp"));
}

#[test]
fn game_folders_are_descended_as_far_as_the_form_needs() {
    let games = dir("/games", LibraryType::Game);
    assert!(should_descend(&games, "/games/n64"));
    assert!(should_descend(&games, "/games/n64/Super Mario 64 (1996)"));
    assert!(!should_descend(&games, "/games/n64/Super Mario 64 (1996)/extras"));
    assert!(should_descend(&games, "/games/ps3/Demon's Souls (2009)/PS3_GAME"));
    assert!(!should_descend(&games, "/games/xbox"));
}

#[test]
fn the_walk_reports_files_and_leaves_pruned_folders_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("show");
    fs::create_dir_all(root.join("Show (2024)/Season 01")).unwrap();
    fs::create_dir_all(root.join(".tmp/dir")).unwrap();
    fs::create_dir_all(root.join("No year")).unwrap();
    for file in [
        "Show (2024)/cover.jpg",
        "Show (2024)/tvshow.nfo",
        "Show (2024)/Season 01/cover.jpg",
        "Show (2024)/Season 01/s01e01.mkv",
        "Show (2024)/Season 01/s01e01.en.srt",
        "No year/making-of.mkv",
        ".tmp/dir/s01e01.mkv",
    ] {
        fs::write(root.join(file), b"12345").unwrap();
    }
    let root = root.to_str().unwrap().to_owned();
    let directory = dir(&root, LibraryType::Show);

    let mut seen = Vec::new();
    walk_local(&directory, |entry| {
        assert!(entry.regular_file);
        assert_eq!(5, entry.size);
        assert!(entry.last_modified.is_some());
        seen.push(entry.path[root.len() + 1..].to_owned());
    })
    .unwrap();
    seen.sort();

    assert_eq!(
        vec![
            "Show (2024)/Season 01/cover.jpg",
            "Show (2024)/Season 01/s01e01.en.srt",
            "Show (2024)/Season 01/s01e01.mkv",
            "Show (2024)/cover.jpg",
            "Show (2024)/tvshow.nfo",
        ],
        seen
    );
}
