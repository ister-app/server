//! The library a piece of media belongs to, found through the parent that is set (movie,
//! episode→show, track→album, chapter→book, podcast episode→podcast). Used with
//! [`crate::library_access`] wherever something addressed by id (a media file, an image, the
//! source of a play queue) must be checked against the libraries the caller may see.

use ister_db::rows::{Image, Library, MediaFile, PlayQueueItem};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::{MediaType, PlayQueueSourceType};

/// Where a parent's library is found: `from` and the joins it needs, with the parent as `p`
/// and the library id as `p.library_entity_id` or that of the joined owner `o`.
#[derive(Clone, Copy)]
enum Parent {
    Movie,
    Show,
    Season,
    Episode,
    Album,
    Track,
    Book,
    Chapter,
    Series,
    Podcast,
    PodcastEpisode,
    Game,
    Playlist,
}

impl Parent {
    /// A query for the library id of the parent with id `$1`.
    fn library_id_query(self) -> &'static str {
        match self {
            Self::Movie => "select library_entity_id from movie_entity where id = $1",
            Self::Show => "select library_entity_id from show_entity where id = $1",
            Self::Season => {
                "select o.library_entity_id from season_entity p join show_entity o on o.id = p.show_entity_id
                 where p.id = $1"
            }
            Self::Episode => {
                "select o.library_entity_id from episode_entity p join show_entity o on o.id = p.show_entity_id
                 where p.id = $1"
            }
            Self::Album => "select library_entity_id from album_entity where id = $1",
            Self::Track => {
                "select o.library_entity_id from track_entity p join album_entity o on o.id = p.album_entity_id
                 where p.id = $1"
            }
            Self::Book => "select library_entity_id from book_entity where id = $1",
            Self::Chapter => {
                "select o.library_entity_id from chapter_entity p join book_entity o on o.id = p.book_entity_id
                 where p.id = $1"
            }
            Self::Series => "select library_entity_id from series_entity where id = $1",
            Self::Podcast => "select library_entity_id from podcast_entity where id = $1",
            Self::PodcastEpisode => {
                "select o.library_entity_id from podcast_episode_entity p
                 join podcast_entity o on o.id = p.podcast_entity_id where p.id = $1"
            }
            Self::Game => "select library_entity_id from game_entity where id = $1",
            Self::Playlist => "select library_entity_id from playlist_entity where id = $1",
        }
    }
}

async fn library(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Library>> {
    sqlx::query_as(ister_db::sql(format!("select {} from library_entity where id = $1", Library::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn of_parent(conn: &mut PgConnection, parent: Parent, id: Uuid) -> sqlx::Result<Option<Library>> {
    let library_id: Option<Uuid> =
        sqlx::query_scalar(parent.library_id_query()).bind(id).fetch_optional(&mut *conn).await?;
    match library_id {
        Some(library_id) => library(conn, library_id).await,
        None => Ok(None),
    }
}

pub async fn of_media_file_id(conn: &mut PgConnection, media_file_id: Uuid) -> sqlx::Result<Option<Library>> {
    let media_file: Option<MediaFile> = sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity where id = $1",
        MediaFile::COLUMNS
    )))
    .bind(media_file_id)
    .fetch_optional(&mut *conn)
    .await?;
    match media_file {
        Some(media_file) => of_media_file(conn, &media_file).await,
        None => Ok(None),
    }
}

/// The library of a game, for the endpoints addressed by game id.
pub async fn of_game_id(conn: &mut PgConnection, game_id: Uuid) -> sqlx::Result<Option<Library>> {
    of_parent(conn, Parent::Game, game_id).await
}

pub async fn of_image_id(conn: &mut PgConnection, image_id: Uuid) -> sqlx::Result<Option<Library>> {
    let image: Option<Image> =
        sqlx::query_as(ister_db::sql(format!("select {} from image_entity where id = $1", Image::COLUMNS)))
            .bind(image_id)
            .fetch_optional(&mut *conn)
            .await?;
    match image {
        Some(image) => of_image(conn, &image).await,
        None => Ok(None),
    }
}

/// The library of what a play queue was made from.
pub async fn of_source(
    conn: &mut PgConnection,
    source_type: PlayQueueSourceType,
    source_id: Uuid,
) -> sqlx::Result<Option<Library>> {
    match source_type {
        PlayQueueSourceType::Movie => of_parent(conn, Parent::Movie, source_id).await,
        PlayQueueSourceType::Show => of_parent(conn, Parent::Show, source_id).await,
        PlayQueueSourceType::Album => of_parent(conn, Parent::Album, source_id).await,
        PlayQueueSourceType::Book => of_parent(conn, Parent::Book, source_id).await,
        PlayQueueSourceType::Podcast => of_parent(conn, Parent::Podcast, source_id).await,
        PlayQueueSourceType::Library => library(conn, source_id).await,
        // An artist spans libraries, and a filter's source is a saved view, not media: access
        // to those queues is enforced per chunk through the caller's allowed libraries.
        PlayQueueSourceType::Artist | PlayQueueSourceType::Filter => Ok(None),
        // A deleted playlist resolves to nothing, so a running queue keeps playing its items.
        PlayQueueSourceType::Playlist => of_parent(conn, Parent::Playlist, source_id).await,
    }
}

/// The library the media of a play queue item belongs to. `None` when the media row is gone;
/// callers treat that as accessible, as for the source of a queue (what is left keeps playing).
pub async fn of_play_queue_item(conn: &mut PgConnection, item: &PlayQueueItem) -> sqlx::Result<Option<Library>> {
    let parent = match MediaType::parse(&item.r#type) {
        Some(MediaType::Movie) => item.movie_entity_id.map(|id| (Parent::Movie, id)),
        Some(MediaType::Episode) => item.episode_entity_id.map(|id| (Parent::Episode, id)),
        Some(MediaType::Track) => item.track_entity_id.map(|id| (Parent::Track, id)),
        Some(MediaType::Chapter) => item.chapter_entity_id.map(|id| (Parent::Chapter, id)),
        Some(MediaType::PodcastEpisode) => item.podcast_episode_entity_id.map(|id| (Parent::PodcastEpisode, id)),
        Some(MediaType::Book | MediaType::Comic | MediaType::Game) | None => None,
    };
    match parent {
        Some((parent, id)) => of_parent(conn, parent, id).await,
        None => Ok(None),
    }
}

pub async fn of_media_file(conn: &mut PgConnection, media_file: &MediaFile) -> sqlx::Result<Option<Library>> {
    let parent = if let Some(id) = media_file.movie_entity_id {
        (Parent::Movie, id)
    } else if let Some(id) = media_file.episode_entity_id {
        (Parent::Episode, id)
    } else if let Some(id) = media_file.track_entity_id {
        (Parent::Track, id)
    } else if let Some(id) = media_file.book_entity_id {
        (Parent::Book, id)
    } else if let Some(id) = media_file.chapter_entity_id {
        (Parent::Chapter, id)
    } else if let Some(id) = media_file.podcast_episode_entity_id {
        (Parent::PodcastEpisode, id)
    } else if let Some(id) = media_file.game_entity_id {
        (Parent::Game, id)
    } else {
        return Ok(None);
    };
    of_parent(conn, parent.0, parent.1).await
}

/// An image of a person has no library: it resolves to nothing and stays reachable for every
/// user (a person may span libraries).
pub async fn of_image(conn: &mut PgConnection, image: &Image) -> sqlx::Result<Option<Library>> {
    let parent = if let Some(id) = image.movie_entity_id {
        (Parent::Movie, id)
    } else if let Some(id) = image.show_entity_id {
        (Parent::Show, id)
    } else if let Some(id) = image.season_entity_id {
        (Parent::Season, id)
    } else if let Some(id) = image.episode_entity_id {
        (Parent::Episode, id)
    } else if let Some(id) = image.album_entity_id {
        (Parent::Album, id)
    } else if let Some(id) = image.book_entity_id {
        (Parent::Book, id)
    } else if let Some(id) = image.series_entity_id {
        (Parent::Series, id)
    } else if let Some(id) = image.podcast_entity_id {
        (Parent::Podcast, id)
    } else if let Some(id) = image.podcast_episode_entity_id {
        (Parent::PodcastEpisode, id)
    } else if let Some(id) = image.game_entity_id {
        (Parent::Game, id)
    } else {
        return Ok(None);
    };
    of_parent(conn, parent.0, parent.1).await
}
