//! Reading what a document is made of.
//!
//! One statement per searchable type gives everything its document needs, the metadata rows
//! included, so a document is always built from one consistent read and no transaction has to
//! stay open while Typesense is being talked to.

use ister_wire::enums::SearchEntityType;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::config::Languages;
use crate::document::{
    AlbumSource, BookSource, EpisodeSource, GameSource, MovieSource, PersonSource, PodcastSource, SearchDocument,
    ShowSource, TrackSource,
};

/// A searchable type: where its rows are and what document one becomes.
pub trait Source: for<'r> FromRow<'r, PgRow> + Send + Unpin {
    const ENTITY_TYPE: SearchEntityType;
    /// The columns after `e.id`, named as the fields of the type.
    const COLUMNS: &'static str;
    /// The table, as `e`, with what it is joined to.
    const FROM: &'static str;
    /// The column of `metadata_entity` that points at a row of the table.
    const METADATA_KEY: &'static str;

    fn id(&self) -> Uuid;
    fn document(&self, languages: &Languages) -> SearchDocument;
}

macro_rules! source {
    ($source:ty, $entity_type:ident, $metadata_key:literal, $from:literal, $columns:literal) => {
        impl Source for $source {
            const ENTITY_TYPE: SearchEntityType = SearchEntityType::$entity_type;
            const COLUMNS: &'static str = $columns;
            const FROM: &'static str = $from;
            const METADATA_KEY: &'static str = $metadata_key;

            fn id(&self) -> Uuid {
                self.id
            }

            fn document(&self, languages: &Languages) -> SearchDocument {
                <$source>::document(self, languages)
            }
        }
    };
}

source!(
    MovieSource,
    Movie,
    "movie_entity_id",
    "movie_entity e",
    "e.name, e.release_year, e.library_entity_id as library_id"
);
source!(
    ShowSource,
    Show,
    "show_entity_id",
    "show_entity e",
    "e.name, e.release_year, e.library_entity_id as library_id"
);
source!(
    EpisodeSource,
    Episode,
    "episode_entity_id",
    "episode_entity e \
     join show_entity s on s.id = e.show_entity_id \
     join season_entity se on se.id = e.season_entity_id",
    "s.name as show_name, se.number as season_number, e.number, s.library_entity_id as library_id"
);
source!(
    PersonSource,
    Person,
    "person_entity_id",
    "person_entity e",
    "e.name, e.birth_year, e.library_entity_id as library_id"
);
source!(
    AlbumSource,
    Album,
    "album_entity_id",
    "album_entity e join person_entity p on p.id = e.person_entity_id",
    "e.name, p.name as artist_name, e.release_year, e.library_entity_id as library_id"
);
source!(
    TrackSource,
    Track,
    "track_entity_id",
    "track_entity e \
     join person_entity p on p.id = e.person_entity_id \
     join album_entity a on a.id = e.album_entity_id",
    "p.name as artist_name, a.name as album_name, e.number, a.library_entity_id as library_id"
);
source!(
    BookSource,
    Book,
    "book_entity_id",
    "book_entity e \
     left join person_entity p on p.id = e.person_entity_id \
     left join series_entity s on s.id = e.series_entity_id",
    "e.name, e.title, p.name as author_name, s.name as series_name, e.release_year, \
     e.library_entity_id as library_id"
);
source!(
    PodcastSource,
    Podcast,
    "podcast_entity_id",
    "podcast_entity e",
    "e.title, e.author, e.library_entity_id as library_id"
);
source!(
    GameSource,
    Game,
    "game_entity_id",
    "game_entity e",
    "e.name, e.title, e.platform, e.release_year, e.library_entity_id as library_id"
);

/// `$1` is one id or null for all, `$2` the id the page comes after or null for the first
/// page, `$3` the size of the page. The metadata rows come oldest first.
fn statement<S: Source>() -> String {
    format!(
        "select e.id, {columns}, \
         (select coalesce(json_agg(json_build_object(\
         'language', m.language, 'title', m.title, 'description', m.description, 'genre', m.genre) \
         order by m.date_created, m.id), '[]'::json) \
         from metadata_entity m where m.{metadata_key} = e.id) as metadata \
         from {from} \
         where ($1::uuid is null or e.id = $1) and ($2::uuid is null or e.id > $2) \
         order by e.id limit $3",
        columns = S::COLUMNS,
        metadata_key = S::METADATA_KEY,
        from = S::FROM,
    )
}

/// The row with this id, if it (still) exists.
pub async fn find<S: Source>(pool: &PgPool, id: Uuid) -> Result<Option<S>, sqlx::Error> {
    sqlx::query_as::<_, S>(ister_db::sql(statement::<S>()))
        .bind(Some(id))
        .bind(None::<Uuid>)
        .bind(1_i64)
        .fetch_optional(pool)
        .await
}

/// Up to `size` rows in the order of their id, starting after `after`.
pub async fn page<S: Source>(pool: &PgPool, after: Option<Uuid>, size: i64) -> Result<Vec<S>, sqlx::Error> {
    sqlx::query_as::<_, S>(ister_db::sql(statement::<S>()))
        .bind(None::<Uuid>)
        .bind(after)
        .bind(size)
        .fetch_all(pool)
        .await
}

/// The document of one row of any type; `None` when the row is gone.
pub async fn find_document(
    pool: &PgPool,
    entity_type: SearchEntityType,
    id: Uuid,
    languages: &Languages,
) -> Result<Option<SearchDocument>, sqlx::Error> {
    async fn one<S: Source>(
        pool: &PgPool,
        id: Uuid,
        languages: &Languages,
    ) -> Result<Option<SearchDocument>, sqlx::Error> {
        Ok(find::<S>(pool, id).await?.map(|source| source.document(languages)))
    }
    match entity_type {
        SearchEntityType::Movie => one::<MovieSource>(pool, id, languages).await,
        SearchEntityType::Show => one::<ShowSource>(pool, id, languages).await,
        SearchEntityType::Episode => one::<EpisodeSource>(pool, id, languages).await,
        SearchEntityType::Person => one::<PersonSource>(pool, id, languages).await,
        SearchEntityType::Album => one::<AlbumSource>(pool, id, languages).await,
        SearchEntityType::Track => one::<TrackSource>(pool, id, languages).await,
        SearchEntityType::Book => one::<BookSource>(pool, id, languages).await,
        SearchEntityType::Podcast => one::<PodcastSource>(pool, id, languages).await,
        SearchEntityType::Game => one::<GameSource>(pool, id, languages).await,
    }
}
