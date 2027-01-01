//! The rows every part of this crate reads and writes: a directory with its library, the media
//! file of a path, an image.

use chrono::{DateTime, Utc};
use ister_core::HandlerError;
use ister_db::rows::{Directory, Image, Library, MediaFile};
use sqlx::PgConnection;
use sqlx::PgPool;
use uuid::Uuid;

use crate::types::{ImageType, LibraryType, ScanDirectory};

/// A directory, its library and what the path grammar needs of both.
#[derive(Debug, Clone)]
pub struct DirectoryContext {
    pub directory: Directory,
    pub library: Option<Library>,
    pub scan: ScanDirectory,
}

impl DirectoryContext {
    pub fn library_type(&self) -> Option<LibraryType> {
        self.scan.library_type
    }

    /// The library the rows of a scanned file belong to.
    pub fn library_id(&self) -> Result<Uuid, HandlerError> {
        self.library
            .as_ref()
            .map(|library| library.id)
            .ok_or_else(|| HandlerError::permanent(format!("Directory {} has no library", self.directory.name)))
    }

    pub fn is_s3(&self) -> bool {
        ister_storage::directories::is_s3(&self.directory)
    }
}

pub async fn find_directory(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<Directory>> {
    sqlx::query_as(ister_db::sql(format!("select {} from directory_entity where id = $1", Directory::COLUMNS)))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn find_library(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<Library>> {
    sqlx::query_as(ister_db::sql(format!("select {} from library_entity where id = $1", Library::COLUMNS)))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The directory a message names, with its library. A message without one, or one that names a
/// directory that is not there, fails.
pub async fn directory_context(pool: &PgPool, id: Option<Uuid>) -> Result<DirectoryContext, HandlerError> {
    let id = id.ok_or_else(|| HandlerError::permanent("a message without a directory"))?;
    let directory =
        find_directory(pool, id).await?.ok_or_else(|| anyhow::anyhow!("Directory {id} does not exist"))?;
    context_of(pool, directory).await
}

pub async fn context_of(pool: &PgPool, directory: Directory) -> Result<DirectoryContext, HandlerError> {
    let library = match directory.library_entity_id {
        Some(library_id) => find_library(pool, library_id).await?,
        None => None,
    };
    let scan = ScanDirectory::from_rows(&directory, library.as_ref()).map_err(HandlerError::permanent)?;
    Ok(DirectoryContext { directory, library, scan })
}

pub async fn find_media_file(
    conn: &mut PgConnection,
    directory_id: Uuid,
    path: &str,
) -> sqlx::Result<Option<MediaFile>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity where directory_entity_id = $1 and path = $2",
        MediaFile::COLUMNS
    )))
    .bind(directory_id)
    .bind(path)
    .fetch_optional(conn)
    .await
}

pub async fn find_media_file_by_id(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<MediaFile>> {
    sqlx::query_as(ister_db::sql(format!("select {} from media_file_entity where id = $1", MediaFile::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// A media file as a scanner registers it: what it belongs to and where it is. Everything the
/// file itself has to tell is written by its analysis.
#[derive(Debug, Clone, Default)]
pub struct NewMediaFile<'a> {
    pub directory_id: Uuid,
    pub path: &'a str,
    pub size: i64,
    pub movie_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub track_id: Option<Uuid>,
    pub book_id: Option<Uuid>,
    pub chapter_id: Option<Uuid>,
    pub podcast_episode_id: Option<Uuid>,
    pub game_id: Option<Uuid>,
    pub photo_asset_id: Option<Uuid>,
    /// False only for the companions of a multi-file game.
    pub game_companion: bool,
}

pub async fn insert_media_file(conn: &mut PgConnection, file: &NewMediaFile<'_>) -> sqlx::Result<MediaFile> {
    sqlx::query_as(ister_db::sql(format!(
        "insert into media_file_entity
           (id, date_created, date_updated, directory_entity_id, path, size, duration_in_milliseconds,
            movie_entity_id, episode_entity_id, track_entity_id, book_entity_id, chapter_entity_id,
            podcast_episode_entity_id, game_entity_id, photo_asset_entity_id, game_entry_file)
         values ($1, $2, $2, $3, $4, $5, 0, $6, $7, $8, $9, $10, $11, $12, $13, $14) returning {}",
        MediaFile::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(file.directory_id)
    .bind(file.path)
    .bind(file.size)
    .bind(file.movie_id)
    .bind(file.episode_id)
    .bind(file.track_id)
    .bind(file.book_id)
    .bind(file.chapter_id)
    .bind(file.podcast_episode_id)
    .bind(file.game_id)
    .bind(file.photo_asset_id)
    .bind(!file.game_companion)
    .fetch_one(conn)
    .await
}

/// An image row to be: the file or object it is, its type, and the one thing it is artwork of.
#[derive(Debug, Clone, Default)]
pub struct NewImage<'a> {
    pub directory_id: Uuid,
    pub path: &'a str,
    pub image_type: Option<ImageType>,
    pub language: Option<&'a str>,
    pub source_uri: Option<&'a str>,
    pub blur_hash: Option<&'a str>,
    pub file_creation_time: Option<DateTime<Utc>>,
    pub file_last_modified_time: Option<DateTime<Utc>>,
    pub movie_id: Option<Uuid>,
    pub show_id: Option<Uuid>,
    pub season_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub person_id: Option<Uuid>,
    pub album_id: Option<Uuid>,
    pub book_id: Option<Uuid>,
    pub series_id: Option<Uuid>,
    pub game_id: Option<Uuid>,
    pub podcast_id: Option<Uuid>,
    pub podcast_episode_id: Option<Uuid>,
}

pub async fn insert_image(conn: &mut PgConnection, image: &NewImage<'_>) -> sqlx::Result<Image> {
    sqlx::query_as(ister_db::sql(format!(
        "insert into image_entity
           (id, date_created, date_updated, directory_entity_id, path, type, language, source_uri, source,
            blur_hash, file_creation_time, file_last_modified_time, selected, movie_entity_id, show_entity_id,
            season_entity_id, episode_entity_id, person_entity_id, album_entity_id, book_entity_id,
            series_entity_id, game_entity_id, podcast_entity_id, podcast_episode_entity_id)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, false, $12, $13, $14, $15, $16, $17, $18, $19,
                 $20, $21, $22)
         returning {}",
        Image::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(image.directory_id)
    .bind(image.path)
    .bind(image.image_type.unwrap_or(ImageType::Unknown).as_str())
    .bind(image.language)
    .bind(image.source_uri)
    .bind(image.source_uri.and_then(metadata_source_of))
    .bind(image.blur_hash)
    .bind(image.file_creation_time)
    .bind(image.file_last_modified_time)
    .bind(image.movie_id)
    .bind(image.show_id)
    .bind(image.season_id)
    .bind(image.episode_id)
    .bind(image.person_id)
    .bind(image.album_id)
    .bind(image.book_id)
    .bind(image.series_id)
    .bind(image.game_id)
    .bind(image.podcast_id)
    .bind(image.podcast_episode_id)
    .fetch_one(conn)
    .await
}

pub async fn find_image(conn: &mut PgConnection, directory_id: Uuid, path: &str) -> sqlx::Result<Option<Image>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from image_entity where directory_entity_id = $1 and path = $2",
        Image::COLUMNS
    )))
    .bind(directory_id)
    .bind(path)
    .fetch_optional(conn)
    .await
}

/// The image type as the messages carry it.
pub fn wire_image_type(image_type: ImageType) -> ister_wire::enums::ImageType {
    match image_type {
        ImageType::Cover => ister_wire::enums::ImageType::Cover,
        ImageType::Background => ister_wire::enums::ImageType::Background,
        ImageType::Icon => ister_wire::enums::ImageType::Icon,
        ImageType::Unknown => ister_wire::enums::ImageType::Unknown,
    }
}

/// The provider an image or text came from, as its `source` column names it: read from the
/// scheme of the source uri (`tmdb://…`, `file://…`), or from the host for the two archives
/// that are reached through plain URLs.
pub fn metadata_source_of(source_uri: &str) -> Option<&'static str> {
    let scheme_end = source_uri.find("://")?;
    let lower = source_uri.to_lowercase();
    let rest = lower.get(scheme_end + 3..)?;
    if rest.contains("coverartarchive.org") {
        return Some("COVER_ART_ARCHIVE");
    }
    if rest.contains("wikimedia.org") {
        return Some("WIKIMEDIA_COMMONS");
    }
    match lower.get(..scheme_end)? {
        "upload" | "frame" => Some("USER"),
        "tmdb" => Some("TMDB"),
        "musicbrainz" => Some("MUSICBRAINZ"),
        "wikipedia" => Some("WIKIPEDIA"),
        "wikidata" => Some("WIKIDATA"),
        "openlibrary" => Some("OPEN_LIBRARY"),
        "feed" => Some("PODCAST_FEED"),
        "file" => Some("LOCAL_FILE"),
        "steam" => Some("STEAM"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::metadata_source_of;

    #[test]
    fn the_source_follows_from_the_scheme_or_the_archive_host() {
        assert_eq!(metadata_source_of("file:///disk/cover.jpg"), Some("LOCAL_FILE"));
        assert_eq!(metadata_source_of("TMDB://abc"), Some("TMDB"));
        assert_eq!(metadata_source_of("https://coverartarchive.org/release/x/front"), Some("COVER_ART_ARCHIVE"));
        assert_eq!(metadata_source_of("wikipedia://https://upload.wikimedia.org/x.jpg"), Some("WIKIMEDIA_COMMONS"));
        assert_eq!(metadata_source_of("upload://x"), Some("USER"));
        assert_eq!(metadata_source_of("frame://x"), Some("USER"));
        assert_eq!(metadata_source_of("https://example.org/x.jpg"), None);
        assert_eq!(metadata_source_of("no scheme"), None);
    }
}
