//! Comic archives: cbz (a plain zip of page images) and the ComicInfo.xml it may carry.
//!
//! Pages are the image entries in natural sort order (numeric-aware, so "page2" sorts before
//! "page10"), skipping archive junk (`__MACOSX/`, dotfiles). The first page is the cover.

use std::cmp::Ordering;
use std::path::Path;

use roxmltree::Document;

use crate::archive::Archive;
use crate::text;

const IMAGE_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];
const COMIC_INFO: &str = "comicinfo.xml";

/// The page image entry names of a cbz in reading order; empty when it cannot be read.
pub fn pages(cbz_path: &Path) -> Vec<String> {
    match Archive::open(cbz_path) {
        Ok(mut archive) => pages_of(archive.file_names()),
        Err(e) => {
            tracing::warn!("Could not read cbz {}: {e}", cbz_path.display());
            Vec::new()
        }
    }
}

/// The pages among the entries of an archive, in reading order.
pub fn pages_of(entry_names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut pages: Vec<String> = entry_names.into_iter().filter(|name| is_page_image(name)).collect();
    pages.sort_by(|a, b| natural_compare(a, b));
    pages
}

/// The page that stands for the volume: the first in reading order.
pub fn cover_page(pages: &[String]) -> Option<&str> {
    pages.first().map(String::as_str)
}

/// The extension a cover cut from a page entry is stored with: the entry's own, lower-cased,
/// "jpg" for "jpeg" and for an entry without one.
pub fn cover_extension(entry_name: &str) -> String {
    match entry_name.rfind('.') {
        Some(dot) => {
            let ext = entry_name[dot + 1..].to_lowercase();
            if ext == "jpeg" { "jpg".to_owned() } else { ext }
        }
        None => "jpg".to_owned(),
    }
}

/// The embedded ComicInfo.xml (any casing, any folder), when the archive carries a readable one.
pub fn comic_info(cbz_path: &Path) -> Option<ComicInfoXml> {
    let read = || -> std::io::Result<Option<ComicInfoXml>> {
        let mut archive = Archive::open(cbz_path)?;
        let Some(entry) = archive.file_names().into_iter().find(|name| name.to_lowercase().ends_with(COMIC_INFO)) else {
            return Ok(None);
        };
        Ok(archive.read(&entry)?.and_then(|bytes| ComicInfoXml::parse(&bytes)))
    };
    match read() {
        Ok(info) => info,
        Err(e) => {
            tracing::warn!("Could not read ComicInfo.xml from {}: {e}", cbz_path.display());
            None
        }
    }
}

/// Extracts a zip entry (e.g. a page image) as bytes.
pub fn read_entry(cbz_path: &Path, entry_name: &str) -> Option<Vec<u8>> {
    match Archive::open(cbz_path).and_then(|mut archive| archive.read(entry_name)) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!("Could not read entry {entry_name} from cbz {}: {e}", cbz_path.display());
            None
        }
    }
}

fn is_page_image(name: &str) -> bool {
    let lower = name.to_lowercase();
    let file_name = name.trim_end_matches('/').rsplit('/').next().unwrap_or(name);
    if lower.starts_with("__macosx/") || file_name.starts_with('.') {
        return false;
    }
    lower.rfind('.').is_some_and(|dot| IMAGE_EXTENSIONS.contains(&&lower[dot + 1..]))
}

/// Numeric-aware comparison: "page2.jpg" < "page10.jpg".
pub fn natural_compare(a: &str, b: &str) -> Ordering {
    for (run_a, run_b) in digit_runs(a).zip(digit_runs(b)) {
        let both_digits = run_a.starts_with(|c: char| c.is_ascii_digit()) && run_b.starts_with(|c: char| c.is_ascii_digit());
        let result = if both_digits { compare_digits(run_a, run_b) } else { compare_ignore_case(run_a, run_b) };
        if result != Ordering::Equal {
            return result;
        }
    }
    a.cmp(b)
}

/// A name cut into runs of digits and runs of anything else.
fn digit_runs(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let digits = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digits).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        Some(run)
    })
}

/// Numeric string comparison without overflow: strip leading zeros, longer run is bigger.
fn compare_digits(a: &str, b: &str) -> Ordering {
    let (a, b) = (without_leading_zeros(a), without_leading_zeros(b));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// "007" → "7", "000" → "0".
fn without_leading_zeros(digits: &str) -> &str {
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() && !digits.is_empty() { &digits[digits.len() - 1..] } else { significant }
}

fn compare_ignore_case(a: &str, b: &str) -> Ordering {
    let fold = |c: char| {
        let mut upper = c.to_uppercase();
        let upper = match (upper.next(), upper.next()) {
            (Some(single), None) => single,
            _ => c,
        };
        let mut lower = upper.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(single), None) => single,
            _ => upper,
        }
    };
    a.chars().map(fold).cmp(b.chars().map(fold))
}

/// The ComicInfo.xml embedded metadata standard (ComicTagger/ComicRack) found inside cbz
/// archives. Only the fields the pipeline uses are read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ComicInfoXml {
    pub series: Option<String>,
    /// The Number element as a number (calibre-style fractions allowed).
    pub number: Option<f64>,
    pub title: Option<String>,
    pub summary: Option<String>,
    /// The Year element, or 0 when absent or unreadable.
    pub year: i32,
    pub writer: Option<String>,
    /// The Manga element (`No`/`Yes`/`YesAndRightToLeft`).
    pub manga: Option<String>,
}

impl ComicInfoXml {
    /// Whether the volume reads right-to-left. Per the ComicRack spec only `YesAndRightToLeft`
    /// means RTL; plain `Yes` is manga published flipped, reading LTR.
    pub fn right_to_left(&self) -> bool {
        self.manga.as_deref().is_some_and(|manga| manga.eq_ignore_ascii_case("YesAndRightToLeft"))
    }

    /// Reads a ComicInfo.xml; `None` on any parse failure. Comic archives are untrusted input:
    /// a document with a DTD is refused.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let xml = text::decode_xml(bytes)?;
        let document = Document::parse(&xml).ok()?;
        let value = |tag_name: &str| -> Option<String> {
            // by the name as written: an element with a prefix is another element
            let node = document.descendants().find(|n| {
                n.is_element() && n.tag_name().name() == tag_name && n.tag_name().namespace() == n.default_namespace()
            })?;
            let value = text::text_content(node);
            if text::is_blank(&value) { None } else { Some(text::strip(&value).to_owned()) }
        };
        Some(Self {
            series: value("Series"),
            number: value("Number").and_then(|number| text::parse_double(&number)),
            title: value("Title"),
            summary: value("Summary"),
            year: value("Year").and_then(|year| year.parse().ok()).unwrap_or(0),
            writer: value("Writer"),
            manga: value("Manga"),
        })
    }
}
