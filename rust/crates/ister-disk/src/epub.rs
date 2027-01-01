//! Epub metadata: `META-INF/container.xml` points at the OPF package document, which holds the
//! Dublin Core metadata, the cover manifest item and the media-overlay (SMIL) information.
//! Nothing of the spine or manifest is kept; the client's reader fetches those itself.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use roxmltree::{Document, Node};

use crate::archive::Archive;
use crate::text;

const CONTAINER_ENTRY: &str = "META-INF/container.xml";
const NS_CONTAINER: &str = "urn:oasis:names:tc:opendocument:xmlns:container";
const NS_OPF: &str = "http://www.idpf.org/2007/opf";
const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
const SMIL_MEDIA_TYPE: &str = "application/smil+xml";
const URN_ISBN_PREFIX: &str = "urn:isbn:";

static ISBN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[0-9]{13}|[0-9]{9}[0-9Xx])$").expect("the ISBN pattern is a constant and compiles")
});

/// Metadata read from an epub's OPF package document.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EpubInfo {
    /// dc:title
    pub title: Option<String>,
    /// dc:creator
    pub author: Option<String>,
    /// dc:language (BCP 47 / ISO-639-1 tag as written in the epub)
    pub language: Option<String>,
    /// dc:description
    pub description: Option<String>,
    /// Year of dc:date, or 0 when unknown.
    pub release_year: i32,
    /// ISBN from dc:identifier, normalized to bare ISBN-10/13.
    pub isbn: Option<String>,
    /// Series from EPUB 3 belongs-to-collection or calibre:series.
    pub series_name: Option<String>,
    /// Position within the series (group-position / calibre:series_index).
    pub series_index: Option<f64>,
    /// Zip entry name of the cover image.
    pub cover_entry: Option<String>,
    /// True when the epub carries EPUB 3 media overlays (SMIL read-aloud audio).
    pub media_overlays: bool,
    /// Total media:duration of the overlays, or 0.
    pub duration_in_milliseconds: i64,
}

/// Why an epub yields no metadata.
#[derive(Debug, thiserror::Error)]
enum EpubError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Xml(#[from] roxmltree::Error),
    #[error("missing {CONTAINER_ENTRY}")]
    MissingContainer,
    #[error("container.xml has no rootfile")]
    NoRootFile,
    #[error("entry is not text in a known encoding")]
    Encoding,
}

/// The metadata of an epub file; `None` (and a warning) for anything that is not a readable epub.
pub fn parse(epub_path: &Path) -> Option<EpubInfo> {
    match read(epub_path) {
        Ok(info) => info,
        Err(e) => {
            tracing::warn!("Could not parse epub {}: {e}", epub_path.display());
            None
        }
    }
}

fn read(epub_path: &Path) -> Result<Option<EpubInfo>, EpubError> {
    let mut archive = Archive::open(epub_path)?;
    let container = archive.read(CONTAINER_ENTRY)?.ok_or(EpubError::MissingContainer)?;
    let container = text::decode_xml(&container).ok_or(EpubError::Encoding)?;
    let opf_entry_name = opf_entry_name(&container)?;
    let Some(opf) = archive.read(&opf_entry_name)? else {
        tracing::warn!("Epub {} has no OPF entry {opf_entry_name}", epub_path.display());
        return Ok(None);
    };
    let opf = text::decode_xml(&opf).ok_or(EpubError::Encoding)?;
    let opf_dir = opf_entry_name.rfind('/').map_or("", |slash| &opf_entry_name[..=slash]);
    Ok(Some(parse_opf(&opf, opf_dir)?))
}

/// Extracts a zip entry (e.g. the cover image) as bytes.
pub fn read_entry(epub_path: &Path, entry_name: &str) -> Option<Vec<u8>> {
    match Archive::open(epub_path).and_then(|mut archive| archive.read(entry_name)) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!("Could not read entry {entry_name} from epub {}: {e}", epub_path.display());
            None
        }
    }
}

/// The `full-path` of the first rootfile of a container.xml; "" when it has none.
fn opf_entry_name(container_xml: &str) -> Result<String, EpubError> {
    // Epubs are untrusted input: a document with a DTD is refused.
    let document = Document::parse(container_xml)?;
    let root_file = elements(&document, NS_CONTAINER, "rootfile").next().ok_or(EpubError::NoRootFile)?;
    Ok(root_file.attribute("full-path").unwrap_or("").to_owned())
}

/// Reads an OPF package document. `opf_dir` is the folder of the OPF inside the zip, with its
/// trailing slash ("" at the top): manifest hrefs are relative to it.
pub fn parse_opf(opf_xml: &str, opf_dir: &str) -> Result<EpubInfo, roxmltree::Error> {
    let opf = Document::parse(opf_xml)?;
    let (series_name, series_index) = find_series(&opf);
    Ok(EpubInfo {
        title: dc_value(&opf, "title"),
        author: dc_value(&opf, "creator"),
        language: dc_value(&opf, "language"),
        description: dc_value(&opf, "description"),
        release_year: parse_year(dc_value(&opf, "date").as_deref()),
        isbn: find_isbn(&opf),
        series_name,
        series_index,
        cover_entry: find_cover_entry(&opf, opf_dir),
        media_overlays: has_media_overlays(&opf),
        duration_in_milliseconds: parse_total_duration(&opf),
    })
}

fn elements<'a, 'input>(
    document: &'a Document<'input>,
    namespace: &'static str,
    local_name: &'a str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    document
        .descendants()
        .filter(move |n| n.is_element() && n.tag_name().namespace() == Some(namespace) && n.tag_name().name() == local_name)
}

/// An attribute without a namespace; "" when absent.
fn attribute<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or("")
}

fn dc_value(opf: &Document<'_>, local_name: &str) -> Option<String> {
    let value = text::text_content(elements(opf, NS_DC, local_name).next()?);
    if text::is_blank(&value) { None } else { Some(text::strip(&value).to_owned()) }
}

fn parse_year(date: Option<&str>) -> i32 {
    let Some(date) = date else {
        return 0;
    };
    let year: String = date.chars().take(4).collect();
    if year.chars().count() < 4 {
        return 0;
    }
    year.parse().unwrap_or(0)
}

/// ISBN from dc:identifier: accepted when the opf:scheme (or plain scheme) attribute says ISBN,
/// the value carries a urn:isbn: prefix, or the normalized value simply is an ISBN-10/13. First
/// valid one wins.
fn find_isbn(opf: &Document<'_>) -> Option<String> {
    elements(opf, NS_DC, "identifier").find_map(|identifier| {
        let value = text::text_content(identifier);
        let mut scheme = identifier.attribute((NS_OPF, "scheme")).unwrap_or("");
        if text::is_blank(scheme) {
            scheme = attribute(identifier, "scheme");
        }
        let claims_isbn = scheme.eq_ignore_ascii_case("isbn") || has_urn_prefix(text::strip(&value));
        normalize_isbn(&value).filter(|_| claims_isbn || text::is_blank(scheme))
    })
}

fn has_urn_prefix(value: &str) -> bool {
    value.get(..URN_ISBN_PREFIX.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(URN_ISBN_PREFIX))
}

/// Strips urn:isbn:, hyphens and spaces; `None` unless the result looks like an ISBN.
pub fn normalize_isbn(value: &str) -> Option<String> {
    let mut v = text::strip(value);
    if has_urn_prefix(v) {
        v = &v[URN_ISBN_PREFIX.len()..];
    }
    let v: String = v.chars().filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '-')).collect();
    if ISBN.is_match(&v) { Some(v.to_uppercase()) } else { None }
}

/// Series metadata: EPUB 3 belongs-to-collection (with its group-position refinement) first,
/// falling back to the calibre meta pair.
fn find_series(opf: &Document<'_>) -> (Option<String>, Option<f64>) {
    for meta in elements(opf, NS_OPF, "meta") {
        if attribute(meta, "property") == "belongs-to-collection" && text::is_blank(attribute(meta, "refines")) {
            let name = text::text_content(meta);
            if !text::is_blank(&name) {
                let index = refines_value(opf, attribute(meta, "id"), "group-position");
                return (Some(text::strip(&name).to_owned()), parse_index(index.as_deref()));
            }
        }
    }
    let mut calibre_series = None;
    let mut calibre_index = None;
    for meta in elements(opf, NS_OPF, "meta") {
        match attribute(meta, "name") {
            "calibre:series" => calibre_series = Some(attribute(meta, "content")),
            "calibre:series_index" => calibre_index = Some(attribute(meta, "content")),
            _ => {}
        }
    }
    match calibre_series.filter(|series| !text::is_blank(series)) {
        Some(series) => (Some(text::strip(series).to_owned()), parse_index(calibre_index)),
        None => (None, None),
    }
}

/// The text of the meta refining #id with the given property.
fn refines_value(opf: &Document<'_>, id: &str, property: &str) -> Option<String> {
    if text::is_blank(id) {
        return None;
    }
    let refines = format!("#{id}");
    elements(opf, NS_OPF, "meta")
        .find(|meta| attribute(*meta, "property") == property && attribute(*meta, "refines") == refines)
        .map(text::text_content)
}

fn parse_index(value: Option<&str>) -> Option<f64> {
    text::parse_double(text::strip(value?))
}

/// The cover is the manifest item with properties~="cover-image" (EPUB 3), falling back to the
/// EPUB 2 convention: a meta[name=cover] whose content is the id of a manifest item.
fn find_cover_entry(opf: &Document<'_>, opf_dir: &str) -> Option<String> {
    // The manifest's `properties` attribute is a space-separated token list.
    let is_cover_image = |item: &Node<'_, '_>| {
        attribute(*item, "properties").split([' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r']).any(|p| p == "cover-image")
    };
    if let Some(item) = elements(opf, NS_OPF, "item").find(is_cover_image) {
        return resolve(opf_dir, attribute(item, "href"));
    }
    let cover_id = elements(opf, NS_OPF, "meta").find(|meta| attribute(*meta, "name") == "cover").map(|meta| attribute(meta, "content"))?;
    if text::is_blank(cover_id) {
        return None;
    }
    let item = elements(opf, NS_OPF, "item").find(|item| attribute(*item, "id") == cover_id)?;
    resolve(opf_dir, attribute(item, "href"))
}

/// Media overlays are detected from the epub contents only (never from the file name): a SMIL
/// manifest item or any item carrying a media-overlay attribute.
fn has_media_overlays(opf: &Document<'_>) -> bool {
    elements(opf, NS_OPF, "item").any(|item| {
        attribute(item, "media-type") == SMIL_MEDIA_TYPE || !text::is_blank(attribute(item, "media-overlay"))
    })
}

/// The total media:duration is the meta[property=media:duration] without a refines attribute.
fn parse_total_duration(opf: &Document<'_>) -> i64 {
    elements(opf, NS_OPF, "meta")
        .find(|meta| attribute(*meta, "property") == "media:duration" && text::is_blank(attribute(*meta, "refines")))
        .map_or(0, |meta| parse_clock_value(Some(&text::text_content(meta))))
}

/// Parses a SMIL clock value ("07:53:38", "123.45s", "1:02:03.500") to milliseconds; 0 for
/// anything else.
pub fn parse_clock_value(value: Option<&str>) -> i64 {
    let Some(v) = value.map(text::strip).filter(|v| !v.is_empty()) else {
        return 0;
    };
    let milliseconds = if let Some(number) = v.strip_suffix("ms") {
        text::parse_double(number)
    } else if let Some(number) = v.strip_suffix('s') {
        text::parse_double(number).map(|seconds| seconds * 1000.0)
    } else {
        text::split_dropping_trailing_empty(v, ":")
            .into_iter()
            .try_fold(0.0, |seconds, part| text::parse_double(part).map(|p| seconds * 60.0 + p))
            .map(|seconds| seconds * 1000.0)
    };
    // truncated, as a duration is counted in whole milliseconds
    milliseconds.map_or(0, |ms| ms as i64)
}

fn resolve(opf_dir: &str, href: &str) -> Option<String> {
    if text::is_blank(href) { None } else { Some(format!("{opf_dir}{href}")) }
}
