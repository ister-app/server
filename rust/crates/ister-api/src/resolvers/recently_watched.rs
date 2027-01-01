//! The continue-watching list. It is not worked out here: an entry per show, movie, book and
//! podcast is kept up to date as the user plays, so this is one read of those entries plus
//! the loading of what they point at.

use std::collections::HashMap;

use ister_db::rows::{Book, Chapter, Episode, Game, Movie, PodcastEpisode};
use ister_domain::continue_watching::{self, DEFAULT_HISTORY_DAYS};
use serde_json::json;
use uuid::Uuid;

use super::support::video_browse::{allowed_libraries, may_access, parent_row, require_user};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("recentlyWatched", recently_watched)
        .field("RecentlyWatched", "episode", episode)
        .field("RecentlyWatched", "movie", movie)
        .field("RecentlyWatched", "chapter", chapter)
        .field("RecentlyWatched", "book", book)
        .field("RecentlyWatched", "game", game)
        .field("RecentlyWatched", "podcastEpisode", podcast_episode);
}

/// The library each kind of target of an entry is in, and the book of its chapter.
#[derive(sqlx::FromRow)]
struct Whereabouts {
    id: Uuid,
    episode_library: Option<Uuid>,
    movie_library: Option<Uuid>,
    chapter_book: Option<Uuid>,
    chapter_library: Option<Uuid>,
    book_library: Option<Uuid>,
    podcast_library: Option<Uuid>,
    game_library: Option<Uuid>,
}

/// The last thing played first. An entry whose media is gone, or is in a library the caller
/// may not see (any more), is left out.
async fn recently_watched(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let only: Option<Uuid> = call.opt("libraryId")?;
    let user = app.user(call.principal).await?;
    let history_days = app
        .config
        .parse_or("app.ister.server.continue-watching.history-days", "a number of days", DEFAULT_HISTORY_DAYS)
        .map_err(ApiError::internal)?;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let entries = continue_watching::entries_for(&mut connection, user.id, history_days).await?;
    let whereabouts: Vec<Whereabouts> = sqlx::query_as(
        "select cw.id, es.library_entity_id as episode_library, m.library_entity_id as movie_library,
                c.book_entity_id as chapter_book, cb.library_entity_id as chapter_library,
                b.library_entity_id as book_library, p.library_entity_id as podcast_library,
                g.library_entity_id as game_library
         from continue_watching cw
         left join episode_entity e on e.id = cw.episode_entity_id
         left join show_entity es on es.id = e.show_entity_id
         left join movie_entity m on m.id = cw.movie_entity_id
         left join chapter_entity c on c.id = cw.chapter_entity_id
         left join book_entity cb on cb.id = c.book_entity_id
         left join book_entity b on b.id = cw.book_entity_id
         left join podcast_episode_entity pe on pe.id = cw.podcast_episode_entity_id
         left join podcast_entity p on p.id = pe.podcast_entity_id
         left join game_entity g on g.id = cw.game_entity_id
         where cw.id = any($1)",
    )
    .bind(entries.iter().map(|entry| entry.id).collect::<Vec<_>>())
    .fetch_all(&mut *connection)
    .await?;
    drop(connection);
    let whereabouts: HashMap<Uuid, Whereabouts> = whereabouts.into_iter().map(|found| (found.id, found)).collect();
    let allowed = allowed_libraries(app, principal).await?;

    let mut list = Vec::new();
    for entry in &entries {
        let Some(found) = whereabouts.get(&entry.id) else { continue };
        // What the entry resumes with, per kind: the library it is in and the ids a client gets.
        let (library, episode, movie, chapter, book, podcast_episode, game) = match entry.entry_type.as_str() {
            "EPISODE" => (found.episode_library, entry.episode_entity_id, None, None, None, None, None),
            "MOVIE" => (found.movie_library, None, entry.movie_entity_id, None, None, None, None),
            "CHAPTER" => (found.chapter_library, None, None, entry.chapter_entity_id, found.chapter_book, None, None),
            // One entry resumes reading (the book) and/or listening (the chapter); with only a
            // chapter the book is the chapter's, so that there is a title and a cover.
            "BOOK" => (
                found.book_library.or(found.chapter_library),
                None,
                None,
                entry.chapter_entity_id,
                entry.book_entity_id.or(found.chapter_book),
                None,
                None,
            ),
            // The book of a comic series' entry is the volume to go on with.
            "COMIC" if entry.book_entity_id.is_some() => {
                (found.book_library, None, None, None, entry.book_entity_id, None, None)
            }
            "PODCAST_EPISODE" => (found.podcast_library, None, None, None, None, entry.podcast_episode_entity_id, None),
            "GAME" => (found.game_library, None, None, None, None, None, entry.game_entity_id),
            _ => continue,
        };
        if !may_access(&allowed, library) || only.is_some_and(|only| library != Some(only)) {
            continue;
        }
        list.push(json!({
            "type": entry.entry_type,
            "episodeId": episode,
            "movieId": movie,
            "chapterId": chapter,
            "bookId": book,
            "podcastEpisodeId": podcast_episode,
            "gameId": game,
        }));
    }
    Ok(Json::Array(list))
}

async fn episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Episode>(&call, Episode::TABLE, Episode::COLUMNS, "episodeId").await
}

async fn movie(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Movie>(&call, Movie::TABLE, Movie::COLUMNS, "movieId").await
}

async fn chapter(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Chapter>(&call, Chapter::TABLE, Chapter::COLUMNS, "chapterId").await
}

async fn book(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Book>(&call, Book::TABLE, Book::COLUMNS, "bookId").await
}

async fn game(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Game>(&call, Game::TABLE, Game::COLUMNS, "gameId").await
}

async fn podcast_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<PodcastEpisode>(&call, PodcastEpisode::TABLE, PodcastEpisode::COLUMNS, "podcastEpisodeId").await
}
