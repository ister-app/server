//! What the film, series and episode handlers share: writing one language's metadata row,
//! finding or making the person behind a cast member, replacing an item's credits, and the
//! detail columns TMDB fills on the item itself.
//!
//! Nothing in here asks TMDB while a transaction is open. The functions that take a
//! connection only write; [`resolve_cast`] asks and reads on the pool, and makes a new person
//! in a short transaction of its own.

use std::collections::HashMap;

use chrono::Utc;
use ister_core::HandlerError;
use ister_db::rows::{Episode, Movie, Person, Show};
use ister_wire::enums::{ImageType, SearchEntityType};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::metadata_source::MetadataSource;
use crate::outbox::Events;
use crate::store::{self, NewMetadata};
use crate::tmdb::TmdbResult;
use crate::tmdb::artwork::ArtworkTarget;
use crate::tmdb::credits::{self, CastCredit, PROFILE_IMAGE_LANGUAGE, ProfileImage};
use crate::tmdb::extras::{MovieExtras, ShowExtras};

/// The film, series or episode a TMDB answer is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Movie(Uuid),
    Show(Uuid),
    Episode(Uuid),
}

impl Item {
    pub fn id(self) -> Uuid {
        match self {
            Self::Movie(id) | Self::Show(id) | Self::Episode(id) => id,
        }
    }

    /// The column of a metadata, image or credit row that points at the item.
    pub fn column(self) -> &'static str {
        match self {
            Self::Movie(_) => "movie_entity_id",
            Self::Show(_) => "show_entity_id",
            Self::Episode(_) => "episode_entity_id",
        }
    }

    pub fn search_type(self) -> SearchEntityType {
        match self {
            Self::Movie(_) => SearchEntityType::Movie,
            Self::Show(_) => SearchEntityType::Show,
            Self::Episode(_) => SearchEntityType::Episode,
        }
    }

    pub fn image_owner(self) -> ImageOwner {
        match self {
            Self::Movie(id) => ImageOwner::Movie(id),
            Self::Show(id) => ImageOwner::Show(id),
            Self::Episode(id) => ImageOwner::Episode(id),
        }
    }
}

/// Writes the item's metadata row of the answer's language. The row that language had is
/// replaced, so a fetch after a corrected match overwrites instead of piling up; the rows of
/// other languages stay. The search index is told.
pub async fn save_metadata(
    conn: &mut PgConnection,
    events: &mut Events,
    result: &TmdbResult,
    item: Item,
) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!(
        "delete from metadata_entity where {} = $1 and language is not distinct from $2",
        item.column()
    )))
    .bind(item.id())
    .bind(&result.language)
    .execute(&mut *conn)
    .await?;
    let mut metadata = NewMetadata {
        language: Some(result.language.clone()),
        title: result.title.clone(),
        released: Some(result.released),
        source_uri: Some(result.source_uri.clone()),
        source: Some(MetadataSource::Tmdb.as_str().to_string()),
        description: result.description.clone(),
        genre: result.genres.clone(),
        tagline: result.tagline.clone(),
        ..Default::default()
    };
    match item {
        Item::Movie(id) => metadata.movie_entity_id = Some(id),
        Item::Show(id) => metadata.show_entity_id = Some(id),
        Item::Episode(id) => metadata.episode_entity_id = Some(id),
    }
    store::insert_metadata(conn, &metadata).await?;
    events.search_index(item.search_type(), item.id());
    Ok(())
}

/// Fetches the background and the poster an answer names into the cache. A download that
/// fails is the caller's failure: the event is tried again.
pub async fn save_images(
    deps: &WorkerDeps,
    events: &mut Events,
    result: &TmdbResult,
    item: Item,
) -> Result<(), HandlerError> {
    let wanted = [(result.background_url.as_deref(), ImageType::Background), (result.poster_url.as_deref(), ImageType::Cover)];
    for (url, image_type) in wanted {
        let Some(url) = url else { continue };
        let source_uri = format!("TMDB://{url}");
        let image = NewImage {
            url,
            image_type,
            language: Some(&result.language),
            source_uri: Some(&source_uri),
            owner: item.image_owner(),
            timeout: None,
        };
        deps.images.download_and_save(events, &image).await?;
    }
    Ok(())
}

/// One role, with the person row that plays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCredit {
    pub person_id: Uuid,
    pub character_name: Option<String>,
    pub credit_type: credits::CreditType,
    pub cast_order: Option<i32>,
    pub tmdb_credit_id: Option<String>,
}

/// Finds or makes the person of every cast member, in the order of the cast. A member whose
/// person cannot be made because TMDB gives no name is left out.
pub async fn resolve_cast(
    deps: &WorkerDeps,
    events: &mut Events,
    cast: &[CastCredit],
) -> Result<Vec<ResolvedCredit>, HandlerError> {
    let mut persons: HashMap<i64, Option<Uuid>> = HashMap::new();
    let mut resolved = Vec::with_capacity(cast.len());
    for credit in cast {
        let person_id = match persons.get(&credit.person_tmdb_id) {
            Some(known) => *known,
            None => {
                let person = person_from_tmdb(
                    deps,
                    events,
                    credit.person_tmdb_id,
                    credit.person_name.as_deref(),
                    credit.profile_path.as_deref(),
                )
                .await?
                .map(|person| person.id);
                persons.insert(credit.person_tmdb_id, person);
                person
            }
        };
        let Some(person_id) = person_id else {
            tracing::debug!("TMDB person {} has no name, leaving the credit out", credit.person_tmdb_id);
            continue;
        };
        resolved.push(ResolvedCredit {
            person_id,
            character_name: credit.character_name.clone(),
            credit_type: credit.credit_type,
            cast_order: credit.cast_order,
            tmdb_credit_id: credit.tmdb_credit_id.clone(),
        });
    }
    Ok(resolved)
}

/// The person row of a TMDB cast member:
///
/// 1. the row that carries the TMDB id (no request to TMDB);
/// 2. the row with exactly this name and the birth year TMDB gives;
/// 3. the row with exactly this name and no birth year (a music artist that was never
///    enriched), which is claimed and gets the TMDB id and the birth year. That can merge a
///    band with an actor of the same name, which is accepted;
/// 4. a new person without a library.
///
/// A person without any image gets the TMDB portrait. `None` when the person would have to be
/// made and TMDB gives no name.
pub async fn person_from_tmdb(
    deps: &WorkerDeps,
    events: &mut Events,
    tmdb_person_id: i64,
    name: Option<&str>,
    profile_path: Option<&str>,
) -> Result<Option<Person>, HandlerError> {
    let person = match find_person_by_tmdb_id(&deps.pool, tmdb_person_id).await? {
        Some(person) => person,
        None => {
            let Some(name) = name else { return Ok(None) };
            let birth_year = credits::birth_year(&deps.tmdb, tmdb_person_id).await?;
            let (person, saved) = claim_or_create_person(&deps.pool, tmdb_person_id, name, birth_year).await?;
            if saved {
                events.search_index(SearchEntityType::Person, person.id);
            }
            person
        }
    };
    if let Some(profile_path) = profile_path {
        let mut conn = deps.pool.acquire().await?;
        if store::images_of(&mut conn, "person_entity_id", person.id).await?.is_empty() {
            drop(conn);
            let profile = ProfileImage::of(&deps.tmdb_image_base, profile_path);
            let image = NewImage {
                url: &profile.url,
                image_type: ImageType::Cover,
                language: Some(PROFILE_IMAGE_LANGUAGE),
                source_uri: Some(&profile.source_uri),
                owner: ImageOwner::Person(person.id),
                timeout: None,
            };
            let what = format!("profile image for person={}", person.name);
            deps.images.download_if_possible(events, &image, &what).await?;
        }
    }
    Ok(Some(person))
}

pub async fn find_person_by_tmdb_id(pool: &PgPool, tmdb_person_id: i64) -> sqlx::Result<Option<Person>> {
    sqlx::query_as(ister_db::sql(format!("select {} from person_entity where tmdb_id = $1", Person::COLUMNS)))
        .bind(tmdb_person_id)
        .fetch_optional(pool)
        .await
}

/// Gives the TMDB id to the person with this name and birth year, or to the one with this
/// name and no birth year, or to a new person; in a transaction of its own. Whether a row was
/// written comes along: when another handler made the person with this TMDB id at the same
/// moment, the unique index refuses this one and the winner's row is returned instead.
pub async fn claim_or_create_person(
    pool: &PgPool,
    tmdb_person_id: i64,
    name: &str,
    birth_year: Option<i32>,
) -> sqlx::Result<(Person, bool)> {
    match save_with_tmdb_id(pool, tmdb_person_id, name, birth_year).await {
        Ok(person) => Ok((person, true)),
        Err(error) if is_unique_violation(&error) => {
            tracing::debug!("Concurrent person creation for tmdbId={tmdb_person_id}, re-querying");
            // The winner has committed by the time the index refuses, so a fresh read finds it.
            match find_person_by_tmdb_id(pool, tmdb_person_id).await? {
                Some(winner) => Ok((winner, false)),
                None => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(database) if database.code().as_deref() == Some("23505"))
}

async fn save_with_tmdb_id(
    pool: &PgPool,
    tmdb_person_id: i64,
    name: &str,
    birth_year: Option<i32>,
) -> sqlx::Result<Person> {
    let mut tx = pool.begin().await?;
    let mut existing: Option<Person> = None;
    if let Some(birth_year) = birth_year {
        existing = sqlx::query_as(ister_db::sql(format!(
            "select {} from person_entity where name = $1 and birth_year = $2 order by date_created, id limit 1",
            Person::COLUMNS
        )))
        .bind(name)
        .bind(birth_year)
        .fetch_optional(&mut *tx)
        .await?;
    }
    if existing.is_none() {
        existing = sqlx::query_as(ister_db::sql(format!(
            "select {} from person_entity where name = $1 and birth_year is null order by date_created, id limit 1",
            Person::COLUMNS
        )))
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
    }
    let person: Person = match existing {
        Some(existing) => {
            sqlx::query_as(ister_db::sql(format!(
                "update person_entity set tmdb_id = $2, birth_year = coalesce(birth_year, $3), date_updated = $4
                 where id = $1 returning {}",
                Person::COLUMNS
            )))
            .bind(existing.id)
            .bind(tmdb_person_id)
            .bind(birth_year)
            .bind(Utc::now())
            .fetch_one(&mut *tx)
            .await?
        }
        None => {
            sqlx::query_as(ister_db::sql(format!(
                "insert into person_entity (id, date_created, date_updated, name, tmdb_id, birth_year)
                 values ($1, $2, $2, $3, $4, $5) returning {}",
                Person::COLUMNS
            )))
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(name)
            .bind(tmdb_person_id)
            .bind(birth_year)
            .fetch_one(&mut *tx)
            .await?
        }
    };
    tx.commit().await?;
    Ok(person)
}

/// Puts these credits in the place of the ones the item had, so a second run replaces
/// instead of doubling.
pub async fn replace_credits(conn: &mut PgConnection, item: Item, credits: &[ResolvedCredit]) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!("delete from credit_entity where {} = $1", item.column())))
        .bind(item.id())
        .execute(&mut *conn)
        .await?;
    let insert = format!(
        "insert into credit_entity
           (id, date_created, date_updated, person_entity_id, {}, character_name, credit_type, cast_order, tmdb_credit_id)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8)",
        item.column()
    );
    // One moment for all of them would leave their order to the random ids.
    let now = Utc::now();
    for (index, credit) in credits.iter().enumerate() {
        sqlx::query(ister_db::sql(insert.clone()))
            .bind(Uuid::new_v4())
            .bind(now + chrono::Duration::microseconds(index as i64))
            .bind(credit.person_id)
            .bind(item.id())
            .bind(&credit.character_name)
            .bind(credit.credit_type.as_str())
            .bind(credit.cast_order)
            .bind(&credit.tmdb_credit_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The id as the film and series rows keep it.
pub fn row_tmdb_id(tmdb_id: i64) -> Result<i32, HandlerError> {
    i32::try_from(tmdb_id).map_err(|_| HandlerError::permanent(format!("TMDB id {tmdb_id} does not fit the row")))
}

/// The details that are the same in every language, as the first answer has them. What TMDB
/// does not give becomes empty on the film.
pub fn apply_movie_details(movie: &mut Movie, result: &TmdbResult) -> Result<(), HandlerError> {
    movie.tmdb_id = Some(row_tmdb_id(result.tmdb_id)?);
    movie.imdb_id = result.imdb_id.clone();
    movie.vote_average = result.vote_average.clone();
    movie.vote_count = result.vote_count;
    movie.runtime = result.runtime;
    movie.status = result.status.clone();
    movie.homepage = result.homepage.clone();
    movie.collection_tmdb_id = result.collection_tmdb_id;
    movie.collection_name = result.collection_name.clone();
    movie.studios = result.studios.clone();
    movie.origin_country = result.origin_country.clone();
    Ok(())
}

/// An extra TMDB could not give leaves what the film has.
pub fn apply_movie_extras(movie: &mut Movie, extras: &MovieExtras) {
    if let Some(content_rating) = &extras.content_rating {
        movie.content_rating = Some(content_rating.clone());
    }
    if let Some(trailer) = &extras.trailer {
        movie.trailer_key = Some(trailer.key.clone());
        movie.trailer_site = trailer.site.clone();
    }
    if let Some(keywords) = &extras.keywords {
        movie.keywords = Some(keywords.clone());
    }
}

pub fn apply_show_details(show: &mut Show, result: &TmdbResult) -> Result<(), HandlerError> {
    show.tmdb_id = Some(row_tmdb_id(result.tmdb_id)?);
    show.vote_average = result.vote_average.clone();
    show.vote_count = result.vote_count;
    show.status = result.status.clone();
    show.homepage = result.homepage.clone();
    show.networks = result.networks.clone();
    show.studios = result.studios.clone();
    show.origin_country = result.origin_country.clone();
    Ok(())
}

/// An extra TMDB could not give leaves what the series has.
pub fn apply_show_extras(show: &mut Show, extras: &ShowExtras) {
    if let Some(content_rating) = &extras.content_rating {
        show.content_rating = Some(content_rating.clone());
    }
    if let Some(imdb_id) = &extras.imdb_id {
        show.imdb_id = Some(imdb_id.clone());
    }
    if let Some(trailer) = &extras.trailer {
        show.trailer_key = Some(trailer.key.clone());
        show.trailer_site = trailer.site.clone();
    }
    if let Some(keywords) = &extras.keywords {
        show.keywords = Some(keywords.clone());
    }
}

pub fn apply_episode_details(episode: &mut Episode, result: &TmdbResult) {
    episode.runtime = result.runtime;
    episode.vote_average = result.vote_average.clone();
    episode.vote_count = result.vote_count;
}

/// Writes the columns TMDB fills on a film.
pub async fn update_movie(conn: &mut PgConnection, movie: &Movie) -> sqlx::Result<()> {
    sqlx::query(
        "update movie_entity set date_updated = $2, tmdb_id = $3, imdb_id = $4, vote_average = $5, vote_count = $6,
           runtime = $7, content_rating = $8, status = $9, homepage = $10, collection_tmdb_id = $11,
           collection_name = $12, studios = $13, origin_country = $14, keywords = $15, trailer_key = $16,
           trailer_site = $17
         where id = $1",
    )
    .bind(movie.id)
    .bind(Utc::now())
    .bind(movie.tmdb_id)
    .bind(&movie.imdb_id)
    .bind(&movie.vote_average)
    .bind(movie.vote_count)
    .bind(movie.runtime)
    .bind(&movie.content_rating)
    .bind(&movie.status)
    .bind(&movie.homepage)
    .bind(movie.collection_tmdb_id)
    .bind(&movie.collection_name)
    .bind(&movie.studios)
    .bind(&movie.origin_country)
    .bind(&movie.keywords)
    .bind(&movie.trailer_key)
    .bind(&movie.trailer_site)
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes the columns TMDB fills on a series.
pub async fn update_show(conn: &mut PgConnection, show: &Show) -> sqlx::Result<()> {
    sqlx::query(
        "update show_entity set date_updated = $2, tmdb_id = $3, imdb_id = $4, vote_average = $5, vote_count = $6,
           content_rating = $7, status = $8, homepage = $9, networks = $10, studios = $11, origin_country = $12,
           keywords = $13, trailer_key = $14, trailer_site = $15
         where id = $1",
    )
    .bind(show.id)
    .bind(Utc::now())
    .bind(show.tmdb_id)
    .bind(&show.imdb_id)
    .bind(&show.vote_average)
    .bind(show.vote_count)
    .bind(&show.content_rating)
    .bind(&show.status)
    .bind(&show.homepage)
    .bind(&show.networks)
    .bind(&show.studios)
    .bind(&show.origin_country)
    .bind(&show.keywords)
    .bind(&show.trailer_key)
    .bind(&show.trailer_site)
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes the columns TMDB fills on an episode.
pub async fn update_episode(conn: &mut PgConnection, episode: &Episode) -> sqlx::Result<()> {
    sqlx::query(
        "update episode_entity set date_updated = $2, runtime = $3, vote_average = $4, vote_count = $5 where id = $1",
    )
    .bind(episode.id)
    .bind(Utc::now())
    .bind(episode.runtime)
    .bind(&episode.vote_average)
    .bind(episode.vote_count)
    .execute(conn)
    .await?;
    Ok(())
}

/// The kind of item artwork alternatives are asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkKind {
    Movie,
    Show,
    Episode,
    Person,
    /// Albums, books, podcasts, games, comic series.
    Other,
}

/// What TMDB knows the item as, for [`crate::tmdb::artwork::TmdbArtwork::candidates`]. An
/// item that is gone gives a target without a TMDB id, which has no candidates.
pub async fn artwork_target(conn: &mut PgConnection, kind: ArtworkKind, id: Uuid) -> sqlx::Result<ArtworkTarget> {
    Ok(match kind {
        ArtworkKind::Movie => {
            let tmdb_id: Option<Option<i32>> = sqlx::query_scalar("select tmdb_id from movie_entity where id = $1")
                .bind(id)
                .fetch_optional(conn)
                .await?;
            ArtworkTarget::Movie { tmdb_id: tmdb_id.flatten().map(i64::from) }
        }
        ArtworkKind::Show => {
            let tmdb_id: Option<Option<i32>> = sqlx::query_scalar("select tmdb_id from show_entity where id = $1")
                .bind(id)
                .fetch_optional(conn)
                .await?;
            ArtworkTarget::Show { tmdb_id: tmdb_id.flatten().map(i64::from) }
        }
        ArtworkKind::Episode => {
            let found: Option<(Option<i32>, Option<i32>, i32)> = sqlx::query_as(
                "select s.tmdb_id, se.number, e.number from episode_entity e
                   left join show_entity s on s.id = e.show_entity_id
                   left join season_entity se on se.id = e.season_entity_id
                 where e.id = $1",
            )
            .bind(id)
            .fetch_optional(conn)
            .await?;
            match found {
                Some((show_tmdb_id, season_number, episode_number)) => ArtworkTarget::Episode {
                    show_tmdb_id: show_tmdb_id.map(i64::from),
                    season_number,
                    episode_number,
                },
                None => ArtworkTarget::Other,
            }
        }
        ArtworkKind::Person => {
            let tmdb_id: Option<Option<i64>> = sqlx::query_scalar("select tmdb_id from person_entity where id = $1")
                .bind(id)
                .fetch_optional(conn)
                .await?;
            ArtworkTarget::Person { tmdb_id: tmdb_id.flatten() }
        }
        ArtworkKind::Other => ArtworkTarget::Other,
    })
}

/// A TMDB that answers from a mock server, for the tests of the handlers that ask it.
#[cfg(test)]
pub(crate) mod fixtures {
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::testing::World;

    /// A world whose TMDB is the returned server. It has no film and no series, every image
    /// under `/img/` exists, and what a test mounts goes before all of that.
    pub(crate) async fn world_with_tmdb() -> Option<(World, MockServer)> {
        let server = MockServer::start().await;
        let world = World::with(&[
            ("app.ister.server.TMDB.apikey", "k"),
            ("app.ister.worker.tmdb.api-base", &server.uri()),
            ("app.ister.worker.tmdb.image-base", &format!("{}/img", server.uri())),
        ])
        .await?;
        for search in ["/3/search/movie", "/3/search/tv"] {
            Mock::given(method("GET"))
                .and(path(search))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
                .with_priority(10)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path_regex("^/img/.*"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg".to_vec()))
            .with_priority(10)
            .mount(&server)
            .await;
        // Credits, extras and a person's details that a test does not give are empty.
        Mock::given(method("GET"))
            .and(path_regex("^/3/(movie|tv|person)/.*"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .with_priority(10)
            .mount(&server)
            .await;
        Some((world, server))
    }

    pub(crate) async fn answer(server: &MockServer, at: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    pub(crate) async fn answer_in(server: &MockServer, at: &str, language: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(at))
            .and(wiremock::matchers::query_param("language", language))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    pub(crate) async fn status(server: &MockServer, at: &str, status: u16) {
        Mock::given(method("GET")).and(path(at)).respond_with(ResponseTemplate::new(status)).mount(server).await;
    }

    /// How often the path was asked for.
    pub(crate) async fn asked(server: &MockServer, at: &str) -> usize {
        server.received_requests().await.unwrap().iter().filter(|request| request.url.path() == at).count()
    }

    /// How often anything under the prefix was asked for.
    pub(crate) async fn asked_under(server: &MockServer, prefix: &str) -> usize {
        server.received_requests().await.unwrap().iter().filter(|request| request.url.path().starts_with(prefix)).count()
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use ister_db::rows::{Credit, Metadata};
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use serde_json::json;

    use super::fixtures::{answer, asked, asked_under, status, world_with_tmdb};
    use super::*;
    use crate::testing::{V, World};
    use crate::tmdb::credits::CreditType;

    fn result(language: &str, title: &str) -> TmdbResult {
        TmdbResult {
            language: language.into(),
            title: Some(title.into()),
            released: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            source_uri: "TMDB://1".into(),
            description: Some("Description".into()),
            genres: Some("Drama, Fantasy".into()),
            tagline: Some("A tagline".into()),
            tmdb_id: 1,
            ..Default::default()
        }
    }

    async fn metadata(world: &World, column: &str, id: Uuid) -> Vec<Metadata> {
        let sql = format!("select {} from metadata_entity where {column} = $1 order by language", Metadata::COLUMNS);
        world.rows(&sql, Some(id)).await
    }

    async fn credits_of(world: &World, item: Item) -> Vec<Credit> {
        let sql = format!(
            "select {} from credit_entity where {} = $1 order by date_created",
            Credit::COLUMNS,
            item.column()
        );
        world.rows(&sql, Some(item.id())).await
    }

    async fn person(world: &World, id: Uuid) -> Person {
        world.row(Person::TABLE, Person::COLUMNS, id).await
    }

    fn indexed(events: &Events) -> Vec<(SearchEntityType, Uuid)> {
        events
            .sent::<SearchIndexRequestedData>()
            .into_iter()
            .filter_map(|(_, data)| Some((data.entity_type?, data.entity_id?)))
            .collect()
    }

    // ----- the metadata row -----

    #[tokio::test]
    async fn save_metadata_builds_the_row_and_tells_the_search_index() {
        let Some(world) = World::create().await else { return };
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "Movie", 2024).await;
        let mut events = Events::new();

        save_metadata(&mut *world.conn().await, &mut events, &result("eng", "Title"), Item::Movie(movie)).await.unwrap();

        let rows = metadata(&world, "movie_entity_id", movie).await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.language.as_deref(), Some("eng"));
        assert_eq!(row.title.as_deref(), Some("Title"));
        assert_eq!(row.description.as_deref(), Some("Description"));
        assert_eq!(row.released, NaiveDate::from_ymd_opt(2024, 1, 1));
        assert_eq!(row.source_uri.as_deref(), Some("TMDB://1"));
        assert_eq!(row.source.as_deref(), Some("TMDB"));
        assert_eq!(row.genre.as_deref(), Some("Drama, Fantasy"));
        assert_eq!(row.tagline.as_deref(), Some("A tagline"));
        assert_eq!(row.show_entity_id, None);
        assert_eq!(indexed(&events), vec![(SearchEntityType::Movie, movie)]);
        world.close().await;
    }

    #[tokio::test]
    async fn save_metadata_replaces_the_row_of_that_language_only() {
        let Some(world) = World::create().await else { return };
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2024).await;
        let season = world.season(show, 1).await;
        let episode = world.episode(show, season, 1).await;
        let mut events = Events::new();
        let mut conn = world.conn().await;
        for item in [Item::Show(show), Item::Episode(episode)] {
            save_metadata(&mut conn, &mut events, &result("eng", "Old"), item).await.unwrap();
            save_metadata(&mut conn, &mut events, &result("nld", "Oud"), item).await.unwrap();
            save_metadata(&mut conn, &mut events, &result("eng", "New"), item).await.unwrap();
        }
        drop(conn);

        for (column, id) in [("show_entity_id", show), ("episode_entity_id", episode)] {
            let titles: Vec<_> = metadata(&world, column, id).await.into_iter().map(|row| row.title).collect();
            assert_eq!(titles, vec![Some("New".to_string()), Some("Oud".to_string())]);
        }
        assert_eq!(indexed(&events).len(), 6);
        assert_eq!(indexed(&events)[0], (SearchEntityType::Show, show));
        assert_eq!(indexed(&events)[5], (SearchEntityType::Episode, episode));
        world.close().await;
    }

    // ----- credits -----

    #[tokio::test]
    async fn movie_credits_replace_the_existing_ones_and_map_the_cast() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "The Matrix", 1999).await;
        let item = Item::Movie(movie);
        let old = world.person(None, "Old Actor").await;
        let credit = [("person_entity_id", V::from(old)), ("movie_entity_id", V::from(movie)), ("credit_type", V::from("CAST"))];
        world.insert("credit_entity", &credit).await;
        answer(
            &server,
            "/3/movie/603/credits",
            json!({"cast": [{"id": 5, "name": "Actor", "profile_path": "/p.jpg", "character": "Neo", "order": 0,
                             "credit_id": "c1"}],
                   "crew": [{"id": 6, "name": "Director", "job": "Director"}]}),
        )
        .await;
        let mut events = Events::new();

        let cast = credits::for_movie(&world.deps.tmdb, 603).await.unwrap();
        let resolved = resolve_cast(&world.deps, &mut events, &cast).await.unwrap();
        replace_credits(&mut *world.conn().await, item, &resolved).await.unwrap();

        let rows = credits_of(&world, item).await;
        assert_eq!(rows.len(), 1, "the old credit is gone and the crew is not a credit");
        let row = &rows[0];
        assert_eq!(person(&world, row.person_entity_id).await.tmdb_id, Some(5));
        assert_eq!(row.movie_entity_id, Some(movie));
        assert_eq!(row.show_entity_id, None);
        assert_eq!(row.episode_entity_id, None);
        assert_eq!(row.character_name.as_deref(), Some("Neo"));
        assert_eq!(row.credit_type, "CAST");
        assert_eq!(row.cast_order, Some(0));
        assert_eq!(row.tmdb_credit_id.as_deref(), Some("c1"));
        world.close().await;
    }

    #[tokio::test]
    async fn show_credits_are_one_per_role() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2011).await;
        let item = Item::Show(show);
        answer(
            &server,
            "/3/tv/1399/aggregate_credits",
            json!({"cast": [{"id": 5, "name": "Actor", "order": 2,
                             "roles": [{"character": "Role A", "credit_id": "r1"},
                                       {"character": "Role B", "credit_id": "r2"}]}]}),
        )
        .await;
        let mut events = Events::new();

        let cast = credits::for_show(&world.deps.tmdb, 1399).await.unwrap();
        let resolved = resolve_cast(&world.deps, &mut events, &cast).await.unwrap();
        replace_credits(&mut *world.conn().await, item, &resolved).await.unwrap();

        let rows = credits_of(&world, item).await;
        let roles: Vec<_> = rows.iter().map(|row| row.character_name.as_deref()).collect();
        assert_eq!(roles, vec![Some("Role A"), Some("Role B")]);
        assert!(rows.iter().all(|row| row.show_entity_id == Some(show) && row.cast_order == Some(2)));
        assert_eq!(rows[0].person_entity_id, rows[1].person_entity_id);
        assert_eq!(asked(&server, "/3/person/5").await, 1, "one person, asked after once");
        world.close().await;
    }

    #[tokio::test]
    async fn episode_credits_are_the_cast_and_then_the_guest_stars() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2011).await;
        let season = world.season(show, 2).await;
        let episode = world.episode(show, season, 3).await;
        let item = Item::Episode(episode);
        answer(
            &server,
            "/3/tv/1399/season/2/episode/3/credits",
            json!({"cast": [{"id": 5, "name": "Actor", "character": "Lead", "order": 0, "credit_id": "c1"}],
                   "guest_stars": [{"id": 9, "name": "Guest", "character": "Villain", "order": 1, "credit_id": "g1"}]}),
        )
        .await;
        let mut events = Events::new();

        let cast = credits::for_episode(&world.deps.tmdb, 1399, 2, 3).await.unwrap();
        let resolved = resolve_cast(&world.deps, &mut events, &cast).await.unwrap();
        replace_credits(&mut *world.conn().await, item, &resolved).await.unwrap();

        let rows = credits_of(&world, item).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].credit_type, "CAST");
        assert_eq!(rows[0].character_name.as_deref(), Some("Lead"));
        assert_eq!(rows[1].credit_type, "GUEST_STAR");
        assert_eq!(rows[1].character_name.as_deref(), Some("Villain"));
        assert_eq!(person(&world, rows[1].person_entity_id).await.name, "Guest");
        assert!(rows.iter().all(|row| row.episode_entity_id == Some(episode)));
        world.close().await;
    }

    #[tokio::test]
    async fn an_answer_without_a_body_only_removes_the_existing_credits() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "Movie", 2024).await;
        let item = Item::Movie(movie);
        let old = world.person(None, "Old Actor").await;
        let credit = [("person_entity_id", V::from(old)), ("movie_entity_id", V::from(movie)), ("credit_type", V::from("CAST"))];
        world.insert("credit_entity", &credit).await;
        wiremock::Mock::given(wiremock::matchers::path("/3/movie/603/credits"))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let mut events = Events::new();

        let cast = credits::for_movie(&world.deps.tmdb, 603).await.unwrap();
        let resolved = resolve_cast(&world.deps, &mut events, &cast).await.unwrap();
        replace_credits(&mut *world.conn().await, item, &resolved).await.unwrap();

        assert!(credits_of(&world, item).await.is_empty());
        assert!(events.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn a_cast_member_without_a_name_and_without_a_person_is_left_out() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let cast = vec![CastCredit {
            person_tmdb_id: 77,
            person_name: None,
            profile_path: None,
            character_name: Some("Extra".into()),
            credit_type: CreditType::Cast,
            cast_order: None,
            tmdb_credit_id: None,
        }];
        let mut events = Events::new();

        let resolved = resolve_cast(&world.deps, &mut events, &cast).await.unwrap();

        assert!(resolved.is_empty());
        assert_eq!(asked_under(&server, "/3/person").await, 0);
        world.close().await;
    }

    // ----- persons -----

    #[tokio::test]
    async fn a_person_found_by_tmdb_id_skips_the_details_call() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let existing = world.person(None, "Keanu Reeves").await;
        world.update("person_entity", existing, &[("tmdb_id", V::Long(6384))]).await;
        let mut events = Events::new();

        let found = person_from_tmdb(&world.deps, &mut events, 6384, Some("Keanu Reeves"), None).await.unwrap().unwrap();

        assert_eq!(found.id, existing);
        assert_eq!(asked_under(&server, "/3/person").await, 0);
        assert!(events.is_empty(), "nothing saved, nothing to index");
        world.close().await;
    }

    #[tokio::test]
    async fn a_person_found_by_name_and_birth_year_gets_the_tmdb_id() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("MUSIC").await;
        let existing = world.person(Some(library), "Keanu Reeves").await;
        world.update("person_entity", existing, &[("birth_year", V::Int(1964))]).await;
        let namesake = world.person(None, "Keanu Reeves").await;
        answer(&server, "/3/person/6384", json!({"birthday": "1964-09-02"})).await;
        let mut events = Events::new();

        let found = person_from_tmdb(&world.deps, &mut events, 6384, Some("Keanu Reeves"), None).await.unwrap().unwrap();

        assert_eq!(found.id, existing);
        assert_eq!(found.tmdb_id, Some(6384));
        let stored = person(&world, existing).await;
        assert_eq!(stored.tmdb_id, Some(6384));
        assert_eq!(stored.birth_year, Some(1964));
        assert_eq!(stored.library_entity_id, Some(library));
        assert_eq!(person(&world, namesake).await.tmdb_id, None);
        assert_eq!(indexed(&events), vec![(SearchEntityType::Person, existing)]);
        world.close().await;
    }

    #[tokio::test]
    async fn a_same_named_person_with_an_unknown_birth_year_is_claimed() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("MUSIC").await;
        let artist = world.person(Some(library), "Lady Gaga").await;
        answer(&server, "/3/person/90633", json!({"birthday": "1986-03-28"})).await;
        let mut events = Events::new();

        let found = person_from_tmdb(&world.deps, &mut events, 90633, Some("Lady Gaga"), None).await.unwrap().unwrap();

        assert_eq!(found.id, artist);
        let stored = person(&world, artist).await;
        assert_eq!(stored.tmdb_id, Some(90633));
        assert_eq!(stored.birth_year, Some(1986));
        assert_eq!(world.count("select count(*) from person_entity", None).await, 1);
        world.close().await;
    }

    #[tokio::test]
    async fn a_person_nobody_has_is_created_without_a_library() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        answer(&server, "/3/person/1", json!({"birthday": "1970-01-01"})).await;
        let mut events = Events::new();

        let created = person_from_tmdb(&world.deps, &mut events, 1, Some("New Actor"), None).await.unwrap().unwrap();

        let stored = person(&world, created.id).await;
        assert_eq!(stored.name, "New Actor");
        assert_eq!(stored.tmdb_id, Some(1));
        assert_eq!(stored.birth_year, Some(1970));
        assert_eq!(stored.library_entity_id, None);
        assert_eq!(indexed(&events), vec![(SearchEntityType::Person, created.id)]);
        assert!(events.sent::<ImageFoundData>().is_empty(), "no profile path, no portrait");
        world.close().await;
    }

    #[tokio::test]
    async fn a_missing_birthday_leaves_the_birth_year_empty() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        answer(&server, "/3/person/2", json!({"birthday": null})).await;
        let mut events = Events::new();

        let created = person_from_tmdb(&world.deps, &mut events, 2, Some("No Birthday"), None).await.unwrap().unwrap();

        assert_eq!(person(&world, created.id).await.birth_year, None);
        assert_eq!(created.tmdb_id, Some(2));
        world.close().await;
    }

    #[tokio::test]
    async fn a_person_made_by_another_handler_at_the_same_moment_is_used() {
        let Some(world) = World::create().await else { return };
        // The other handler's person is there by the time this one writes: it carries the TMDB
        // id, so giving that id to the same-named row without one is refused by the index.
        let winner = world.person(None, "Racy Actor (the other)").await;
        world.update("person_entity", winner, &[("tmdb_id", V::Long(7))]).await;
        let loser = world.person(None, "Racy Actor").await;

        let (person, saved) = claim_or_create_person(world.pool(), 7, "Racy Actor", None).await.unwrap();

        assert_eq!(person.id, winner);
        assert!(!saved);
        assert_eq!(self::person(&world, loser).await.tmdb_id, None, "the refused write was rolled back");
        world.close().await;
    }

    #[tokio::test]
    async fn another_refused_write_is_the_callers_failure() {
        let Some(world) = World::create().await else { return };
        assert!(!is_unique_violation(&sqlx::Error::RowNotFound));
        let too_long = "x".repeat(5000);

        let outcome = claim_or_create_person(world.pool(), 8, &too_long, Some(1990)).await;

        if let Err(error) = outcome {
            assert!(!is_unique_violation(&error));
        }
        world.close().await;
    }

    #[tokio::test]
    async fn the_portrait_is_fetched_for_a_person_without_images_only() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let bare = world.person(None, "Bare").await;
        world.update("person_entity", bare, &[("tmdb_id", V::Long(10))]).await;
        let pictured = world.person(None, "Pictured").await;
        world.update("person_entity", pictured, &[("tmdb_id", V::Long(11))]).await;
        world.image("person_entity_id", pictured, "COVER", false).await;
        let mut events = Events::new();

        person_from_tmdb(&world.deps, &mut events, 10, Some("Bare"), Some("/p.jpg")).await.unwrap();
        person_from_tmdb(&world.deps, &mut events, 11, Some("Pictured"), Some("/q.jpg")).await.unwrap();

        let sent = events.sent::<ImageFoundData>();
        assert_eq!(sent.len(), 1);
        let data = &sent[0].1;
        assert_eq!(data.person_entity_id, Some(bare));
        assert_eq!(data.image_type, Some(ImageType::Cover));
        assert_eq!(data.language.as_deref(), Some("eng"));
        assert_eq!(data.source_uri.as_deref(), Some("TMDB:///p.jpg"));
        assert_eq!(asked(&server, "/img/p.jpg").await, 1);
        assert_eq!(asked(&server, "/img/q.jpg").await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn a_portrait_that_cannot_be_fetched_is_gone_on_without() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        status(&server, "/img/gone.jpg", 404).await;
        let bare = world.person(None, "Bare").await;
        world.update("person_entity", bare, &[("tmdb_id", V::Long(10))]).await;
        let mut events = Events::new();

        let found = person_from_tmdb(&world.deps, &mut events, 10, Some("Bare"), Some("/gone.jpg")).await.unwrap();

        assert_eq!(found.map(|person| person.id), Some(bare));
        assert!(events.is_empty());
        world.close().await;
    }

    // ----- the item's own columns -----

    #[tokio::test]
    async fn extras_tmdb_could_not_give_leave_what_is_there() {
        let Some(world) = World::create().await else { return };
        let movies = world.library("MOVIE").await;
        let movie_id = world.movie(movies, "Movie", 2024).await;
        world.update("movie_entity", movie_id, &[("content_rating", V::from("12")), ("keywords", V::from("old"))]).await;
        let shows = world.library("SHOW").await;
        let show_id = world.show(shows, "Show", 2024).await;
        world.update("show_entity", show_id, &[("imdb_id", V::from("tt1"))]).await;

        let mut movie: Movie = world.row(Movie::TABLE, Movie::COLUMNS, movie_id).await;
        apply_movie_extras(&mut movie, &MovieExtras::default());
        update_movie(&mut *world.conn().await, &movie).await.unwrap();
        let mut show: Show = world.row(Show::TABLE, Show::COLUMNS, show_id).await;
        apply_show_extras(&mut show, &ShowExtras::default());
        update_show(&mut *world.conn().await, &show).await.unwrap();

        let movie: Movie = world.row(Movie::TABLE, Movie::COLUMNS, movie_id).await;
        assert_eq!(movie.content_rating.as_deref(), Some("12"));
        assert_eq!(movie.keywords.as_deref(), Some("old"));
        assert_eq!(movie.trailer_key, None);
        let show: Show = world.row(Show::TABLE, Show::COLUMNS, show_id).await;
        assert_eq!(show.imdb_id.as_deref(), Some("tt1"));
        assert!(row_tmdb_id(i64::from(i32::MAX) + 1).is_err());
        assert_eq!(row_tmdb_id(603).ok(), Some(603));
        world.close().await;
    }

    // ----- artwork targets -----

    #[tokio::test]
    async fn artwork_targets_carry_what_tmdb_knows_the_item_as() {
        let Some(world) = World::create().await else { return };
        let movies = world.library("MOVIE").await;
        let movie = world.movie(movies, "Movie", 2024).await;
        world.update("movie_entity", movie, &[("tmdb_id", V::Int(603))]).await;
        let unmatched = world.movie(movies, "Unmatched", 2024).await;
        let shows = world.library("SHOW").await;
        let show = world.show(shows, "Show", 2011).await;
        world.update("show_entity", show, &[("tmdb_id", V::Int(1399))]).await;
        let season = world.season(show, 2).await;
        let episode = world.episode(show, season, 3).await;
        let person = world.person(None, "Actor").await;
        world.update("person_entity", person, &[("tmdb_id", V::Long(5))]).await;
        let mut conn = world.conn().await;

        let target = artwork_target(&mut conn, ArtworkKind::Movie, movie).await.unwrap();
        assert_eq!(target, ArtworkTarget::Movie { tmdb_id: Some(603) });
        let target = artwork_target(&mut conn, ArtworkKind::Movie, unmatched).await.unwrap();
        assert_eq!(target, ArtworkTarget::Movie { tmdb_id: None });
        let target = artwork_target(&mut conn, ArtworkKind::Movie, Uuid::new_v4()).await.unwrap();
        assert_eq!(target, ArtworkTarget::Movie { tmdb_id: None });
        let target = artwork_target(&mut conn, ArtworkKind::Show, show).await.unwrap();
        assert_eq!(target, ArtworkTarget::Show { tmdb_id: Some(1399) });
        let target = artwork_target(&mut conn, ArtworkKind::Episode, episode).await.unwrap();
        assert_eq!(
            target,
            ArtworkTarget::Episode { show_tmdb_id: Some(1399), season_number: Some(2), episode_number: 3 }
        );
        let target = artwork_target(&mut conn, ArtworkKind::Episode, Uuid::new_v4()).await.unwrap();
        assert_eq!(target, ArtworkTarget::Other);
        let target = artwork_target(&mut conn, ArtworkKind::Person, person).await.unwrap();
        assert_eq!(target, ArtworkTarget::Person { tmdb_id: Some(5) });
        let target = artwork_target(&mut conn, ArtworkKind::Other, movie).await.unwrap();
        assert_eq!(target, ArtworkTarget::Other);
        drop(conn);
        world.close().await;
    }
}
