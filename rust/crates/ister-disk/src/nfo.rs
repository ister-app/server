//! Kodi-style `.nfo` files: the XML next to a movie, show, episode, artist or album.
//!
//! Each kind has its own root element; an nfo of another kind, or one that is not well-formed
//! XML, is no nfo at all (`None`). Unknown elements are ignored; a value that cannot be read (a
//! date that is none, a year that is no number) leaves its field empty and keeps the rest.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};

use crate::text;

/// `<tvshow>`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShowNfo {
    pub title: Option<String>,
    pub plot: Option<String>,
    /// Every `<tag>`; `None` when there is none.
    pub tags: Option<Vec<String>>,
    pub premiered: Option<NaiveDate>,
}

/// `<episodedetails>`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpisodeNfo {
    pub title: Option<String>,
    pub plot: Option<String>,
    pub aired: Option<NaiveDate>,
}

/// `<movie>`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MovieNfo {
    pub title: Option<String>,
    pub plot: Option<String>,
    pub premiered: Option<NaiveDate>,
}

/// `<artist>`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArtistNfo {
    pub name: Option<String>,
    pub sortname: Option<String>,
    pub biography: Option<String>,
    pub genre: Option<String>,
    pub style: Option<String>,
    pub mood: Option<String>,
    pub born: Option<String>,
    pub formed: Option<String>,
    pub died: Option<String>,
    pub disbanded: Option<String>,
    pub yearsactive: Option<String>,
}

/// `<album>`; in a book library the same file describes a book.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AlbumNfo {
    pub title: Option<String>,
    pub review: Option<String>,
    pub genre: Option<String>,
    pub style: Option<String>,
    pub mood: Option<String>,
    pub label: Option<String>,
    /// 0 when absent.
    pub year: i32,
    pub releasedate: Option<NaiveDate>,
    /// Ister extension, not part of the Kodi album nfo format: BCP-47 tag ("nl") for the
    /// language of the nfo's textual metadata. Absent in generator output that doesn't know it.
    pub language: Option<String>,
    /// The album set / book series name (`<set><name>`), or `None` when the nfo has no `<set>`.
    pub set_name: Option<String>,
}

pub fn parse_show(bytes: &[u8]) -> Option<ShowNfo> {
    with_root(bytes, "tvshow", |root| {
        let tags: Vec<String> = children(root, "tag").map(element_text).collect();
        ShowNfo {
            title: string(root, "title"),
            plot: string(root, "plot"),
            tags: if tags.is_empty() { None } else { Some(tags) },
            premiered: date(root, "premiered"),
        }
    })
}

pub fn parse_episode(bytes: &[u8]) -> Option<EpisodeNfo> {
    with_root(bytes, "episodedetails", |root| EpisodeNfo {
        title: string(root, "title"),
        plot: string(root, "plot"),
        aired: date(root, "aired"),
    })
}

pub fn parse_movie(bytes: &[u8]) -> Option<MovieNfo> {
    with_root(bytes, "movie", |root| MovieNfo {
        title: string(root, "title"),
        plot: string(root, "plot"),
        premiered: date(root, "premiered"),
    })
}

pub fn parse_artist(bytes: &[u8]) -> Option<ArtistNfo> {
    with_root(bytes, "artist", |root| ArtistNfo {
        name: string(root, "name"),
        sortname: string(root, "sortname"),
        biography: string(root, "biography"),
        genre: string(root, "genre"),
        style: string(root, "style"),
        mood: string(root, "mood"),
        born: string(root, "born"),
        formed: string(root, "formed"),
        died: string(root, "died"),
        disbanded: string(root, "disbanded"),
        yearsactive: string(root, "yearsactive"),
    })
}

pub fn parse_album(bytes: &[u8]) -> Option<AlbumNfo> {
    with_root(bytes, "album", |root| AlbumNfo {
        title: string(root, "title"),
        review: string(root, "review"),
        genre: string(root, "genre"),
        style: string(root, "style"),
        mood: string(root, "mood"),
        label: string(root, "label"),
        year: last_child(root, "year").and_then(|n| xml_trim(&element_text(n)).parse().ok()).unwrap_or(0),
        releasedate: date(root, "releasedate"),
        language: string(root, "language"),
        set_name: last_child(root, "set").and_then(|set| string(set, "name")),
    })
}

/// Reads an nfo from a local file. A file that cannot be opened is an error (the caller asked
/// for a file that is not there); one that cannot be read to its end is simply no nfo.
pub fn parse_file<T>(path: impl AsRef<Path>, parse: fn(&[u8]) -> Option<T>) -> io::Result<Option<T>> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Ok(None);
    }
    Ok(parse(&bytes))
}

fn with_root<T>(bytes: &[u8], root_name: &str, read: impl FnOnce(Node<'_, '_>) -> T) -> Option<T> {
    let Some(xml) = text::decode_xml(bytes) else {
        tracing::error!("Error with nfo parsing: the file is not text in a known encoding");
        return None;
    };
    let options = ParsingOptions { allow_dtd: true, ..ParsingOptions::default() };
    let document = match Document::parse_with_options(&xml, options) {
        Ok(document) => document,
        Err(e) => {
            tracing::error!("Error with nfo parsing: {e}");
            return None;
        }
    };
    let root = document.root_element();
    if root.tag_name().namespace().is_some() || root.tag_name().name() != root_name {
        tracing::error!("Error with nfo parsing: unexpected element <{}>, expected <{root_name}>", root.tag_name().name());
        return None;
    }
    Some(read(root))
}

fn children<'a, 'input>(parent: Node<'a, 'input>, name: &'a str) -> impl Iterator<Item = Node<'a, 'input>> {
    parent
        .children()
        .filter(move |n| n.is_element() && n.tag_name().namespace().is_none() && n.tag_name().name() == name)
}

/// An element that comes twice counts once: the last one.
fn last_child<'a, 'input>(parent: Node<'a, 'input>, name: &'a str) -> Option<Node<'a, 'input>> {
    children(parent, name).last()
}

/// The text directly in an element, untrimmed.
fn element_text(node: Node<'_, '_>) -> String {
    node.children().filter(Node::is_text).filter_map(|n| n.text()).collect()
}

fn string(parent: Node<'_, '_>, name: &str) -> Option<String> {
    last_child(parent, name).map(element_text)
}

/// An ISO date (`2017-09-24`), exactly: anything else, blanks around it included, is no date.
fn date(parent: Node<'_, '_>, name: &str) -> Option<NaiveDate> {
    static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?[0-9]{4,9}-[0-9]{2}-[0-9]{2}$").expect("the date pattern is a constant and compiles")
    });
    let value = string(parent, name)?;
    if !ISO_DATE.is_match(&value) {
        return None;
    }
    NaiveDate::parse_from_str(&value, "%Y-%m-%d").ok()
}

/// Blanks as XML collapses them around a number.
fn xml_trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r'])
}

/// A book's position in its series, from album.nfo text: the title or the review opening with
/// "{seriesName} {N} - " (dash variants or colon). The number is capped at three digits so a
/// year ("Broederband 2013 - ...") never parses as a position; a decimal comma or dot is
/// accepted ("2,5" / "2.5"). Anchored at the start, so a series name merely mentioned mid-text
/// never matches.
pub fn series_index(series_name: Option<&str>, title: Option<&str>, review: Option<&str>) -> Option<f64> {
    let series_name = series_name.filter(|name| !text::is_blank(name))?;
    let pattern = format!(
        r"(?i)^{ws}*{name}{ws}+([0-9]{{1,3}}(?:[.,][0-9]{{1,2}})?){ws}*[-–—:]",
        ws = text::WS,
        name = regex::escape(text::strip(series_name))
    );
    let pattern = Regex::new(&pattern).ok()?;
    [title, review]
        .into_iter()
        .flatten()
        .filter(|candidate| !text::is_blank(candidate))
        .find_map(|candidate| pattern.captures(candidate))
        .and_then(|captures| captures[1].replace(',', ".").parse().ok())
}
