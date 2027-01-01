//! Answers "what in the library is incomplete" with a query: items the metadata fetch never
//! filled, items without artwork, video files that were never analysed, and the same TMDB
//! title twice in one library. It only reads; what to do about a finding is up to the admin.
//!
//! Photo libraries are not covered: their content is their owner's.

use sqlx::{PgConnection, Row};
use uuid::Uuid;

pub const DEFAULT_LIMIT: i64 = 100;
pub const MAX_LIMIT: i64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Movies, shows, episodes, albums and books without a single metadata row.
    ItemsWithoutMetadata,
    /// Movies, shows, albums and books without a single image.
    ItemsWithoutArtwork,
    /// Movie and episode files without stream rows: the analysis never completed.
    MediaFilesWithoutStreams,
    /// Movies or shows that share a TMDB id with another one in the same library.
    DuplicateTmdbIds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// MOVIE, SHOW, EPISODE, ALBUM, BOOK or MEDIA_FILE.
    pub r#type: &'static str,
    pub id: Uuid,
    pub title: Option<String>,
    /// What makes it a finding beyond the check itself: the path, the shared TMDB id.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub check: Check,
    /// How many findings there are; `items` holds the first `limit`.
    pub total: i64,
    pub items: Vec<Item>,
}

#[derive(Clone, Copy)]
enum Shape {
    /// `id, name, release_year`.
    Named,
    /// `id, show name, season number, episode number`.
    Episode,
    /// `id, path`.
    MediaFile,
    /// `id, name, release_year, tmdb_id`.
    Duplicate,
}

/// One entity type's share of a check: `select <columns> from <source> where <condition>`.
struct Part {
    r#type: &'static str,
    columns: &'static str,
    source: String,
    condition: String,
    /// The condition that narrows the part to the library `$1`.
    in_library: &'static str,
    order: &'static str,
    shape: Shape,
}

/// An item type with a name, a release year and a library of its own.
fn named(r#type: &'static str, table: &'static str, condition: String) -> Part {
    Part {
        r#type,
        columns: "x.id, x.name, x.release_year",
        source: format!("{table} x"),
        condition,
        in_library: "x.library_entity_id = $1",
        order: "x.name, x.id",
        shape: Shape::Named,
    }
}

fn duplicates(r#type: &'static str, table: &'static str) -> Part {
    Part {
        r#type,
        columns: "x.id, x.name, x.release_year, x.tmdb_id",
        source: format!("{table} x"),
        condition: format!(
            "x.tmdb_id is not null and exists (select 1 from {table} o where o.tmdb_id = x.tmdb_id \
             and o.library_entity_id = x.library_entity_id and o.id <> x.id)"
        ),
        in_library: "x.library_entity_id = $1",
        order: "x.tmdb_id, x.name, x.id",
        shape: Shape::Duplicate,
    }
}

fn no_metadata(owner_column: &str) -> String {
    format!("not exists (select 1 from metadata_entity md where md.{owner_column} = x.id)")
}

fn no_image(owner_column: &str) -> String {
    format!("not exists (select 1 from image_entity i where i.{owner_column} = x.id)")
}

fn parts(check: Check) -> Vec<Part> {
    match check {
        Check::ItemsWithoutMetadata => vec![
            named("MOVIE", "movie_entity", no_metadata("movie_entity_id")),
            named("SHOW", "show_entity", no_metadata("show_entity_id")),
            Part {
                r#type: "EPISODE",
                columns: "x.id, s.name, se.number, x.number",
                source: "episode_entity x join show_entity s on s.id = x.show_entity_id \
                         join season_entity se on se.id = x.season_entity_id"
                    .into(),
                condition: no_metadata("episode_entity_id"),
                in_library: "s.library_entity_id = $1",
                order: "s.name, se.number, x.number, x.id",
                shape: Shape::Episode,
            },
            named("ALBUM", "album_entity", no_metadata("album_entity_id")),
            named("BOOK", "book_entity", no_metadata("book_entity_id")),
        ],
        Check::ItemsWithoutArtwork => vec![
            named("MOVIE", "movie_entity", no_image("movie_entity_id")),
            named("SHOW", "show_entity", no_image("show_entity_id")),
            named("ALBUM", "album_entity", no_image("album_entity_id")),
            named("BOOK", "book_entity", no_image("book_entity_id")),
        ],
        Check::MediaFilesWithoutStreams => vec![Part {
            r#type: "MEDIA_FILE",
            columns: "x.id, x.path",
            source: "media_file_entity x".into(),
            condition: "(x.movie_entity_id is not null or x.episode_entity_id is not null) and not exists \
                        (select 1 from media_file_stream_entity st where st.media_file_entity_id = x.id)"
                .into(),
            in_library: "exists (select 1 from directory_entity d where d.id = x.directory_entity_id \
                         and d.library_entity_id = $1)",
            order: "x.path, x.id",
            shape: Shape::MediaFile,
        }],
        Check::DuplicateTmdbIds => vec![duplicates("MOVIE", "movie_entity"), duplicates("SHOW", "show_entity")],
    }
}

fn title(name: String, year: i32) -> String {
    if year <= 0 { name } else { format!("{name} ({year})") }
}

fn item(part: &Part, row: &sqlx::postgres::PgRow) -> sqlx::Result<Item> {
    let id: Uuid = row.try_get(0)?;
    let (title, detail) = match part.shape {
        Shape::Named => (Some(title(row.try_get(1)?, row.try_get(2)?)), None),
        Shape::Episode => {
            let show: String = row.try_get(1)?;
            let season: i32 = row.try_get(2)?;
            let episode: i32 = row.try_get(3)?;
            (Some(format!("{show} S{season:02}E{episode:02}")), None)
        }
        Shape::MediaFile => {
            let path: String = row.try_get(1)?;
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            (Some(name), Some(path))
        }
        Shape::Duplicate => {
            let tmdb_id: i32 = row.try_get(3)?;
            (Some(title(row.try_get(1)?, row.try_get(2)?)), Some(format!("TMDB {tmdb_id}")))
        }
    };
    Ok(Item { r#type: part.r#type, id, title, detail })
}

/// The findings of one check, in all libraries or in one. `limit` is how many items to list:
/// [`DEFAULT_LIMIT`] when not given, between 1 and [`MAX_LIMIT`].
pub async fn report(
    conn: &mut PgConnection,
    check: Check,
    library_id: Option<Uuid>,
    limit: Option<i64>,
) -> sqlx::Result<Report> {
    let max = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let mut total = 0;
    let mut items: Vec<Item> = Vec::new();
    for part in parts(check) {
        // Every piece of the text is a constant of this module; what a caller gives is bound.
        let mut condition = format!(" where {}", part.condition);
        if library_id.is_some() {
            condition.push_str(&format!(" and {}", part.in_library));
        }
        let count = ister_db::sql(format!("select count(*) from {}{condition}", part.source));
        let mut count = sqlx::query_scalar::<_, i64>(count);
        if let Some(library_id) = library_id {
            count = count.bind(library_id);
        }
        total += count.fetch_one(&mut *conn).await?;
        let room = max - items.len() as i64;
        if room > 0 {
            let select = ister_db::sql(format!(
                "select {} from {}{condition} order by {} limit {room}",
                part.columns, part.source, part.order
            ));
            let mut select = sqlx::query(select);
            if let Some(library_id) = library_id {
                select = select.bind(library_id);
            }
            for row in select.fetch_all(&mut *conn).await? {
                items.push(item(&part, &row)?);
            }
        }
    }
    Ok(Report { check, total, items })
}
