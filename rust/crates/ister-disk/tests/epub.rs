mod common;

use std::fs;
use std::path::PathBuf;

use ister_disk::epub::{self, EpubInfo};
use tempfile::TempDir;

const CONTAINER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

fn opf(extra_metadata: &str, extra_manifest: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:isbn:123</dc:identifier>
    <dc:title>Dit zijn de namen</dc:title>
    <dc:creator>Tommy Wieringa</dc:creator>
    <dc:language>nl</dc:language>
    <dc:date>2012-10-04</dc:date>
    <dc:description>Een roman.</dc:description>
    {extra_metadata}
  </metadata>
  <manifest>
    <item id="cover-image" href="images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
    {extra_manifest}
    <item id="chapter1" href="chapter_001.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="chapter1"/></spine>
</package>
"#
    )
}

fn write_epub(dir: &TempDir, opf_content: &str) -> PathBuf {
    common::write_zip(
        dir.path(),
        "test.epub",
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf_content.as_bytes()),
            ("OEBPS/images/cover.jpg", &[1, 2, 3]),
        ],
    )
}

fn parse(opf_content: &str) -> EpubInfo {
    let dir = tempfile::tempdir().unwrap();
    epub::parse(&write_epub(&dir, opf_content)).unwrap()
}

#[test]
fn parses_plain_epub_metadata() {
    let info = parse(&opf("", ""));
    assert_eq!(Some("Dit zijn de namen"), info.title.as_deref());
    assert_eq!(Some("Tommy Wieringa"), info.author.as_deref());
    assert_eq!(Some("nl"), info.language.as_deref());
    assert_eq!(Some("Een roman."), info.description.as_deref());
    assert_eq!(2012, info.release_year);
    assert_eq!(Some("OEBPS/images/cover.jpg"), info.cover_entry.as_deref());
    assert!(!info.media_overlays);
    assert_eq!(0, info.duration_in_milliseconds);
}

/// A media-overlay epub is recognized from its contents, never from the filename.
#[test]
fn detects_media_overlays_from_contents_without_karaoke_in_name() {
    let metadata = r#"<meta property="media:duration">07:53:38</meta>"#;
    let manifest = r#"<item id="smil1" href="smil/chapter_001.smil" media-type="application/smil+xml"/>
<item id="audio1" href="audio/chapter_001.mp3" media-type="audio/mpeg"/>
"#;
    let info = parse(&opf(metadata, manifest));
    assert!(info.media_overlays);
    assert_eq!(((7 * 60 + 53) * 60 + 38) * 1000, info.duration_in_milliseconds);
}

#[test]
fn detects_media_overlays_from_media_overlay_attribute() {
    let manifest =
        r#"<item id="c2" href="chapter_002.xhtml" media-type="application/xhtml+xml" media-overlay="smil2"/>"#;
    assert!(parse(&opf("", manifest)).media_overlays);
}

#[test]
fn epub2_cover_meta_fallback() {
    let opf_content = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:isbn:123</dc:identifier>
    <dc:title>Old Book</dc:title>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="cover-img" href="images/cover.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine/>
</package>
"#;
    assert_eq!(Some("OEBPS/images/cover.jpg"), parse(opf_content).cover_entry.as_deref());
}

#[test]
fn reads_entry_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let epub = write_epub(&dir, &opf("", ""));
    assert_eq!(Some(vec![1, 2, 3]), epub::read_entry(&epub, "OEBPS/images/cover.jpg"));
    assert_eq!(None, epub::read_entry(&epub, "OEBPS/missing.jpg"));
}

#[test]
fn invalid_epub_returns_empty() {
    let dir = tempfile::tempdir().unwrap();
    let not_an_epub = dir.path().join("broken.epub");
    fs::write(&not_an_epub, "not a zip").unwrap();
    assert!(epub::parse(&not_an_epub).is_none());
}

// ===== ISBN =====

#[test]
fn parses_an_urn_isbn_identifier() {
    let metadata =
        r#"<dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/">urn:isbn:978-90-257-4785-5</dc:identifier>"#;
    assert_eq!(Some("9789025747855"), parse(&opf(metadata, "")).isbn.as_deref());
}

#[test]
fn parses_an_opf_scheme_isbn_identifier() {
    let metadata = r#"<dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/"
               xmlns:opf="http://www.idpf.org/2007/opf"
               opf:scheme="ISBN">90-257-4785-X</dc:identifier>
"#;
    assert_eq!(Some("902574785X"), parse(&opf(metadata, "")).isbn.as_deref());
}

#[test]
fn parses_a_plain_scheme_attribute_and_bare_isbn_text() {
    let metadata =
        r#"<dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/" scheme="isbn">9789025747855</dc:identifier>"#;
    assert_eq!(Some("9789025747855"), parse(&opf(metadata, "")).isbn.as_deref());
}

/// A schemeless identifier counts only when its text already looks like an ISBN.
#[test]
fn schemeless_identifier_that_is_no_isbn_gives_null() {
    // The fixture's own uid identifier is "urn:isbn:123": too short to be an ISBN.
    let metadata = r#"<dc:identifier xmlns:dc="http://purl.org/dc/elements/1.1/">uuid:1234-5678</dc:identifier>"#;
    assert_eq!(None, parse(&opf(metadata, "")).isbn);
}

#[test]
fn normalizes_isbn_values() {
    assert_eq!(Some("9789025747855"), epub::normalize_isbn("urn:isbn:978 90 257 47855").as_deref());
    assert_eq!(Some("902574785X"), epub::normalize_isbn("90-257-4785-x").as_deref());
    assert_eq!(None, epub::normalize_isbn("123"));
    assert_eq!(None, epub::normalize_isbn("not-an-isbn"));
}

// ===== Series =====

#[test]
fn parses_epub3_belongs_to_collection_with_group_position() {
    let metadata = r##"<meta property="belongs-to-collection" id="c01">De Grijze Jager</meta>
<meta refines="#c01" property="collection-type">series</meta>
<meta refines="#c01" property="group-position">3</meta>
"##;
    let info = parse(&opf(metadata, ""));
    assert_eq!(Some("De Grijze Jager"), info.series_name.as_deref());
    assert_eq!(Some(3.0), info.series_index);
}

#[test]
fn parses_calibre_series_metas() {
    let metadata = r#"<meta name="calibre:series" content="De Grijze Jager"/>
<meta name="calibre:series_index" content="1.5"/>
"#;
    let info = parse(&opf(metadata, ""));
    assert_eq!(Some("De Grijze Jager"), info.series_name.as_deref());
    assert_eq!(Some(1.5), info.series_index);
}

#[test]
fn epub3_series_wins_over_calibre_series() {
    let metadata = r#"<meta property="belongs-to-collection" id="c01">Ranger's Apprentice</meta>
<meta name="calibre:series" content="De Grijze Jager"/>
"#;
    let info = parse(&opf(metadata, ""));
    assert_eq!(Some("Ranger's Apprentice"), info.series_name.as_deref());
    assert_eq!(None, info.series_index);
}

#[test]
fn unparseable_series_index_keeps_the_series_name() {
    let metadata = r#"<meta name="calibre:series" content="De Grijze Jager"/>
<meta name="calibre:series_index" content="one"/>
"#;
    let info = parse(&opf(metadata, ""));
    assert_eq!(Some("De Grijze Jager"), info.series_name.as_deref());
    assert_eq!(None, info.series_index);
}

#[test]
fn epub_without_series_metadata_gives_nulls() {
    let info = parse(&opf("", ""));
    assert_eq!(None, info.series_name);
    assert_eq!(None, info.series_index);
}

#[test]
fn parses_clock_values() {
    assert_eq!(6317, epub::parse_clock_value(Some("6.317s")));
    assert_eq!(1500, epub::parse_clock_value(Some("1500ms")));
    assert_eq!(3_723_500, epub::parse_clock_value(Some("1:02:03.500")));
    assert_eq!(0, epub::parse_clock_value(None));
    assert_eq!(0, epub::parse_clock_value(Some("abc")));
}
