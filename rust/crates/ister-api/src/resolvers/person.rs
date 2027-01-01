//! Persons: artists, authors and actors in one. The overview of a library, one person, and
//! what a person made or played in.

use std::collections::HashMap;

use ister_db::rows::{Album, Book, Credit, Image, Metadata, Person, Track};
use ister_domain::library_access::Allowed;
use serde_json::json;
use uuid::Uuid;

use super::support::video_browse::{
    self as browse, PageRequest, Sorting, allowed_libraries, ascending, children,
    may_access, prefixed, require_user, rows_in_order, signed_in,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("personById", person_by_id)
        .query("persons", persons)
        .field("Person", "albums", albums)
        .field("Person", "books", books)
        .field("Person", "metadata", metadata)
        .field("Person", "credits", credits)
        .field("Person", "topPlayedTracks", top_played_tracks)
        .field("Person", "recentlyPlayedTracks", recently_played_tracks)
        .field("Person", "topRatedTracks", top_rated_tracks)
        .field("Person", "recentlyAddedTracks", recently_added_tracks)
        .field("Person", "images", images);
}

/// A credit whose movie, show or episode is in one of the libraries of `$2`; `c` is the credit.
const CREDIT_IN_LIBRARIES: &str = "
    left join movie_entity m on m.id = c.movie_entity_id
    left join show_entity s on s.id = c.show_entity_id
    left join episode_entity e on e.id = c.episode_entity_id
    left join show_entity es on es.id = e.show_entity_id
    where (m.library_entity_id = any($2) or s.library_entity_id = any($2) or es.library_entity_id = any($2))";

/// A person of a library is seen by whoever sees the library. A cast member has no library
/// and is seen by whoever may see something they play in.
async fn person_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let pool = &call.state.pool;
    let Some(person) = sqlx::query_as::<_, Person>(ister_db::sql(format!(
        "select {} from person_entity where id = $1",
        Person::COLUMNS
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Json::Null);
    };
    let allowed = allowed_libraries(call.state, principal).await?;
    let visible = match (person.library_entity_id, &allowed) {
        (Some(library), _) => may_access(&allowed, Some(library)),
        (None, None) => true,
        (None, Some(libraries)) if libraries.is_empty() => false,
        (None, Some(libraries)) => {
            sqlx::query_scalar(ister_db::sql(format!(
                "select exists (select 1 from credit_entity c {CREDIT_IN_LIBRARIES} and c.person_entity_id = $1)"
            )))
            .bind(id)
            .bind(libraries.iter().copied().collect::<Vec<_>>())
            .fetch_one(pool)
            .await?
        }
    };
    if visible { entity(&person) } else { Ok(Json::Null) }
}

/// By name unless asked otherwise. A person of a music library who owns no album is left out:
/// a guest on a track has nothing of their own to show in an overview of artists.
async fn persons(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let page = PageRequest::of(&call, 10, browse::MAX_PAGE_SIZE)?;
    let sorting = Sorting::of(&call, Sorting::Name)?;
    let ascending = ascending(&call, true)?;
    if let Some(filtered) = browse::filtered_page::<Person>(&call, principal, sorting, ascending, page).await? {
        return Ok(filtered);
    }
    let order = match sorting {
        Sorting::Name => "p.name",
        Sorting::DateCreated => "p.date_created",
        Sorting::ReleaseYear => return Err(ApiError::internal(anyhow::anyhow!("a person has no release year"))),
    };
    let direction = if ascending { "asc" } else { "desc" };
    let allowed = allowed_libraries(call.state, principal).await?;
    let Ok(libraries) = browse::scope(&allowed, call.opt("libraryId")?) else { return Ok(page.empty()) };
    let from = "from person_entity p left join library_entity l on l.id = p.library_entity_id
        where ($1::uuid[] is null or l.id = any($1))
          and (l.id is null or l.library_type <> 'MUSIC'
               or exists (select 1 from album_entity a where a.person_entity_id = p.id))";
    let pool = &call.state.pool;
    let rows: Vec<Person> = sqlx::query_as(ister_db::sql(format!(
        "select {} {from} order by {order} {direction}, p.id limit $2 offset $3",
        prefixed(Person::COLUMNS, "p")
    )))
    .bind(&libraries)
    .bind(page.size)
    .bind(page.offset())
    .fetch_all(pool)
    .await?;
    let total: i64 =
        sqlx::query_scalar(ister_db::sql(format!("select count(*) {from}"))).bind(&libraries).fetch_one(pool).await?;
    Ok(page.json(entities(&rows)?, total))
}

async fn albums(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from album_entity where person_entity_id = any($1) order by name, id", Album::COLUMNS);
    children::<Album>(&call, "Person.albums", sql, None, |row| Some(row.person_entity_id)).await
}

async fn books(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from book_entity where person_entity_id = any($1) order by id", Book::COLUMNS);
    children::<Book>(&call, "Person.books", sql, None, |row| row.person_entity_id).await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from metadata_entity where person_entity_id = any($1) order by id", Metadata::COLUMNS);
    children::<Metadata>(&call, "Person.metadata", sql, None, |row| row.person_entity_id).await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from image_entity where person_entity_id = any($1) order by id", Image::COLUMNS);
    children::<Image>(&call, "Person.images", sql, None, |row| row.person_entity_id).await
}

/// What the person played in, as billed, as far as the caller may see the libraries it is in.
async fn credits(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = signed_in(&call)?;
    let person: Uuid = call.parent_field("id")?;
    let allowed = allowed_libraries(call.state, principal).await?;
    if allowed.as_ref().is_some_and(|libraries| libraries.is_empty()) {
        return Ok(json!([]));
    }
    let pool = &call.state.pool;
    let list = call
        .batch
        .load("Person.credits", person, |persons| async move {
            let columns = prefixed(Credit::COLUMNS, "c");
            let rows: Vec<Credit> = match allowed {
                None => {
                    sqlx::query_as(ister_db::sql(format!(
                        "select {columns} from credit_entity c where c.person_entity_id = any($1)
                         order by c.cast_order asc nulls last, c.id"
                    )))
                    .bind(persons)
                    .fetch_all(pool)
                    .await?
                }
                Some(libraries) => {
                    sqlx::query_as(ister_db::sql(format!(
                        "select {columns} from credit_entity c {CREDIT_IN_LIBRARIES}
                         and c.person_entity_id = any($1) order by c.cast_order asc nulls last, c.id"
                    )))
                    .bind(persons)
                    .bind(libraries.into_iter().collect::<Vec<_>>())
                    .fetch_all(pool)
                    .await?
                }
            };
            let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in &rows {
                lists.entry(row.person_entity_id).or_default().push(entity(row)?);
            }
            Ok(lists.into_iter().map(|(person, list)| (person, Json::Array(list))).collect())
        })
        .await?;
    Ok(if list.is_null() { json!([]) } else { list })
}

/// The tracks of an artist: credited on the track, as the artist of its album, or as a guest.
/// `$1` is the artist, `$2` the libraries (null is all of them).
const TRACKS_OF_ARTIST: &str = "
    (t.person_entity_id = $1 or a.person_entity_id = $1
     or exists (select 1 from track_credit_entity tc where tc.track_entity_id = t.id and tc.person_entity_id = $1))
    and ($2::uuid[] is null or a.library_entity_id = any($2))";

/// A ranking of an artist's tracks for the caller.
#[derive(Clone, Copy)]
enum TrackRanking {
    TopPlayed,
    RecentlyPlayed,
    TopRated,
    RecentlyAdded,
}

impl TrackRanking {
    /// `$3` is the limit; `$4` the caller where the ranking is theirs.
    fn sql(self) -> String {
        let from = "select t.id from track_entity t join album_entity a on t.album_entity_id = a.id";
        let plays = "join watch_status_entity ws on ws.track_entity_id = t.id and ws.date_created <= now()
             join user_entity u on u.id = ws.user_entity_id and u.external_id = $4";
        match self {
            Self::TopPlayed => format!(
                "{from} {plays} where {TRACKS_OF_ARTIST} group by t.id
                 order by count(ws.id) desc, max(ws.date_updated) desc, t.id limit $3"
            ),
            Self::RecentlyPlayed => format!(
                "{from} {plays} where {TRACKS_OF_ARTIST} group by t.id order by max(ws.date_updated) desc, t.id limit $3"
            ),
            Self::TopRated => format!(
                "{from} join rating_entity r on r.track_entity_id = t.id
                 join user_entity u on u.id = r.user_entity_id and u.external_id = $4
                 where {TRACKS_OF_ARTIST} order by r.value desc, r.date_updated desc, t.id limit $3"
            ),
            Self::RecentlyAdded => format!(
                "{from} where {TRACKS_OF_ARTIST} and t.date_created <= now() order by t.date_created desc, t.id limit $3"
            ),
        }
    }

    fn is_the_callers(self) -> bool {
        !matches!(self, Self::RecentlyAdded)
    }
}

/// Asked for on the page of one artist, so every artist fetches their own.
async fn ranked_tracks(call: Call<'_, App>, ranking: TrackRanking) -> ApiResult<Json> {
    let principal = signed_in(&call)?;
    let person: Uuid = call.parent_field("id")?;
    let limit = call.opt::<i64>("limit")?.unwrap_or(10).clamp(1, 50);
    let allowed: Allowed = allowed_libraries(call.state, principal).await?;
    if allowed.as_ref().is_some_and(|libraries| libraries.is_empty()) {
        return Ok(json!([]));
    }
    let libraries: Option<Vec<Uuid>> = allowed.map(|libraries| libraries.into_iter().collect());
    let pool = &call.state.pool;
    let mut query = sqlx::query_scalar(ister_db::sql(ranking.sql())).bind(person).bind(libraries).bind(limit);
    if ranking.is_the_callers() {
        query = query.bind(&principal.subject);
    }
    let ids: Vec<Uuid> = query.fetch_all(pool).await?;
    rows_in_order::<Track>(pool, Track::TABLE, Track::COLUMNS, &ids).await
}

async fn top_played_tracks(call: Call<'_, App>) -> ApiResult<Json> {
    ranked_tracks(call, TrackRanking::TopPlayed).await
}

async fn recently_played_tracks(call: Call<'_, App>) -> ApiResult<Json> {
    ranked_tracks(call, TrackRanking::RecentlyPlayed).await
}

async fn top_rated_tracks(call: Call<'_, App>) -> ApiResult<Json> {
    ranked_tracks(call, TrackRanking::TopRated).await
}

async fn recently_added_tracks(call: Call<'_, App>) -> ApiResult<Json> {
    ranked_tracks(call, TrackRanking::RecentlyAdded).await
}
