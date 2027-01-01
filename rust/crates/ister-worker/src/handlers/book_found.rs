//! Completes a book: description, cover and original year from Open Library, its place in a
//! series and the year of the original edition from Wikidata.
//!
//! Each provider keeps a metadata row of its own (`openlibrary://…`, `wikidata://…`) and
//! writes only that one: the rows a local nfo or epub gave are never deleted or rewritten.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::{Book, Metadata, Series};
use ister_domain::events::Outbox as DomainOutbox;
use ister_domain::{book_series, scanner};
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType};
use ister_wire::messages::BookFoundData;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::openlibrary::BookInfo;
use crate::outbox::Events;
use crate::store::{self, NewMetadata};
use crate::wikidata_book_series::{BookSeriesInfo, DiscoveredSeries};

const OWNER: &str = "book_entity_id";
const OPEN_LIBRARY_URI_PREFIX: &str = "openlibrary://";
const WIKIDATA_URI_PREFIX: &str = "wikidata://";
/// The language of a cover, and of Open Library's prose.
const ENGLISH: &str = "eng";

/// A book with an author, as it is before anybody is asked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct State {
    pub book: Book,
    pub author_name: String,
    /// The name of the series the book is in.
    pub series_name: Option<String>,
    pub existing_metadata: Vec<Metadata>,
    pub has_cover: bool,
    /// The ISBNs of the book's files, each once.
    pub isbns: Vec<String>,
    /// The series of the author: the only ones a book without a series can join.
    pub author_series: Vec<Series>,
}

impl State {
    fn has_description(&self) -> bool {
        self.existing_metadata
            .iter()
            .any(|metadata| metadata.description.as_deref().is_some_and(|description| !description.trim().is_empty()))
    }

    /// Whether a row of the provider with this prefix already carries a year.
    fn has_year_from(&self, prefix: &str) -> bool {
        self.existing_metadata.iter().any(|metadata| is_from(metadata, prefix) && metadata.released.is_some())
    }

    /// The row a provider keeps for this book.
    fn row_from(&self, prefix: &str) -> Option<&Metadata> {
        self.existing_metadata.iter().find(|metadata| is_from(metadata, prefix))
    }

    /// The original year is asked for as long as Open Library's own row has none, also when
    /// description and cover are there.
    fn wants_open_library(&self) -> bool {
        !self.has_description() || !self.has_cover || !self.has_year_from(OPEN_LIBRARY_URI_PREFIX)
    }

    fn is_seriesless(&self) -> bool {
        self.book.series_entity_id.is_none()
    }

    /// A book in a series asks Wikidata until both its place and its year are known.
    fn wants_place_in_series(&self) -> bool {
        !self.is_seriesless() && (self.book.series_index.is_none() || !self.has_year_from(WIKIDATA_URI_PREFIX))
    }

    /// The title to look for: the clean one when there is one.
    fn title(&self) -> &str {
        self.book.title.as_deref().unwrap_or(&self.book.name)
    }
}

fn is_from(metadata: &Metadata, prefix: &str) -> bool {
    metadata.source_uri.as_deref().is_some_and(|uri| uri.starts_with(prefix))
}

/// What Wikidata said about the book and a series.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SeriesFinding {
    /// A book without a series belongs to one of its author's.
    Discovered(DiscoveredSeries),
    /// The place and year of a book in the series it is already in.
    Placed(BookSeriesInfo),
}

/// What the providers said; nothing where they were not asked or knew nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Findings {
    pub open_library: Option<BookInfo>,
    pub series: Option<SeriesFinding>,
}

pub struct BookFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl BookFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &BookFoundData) -> Result<Events, HandlerError> {
        let Some(book_id) = message.book_id else {
            return Err(HandlerError::permanent("BOOK_FOUND without a book id"));
        };
        let Some(state) = self.load(book_id).await? else { return Ok(Events::new()) };
        let findings = self.ask(&state).await;
        self.apply(&state, &findings).await
    }

    /// Reads the book and everything the decisions rest on; `None` when the book is gone or
    /// has no author.
    pub(crate) async fn load(&self, book_id: Uuid) -> Result<Option<State>, HandlerError> {
        let mut conn = self.deps.pool.acquire().await?;
        let Some(book) = store::find::<Book>(&mut conn, Book::TABLE, Book::COLUMNS, book_id).await? else {
            return Ok(None);
        };
        let Some(author_id) = book.person_entity_id else { return Ok(None) };
        let author_name = name_of(&mut conn, "person_entity", author_id).await?;
        let series_name = match book.series_entity_id {
            Some(series_id) => Some(name_of(&mut conn, "series_entity", series_id).await?),
            None => None,
        };
        let shown = book.title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(&book.name);
        activity::context("book", &book.id.to_string(), &format!("{author_name} – {shown}"));
        activity::subject(book.name.clone());

        let existing_metadata = store::metadata_of(&mut conn, OWNER, book.id).await?;
        let has_cover = !store::images_of(&mut conn, OWNER, book.id).await?.is_empty();
        let isbns: Vec<String> = sqlx::query_scalar(
            "select isbn from media_file_entity where book_entity_id = $1 and isbn is not null
             group by isbn order by min(path)",
        )
        .bind(book.id)
        .fetch_all(&mut *conn)
        .await?;
        let author_series = if book.series_entity_id.is_none() {
            let sql = format!(
                "select {} from series_entity where person_entity_id = $1 order by date_created, id",
                Series::COLUMNS
            );
            sqlx::query_as(ister_db::sql(sql)).bind(author_id).fetch_all(&mut *conn).await?
        } else {
            Vec::new()
        };
        Ok(Some(State { book, author_name, series_name, existing_metadata, has_cover, isbns, author_series }))
    }

    /// Asks the providers what the book still lacks. Nothing is written and no connection is
    /// kept meanwhile.
    pub(crate) async fn ask(&self, state: &State) -> Findings {
        let book = &state.book;
        let languages = &self.deps.config.languages;
        let mut findings = Findings::default();
        if state.wants_open_library() {
            findings.open_library =
                self.deps.openlibrary.get_book_info(&book.name, &state.author_name, &state.isbns).await;
            if findings.open_library.is_none() {
                tracing::debug!("No Open Library match for author={} book={}", state.author_name, book.name);
            }
        }
        let wikidata = &self.deps.wikidata_book_series;
        if state.is_seriesless() {
            // Discovery never makes a series: without one of the author's to join there is
            // nothing to ask.
            if !state.author_series.is_empty() {
                let candidates: Vec<String> = state.author_series.iter().map(|series| series.name.clone()).collect();
                findings.series = wikidata
                    .discover_series(state.title(), &state.author_name, &candidates, languages)
                    .await
                    .map(SeriesFinding::Discovered);
            }
        } else if state.wants_place_in_series()
            && let Some(series_name) = &state.series_name
        {
            findings.series = wikidata
                .find_book_in_series(state.title(), &state.author_name, series_name, languages)
                .await
                .map(SeriesFinding::Placed);
        }
        findings
    }

    /// Fetches the cover and writes what was found, in one transaction.
    pub(crate) async fn apply(&self, state: &State, findings: &Findings) -> Result<Events, HandlerError> {
        let mut events = Events::new();
        let mut book = state.book.clone();
        if !state.has_cover
            && let Some(url) = findings.open_library.as_ref().and_then(|info| info.cover_url.as_deref())
        {
            let source_uri = format!("OpenLibrary://{url}");
            let image = NewImage {
                url,
                image_type: ImageType::Cover,
                language: Some(ENGLISH),
                source_uri: Some(&source_uri),
                owner: ImageOwner::Book(book.id),
                timeout: None,
            };
            let what = format!("cover for book={}", book.name);
            self.deps.images.download_if_possible(&mut events, &image, &what).await?;
        }
        if findings.open_library.is_none() && findings.series.is_none() {
            return Ok(events);
        }

        let mut tx = self.deps.pool.begin().await?;
        if let Some(info) = &findings.open_library {
            save_open_library_row(&mut tx, state, info).await?;
            scanner::refresh_book_release_year(&mut tx, &mut book).await?;
            events.search_index(SearchEntityType::Book, book.id);
        }
        match &findings.series {
            Some(SeriesFinding::Discovered(found)) => {
                let Some(series) = state.author_series.iter().find(|series| series.name == found.series_name) else {
                    return Err(HandlerError::Other(anyhow::anyhow!(
                        "Wikidata named series '{}', which is not one of the author's",
                        found.series_name
                    )));
                };
                tracing::info!(
                    "Wikidata series discovery: book={} joins series={} at index={:?}",
                    book.name,
                    series.name,
                    found.series_index
                );
                book.series_entity_id = Some(series.id);
                if found.series_index.is_some() {
                    book.series_index = found.series_index;
                }
                // Saves the book, and has it indexed only when its title changed; the series it
                // is in changed either way, so it is indexed below as well.
                let mut outbox = DomainOutbox::new();
                book_series::update_display_title(&mut tx, &mut outbox, &mut book).await?;
                events.absorb(outbox);
                save_wikidata_row(&mut tx, state, &mut book, &found.wikidata_id, found.first_publication_year).await?;
                events.search_index(SearchEntityType::Book, book.id);
            }
            Some(SeriesFinding::Placed(info)) => {
                // The index the epub gave stands: Wikidata only fills an empty one.
                if book.series_index.is_none()
                    && let Some(series_index) = info.series_index
                {
                    sqlx::query("update book_entity set series_index = $2, date_updated = $3 where id = $1")
                        .bind(book.id)
                        .bind(series_index)
                        .bind(Utc::now())
                        .execute(&mut *tx)
                        .await?;
                    book.series_index = Some(series_index);
                }
                save_wikidata_row(&mut tx, state, &mut book, &info.wikidata_id, info.first_publication_year).await?;
                events.search_index(SearchEntityType::Book, book.id);
            }
            None => {}
        }
        tx.commit().await?;
        Ok(events)
    }
}

async fn name_of(conn: &mut PgConnection, table: &str, id: Uuid) -> sqlx::Result<String> {
    sqlx::query_scalar(ister_db::sql(format!("select name from {table} where id = $1"))).bind(id).fetch_one(conn).await
}

fn first_of_january(year: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, 1, 1)
}

/// Writes Open Library's row: the one it has, or a new one. An unknown year leaves the date as
/// it was, so a later run asks again.
async fn save_open_library_row(conn: &mut PgConnection, state: &State, info: &BookInfo) -> sqlx::Result<()> {
    let source_uri = match &info.work_key {
        Some(work_key) => format!("openlibrary:/{work_key}"),
        None => format!("{OPEN_LIBRARY_URI_PREFIX}book/{}", state.book.name),
    };
    let released = if info.first_publish_year > 0 { first_of_january(info.first_publish_year) } else { None };
    match state.row_from(OPEN_LIBRARY_URI_PREFIX) {
        Some(existing) => {
            let description = info.description.clone().or_else(|| existing.description.clone());
            update_row(conn, existing.id, &source_uri, description.as_deref(), released.or(existing.released)).await
        }
        None => {
            let row = NewMetadata {
                book_entity_id: Some(state.book.id),
                language: Some(ENGLISH.to_string()),
                source_uri: Some(source_uri),
                description: info.description.clone(),
                released,
                ..Default::default()
            };
            store::insert_metadata(conn, &row).await.map(|_| ())
        }
    }
}

/// Writes Wikidata's row, which only carries the year of the original edition; without a year
/// there is nothing to keep.
async fn save_wikidata_row(
    conn: &mut PgConnection,
    state: &State,
    book: &mut Book,
    wikidata_id: &str,
    first_publication_year: Option<i32>,
) -> sqlx::Result<()> {
    let Some(year) = first_publication_year else { return Ok(()) };
    let source_uri = format!("{WIKIDATA_URI_PREFIX}{wikidata_id}");
    let released = first_of_january(year);
    match state.row_from(WIKIDATA_URI_PREFIX) {
        Some(existing) => update_row(conn, existing.id, &source_uri, existing.description.as_deref(), released).await?,
        None => {
            let row = NewMetadata {
                book_entity_id: Some(state.book.id),
                source_uri: Some(source_uri),
                released,
                ..Default::default()
            };
            store::insert_metadata(conn, &row).await?;
        }
    }
    scanner::refresh_book_release_year(conn, book).await
}

/// A row that already says all this is left as it is, modification time included.
async fn update_row(
    conn: &mut PgConnection,
    id: Uuid,
    source_uri: &str,
    description: Option<&str>,
    released: Option<NaiveDate>,
) -> sqlx::Result<()> {
    sqlx::query(
        "update metadata_entity set source_uri = $2, description = $3, released = $4, date_updated = $5
         where id = $1 and (source_uri, description, released) is distinct from ($2::text, $3::text, $4::date)",
    )
    .bind(id)
    .bind(source_uri)
    .bind(description)
    .bind(released)
    .bind(Utc::now())
    .execute(conn)
    .await?;
    Ok(())
}

#[async_trait]
impl Handler for BookFoundHandler {
    type Message = BookFoundData;

    fn handles(&self) -> EventType {
        EventType::BookFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn message(book_id: Uuid) -> BookFoundData {
        BookFoundData { event_type: Some(EventType::BookFound), book_id: Some(book_id), ..Default::default() }
    }

    fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    fn info(description: Option<&str>, cover_url: Option<&str>, year: i32) -> BookInfo {
        BookInfo {
            description: description.map(str::to_string),
            cover_url: cover_url.map(str::to_string),
            first_publish_year: year,
            work_key: Some("/works/OL1W".into()),
        }
    }

    fn open_library(info: BookInfo) -> Findings {
        Findings { open_library: Some(info), series: None }
    }

    fn january(year: i32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(year, 1, 1)
    }

    /// One server stands in for Open Library, its covers, Wikidata and Wikipedia.
    struct Scene {
        world: World,
        server: MockServer,
        handler: BookFoundHandler,
        library: Uuid,
        author: Uuid,
        book_id: Uuid,
    }

    impl Scene {
        /// "The Hobbit" by "J.R.R. Tolkien", without a series.
        async fn create() -> Option<Self> {
            Self::with_book("J.R.R. Tolkien", "The Hobbit").await
        }

        async fn with_book(author_name: &str, book_name: &str) -> Option<Self> {
            let server = MockServer::start().await;
            let at = |path: &str| format!("{}{path}", server.uri());
            let world = World::with(&[
                ("app.ister.worker.openlibrary.base", at("/ol").as_str()),
                ("app.ister.worker.openlibrary.covers-base", at("/covers/").as_str()),
                ("app.ister.worker.wikidata.api-base", at("/wd/api.php").as_str()),
                ("app.ister.worker.wikidata.entity-base", at("/wd/entity/").as_str()),
                ("app.ister.worker.wikipedia.summary-template", at("/wiki/{lang}/{title}").as_str()),
            ])
            .await?;
            let library = world.library("BOOK").await;
            let author = world.person(Some(library), author_name).await;
            let book_id = world.book(library, Some(author), book_name).await;
            let handler = BookFoundHandler::new(world.deps.clone());
            Some(Self { world, server, handler, library, author, book_id })
        }

        /// "De Grijze Jager - Losgeld voor Erak" in the series "De Grijze Jager".
        async fn in_series(series_index: Option<f64>) -> Option<Self> {
            let scene = Self::with_book("John Flanagan", "De Grijze Jager - Losgeld voor Erak").await?;
            let series = scene.world.series(scene.library, Some(scene.author), "De Grijze Jager").await;
            let columns = [
                ("title", V::from("Losgeld voor Erak")),
                ("series_entity_id", V::from(series)),
                ("series_index", series_index.map_or(V::Null, V::from)),
            ];
            scene.world.update("book_entity", scene.book_id, &columns).await;
            Some(scene)
        }

        async fn book(&self) -> Book {
            self.world.row(Book::TABLE, Book::COLUMNS, self.book_id).await
        }

        async fn metadata(&self) -> Vec<Metadata> {
            let mut conn = self.world.conn().await;
            store::metadata_of(&mut conn, OWNER, self.book_id).await.unwrap()
        }

        async fn row_from(&self, prefix: &str) -> Metadata {
            let rows: Vec<Metadata> = self.metadata().await.into_iter().filter(|row| is_from(row, prefix)).collect();
            assert_eq!(rows.len(), 1, "{rows:?}");
            rows.into_iter().next().unwrap()
        }

        async fn existing_metadata(&self, source_uri: &str, description: Option<&str>, year: Option<i32>) -> Uuid {
            let mut conn = self.world.conn().await;
            let row = NewMetadata {
                book_entity_id: Some(self.book_id),
                source_uri: Some(source_uri.to_string()),
                description: description.map(str::to_string),
                released: year.and_then(january),
                ..Default::default()
            };
            store::insert_metadata(&mut conn, &row).await.unwrap()
        }

        /// A local description and Open Library's own year: nothing left to ask Open Library.
        async fn complete_metadata(&self) {
            self.existing_metadata("file:///b.epub", Some("Already there"), None).await;
            self.existing_metadata("openlibrary://works/OL1W", None, Some(2009)).await;
        }

        async fn cover(&self) {
            self.world.image(OWNER, self.book_id, "COVER", false).await;
        }

        async fn state(&self) -> State {
            self.handler.load(self.book_id).await.unwrap().unwrap()
        }

        /// The path and query of every request the providers got.
        async fn requests(&self) -> Vec<String> {
            let requests = self.server.received_requests().await.unwrap_or_default();
            requests
                .iter()
                .map(|request| format!("{}?{}", request.url.path(), request.url.query().unwrap_or("")))
                .collect()
        }

        /// Open Library finds the work with this title by a title search.
        async fn open_library_knows(&self, title: &str, work: &str, description: Option<&str>) {
            Mock::given(method("GET"))
                .and(path("/ol/search.json"))
                .and(query_param("title", title))
                .respond_with(json(&format!(r#"{{"docs":[{{"key":"/works/OL1W","title":"{title}"{work}}}]}}"#)))
                .mount(&self.server)
                .await;
            let body = description.map(|text| format!(r#"{{"description":"{text}"}}"#)).unwrap_or_else(|| "{}".into());
            Mock::given(method("GET"))
                .and(path("/ol/works/OL1W.json"))
                .respond_with(json(&body))
                .mount(&self.server)
                .await;
        }
    }

    fn indexed(events: &Events) -> Vec<(Option<SearchEntityType>, Option<Uuid>)> {
        let sent = events.sent::<SearchIndexRequestedData>();
        sent.into_iter().map(|(_, sent)| (sent.entity_type, sent.entity_id)).collect()
    }

    #[tokio::test]
    async fn handles_book_found() {
        let Some(scene) = Scene::create().await else { return };
        assert_eq!(scene.handler.handles(), EventType::BookFound);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_the_book_is_not_found_or_has_no_author() {
        let Some(scene) = Scene::create().await else { return };
        let orphan = scene.world.book(scene.library, None, "Anonymous").await;

        assert!(scene.handler.run(&message(Uuid::new_v4())).await.unwrap().is_empty());
        assert!(scene.handler.run(&message(orphan)).await.unwrap().is_empty());

        assert!(scene.requests().await.is_empty());
        assert!(matches!(scene.handler.run(&BookFoundData::default()).await, Err(HandlerError::Permanent(_))));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_description_cover_and_open_library_year_are_present() {
        let Some(scene) = Scene::create().await else { return };
        scene.existing_metadata("file:///b.epub", Some("Already there"), None).await;
        scene.existing_metadata("openlibrary://works/OL1W", None, Some(1937)).await;
        scene.cover().await;
        let before = (scene.book().await, scene.metadata().await);

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        // No series of the author's to join either: nobody is asked.
        assert!(scene.requests().await.is_empty());
        assert_eq!((scene.book().await, scene.metadata().await), before);
        scene.world.close().await;
    }

    /// Description and cover exist, but the original year is still to be fetched.
    #[tokio::test]
    async fn still_runs_when_only_the_open_library_year_is_missing() {
        let Some(scene) = Scene::create().await else { return };
        scene.existing_metadata("file:///b.nfo", Some("Local"), Some(2011)).await;
        scene.cover().await;
        scene.open_library_knows("The Hobbit", r#","first_publish_year":1937"#, None).await;

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        let saved = scene.row_from(OPEN_LIBRARY_URI_PREFIX).await;
        assert_eq!(saved.source_uri.as_deref(), Some("openlibrary://works/OL1W"));
        assert_eq!(saved.released, january(1937));
        assert_eq!(saved.description, None);
        assert_eq!(scene.metadata().await.len(), 2);
        // Open Library's year goes before the local one.
        assert_eq!(scene.book().await.release_year, 1937);
        assert_eq!(indexed(&events), vec![(Some(SearchEntityType::Book), Some(scene.book_id))]);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_open_library_has_no_match() {
        let Some(scene) = Scene::create().await else { return };
        Mock::given(method("GET"))
            .and(path("/ol/search.json"))
            .respond_with(json(r#"{"docs":[]}"#))
            .mount(&scene.server)
            .await;

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        let requests = scene.requests().await;
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(requests[0].contains("title=The%20Hobbit") || requests[0].contains("title=The+Hobbit"), "{requests:?}");
        let author = requests[0].contains("author=J.R.R.%20Tolkien") || requests[0].contains("author=J.R.R.+Tolkien");
        assert!(author, "{requests:?}");
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_isbns_of_the_epubs_are_passed_to_open_library() {
        let Some(scene) = Scene::create().await else { return };
        let directory = scene.world.directory("books", Some(scene.library)).await;
        let with_isbn = scene.world.media_file(directory, "/b.epub", OWNER, scene.book_id).await;
        let same_isbn = scene.world.media_file(directory, "/b2.epub", OWNER, scene.book_id).await;
        scene.world.media_file(directory, "/c.epub", OWNER, scene.book_id).await;
        for media_file in [with_isbn, same_isbn] {
            scene.world.update("media_file_entity", media_file, &[("isbn", V::from("9789025747855"))]).await;
        }
        Mock::given(method("GET"))
            .and(path("/ol/search.json"))
            .respond_with(json(r#"{"docs":[]}"#))
            .mount(&scene.server)
            .await;

        assert_eq!(scene.state().await.isbns, vec!["9789025747855".to_string()]);
        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        let requests = scene.requests().await;
        assert_eq!(requests.len(), 2, "{requests:?}");
        let by_isbn = requests[0].contains("isbn:9789025747855") || requests[0].contains("isbn%3A9789025747855");
        assert!(by_isbn, "{requests:?}");
        scene.world.close().await;
    }

    #[tokio::test]
    async fn downloads_the_cover_and_saves_a_metadata_row_of_its_own() {
        let Some(scene) = Scene::create().await else { return };
        scene
            .open_library_knows(
                "The Hobbit",
                r#","cover_i":42,"first_publish_year":1937"#,
                Some("A hobbit goes on an adventure."),
            )
            .await;
        Mock::given(method("GET"))
            .and(path("/covers/42-L.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg".to_vec()))
            .mount(&scene.server)
            .await;

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language.as_deref(), Some("eng"));
        assert_eq!(images[0].1.source_uri, Some(format!("OpenLibrary://{}/covers/42-L.jpg", scene.server.uri())));
        assert_eq!(images[0].1.book_entity_id, Some(scene.book_id));
        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        let saved = &metadata[0];
        assert_eq!(saved.description.as_deref(), Some("A hobbit goes on an adventure."));
        assert_eq!(saved.book_entity_id, Some(scene.book_id));
        assert_eq!(saved.source_uri.as_deref(), Some("openlibrary://works/OL1W"));
        assert_eq!(saved.released, january(1937));
        assert_eq!(saved.language.as_deref(), Some("eng"));
        assert_eq!(scene.book().await.release_year, 1937);
        assert_eq!(indexed(&events), vec![(Some(SearchEntityType::Book), Some(scene.book_id))]);
        scene.world.close().await;
    }

    /// Local nfo and epub rows are never deleted or rewritten; Open Library writes its own row.
    #[tokio::test]
    async fn local_metadata_rows_are_never_touched() {
        let Some(scene) = Scene::create().await else { return };
        let local = scene.existing_metadata("file:///books/The Hobbit/album.nfo", None, None).await;
        scene.cover().await;
        let before: Metadata = scene.world.row(Metadata::TABLE, Metadata::COLUMNS, local).await;
        let state = scene.state().await;

        let findings = open_library(info(Some("Open Library description"), None, 1937));
        let _ = scene.handler.apply(&state, &findings).await.unwrap();

        assert_eq!(scene.world.row::<Metadata>(Metadata::TABLE, Metadata::COLUMNS, local).await, before);
        assert_eq!(scene.metadata().await.len(), 2);
        let saved = scene.row_from(OPEN_LIBRARY_URI_PREFIX).await;
        assert_eq!(saved.source_uri.as_deref(), Some("openlibrary://works/OL1W"));
        assert_eq!(saved.description.as_deref(), Some("Open Library description"));
        scene.world.close().await;
    }

    /// A second run updates the existing `openlibrary://` row instead of adding another.
    #[tokio::test]
    async fn its_own_row_is_updated_on_a_second_run() {
        let Some(scene) = Scene::create().await else { return };
        let own = scene.existing_metadata("openlibrary://works/OL1W", None, None).await;
        scene.cover().await;
        let state = scene.state().await;
        let findings = open_library(info(Some("A description"), None, 1937));

        let _ = scene.handler.apply(&state, &findings).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].id, own);
        assert_eq!(metadata[0].description.as_deref(), Some("A description"));
        assert_eq!(metadata[0].released, january(1937));
        assert!(metadata[0].date_updated > state.existing_metadata[0].date_updated);

        // Nothing new to say: the row is left as it is. Neither a missing description nor an
        // unknown year takes away what is there.
        let again = scene.state().await;
        let _ = scene.handler.apply(&again, &findings).await.unwrap();
        let _ = scene.handler.apply(&again, &open_library(info(None, None, 0))).await.unwrap();
        assert_eq!(scene.metadata().await, metadata);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_failed_cover_download_is_swallowed_and_the_metadata_is_still_saved() {
        let Some(scene) = Scene::create().await else { return };
        let state = scene.state().await;
        let cover_url = format!("{}/covers/gone.jpg", scene.server.uri());

        let findings = open_library(info(Some("A description"), Some(&cover_url), 1937));
        let events = scene.handler.apply(&state, &findings).await.unwrap();

        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(scene.metadata().await.len(), 1);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_cover_is_skipped_when_an_image_exists() {
        let Some(scene) = Scene::create().await else { return };
        scene.cover().await;
        let state = scene.state().await;
        let cover_url = format!("{}/covers/42-L.jpg", scene.server.uri());

        let findings = open_library(info(Some("A description"), Some(&cover_url), 1937));
        let events = scene.handler.apply(&state, &findings).await.unwrap();

        assert!(events.sent::<ImageFoundData>().is_empty());
        assert!(scene.requests().await.is_empty());
        assert_eq!(scene.metadata().await.len(), 1);
        scene.world.close().await;
    }

    /// An unknown first year leaves `released` empty, so a later run asks again.
    #[tokio::test]
    async fn released_stays_empty_when_open_library_has_no_year() {
        let Some(scene) = Scene::create().await else { return };
        let state = scene.state().await;
        let without_key = BookInfo { work_key: None, ..info(Some("A description"), None, 0) };

        let _ = scene.handler.apply(&state, &open_library(without_key)).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].released, None);
        assert_eq!(metadata[0].source_uri.as_deref(), Some("openlibrary://book/The Hobbit"));
        assert_eq!(scene.book().await.release_year, state.book.release_year);
        scene.world.close().await;
    }

    // ===== a book in a series =====

    fn placed(series_index: Option<f64>, year: Option<i32>) -> Findings {
        let info = BookSeriesInfo { wikidata_id: "Q3497559".into(), series_index, first_publication_year: year };
        Findings { open_library: None, series: Some(SeriesFinding::Placed(info)) }
    }

    /// A series book with an unknown place still asks Wikidata when Open Library is done with.
    #[tokio::test]
    async fn the_series_index_and_the_original_year_come_from_wikidata() {
        let Some(scene) = Scene::in_series(None).await else { return };
        scene.complete_metadata().await;
        scene.cover().await;
        let state = scene.state().await;
        assert!(!state.wants_open_library());
        assert!(state.wants_place_in_series());
        assert_eq!((state.title(), state.series_name.as_deref()), ("Losgeld voor Erak", Some("De Grijze Jager")));

        let events = scene.handler.apply(&state, &placed(Some(7.0), Some(2007))).await.unwrap();

        let book = scene.book().await;
        assert_eq!(book.series_index, Some(7.0));
        let saved = scene.row_from(WIKIDATA_URI_PREFIX).await;
        assert_eq!(saved.source_uri.as_deref(), Some("wikidata://Q3497559"));
        assert_eq!(saved.released, january(2007));
        assert_eq!(saved.book_entity_id, Some(scene.book_id));
        // The year of the original edition goes before Open Library's.
        assert_eq!(book.release_year, 2007);
        assert_eq!(indexed(&events), vec![(Some(SearchEntityType::Book), Some(scene.book_id))]);
        scene.world.close().await;
    }

    /// The index the epub gave stands: Wikidata only adds the original year.
    #[tokio::test]
    async fn an_existing_series_index_is_never_overwritten() {
        let Some(scene) = Scene::in_series(Some(7.0)).await else { return };
        scene.complete_metadata().await;
        scene.cover().await;
        let wikidata = scene.existing_metadata("wikidata://Q1", None, None).await;
        let state = scene.state().await;
        assert!(state.wants_place_in_series());

        let _ = scene.handler.apply(&state, &placed(Some(8.0), Some(2007))).await.unwrap();

        assert_eq!(scene.book().await.series_index, Some(7.0));
        let saved = scene.row_from(WIKIDATA_URI_PREFIX).await;
        assert_eq!(saved.id, wikidata);
        assert_eq!(saved.source_uri.as_deref(), Some("wikidata://Q3497559"));
        assert_eq!(saved.released, january(2007));
        scene.world.close().await;
    }

    /// Without a year Wikidata keeps no row; the index is still taken.
    #[tokio::test]
    async fn a_place_without_a_year_writes_no_wikidata_row() {
        let Some(scene) = Scene::in_series(None).await else { return };
        scene.complete_metadata().await;
        let state = scene.state().await;

        let events = scene.handler.apply(&state, &placed(Some(3.0), None)).await.unwrap();

        assert_eq!(scene.book().await.series_index, Some(3.0));
        assert_eq!(scene.metadata().await.len(), 2);
        assert_eq!(indexed(&events).len(), 1);
        scene.world.close().await;
    }

    /// A `wikidata://` row with a year makes the handler do nothing for a complete series book.
    #[tokio::test]
    async fn does_nothing_when_wikidata_year_and_index_are_present() {
        let Some(scene) = Scene::in_series(Some(7.0)).await else { return };
        scene.complete_metadata().await;
        scene.existing_metadata("wikidata://Q3497559", None, Some(2007)).await;
        scene.cover().await;
        let before = (scene.book().await, scene.metadata().await);

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.requests().await.is_empty());
        assert_eq!((scene.book().await, scene.metadata().await), before);
        scene.world.close().await;
    }

    /// Wikidata does not know the book: nothing is written, and the next run asks again.
    #[tokio::test]
    async fn the_book_is_left_alone_when_wikidata_does_not_know_it() {
        let Some(scene) = Scene::in_series(None).await else { return };
        scene.complete_metadata().await;
        scene.cover().await;
        let before = (scene.book().await, scene.metadata().await);

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        let requests = scene.requests().await;
        assert!(!requests.is_empty());
        assert!(requests.iter().all(|request| request.starts_with("/wd/")), "{requests:?}");
        assert_eq!((scene.book().await, scene.metadata().await), before);
        scene.world.close().await;
    }

    // ===== a series for a book without one =====

    async fn seriesless() -> Option<Scene> {
        let scene = Scene::with_book("J.K. Rowling", "Harry Potter en de Orde van de Feniks").await?;
        scene.complete_metadata().await;
        scene.cover().await;
        Some(scene)
    }

    fn discovered(series_name: &str) -> Findings {
        let found = DiscoveredSeries {
            wikidata_id: "Q102225".into(),
            series_name: series_name.into(),
            series_index: Some(5.0),
            first_publication_year: Some(2003),
        };
        Findings { open_library: None, series: Some(SeriesFinding::Discovered(found)) }
    }

    /// A book that is only an audiobook and has no series joins a series its author has.
    #[tokio::test]
    async fn the_series_of_a_seriesless_book_is_discovered() {
        let Some(scene) = seriesless().await else { return };
        let harry_potter = scene.world.series(scene.library, Some(scene.author), "Harry Potter").await;
        scene.world.series(scene.library, None, "Somebody else's").await;
        let state = scene.state().await;
        assert_eq!(state.author_series.iter().map(|series| series.id).collect::<Vec<_>>(), vec![harry_potter]);
        assert_eq!(state.title(), "Harry Potter en de Orde van de Feniks");

        let events = scene.handler.apply(&state, &discovered("Harry Potter")).await.unwrap();

        let book = scene.book().await;
        assert_eq!(book.series_entity_id, Some(harry_potter));
        assert_eq!(book.series_index, Some(5.0));
        // The name does not start with "Harry Potter - ", so there is no clean title.
        assert_eq!(book.title, None);
        let saved = scene.row_from(WIKIDATA_URI_PREFIX).await;
        assert_eq!(saved.source_uri.as_deref(), Some("wikidata://Q102225"));
        assert_eq!(saved.released, january(2003));
        assert_eq!(book.release_year, 2003);
        assert_eq!(indexed(&events), vec![(Some(SearchEntityType::Book), Some(scene.book_id))]);
        scene.world.close().await;
    }

    /// Joining a series gives the book its clean title, which is indexed for itself.
    #[tokio::test]
    async fn a_discovered_series_cleans_the_title() {
        let Some(scene) = seriesless().await else { return };
        let renamed = [("name", V::from("Harry Potter - De Orde van de Feniks"))];
        scene.world.update("book_entity", scene.book_id, &renamed).await;
        scene.world.series(scene.library, Some(scene.author), "Harry Potter").await;
        let state = scene.state().await;

        let events = scene.handler.apply(&state, &discovered("Harry Potter")).await.unwrap();

        assert_eq!(scene.book().await.title.as_deref(), Some("De Orde van de Feniks"));
        assert_eq!(indexed(&events).len(), 2);
        scene.world.close().await;
    }

    /// A series that is not one of the author's is a failure, and nothing of the run is kept.
    #[tokio::test]
    async fn a_series_that_is_not_the_authors_fails_and_writes_nothing() {
        let Some(scene) = seriesless().await else { return };
        scene.world.series(scene.library, Some(scene.author), "Harry Potter").await;
        let state = scene.state().await;
        let findings = Findings { open_library: Some(info(Some("Text"), None, 1999)), ..discovered("Another") };

        let error = scene.handler.apply(&state, &findings).await.unwrap_err();

        assert!(matches!(error, HandlerError::Other(_)), "{error}");
        assert_eq!(scene.metadata().await, state.existing_metadata);
        assert_eq!(scene.book().await, state.book);
        scene.world.close().await;
    }

    /// Discovery never makes a series: without candidates Wikidata is not even asked.
    #[tokio::test]
    async fn discovery_is_skipped_when_the_author_has_no_series() {
        let Some(scene) = seriesless().await else { return };

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.requests().await.is_empty());
        assert_eq!(scene.book().await.series_entity_id, None);
        scene.world.close().await;
    }

    /// Nothing discovered leaves the book alone; the next run asks again.
    #[tokio::test]
    async fn the_book_is_left_alone_when_no_series_is_discovered() {
        let Some(scene) = seriesless().await else { return };
        scene.world.series(scene.library, Some(scene.author), "Harry Potter").await;
        let before = (scene.book().await, scene.metadata().await);

        let events = scene.handler.run(&message(scene.book_id)).await.unwrap();

        assert!(events.is_empty());
        let requests = scene.requests().await;
        assert!(!requests.is_empty());
        assert!(requests.iter().all(|request| request.starts_with("/wd/")), "{requests:?}");
        assert_eq!((scene.book().await, scene.metadata().await), before);
        scene.world.close().await;
    }
}
