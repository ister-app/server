//! The Discover view of a library: the library itself and the caller's own rankings of what
//! is in it. Every list is of the one library the caller already reached, so none of them
//! checks access again.

use ister_db::rows::{Album, Book, Movie, Podcast, Series, Show};
use uuid::Uuid;

use super::support::video_browse::{PageRequest, Row, require_user, rows_in_order, signed_in, visible_library};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::optional_entity;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("libraryById", library_by_id)
        .field("Library", "recentlyPlayedMovies", recently_played_movies)
        .field("Library", "mostPlayedMovies", most_played_movies)
        .field("Library", "highestRatedMovies", highest_rated_movies)
        .field("Library", "recentlyPlayedShows", recently_played_shows)
        .field("Library", "mostPlayedShows", most_played_shows)
        .field("Library", "highestRatedShows", highest_rated_shows)
        .field("Library", "recentlyPlayedAlbums", recently_played_albums)
        .field("Library", "mostPlayedAlbums", most_played_albums)
        .field("Library", "highestRatedAlbums", highest_rated_albums)
        .field("Library", "recentlyReadBooks", recently_read_books)
        .field("Library", "highestRatedBooks", highest_rated_books)
        .field("Library", "recentlyReadSeries", recently_read_series)
        .field("Library", "recentlyPlayedPodcasts", recently_played_podcasts)
        .field("Library", "mostPlayedPodcasts", most_played_podcasts)
        .field("Library", "highestRatedPodcasts", highest_rated_podcasts)
        .field("Library", "rankedMovies", ranked_movies)
        .field("Library", "rankedShows", ranked_shows)
        .field("Library", "rankedAlbums", ranked_albums)
        .field("Library", "rankedBooks", ranked_books)
        .field("Library", "rankedSeries", ranked_series)
        .field("Library", "rankedPodcasts", ranked_podcasts);
}

async fn library_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    optional_entity(visible_library(call.state, principal, call.arg("id")?).await?.as_ref())
}

/// What a library holds of one kind, and how the caller's plays and ratings reach it. In each
/// fragment `x` is the thing ranked, `$1` the library and `$2` the caller; in `played`, `ws`
/// carries the `id` and `date_updated` of a play, in `rated`, `r` is the rating.
struct Kind {
    table: &'static str,
    columns: &'static str,
    played: Option<&'static str>,
    /// Whether there is a ranking by the number of plays.
    counted: bool,
    rated: Option<&'static str>,
}

/// A play row is made the moment playback starts, so only one that was finished or got past
/// two minutes counts: a start that was abandoned says nothing.
const MOVIES: Kind = Kind {
    table: Movie::TABLE,
    columns: Movie::COLUMNS,
    played: Some(
        "from movie_entity x
         join watch_status_entity ws on ws.movie_entity_id = x.id
         join user_entity u on u.id = ws.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1 and (ws.watched or ws.progress_in_milliseconds >= 120000)",
    ),
    counted: true,
    rated: Some(
        "from movie_entity x
         join rating_entity r on r.movie_entity_id = x.id
         join user_entity u on u.id = r.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
};

/// A show is played through its episodes.
const SHOWS: Kind = Kind {
    table: Show::TABLE,
    columns: Show::COLUMNS,
    played: Some(
        "from show_entity x
         join episode_entity e on e.show_entity_id = x.id
         join watch_status_entity ws on ws.episode_entity_id = e.id
         join user_entity u on u.id = ws.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1 and (ws.watched or ws.progress_in_milliseconds >= 120000)",
    ),
    counted: true,
    rated: Some(
        "from show_entity x
         join rating_entity r on r.show_entity_id = x.id
         join user_entity u on u.id = r.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
};

/// An album is played through its tracks, and every start of a track counts.
const ALBUMS: Kind = Kind {
    table: Album::TABLE,
    columns: Album::COLUMNS,
    played: Some(
        "from album_entity x
         join track_entity t on t.album_entity_id = x.id
         join watch_status_entity ws on ws.track_entity_id = t.id
         join user_entity u on u.id = ws.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
    counted: true,
    rated: Some(
        "from album_entity x
         join rating_entity r on r.album_entity_id = x.id
         join user_entity u on u.id = r.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
};

/// A book is read (its own row) or listened to (the rows of its chapters); both count. Two
/// branches rather than one join with an `or`, so that each can use its own partial index.
const BOOKS: Kind = Kind {
    table: Book::TABLE,
    columns: Book::COLUMNS,
    played: Some(
        "from book_entity x
         join (
             select w.book_entity_id as book_id, w.date_updated
             from watch_status_entity w
             join user_entity u on u.id = w.user_entity_id and u.external_id = $2
             where w.book_entity_id is not null
             union all
             select c.book_entity_id, w.date_updated
             from watch_status_entity w
             join user_entity u on u.id = w.user_entity_id and u.external_id = $2
             join chapter_entity c on c.id = w.chapter_entity_id
         ) ws on ws.book_id = x.id
         where x.library_entity_id = $1",
    ),
    counted: false,
    rated: Some(
        "from book_entity x
         join rating_entity r on r.book_entity_id = x.id
         join user_entity u on u.id = r.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
};

/// A comic series is read through its volumes.
const SERIES: Kind = Kind {
    table: Series::TABLE,
    columns: Series::COLUMNS,
    played: Some(
        "from series_entity x
         join book_entity b on b.series_entity_id = x.id
         join watch_status_entity ws on ws.book_entity_id = b.id
         join user_entity u on u.id = ws.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1",
    ),
    counted: false,
    rated: None,
};

/// Only podcasts still subscribed to.
const PODCASTS: Kind = Kind {
    table: Podcast::TABLE,
    columns: Podcast::COLUMNS,
    played: Some(
        "from podcast_entity x
         join podcast_episode_entity pe on pe.podcast_entity_id = x.id
         join watch_status_entity ws on ws.podcast_episode_entity_id = pe.id
         join user_entity u on u.id = ws.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1 and x.active
           and (ws.watched or ws.progress_in_milliseconds >= 120000)",
    ),
    counted: true,
    rated: Some(
        "from podcast_entity x
         join rating_entity r on r.podcast_entity_id = x.id
         join user_entity u on u.id = r.user_entity_id and u.external_id = $2
         where x.library_entity_id = $1 and x.active",
    ),
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ranking {
    /// The last play first.
    RecentlyPlayed,
    /// The most plays first, the last play deciding between equals.
    MostPlayed,
    /// The highest rating first, the last one given deciding between equals.
    HighestRated,
}

impl Kind {
    /// The query of the ids (`$3` limit, `$4` offset) and the one that counts them all; `None`
    /// for a ranking this kind does not have.
    fn queries(&self, ranking: Ranking) -> Option<(String, String)> {
        let (from, order) = match ranking {
            Ranking::RecentlyPlayed => (self.played?, "group by x.id order by max(ws.date_updated) desc, x.id"),
            Ranking::MostPlayed => {
                (self.played?, "group by x.id order by count(ws.id) desc, max(ws.date_updated) desc, x.id")
            }
            Ranking::HighestRated => (self.rated?, "order by r.value desc, r.date_updated desc, x.id"),
        };
        Some((format!("select x.id {from} {order} limit $3 offset $4"), format!("select count(distinct x.id) {from}")))
    }
}

async fn ids(call: &Call<'_, App>, sql: String, limit: i64, offset: i64) -> ApiResult<Vec<Uuid>> {
    let principal = signed_in(call)?;
    let library: Uuid = call.parent_field("id")?;
    Ok(sqlx::query_scalar(ister_db::sql(sql))
        .bind(library)
        .bind(&principal.subject)
        .bind(limit)
        .bind(offset)
        .fetch_all(&call.state.pool)
        .await?)
}

/// The top of a ranking, for a row of the Discover view.
async fn top<T: Row>(call: Call<'_, App>, kind: &Kind, ranking: Ranking) -> ApiResult<Json> {
    let limit = call.opt::<i64>("limit")?.unwrap_or(15).clamp(1, 50);
    let (sql, _) = kind
        .queries(ranking)
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("{} has no such ranking", kind.table)))?;
    let ids = ids(&call, sql, limit, 0).await?;
    rows_in_order::<T>(&call.state.pool, kind.table, kind.columns, &ids).await
}

/// A ranking a page at a time. Recently added is a ranking of an artist's tracks only, and a
/// kind without plays or ratings has no ranking by them: those are empty pages.
async fn ranked<T: Row>(call: Call<'_, App>, kind: &Kind) -> ApiResult<Json> {
    let principal = signed_in(&call)?;
    let page = PageRequest::of(&call, 15, 50)?;
    let ranking = match call.arg::<String>("kind")?.as_str() {
        "RECENTLY_PLAYED" => Some(Ranking::RecentlyPlayed),
        "MOST_PLAYED" if kind.counted => Some(Ranking::MostPlayed),
        "HIGHEST_RATED" => Some(Ranking::HighestRated),
        "MOST_PLAYED" | "RECENTLY_ADDED" => None,
        _ => return Err(ApiError::bad_request("Invalid argument")),
    };
    let Some((sql, count)) = ranking.and_then(|ranking| kind.queries(ranking)) else { return Ok(page.empty()) };
    let library: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let ids = ids(&call, sql, page.size, page.offset()).await?;
    let content = rows_in_order::<T>(pool, kind.table, kind.columns, &ids).await?;
    let total: i64 =
        sqlx::query_scalar(ister_db::sql(count)).bind(library).bind(&principal.subject).fetch_one(pool).await?;
    // A page that holds rows says at least that many exist, whatever was counted a moment later.
    let held = content.as_array().map_or(0, |rows| rows.len() as i64);
    let total = if held > 0 { total.max(page.offset() + held) } else { total };
    Ok(page.json(content, total))
}

async fn recently_played_movies(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Movie>(call, &MOVIES, Ranking::RecentlyPlayed).await
}

async fn most_played_movies(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Movie>(call, &MOVIES, Ranking::MostPlayed).await
}

async fn highest_rated_movies(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Movie>(call, &MOVIES, Ranking::HighestRated).await
}

async fn recently_played_shows(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Show>(call, &SHOWS, Ranking::RecentlyPlayed).await
}

async fn most_played_shows(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Show>(call, &SHOWS, Ranking::MostPlayed).await
}

async fn highest_rated_shows(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Show>(call, &SHOWS, Ranking::HighestRated).await
}

async fn recently_played_albums(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Album>(call, &ALBUMS, Ranking::RecentlyPlayed).await
}

async fn most_played_albums(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Album>(call, &ALBUMS, Ranking::MostPlayed).await
}

async fn highest_rated_albums(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Album>(call, &ALBUMS, Ranking::HighestRated).await
}

async fn recently_read_books(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Book>(call, &BOOKS, Ranking::RecentlyPlayed).await
}

async fn highest_rated_books(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Book>(call, &BOOKS, Ranking::HighestRated).await
}

async fn recently_read_series(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Series>(call, &SERIES, Ranking::RecentlyPlayed).await
}

async fn recently_played_podcasts(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Podcast>(call, &PODCASTS, Ranking::RecentlyPlayed).await
}

async fn most_played_podcasts(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Podcast>(call, &PODCASTS, Ranking::MostPlayed).await
}

async fn highest_rated_podcasts(call: Call<'_, App>) -> ApiResult<Json> {
    top::<Podcast>(call, &PODCASTS, Ranking::HighestRated).await
}

async fn ranked_movies(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Movie>(call, &MOVIES).await
}

async fn ranked_shows(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Show>(call, &SHOWS).await
}

async fn ranked_albums(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Album>(call, &ALBUMS).await
}

async fn ranked_books(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Book>(call, &BOOKS).await
}

async fn ranked_series(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Series>(call, &SERIES).await
}

async fn ranked_podcasts(call: Call<'_, App>) -> ApiResult<Json> {
    ranked::<Podcast>(call, &PODCASTS).await
}
