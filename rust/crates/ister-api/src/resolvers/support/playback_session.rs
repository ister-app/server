//! How a session shows on a now-playing card: the title, length and cover of what plays.

use ister_db::rows::{Image, PlayQueueItem};
use ister_domain::media_files;
use ister_wire::enums::MediaType;
use sqlx::PgConnection;
use uuid::Uuid;

/// What a heartbeat says about the item that plays. All empty for an item that is not in the
/// queue (any more) and for kinds that do not play from a queue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Presentation {
    pub media_type: Option<MediaType>,
    pub media_id: Option<Uuid>,
    pub title: Option<String>,
    pub duration_in_milliseconds: Option<i64>,
    pub artwork_image_id: Option<Uuid>,
}

/// `chosen_file` is the file the client said it opened, when the item has several.
pub async fn of_queue_item(
    conn: &mut PgConnection,
    item: &PlayQueueItem,
    chosen_file: Option<Uuid>,
) -> sqlx::Result<Presentation> {
    let media_type = ister_playback::enums::parse::<MediaType>(&item.r#type).ok();
    let media_id = match media_type {
        Some(MediaType::Movie) => item.movie_entity_id,
        Some(MediaType::Episode) => item.episode_entity_id,
        Some(MediaType::Track) => item.track_entity_id,
        Some(MediaType::Chapter) => item.chapter_entity_id,
        Some(MediaType::PodcastEpisode) => item.podcast_episode_entity_id,
        Some(MediaType::Book | MediaType::Comic | MediaType::Game) | None => None,
    };
    let (Some(kind), Some(id)) = (media_type, media_id) else {
        return Ok(Presentation { media_type, ..Presentation::default() });
    };
    Ok(Presentation {
        media_type,
        media_id,
        title: title_of(conn, kind, id).await?,
        duration_in_milliseconds: duration_of(conn, kind, id, chosen_file).await?,
        artwork_image_id: pick(&artwork_of(conn, kind, id).await?),
    })
}

async fn title_of(conn: &mut PgConnection, kind: MediaType, id: Uuid) -> sqlx::Result<Option<String>> {
    match kind {
        MediaType::Movie => sqlx::query_scalar("select name from movie_entity where id = $1").bind(id).fetch_optional(conn).await,
        MediaType::Episode => {
            let found: Option<(String, i32, i32)> = sqlx::query_as(
                "select s.name, n.number, e.number from episode_entity e
                 join show_entity s on s.id = e.show_entity_id
                 join season_entity n on n.id = e.season_entity_id
                 where e.id = $1",
            )
            .bind(id)
            .fetch_optional(conn)
            .await?;
            Ok(found.map(|(show, season, episode)| format!("{show} S{season:02}E{episode:02}")))
        }
        MediaType::Track => {
            let from = "track_entity i join album_entity o on o.id = i.album_entity_id";
            let found = titled(conn, from, "track_entity_id", "o.name", "i.number", id).await?;
            Ok(found.map(|(title, album, number)| title.unwrap_or_else(|| format!("{album} – track {number}"))))
        }
        MediaType::Chapter => {
            let from = "chapter_entity i join book_entity o on o.id = i.book_entity_id";
            let found = titled(conn, from, "chapter_entity_id", "o.name", "i.number", id).await?;
            Ok(found.map(|(title, book, number)| title.unwrap_or_else(|| format!("{book} – chapter {number}"))))
        }
        MediaType::PodcastEpisode => {
            let from = "podcast_episode_entity i join podcast_entity o on o.id = i.podcast_entity_id";
            let found = titled(conn, from, "podcast_episode_entity_id", "o.title", "0", id).await?;
            Ok(found.map(|(title, podcast, _)| title.unwrap_or(podcast)))
        }
        MediaType::Book | MediaType::Comic | MediaType::Game => Ok(None),
    }
}

/// The first title the metadata of item `i` has, the name of its owner `o`, and its number.
async fn titled(
    conn: &mut PgConnection,
    from: &'static str,
    metadata_column: &'static str,
    owner_name: &'static str,
    number: &'static str,
    id: Uuid,
) -> sqlx::Result<Option<(Option<String>, String, i32)>> {
    sqlx::query_as(ister_db::sql(format!(
        "select (select m.title from metadata_entity m where m.{metadata_column} = i.id and m.title is not null
                 order by m.date_created, m.id limit 1),
                {owner_name}, {number}
         from {from} where i.id = $1"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// The length of the item's file: of the one the client opened (versions of a film differ in
/// length), else of the first that was analysed. Of an episode inside a file of several, the
/// length of its own part.
async fn duration_of(
    conn: &mut PgConnection,
    kind: MediaType,
    id: Uuid,
    chosen_file: Option<Uuid>,
) -> sqlx::Result<Option<i64>> {
    let mut files: Vec<(Uuid, i64)> = match kind {
        MediaType::Episode => {
            let mut files = Vec::new();
            for file in media_files::files_for_episode(conn, id).await? {
                let part = media_files::segment_for(conn, file.id, id).await?;
                let whole = file.duration_in_milliseconds.unwrap_or(0);
                let own = part.map(|part| part.duration_in_milliseconds).filter(|duration| *duration > 0);
                files.push((file.id, own.unwrap_or(whole)));
            }
            files
        }
        MediaType::Movie => files_by(conn, "movie_entity_id", id).await?,
        MediaType::Track => files_by(conn, "track_entity_id", id).await?,
        MediaType::Chapter => files_by(conn, "chapter_entity_id", id).await?,
        MediaType::PodcastEpisode => files_by(conn, "podcast_episode_entity_id", id).await?,
        MediaType::Book | MediaType::Comic | MediaType::Game => Vec::new(),
    };
    // A file that was not analysed yet has no length.
    files.retain(|(_, duration)| *duration > 0);
    let chosen = files.iter().find(|(file, _)| Some(*file) == chosen_file);
    Ok(chosen.or(files.first()).map(|(_, duration)| *duration))
}

async fn files_by(conn: &mut PgConnection, column: &'static str, id: Uuid) -> sqlx::Result<Vec<(Uuid, i64)>> {
    sqlx::query_as(ister_db::sql(format!(
        "select id, coalesce(duration_in_milliseconds, 0) from media_file_entity where {column} = $1 order by id"
    )))
    .bind(id)
    .fetch_all(conn)
    .await
}

/// The images a cover is picked from: the film's, the episode's still (its show's when it has
/// none), the album's for a track, the book's for a chapter, the podcast episode's own (its
/// podcast's when the feed gave none).
async fn artwork_of(conn: &mut PgConnection, kind: MediaType, id: Uuid) -> sqlx::Result<Vec<Image>> {
    match kind {
        MediaType::Movie => images_by(conn, "movie_entity_id", id).await,
        MediaType::Episode => {
            let stills = images_by(conn, "episode_entity_id", id).await?;
            if !stills.is_empty() {
                return Ok(stills);
            }
            owner_images(conn, "select show_entity_id from episode_entity where id = $1", "show_entity_id", id).await
        }
        MediaType::Track => {
            owner_images(conn, "select album_entity_id from track_entity where id = $1", "album_entity_id", id).await
        }
        MediaType::Chapter => {
            owner_images(conn, "select book_entity_id from chapter_entity where id = $1", "book_entity_id", id).await
        }
        MediaType::PodcastEpisode => {
            let podcast: Option<Uuid> =
                sqlx::query_scalar("select podcast_entity_id from podcast_episode_entity where id = $1")
                    .bind(id)
                    .fetch_optional(&mut *conn)
                    .await?;
            let Some(podcast) = podcast else { return Ok(Vec::new()) };
            let own = images_by(conn, "podcast_episode_entity_id", id).await?;
            if !own.is_empty() {
                return Ok(own);
            }
            images_by(conn, "podcast_entity_id", podcast).await
        }
        MediaType::Book | MediaType::Comic | MediaType::Game => Ok(Vec::new()),
    }
}

async fn owner_images(
    conn: &mut PgConnection,
    owner_query: &'static str,
    column: &'static str,
    id: Uuid,
) -> sqlx::Result<Vec<Image>> {
    let owner: Option<Uuid> = sqlx::query_scalar(owner_query).bind(id).fetch_optional(&mut *conn).await?;
    match owner {
        Some(owner) => images_by(conn, column, owner).await,
        None => Ok(Vec::new()),
    }
}

/// The images that hang off one thing through `column`, in a stable order.
pub async fn images_by(conn: &mut PgConnection, column: &'static str, id: Uuid) -> sqlx::Result<Vec<Image>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from image_entity where {column} = $1 order by id",
        Image::COLUMNS
    )))
    .bind(id)
    .fetch_all(conn)
    .await
}

/// The cover of a now-playing card: a cover image when there is one, and of those the one an
/// admin selected, else artwork that came with the files before what a provider gave, else
/// the first. Clients choose the same way, so a card and a local player show the same cover.
pub fn pick(images: &[Image]) -> Option<Uuid> {
    let covers: Vec<&Image> = images.iter().filter(|image| image.r#type == "COVER").collect();
    let pool: Vec<&Image> = if covers.is_empty() { images.iter().collect() } else { covers };
    pool.iter()
        .find(|image| image.selected)
        .or_else(|| pool.iter().find(|image| image.source.as_deref().is_none_or(|source| source == "LOCAL_FILE")))
        .or(pool.first())
        .map(|image| image.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn image(kind: &str, source: Option<&str>, selected: bool) -> Image {
        Image {
            id: Uuid::new_v4(),
            date_created: Utc::now(),
            date_updated: Utc::now(),
            directory_entity_id: Uuid::new_v4(),
            file_creation_time: None,
            file_last_modified_time: None,
            path: "/cover.jpg".into(),
            r#type: kind.into(),
            language: None,
            source_uri: None,
            blur_hash: None,
            movie_entity_id: None,
            show_entity_id: None,
            season_entity_id: None,
            episode_entity_id: None,
            person_entity_id: None,
            album_entity_id: None,
            book_entity_id: None,
            podcast_entity_id: None,
            podcast_episode_entity_id: None,
            series_entity_id: None,
            source: source.map(str::to_string),
            game_entity_id: None,
            selected,
        }
    }

    #[test]
    fn a_cover_is_preferred_and_of_the_covers_the_selected_then_the_local_one() {
        assert_eq!(pick(&[]), None);
        let background = image("BACKGROUND", None, false);
        let scraped = image("COVER", Some("TMDB"), false);
        let local = image("COVER", Some("LOCAL_FILE"), false);
        let chosen = image("COVER", Some("TMDB"), true);
        assert_eq!(pick(&[background.clone(), scraped.clone()]), Some(scraped.id));
        assert_eq!(pick(&[background.clone(), scraped.clone(), local.clone()]), Some(local.id));
        assert_eq!(pick(&[scraped.clone(), local.clone(), chosen.clone()]), Some(chosen.id));
        // Without any cover whatever there is serves.
        assert_eq!(pick(&[image("LOGO", Some("TMDB"), false), background.clone()]), Some(background.id));
    }
}
