//! How a piece of work is described on the activity screen, so that every handler describes the
//! same media file the same way: the file name as subject (with "S06E22" in front for an
//! episode), the show, movie, album, book or podcast as context, and the directory and library.

use ister_core::activity;
use ister_db::rows::MediaFile;
use sqlx::PgPool;

use crate::path_strings;
use crate::store::DirectoryContext;

pub const SHOW: &str = "show";
pub const MOVIE: &str = "movie";
pub const ALBUM: &str = "album";
pub const BOOK: &str = "book";
pub const PODCAST: &str = "podcast";
pub const PERSON: &str = "person";
pub const LIBRARY: &str = "library";

/// Everything that can be reported about one work item; any part may be missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subject {
    pub title: Option<String>,
    pub context_type: Option<&'static str>,
    pub context_id: Option<String>,
    pub context: Option<String>,
    pub directory: Option<String>,
    pub library: Option<String>,
}

impl Subject {
    /// Directory and library only.
    pub fn of_directory(ctx: &DirectoryContext) -> Self {
        Self {
            directory: Some(ctx.directory.name.clone()),
            library: ctx.library.as_ref().map(|library| library.name.clone()),
            ..Self::default()
        }
    }

    /// A job on a whole directory (a scan, a sweep): the directory is the subject and the
    /// library the context.
    pub fn of_directory_job(ctx: &DirectoryContext) -> Self {
        let mut subject = Self::of_directory(ctx);
        subject.title = Some(ctx.directory.name.clone());
        if let Some(library) = &ctx.library {
            subject.context_type = Some(LIBRARY);
            subject.context_id = Some(library.id.to_string());
            subject.context = Some(library.name.clone());
        }
        subject
    }

    pub fn with_context(mut self, kind: &'static str, id: impl ToString, title: Option<String>) -> Self {
        self.context_type = Some(kind);
        self.context_id = Some(id.to_string());
        self.context = title;
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Tells the activity screen; does nothing outside the handling of a message.
    pub fn report(&self) {
        if let Some(title) = &self.title {
            activity::subject(title.clone());
        }
        if let Some(kind) = self.context_type {
            activity::context(kind, self.context_id.as_deref().unwrap_or(""), self.context.as_deref().unwrap_or(""));
        }
        if self.directory.is_some() || self.library.is_some() {
            activity::directory(self.directory.as_deref(), self.library.as_deref());
        }
    }
}

/// "S06E22": zero-padded, so that the codes sort and line up.
pub fn episode_code(season: Option<i32>, episode: i32) -> String {
    match season {
        Some(season) => format!("S{season:02}E{episode:02}"),
        None => format!("E{episode:02}"),
    }
}

fn join(a: Option<&str>, b: Option<&str>, separator: &str) -> Option<String> {
    let filled = |text: &&str| !text.trim().is_empty();
    match (a.filter(filled), b.filter(filled)) {
        (Some(a), Some(b)) => Some(format!("{a}{separator}{b}")),
        (None, b) => b.or(a).map(str::to_string),
        (a, None) => a.map(str::to_string),
    }
}

/// The subject of a media file: its file name, under what it belongs to.
pub async fn describe_media_file(
    pool: &PgPool,
    ctx: &DirectoryContext,
    media_file: &MediaFile,
) -> sqlx::Result<Subject> {
    let file_name = path_strings::file_name(&media_file.path).to_string();
    let base = Subject::of_directory(ctx);
    if let Some(episode_id) = media_file.episode_entity_id {
        let row: Option<(uuid::Uuid, String, i32, Option<i32>)> = sqlx::query_as(
            "select s.id, s.name, e.number, se.number from episode_entity e
             join show_entity s on s.id = e.show_entity_id
             left join season_entity se on se.id = e.season_entity_id
             where e.id = $1",
        )
        .bind(episode_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((show_id, show_name, number, season)) => {
                let title = join(Some(&episode_code(season, number)), Some(&file_name), " · ").unwrap_or_default();
                base.with_context(SHOW, show_id, Some(show_name)).with_title(title)
            }
            None => base.with_title(file_name),
        });
    }
    if let Some(movie_id) = media_file.movie_entity_id {
        let row: Option<(String, i32)> = sqlx::query_as("select name, release_year from movie_entity where id = $1")
            .bind(movie_id)
            .fetch_optional(pool)
            .await?;
        return Ok(match row {
            Some((name, year)) => {
                let title = if year > 0 { format!("{name} ({year})") } else { name };
                base.with_context(MOVIE, movie_id, Some(title)).with_title(file_name)
            }
            None => base.with_title(file_name),
        });
    }
    if let Some(track_id) = media_file.track_entity_id {
        let row: Option<(uuid::Uuid, String, Option<String>)> = sqlx::query_as(
            "select a.id, a.name, p.name from track_entity t
             join album_entity a on a.id = t.album_entity_id
             left join person_entity p on p.id = a.person_entity_id
             where t.id = $1",
        )
        .bind(track_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((album_id, album, artist)) => base
                .with_context(ALBUM, album_id, join(artist.as_deref(), Some(&album), " – "))
                .with_title(file_name),
            None => base.with_title(file_name),
        });
    }
    let book_id = match (media_file.book_entity_id, media_file.chapter_entity_id) {
        (Some(book_id), _) => Some(book_id),
        (None, Some(chapter_id)) => {
            sqlx::query_scalar("select book_entity_id from chapter_entity where id = $1")
                .bind(chapter_id)
                .fetch_optional(pool)
                .await?
        }
        (None, None) => None,
    };
    if let Some(book_id) = book_id {
        let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "select b.name, b.title, p.name from book_entity b
             left join person_entity p on p.id = b.person_entity_id
             where b.id = $1",
        )
        .bind(book_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((name, title, author)) => {
                let name = title.filter(|title| !title.trim().is_empty()).unwrap_or(name);
                base.with_context(BOOK, book_id, join(author.as_deref(), Some(&name), " – ")).with_title(file_name)
            }
            None => base.with_title(file_name),
        });
    }
    if let Some(podcast_episode_id) = media_file.podcast_episode_entity_id {
        let row: Option<(uuid::Uuid, Option<String>)> = sqlx::query_as(
            "select p.id, p.title from podcast_episode_entity e
             join podcast_entity p on p.id = e.podcast_entity_id
             where e.id = $1",
        )
        .bind(podcast_episode_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((podcast_id, title)) => base.with_context(PODCAST, podcast_id, title).with_title(file_name),
            None => base.with_title(file_name),
        });
    }
    Ok(base.with_title(file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_zero_padded_and_parts_are_joined_when_both_are_there() {
        assert_eq!(episode_code(Some(6), 22), "S06E22");
        assert_eq!(episode_code(None, 3), "E03");
        assert_eq!(join(Some("Artist"), Some("Album"), " – ").as_deref(), Some("Artist – Album"));
        assert_eq!(join(None, Some("Album"), " – ").as_deref(), Some("Album"));
        assert_eq!(join(Some(" "), Some("Album"), " – ").as_deref(), Some("Album"));
        assert_eq!(join(Some("Artist"), None, " – ").as_deref(), Some("Artist"));
    }
}
