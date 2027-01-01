use ister_disk::scanner::comic_file_name::{self, ComicName};
use ister_disk::scanner::ComicPathObject;
use ister_disk::{DirType, FileType};

const ROOT: &str = "/comics";

fn parse(relative: &str) -> ComicPathObject {
    ComicPathObject::guess(ROOT, &format!("{ROOT}/{relative}"))
}

#[test]
fn series_directory_with_start_year() {
    let path = parse("Rick and Morty (2023)");
    assert_eq!(DirType::Series, path.dir_type);
    assert_eq!(Some("Rick and Morty"), path.series_name.as_deref());
    assert_eq!(2023, path.start_year);
    assert_eq!(FileType::None, path.file_type);
}

#[test]
fn series_directory_with_dots_in_name_is_not_mistaken_for_a_file() {
    let path = ComicPathObject::parse(ROOT, &format!("{ROOT}/Dr. Stone"), true);
    assert_eq!(DirType::Series, path.dir_type);
    assert_eq!(Some("Dr. Stone"), path.series_name.as_deref());
    assert_eq!(FileType::None, path.file_type);
}

#[test]
fn volume_inside_a_series_with_dots_in_name() {
    let path = parse("Dr. Stone/Volume 3.cbz");
    assert_eq!(DirType::Series, path.dir_type);
    assert_eq!(Some("Dr. Stone"), path.series_name.as_deref());
    assert_eq!(FileType::Comic, path.file_type);
}

#[test]
fn series_directory_without_year() {
    let path = parse("Attack on Titan");
    assert_eq!(DirType::Series, path.dir_type);
    assert_eq!(Some("Attack on Titan"), path.series_name.as_deref());
    assert_eq!(0, path.start_year);
}

#[test]
fn pdf_volume_inside_a_series() {
    let path = parse("Attack on Titan (2009)/attackontitan_vol27.pdf");
    assert_eq!(FileType::Comic, path.file_type);
    assert_eq!(Some("Attack on Titan"), path.series_name.as_deref());
    assert_eq!(2009, path.start_year);
    assert_eq!(Some("attackontitan_vol27"), path.volume_name.as_deref());
    assert_eq!(Some(27.0), path.volume_number);
    assert_eq!(Some("Volume 27"), path.volume_title.as_deref());
    assert_eq!(Some("pdf"), path.extension.as_deref());
}

/// pdf, cbz and epub of one volume share the identity name → one volume row.
#[test]
fn formats_of_one_volume_share_the_identity_name() {
    let pdf = parse("Fairy Tail/fairytail_vol12.pdf");
    let cbz = parse("Fairy Tail/fairytail_vol12.cbz");
    assert_eq!(pdf.volume_name, cbz.volume_name);
    assert_eq!(FileType::Comic, cbz.file_type);
    assert_eq!(Some("cbz"), cbz.extension.as_deref());
}

#[test]
fn series_artwork_is_an_image() {
    assert_eq!(FileType::Image, parse("Fairy Tail/cover.jpg").file_type);
    assert_eq!(FileType::Image, parse("Fairy Tail/folder.png").file_type);
}

#[test]
fn unknown_extensions_are_ignored() {
    assert_eq!(FileType::None, parse("Fairy Tail/notes.txt").file_type);
}

#[test]
fn loose_file_under_the_root_is_ignored() {
    let path = parse("stray_vol1.pdf");
    assert_eq!(DirType::None, path.dir_type);
    assert_eq!(FileType::None, path.file_type);
    assert_eq!(None, path.series_name);
}

#[test]
fn deeper_nesting_is_ignored() {
    let path = parse("Fairy Tail/extras/bonus_vol1.cbz");
    assert_eq!(DirType::None, path.dir_type);
    assert_eq!(FileType::None, path.file_type);
}

#[test]
fn path_outside_the_root_is_ignored() {
    let path = ComicPathObject::guess(ROOT, "/elsewhere/Series/vol1.cbz");
    assert_eq!(DirType::None, path.dir_type);
}

// ---- the file name of a volume ----

fn name(basename: &str) -> ComicName {
    comic_file_name::parse(basename)
}

#[test]
fn parses_a_vol_number() {
    let parsed = name("attackontitan_vol27");
    assert_eq!("attackontitan_vol27", parsed.identity_name);
    assert_eq!(Some(27.0), parsed.number);
    assert_eq!("Volume 27", parsed.display_title);
}

#[test]
fn parses_an_issue_number() {
    let parsed = name("rickandmorty2023_issue8");
    assert_eq!(Some(8.0), parsed.number);
    assert_eq!("Issue 8", parsed.display_title);
}

#[test]
fn parses_a_hash_number() {
    let parsed = name("Saga #12");
    assert_eq!(Some(12.0), parsed.number);
    assert_eq!("Issue 12", parsed.display_title);
}

#[test]
fn tokens_after_the_number_become_the_subtitle() {
    let parsed = name("rickandmorty2023_vol1_thespaceshakesagapart1");
    assert_eq!(Some(1.0), parsed.number);
    assert_eq!("thespaceshakesagapart1", parsed.display_title);
}

/// "...part2-1.pdf" is a re-download of "...part2.pdf": same identity, one volume row.
#[test]
fn dedupe_suffix_is_stripped_from_the_identity() {
    let original = name("rickandmorty2023_vol2_thespaceshakesagapart2");
    let duplicate = name("rickandmorty2023_vol2_thespaceshakesagapart2-1");
    assert_eq!(original.identity_name, duplicate.identity_name);
}

/// A bare trailing number is not a dedupe suffix: "issue8" must stay "issue8".
#[test]
fn a_bare_trailing_number_is_not_a_dedupe_suffix() {
    assert_eq!("rickandmorty2023_issue8", name("rickandmorty2023_issue8").identity_name);
}

#[test]
fn documented_convention_parses() {
    assert_eq!(Some(27.0), name("Volume 27").number);
    assert_eq!("Ondertitel", name("Vol 3 - Ondertitel").display_title);
    assert_eq!(Some(8.0), name("Issue 8").number);
}

#[test]
fn fractional_volume_numbers_are_kept() {
    let parsed = name("vol 1.5");
    assert_eq!(Some(1.5), parsed.number);
    assert_eq!("Volume 1.5", parsed.display_title);
}

#[test]
fn trailing_digits_count_as_a_volume_number() {
    let parsed = name("fairytail 3");
    assert_eq!(Some(3.0), parsed.number);
    assert_eq!("fairytail 3", parsed.display_title);
}

/// No number at all: identity as title, position unknown (orders last).
#[test]
fn name_without_a_number_has_null_number() {
    let parsed = name("some_story");
    assert_eq!(None, parsed.number);
    assert_eq!("some story", parsed.display_title);
}

/// A letter directly in front makes it another word: "evolution 2" holds no "vol".
#[test]
fn a_volume_marker_inside_a_word_is_not_one() {
    let parsed = name("evolution 2");
    assert_eq!(Some(2.0), parsed.number);
    assert_eq!("evolution 2", parsed.display_title);
    assert_eq!("Issue 4", name("reissue_x #4").display_title);
}
