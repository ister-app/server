mod common;

use std::cmp::Ordering;
use std::fs;
use std::path::PathBuf;

use ister_disk::comic::{self, ComicInfoXml};

fn write_cbz(dir: &tempfile::TempDir, entries: &[(&str, &[u8])]) -> PathBuf {
    common::write_zip(dir.path(), "test.cbz", entries)
}

#[test]
fn pages_are_naturally_sorted_and_junk_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let cbz = write_cbz(
        &dir,
        &[
            ("page10.jpg", &[1]),
            ("page2.jpg", &[2]),
            ("page1.png", &[3]),
            ("__MACOSX/page1.jpg", &[4]),
            (".hidden.jpg", &[5]),
            ("ComicInfo.xml", b"<ComicInfo/>"),
            ("notes.txt", &[6]),
        ],
    );
    assert_eq!(vec!["page1.png", "page2.jpg", "page10.jpg"], comic::pages(&cbz));
}

#[test]
fn comic_info_is_parsed_case_insensitively() {
    let xml = r#"<?xml version="1.0"?>
<ComicInfo>
  <Series>Fairy Tail</Series>
  <Number>12</Number>
  <Title>The Guild</Title>
  <Summary>A wizard guild.</Summary>
  <Year>2008</Year>
  <Writer>Hiro Mashima</Writer>
  <Manga>YesAndRightToLeft</Manga>
</ComicInfo>
"#;
    let dir = tempfile::tempdir().unwrap();
    let cbz = write_cbz(&dir, &[("sub/comicinfo.XML", xml.as_bytes()), ("page1.jpg", &[1])]);

    let info = comic::comic_info(&cbz).unwrap();
    assert_eq!(Some("Fairy Tail"), info.series.as_deref());
    assert_eq!(Some(12.0), info.number);
    assert_eq!(Some("The Guild"), info.title.as_deref());
    assert_eq!(Some("A wizard guild."), info.summary.as_deref());
    assert_eq!(2008, info.year);
    assert_eq!(Some("Hiro Mashima"), info.writer.as_deref());
    assert_eq!(Some("YesAndRightToLeft"), info.manga.as_deref());
    assert!(info.right_to_left());
}

fn parse_manga(xml: &str) -> ComicInfoXml {
    let dir = tempfile::tempdir().unwrap();
    comic::comic_info(&write_cbz(&dir, &[("ComicInfo.xml", xml.as_bytes())])).unwrap()
}

/// Per the ComicRack spec, plain Yes is flipped manga (LTR); only YesAndRightToLeft is RTL.
#[test]
fn manga_tag_variants() {
    assert!(!parse_manga("<ComicInfo><Manga>Yes</Manga></ComicInfo>").right_to_left());
    assert!(!parse_manga("<ComicInfo><Manga>No</Manga></ComicInfo>").right_to_left());
    assert!(parse_manga("<ComicInfo><Manga>yesandrighttoleft</Manga></ComicInfo>").right_to_left());

    let absent = parse_manga("<ComicInfo/>");
    assert_eq!(None, absent.manga);
    assert!(!absent.right_to_left());
}

#[test]
fn comic_info_is_empty_when_absent_or_broken() {
    let dir = tempfile::tempdir().unwrap();
    assert!(comic::comic_info(&write_cbz(&dir, &[("page1.jpg", &[1])])).is_none());
    assert!(comic::comic_info(&write_cbz(&dir, &[("ComicInfo.xml", b"not xml")])).is_none());
}

#[test]
fn unparseable_number_and_year_degrade_gracefully() {
    let info = parse_manga("<ComicInfo><Series>S</Series><Number>one</Number><Year>x</Year></ComicInfo>");
    assert_eq!(None, info.number);
    assert_eq!(0, info.year);
}

#[test]
fn read_entry_returns_the_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let cbz = write_cbz(&dir, &[("page1.jpg", &[1, 2, 3])]);
    assert_eq!(Some(vec![1, 2, 3]), comic::read_entry(&cbz, "page1.jpg"));
    assert_eq!(None, comic::read_entry(&cbz, "missing.jpg"));
}

#[test]
fn broken_archive_gives_no_pages() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_zip = dir.path().join("broken.cbz");
    fs::write(&not_a_zip, "not a zip").unwrap();
    assert!(comic::pages(&not_a_zip).is_empty());
}

#[test]
fn the_cover_is_the_first_page() {
    let pages = comic::pages_of(["b/002.PNG".to_owned(), "b/001.jpeg".to_owned(), "a/010.webp".to_owned()]);
    assert_eq!(vec!["a/010.webp", "b/001.jpeg", "b/002.PNG"], pages);
    assert_eq!(Some("a/010.webp"), comic::cover_page(&pages));
    assert_eq!(None, comic::cover_page(&[]));
    assert_eq!("png", comic::cover_extension("b/002.PNG"));
}

#[test]
fn numbers_in_names_compare_as_numbers() {
    assert_eq!(Ordering::Less, comic::natural_compare("page2.jpg", "page10.jpg"));
    assert_eq!(Ordering::Greater, comic::natural_compare("page10.jpg", "page9.jpg"));
    assert_eq!(Ordering::Less, comic::natural_compare("page007.jpg", "page10.jpg"));
    // Names that only differ in case still have an order.
    assert_eq!(Ordering::Less, comic::natural_compare("Page1.jpg", "page1.jpg"));
}
