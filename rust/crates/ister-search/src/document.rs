//! The document a searchable row becomes.
//!
//! `id` is the row's id, `type` the name of its [`SearchEntityType`]. The localized fields
//! (`title_<tag>`, `description_<tag>`, `genre_<tag>`) follow the configured languages, which
//! is why a document is a list of named values and not a struct. A value that is missing is
//! left out; `null` never appears in a document.

use ister_wire::enums::SearchEntityType;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use uuid::Uuid;

use crate::config::Languages;

/// The fields of one document, in the order they were set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchDocument {
    fields: Vec<(String, Value)>,
}

impl SearchDocument {
    pub fn builder() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn fields(&self) -> &[(String, Value)] {
        &self.fields
    }

    fn put(mut self, key: &str, value: Option<Value>) -> Self {
        let Some(value) = value else { return self };
        match self.fields.iter_mut().find(|(name, _)| name == key) {
            Some(field) => field.1 = value,
            None => self.fields.push((key.to_string(), value)),
        }
        self
    }

    pub fn id(self, id: impl Into<String>) -> Self {
        self.put("id", Some(Value::String(id.into())))
    }

    pub fn entity_type(self, entity_type: SearchEntityType) -> Self {
        self.put("type", Some(Value::String(type_name(entity_type).to_string())))
    }

    pub fn title(self, title: impl Into<String>) -> Self {
        self.put("title", Some(Value::String(title.into())))
    }

    pub fn context(self, context: Option<String>) -> Self {
        self.put("context", context.map(Value::String))
    }

    pub fn year(self, year: Option<i32>) -> Self {
        self.put("year", year.map(Value::from))
    }

    pub fn number(self, number: Option<i32>) -> Self {
        self.put("number", number.map(Value::from))
    }

    pub fn season_number(self, season_number: Option<i32>) -> Self {
        self.put("seasonNumber", season_number.map(Value::from))
    }

    pub fn library_id(self, library_id: Option<Uuid>) -> Self {
        self.put("libraryId", library_id.map(|id| Value::String(id.to_string())))
    }

    /// A field of one language, `title_en` for example; left out when the value is missing or
    /// blank.
    pub fn localized(self, base: &str, language_tag: &str, value: Option<&str>) -> Self {
        match value {
            Some(value) if !is_blank(value) => {
                self.put(&format!("{base}_{language_tag}"), Some(Value::String(value.to_string())))
            }
            _ => self,
        }
    }

    pub fn build(self) -> Self {
        self
    }
}

impl Serialize for SearchDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (name, value) in &self.fields {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

/// The name a type has in a document and on the wire: `MOVIE`, `PODCAST`.
pub fn type_name(entity_type: SearchEntityType) -> &'static str {
    match entity_type {
        SearchEntityType::Movie => "MOVIE",
        SearchEntityType::Show => "SHOW",
        SearchEntityType::Episode => "EPISODE",
        SearchEntityType::Person => "PERSON",
        SearchEntityType::Album => "ALBUM",
        SearchEntityType::Track => "TRACK",
        SearchEntityType::Book => "BOOK",
        SearchEntityType::Podcast => "PODCAST",
        SearchEntityType::Game => "GAME",
    }
}

/// The reverse of [`type_name`].
pub fn parse_type(name: &str) -> Option<SearchEntityType> {
    ALL_TYPES.into_iter().find(|entity_type| type_name(*entity_type) == name)
}

/// Every searchable type, in the order a rebuild fills the collection.
pub const ALL_TYPES: [SearchEntityType; 9] = [
    SearchEntityType::Movie,
    SearchEntityType::Show,
    SearchEntityType::Episode,
    SearchEntityType::Person,
    SearchEntityType::Album,
    SearchEntityType::Track,
    SearchEntityType::Book,
    SearchEntityType::Podcast,
    SearchEntityType::Game,
];

/// Blank as the documents have always been judged: the no-break spaces count as text, the
/// four information separators as whitespace.
fn is_blank(text: &str) -> bool {
    text.chars().all(|c| match c {
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => false,
        '\u{001C}'..='\u{001F}' => true,
        _ => c.is_whitespace(),
    })
}

/// What a `metadata_entity` row contributes to a document; `language` is ISO 639-3.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct MetadataText {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct MovieSource {
    pub id: Uuid,
    pub name: String,
    pub release_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct ShowSource {
    pub id: Uuid,
    pub name: String,
    pub release_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct EpisodeSource {
    pub id: Uuid,
    pub show_name: String,
    pub season_number: i32,
    pub number: i32,
    /// The library of the show.
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct PersonSource {
    pub id: Uuid,
    pub name: String,
    pub birth_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct AlbumSource {
    pub id: Uuid,
    pub name: String,
    pub artist_name: String,
    pub release_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct TrackSource {
    pub id: Uuid,
    pub artist_name: String,
    pub album_name: String,
    pub number: i32,
    /// The library of the album.
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct BookSource {
    pub id: Uuid,
    /// The name the folder gave it, which may carry the series.
    pub name: String,
    /// The clean display title, once known.
    pub title: Option<String>,
    pub author_name: Option<String>,
    pub series_name: Option<String>,
    pub release_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct PodcastSource {
    pub id: Uuid,
    pub title: String,
    pub author: Option<String>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct GameSource {
    pub id: Uuid,
    pub name: String,
    pub title: Option<String>,
    /// The name of the platform as stored: `N64`, `PS3`.
    pub platform: String,
    pub release_year: Option<i32>,
    pub library_id: Option<Uuid>,
    #[sqlx(json)]
    pub metadata: Vec<MetadataText>,
}

impl MovieSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Movie)
            .title(self.name.as_str())
            .year(self.release_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl ShowSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Show)
            .title(self.name.as_str())
            .year(self.release_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl EpisodeSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let fallback = format!("{} S{}E{}", self.show_name, self.season_number, self.number);
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Episode)
            .title(preferred_title(&self.metadata, languages, fallback))
            .context(Some(self.show_name.clone()))
            .number(Some(self.number))
            .season_number(Some(self.season_number))
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl PersonSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Person)
            .title(self.name.as_str())
            .year(self.birth_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl AlbumSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Album)
            .title(self.name.as_str())
            .context(Some(self.artist_name.clone()))
            .year(self.release_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl TrackSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let fallback = format!("Track {}", self.number);
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Track)
            .title(preferred_title(&self.metadata, languages, fallback))
            .context(Some(format!("{} – {}", self.artist_name, self.album_name)))
            .number(Some(self.number))
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl BookSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        // The series name stays searchable through the context. A comic volume has no author:
        // there the series alone is the context, and a book with neither has an empty one.
        let context = [self.author_name.as_deref(), self.series_name.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" – ");
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Book)
            .title(self.title.as_deref().unwrap_or(&self.name))
            .context(Some(context))
            .year(self.release_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl PodcastSource {
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Podcast)
            .title(self.title.as_str())
            .context(self.author.clone())
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

impl GameSource {
    /// The platform is the context, so "mario n64" finds the N64 one.
    pub fn document(&self, languages: &Languages) -> SearchDocument {
        let title = match self.title.as_deref() {
            Some(title) if !is_blank(title) => title,
            _ => &self.name,
        };
        let document = SearchDocument::builder()
            .id(self.id.to_string())
            .entity_type(SearchEntityType::Game)
            .title(title)
            .context(Some(self.platform.clone()))
            .year(self.release_year)
            .library_id(self.library_id);
        add_localized(document, &self.metadata, languages)
    }
}

/// Adds `title_<tag>`, `description_<tag>` and `genre_<tag>` for every configured language
/// there is metadata in. Of two rows in one language the first counts.
fn add_localized(mut document: SearchDocument, metadata: &[MetadataText], languages: &Languages) -> SearchDocument {
    for tag in languages.tags() {
        let Some(iso3) = languages.iso3(tag) else { continue };
        let Some(text) = metadata.iter().find(|text| text.language.as_deref() == Some(iso3.as_str())) else {
            continue;
        };
        document = document
            .localized("title", tag, text.title.as_deref())
            .localized("description", tag, text.description.as_deref())
            .localized("genre", tag, text.genre.as_deref());
    }
    document
}

/// The title in the primary language, else that of the first metadata row, else `fallback`.
/// A row that is preferred but has no title gives the fallback, not the next row's title.
fn preferred_title(metadata: &[MetadataText], languages: &Languages, fallback: String) -> String {
    let primary = languages.iso3(languages.primary_tag());
    let preferred = metadata
        .iter()
        .find(|text| primary.is_some() && text.language == primary)
        .or_else(|| metadata.first());
    match preferred.and_then(|text| text.title.as_deref()) {
        Some(title) if !is_blank(title) => title.to_string(),
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn languages() -> Languages {
        Languages::new(["en", "nl"])
    }

    fn text(language: &str) -> MetadataText {
        MetadataText { language: Some(language.into()), ..MetadataText::default() }
    }

    fn string(document: &SearchDocument, key: &str) -> Option<String> {
        document.get(key).and_then(Value::as_str).map(str::to_string)
    }

    #[test]
    fn movie_maps_name_year_library_and_indexes_every_configured_language() {
        let library = Uuid::new_v4();
        let dutch = MetadataText {
            title: Some("De Matrix".into()),
            description: Some("nl-beschrijving".into()),
            ..text("nld")
        };
        let english = MetadataText {
            title: Some("The Matrix".into()),
            description: Some("english description".into()),
            genre: Some("Drama".into()),
            ..text("eng")
        };
        let movie = MovieSource {
            id: Uuid::new_v4(),
            name: "The Matrix".into(),
            release_year: Some(1999),
            library_id: Some(library),
            metadata: vec![dutch, english],
        };

        let fields = movie.document(&languages());

        assert_eq!(string(&fields, "id"), Some(movie.id.to_string()));
        assert_eq!(fields.get("type"), Some(&json!("MOVIE")));
        assert_eq!(fields.get("title"), Some(&json!("The Matrix")));
        assert_eq!(fields.get("year"), Some(&json!(1999)));
        assert_eq!(string(&fields, "libraryId"), Some(library.to_string()));
        assert_eq!(fields.get("title_en"), Some(&json!("The Matrix")));
        assert_eq!(fields.get("title_nl"), Some(&json!("De Matrix")));
        assert_eq!(fields.get("description_en"), Some(&json!("english description")));
        assert_eq!(fields.get("description_nl"), Some(&json!("nl-beschrijving")));
        assert_eq!(fields.get("genre_en"), Some(&json!("Drama")));
        // The Dutch metadata has no genre, so the field is absent.
        assert!(!fields.contains_key("genre_nl"));
    }

    #[test]
    fn movie_without_metadata_has_no_localized_fields() {
        let movie = MovieSource {
            id: Uuid::new_v4(),
            name: "The Matrix".into(),
            release_year: Some(1999),
            library_id: Some(Uuid::new_v4()),
            metadata: vec![],
        };

        let fields = movie.document(&languages());

        assert!(!fields.contains_key("description_en"));
        assert!(!fields.contains_key("description_nl"));
        assert!(!fields.contains_key("genre_en"));
    }

    #[test]
    fn only_configured_languages_are_indexed() {
        let movie = MovieSource {
            id: Uuid::new_v4(),
            name: "The Matrix".into(),
            metadata: vec![
                MetadataText { description: Some("nl-beschrijving".into()), ..text("nld") },
                MetadataText { description: Some("english description".into()), ..text("eng") },
            ],
            ..MovieSource::default()
        };

        let fields = movie.document(&Languages::new(["en"]));

        assert_eq!(fields.get("description_en"), Some(&json!("english description")));
        assert!(!fields.contains_key("description_nl"));
        assert!(!fields.contains_key("year"));
        assert!(!fields.contains_key("libraryId"));
    }

    #[test]
    fn show_maps_name_and_year() {
        let show = ShowSource {
            id: Uuid::new_v4(),
            name: "All in the Family".into(),
            release_year: Some(1971),
            library_id: Some(Uuid::new_v4()),
            metadata: vec![],
        };

        let fields = show.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("SHOW")));
        assert_eq!(fields.get("title"), Some(&json!("All in the Family")));
        assert_eq!(fields.get("year"), Some(&json!(1971)));
    }

    fn episode(metadata_title: Option<&str>, library: Uuid) -> EpisodeSource {
        EpisodeSource {
            id: Uuid::new_v4(),
            show_name: "All in the Family".into(),
            season_number: 1,
            number: 2,
            library_id: Some(library),
            metadata: metadata_title
                .map(|title| MetadataText { title: Some(title.into()), ..text("eng") })
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn episode_uses_metadata_title_and_show_context() {
        let library = Uuid::new_v4();

        let fields = episode(Some("Meet the Bunkers"), library).document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("EPISODE")));
        assert_eq!(fields.get("title"), Some(&json!("Meet the Bunkers")));
        assert_eq!(fields.get("context"), Some(&json!("All in the Family")));
        assert_eq!(fields.get("number"), Some(&json!(2)));
        assert_eq!(fields.get("seasonNumber"), Some(&json!(1)));
        assert_eq!(string(&fields, "libraryId"), Some(library.to_string()));
    }

    #[test]
    fn episode_without_metadata_title_falls_back_to_show_season_episode() {
        let fields = episode(None, Uuid::new_v4()).document(&languages());

        assert_eq!(fields.get("title"), Some(&json!("All in the Family S1E2")));
    }

    #[test]
    fn person_without_library_has_no_library_id() {
        let person = PersonSource {
            id: Uuid::new_v4(),
            name: "Carroll O'Connor".into(),
            birth_year: Some(1924),
            library_id: None,
            metadata: vec![],
        };

        let fields = person.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("PERSON")));
        assert_eq!(fields.get("title"), Some(&json!("Carroll O'Connor")));
        assert_eq!(fields.get("year"), Some(&json!(1924)));
        assert!(!fields.contains_key("libraryId"));
    }

    #[test]
    fn album_uses_artist_as_context() {
        let album = AlbumSource {
            id: Uuid::new_v4(),
            name: "Abbey Road".into(),
            artist_name: "The Beatles".into(),
            release_year: Some(1969),
            library_id: Some(Uuid::new_v4()),
            metadata: vec![],
        };

        let fields = album.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("ALBUM")));
        assert_eq!(fields.get("title"), Some(&json!("Abbey Road")));
        assert_eq!(fields.get("context"), Some(&json!("The Beatles")));
        assert_eq!(fields.get("year"), Some(&json!(1969)));
    }

    fn track(metadata_title: Option<&str>, library: Uuid) -> TrackSource {
        TrackSource {
            id: Uuid::new_v4(),
            artist_name: "The Beatles".into(),
            album_name: "Abbey Road".into(),
            number: 1,
            library_id: Some(library),
            metadata: metadata_title
                .map(|title| MetadataText { title: Some(title.into()), ..text("eng") })
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn track_uses_metadata_title_and_artist_album_context() {
        let library = Uuid::new_v4();

        let fields = track(Some("Come Together"), library).document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("TRACK")));
        assert_eq!(fields.get("title"), Some(&json!("Come Together")));
        assert_eq!(fields.get("context"), Some(&json!("The Beatles – Abbey Road")));
        assert_eq!(fields.get("number"), Some(&json!(1)));
        assert_eq!(string(&fields, "libraryId"), Some(library.to_string()));
    }

    #[test]
    fn track_without_metadata_title_falls_back_to_track_number() {
        let fields = track(None, Uuid::new_v4()).document(&languages());

        assert_eq!(fields.get("title"), Some(&json!("Track 1")));
    }

    #[test]
    fn book_uses_author_as_context_and_indexes_localized_description() {
        let library = Uuid::new_v4();
        let book = BookSource {
            id: Uuid::new_v4(),
            name: "The Hobbit".into(),
            title: None,
            author_name: Some("J.R.R. Tolkien".into()),
            series_name: None,
            release_year: Some(1937),
            library_id: Some(library),
            metadata: vec![MetadataText {
                title: Some("The Hobbit".into()),
                description: Some("There and back again.".into()),
                genre: Some("Fantasy".into()),
                ..text("eng")
            }],
        };

        let fields = book.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("BOOK")));
        assert_eq!(fields.get("title"), Some(&json!("The Hobbit")));
        assert_eq!(fields.get("context"), Some(&json!("J.R.R. Tolkien")));
        assert_eq!(fields.get("year"), Some(&json!(1937)));
        assert_eq!(string(&fields, "libraryId"), Some(library.to_string()));
        assert_eq!(fields.get("description_en"), Some(&json!("There and back again.")));
        assert_eq!(fields.get("genre_en"), Some(&json!("Fantasy")));
        assert!(!fields.contains_key("description_nl"));
    }

    #[test]
    fn book_prefers_its_clean_title_and_names_the_series_in_the_context() {
        let book = BookSource {
            id: Uuid::new_v4(),
            name: "Harry Potter 1 - The Philosopher's Stone".into(),
            title: Some("The Philosopher's Stone".into()),
            author_name: Some("J.K. Rowling".into()),
            series_name: Some("Harry Potter".into()),
            ..BookSource::default()
        };
        assert_eq!(book.document(&languages()).get("title"), Some(&json!("The Philosopher's Stone")));
        assert_eq!(book.document(&languages()).get("context"), Some(&json!("J.K. Rowling – Harry Potter")));

        let comic = BookSource { author_name: None, ..book.clone() };
        assert_eq!(comic.document(&languages()).get("context"), Some(&json!("Harry Potter")));

        let alone = BookSource { author_name: None, series_name: None, ..book };
        assert_eq!(alone.document(&languages()).get("context"), Some(&json!("")));
    }

    #[test]
    fn podcast_uses_title_and_author_and_has_no_year() {
        let library = Uuid::new_v4();
        let podcast = PodcastSource {
            id: Uuid::new_v4(),
            title: "Sample Podcast".into(),
            author: Some("Some Publisher".into()),
            library_id: Some(library),
            metadata: vec![MetadataText { description: Some("Een podcast".into()), ..text("nld") }],
        };

        let fields = podcast.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("PODCAST")));
        assert_eq!(fields.get("title"), Some(&json!("Sample Podcast")));
        assert_eq!(fields.get("context"), Some(&json!("Some Publisher")));
        assert_eq!(string(&fields, "libraryId"), Some(library.to_string()));
        assert_eq!(fields.get("description_nl"), Some(&json!("Een podcast")));
        assert!(!fields.contains_key("year"));
    }

    #[test]
    fn game_uses_its_display_title_and_the_platform_as_context() {
        let game = GameSource {
            id: Uuid::new_v4(),
            name: "Super Mario 64 (1996)".into(),
            title: Some("Super Mario 64".into()),
            platform: "N64".into(),
            release_year: Some(1996),
            library_id: Some(Uuid::new_v4()),
            metadata: vec![],
        };

        let fields = game.document(&languages());

        assert_eq!(fields.get("type"), Some(&json!("GAME")));
        assert_eq!(fields.get("title"), Some(&json!("Super Mario 64")));
        assert_eq!(fields.get("context"), Some(&json!("N64")));
        assert_eq!(fields.get("year"), Some(&json!(1996)));

        let untitled = GameSource { title: Some("  ".into()), ..game };
        assert_eq!(untitled.document(&languages()).get("title"), Some(&json!("Super Mario 64 (1996)")));
    }

    #[test]
    fn the_preferred_title_is_the_primary_language_then_the_first_row() {
        let dutch = MetadataText { title: Some("Nederlands".into()), ..text("nld") };
        let english = MetadataText { title: Some("English".into()), ..text("eng") };
        let german = MetadataText { title: Some("Deutsch".into()), ..text("deu") };
        let both = [dutch.clone(), english];
        assert_eq!(preferred_title(&both, &languages(), "x".into()), "English");
        assert_eq!(preferred_title(&both, &Languages::new(["nl", "en"]), "x".into()), "Nederlands");
        assert_eq!(preferred_title(&[german, dutch], &languages(), "x".into()), "Deutsch");
        // The preferred row decides, even when it has no title and another row has one.
        let untitled = [text("eng"), MetadataText { title: Some("Nederlands".into()), ..text("nld") }];
        assert_eq!(preferred_title(&untitled, &languages(), "x".into()), "x");
    }

    #[test]
    fn of_two_rows_in_one_language_the_first_counts_and_blank_values_are_left_out() {
        let movie = MovieSource {
            id: Uuid::new_v4(),
            name: "The Matrix".into(),
            metadata: vec![
                MetadataText { title: Some("First".into()), description: Some(" ".into()), ..text("eng") },
                MetadataText { title: Some("Second".into()), description: Some("later".into()), ..text("eng") },
                MetadataText { title: Some("No language".into()), ..MetadataText::default() },
            ],
            ..MovieSource::default()
        };

        let fields = movie.document(&languages());

        assert_eq!(fields.get("title_en"), Some(&json!("First")));
        assert!(!fields.contains_key("description_en"));
    }

    #[test]
    fn a_document_is_written_in_the_order_it_was_built_and_without_nulls() {
        let id = Uuid::nil();
        let fields = episode(Some("Meet the Bunkers"), id);
        let json = serde_json::to_string(&EpisodeSource { id, ..fields }.document(&languages())).unwrap();
        assert_eq!(
            json,
            "{\"id\":\"00000000-0000-0000-0000-000000000000\",\"type\":\"EPISODE\",\"title\":\"Meet the Bunkers\",\
             \"context\":\"All in the Family\",\"number\":2,\"seasonNumber\":1,\
             \"libraryId\":\"00000000-0000-0000-0000-000000000000\",\"title_en\":\"Meet the Bunkers\"}"
        );

        let bare = SearchDocument::builder().id("1").context(None).year(None).library_id(None).build();
        assert_eq!(serde_json::to_string(&bare).unwrap(), "{\"id\":\"1\"}");
    }

    #[test]
    fn every_type_has_the_name_it_has_on_the_wire() {
        for entity_type in ALL_TYPES {
            let name = type_name(entity_type);
            assert_eq!(serde_json::to_value(entity_type).unwrap(), json!(name));
            assert_eq!(parse_type(name), Some(entity_type));
        }
        assert_eq!(parse_type("movie"), None);
        assert_eq!(parse_type(""), None);
    }
}
