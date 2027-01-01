//! The metadata row a file gives to what it describes: one row per file, found again by its
//! source uri, so that reading the same file twice updates the row instead of adding one. Rows
//! of other sources (a provider, another file) stand next to it untouched.

use chrono::{NaiveDate, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::store::metadata_source_of;

/// What a metadata row describes.
#[derive(Debug, Clone, Copy)]
pub(super) enum Owner {
    Movie(Uuid),
    Show(Uuid),
    Episode(Uuid),
    Person(Uuid),
    Album(Uuid),
    Book(Uuid),
}

impl Owner {
    fn column(self) -> &'static str {
        match self {
            Owner::Movie(_) => "movie_entity_id",
            Owner::Show(_) => "show_entity_id",
            Owner::Episode(_) => "episode_entity_id",
            Owner::Person(_) => "person_entity_id",
            Owner::Album(_) => "album_entity_id",
            Owner::Book(_) => "book_entity_id",
        }
    }

    fn id(self) -> Uuid {
        match self {
            Owner::Movie(id)
            | Owner::Show(id)
            | Owner::Episode(id)
            | Owner::Person(id)
            | Owner::Album(id)
            | Owner::Book(id) => id,
        }
    }
}

/// The texts of a metadata row a file can fill.
#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub(super) struct Texts {
    pub title: Option<String>,
    pub description: Option<String>,
    pub released: Option<NaiveDate>,
    pub genre: Option<String>,
    pub language: Option<String>,
}

/// Writes the row of `source_uri` for this owner and returns its id. `fill` gets the texts the
/// row has now (all empty for a new row) and sets the ones this kind of file knows; what it
/// leaves alone stays. An existing row is only written when something changed.
pub(super) async fn upsert(
    conn: &mut PgConnection,
    owner: Owner,
    source_uri: &str,
    fill: impl FnOnce(&mut Texts),
) -> sqlx::Result<Uuid> {
    let column = owner.column();
    let existing: Option<(Uuid, Option<String>, Option<String>, Option<NaiveDate>, Option<String>, Option<String>)> =
        sqlx::query_as(ister_db::sql(format!(
            "select id, title, description, released, genre, language from metadata_entity
             where {column} = $1 and source_uri = $2 order by date_created, id limit 1"
        )))
        .bind(owner.id())
        .bind(source_uri)
        .fetch_optional(&mut *conn)
        .await?;
    let Some((id, title, description, released, genre, language)) = existing else {
        let mut texts = Texts::default();
        fill(&mut texts);
        return sqlx::query_scalar(ister_db::sql(format!(
            "insert into metadata_entity
               (id, date_created, date_updated, {column}, source_uri, source, title, description, released, genre,
                language)
             values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10) returning id"
        )))
        .bind(Uuid::new_v4())
        .bind(Utc::now())
        .bind(owner.id())
        .bind(source_uri)
        .bind(metadata_source_of(source_uri))
        .bind(texts.title)
        .bind(texts.description)
        .bind(texts.released)
        .bind(texts.genre)
        .bind(texts.language)
        .fetch_one(conn)
        .await;
    };
    let before = Texts { title, description, released, genre, language };
    let mut texts = before.clone();
    fill(&mut texts);
    if texts != before {
        sqlx::query(
            "update metadata_entity
             set title = $2, description = $3, released = $4, genre = $5, language = $6,
                 source = coalesce(source, $7), date_updated = $8
             where id = $1",
        )
        .bind(id)
        .bind(texts.title)
        .bind(texts.description)
        .bind(texts.released)
        .bind(texts.genre)
        .bind(texts.language)
        .bind(metadata_source_of(source_uri))
        .bind(Utc::now())
        .execute(conn)
        .await?;
    }
    Ok(id)
}

/// January first of a year a file names; nothing for a year it does not know.
pub(super) fn first_of_year(year: i32) -> Option<NaiveDate> {
    if year > 0 { NaiveDate::from_ymd_opt(year, 1, 1) } else { None }
}
