//! Albums: one, a page of them, and what hangs off an album.

use ister_db::rows::{Album, Person, Track};
use uuid::Uuid;

use super::support::media_common::{
    self as common, Browse, browse, empty_page, find, load_children, load_images, load_metadata, load_parent_row,
    load_release_year, may_see, optional, page, page_args, parent_instant, require_user, scope, sort_args, sort_column,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entities;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("albumById", album_by_id)
        .query("albums", albums)
        .field("Album", "artist", artist)
        .field("Album", "releaseYear", release_year)
        .field("Album", "dateAdded", date_added)
        .field("Album", "tracks", tracks)
        .field("Album", "metadata", metadata)
        .field("Album", "images", images);
}

async fn album_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let Some(album) = find::<Album>(&call.state.pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, album.library_entity_id).then_some(&album))
}

async fn albums(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let paging = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let library_id: Option<Uuid> = call.opt("libraryId")?;
    if let Some(filtered) = common::filtered::<Album>(&call, principal, sorting, ascending, paging).await? {
        return Ok(filtered);
    }
    let allowed = common::allowed(app, principal).await?;
    let order = sort_column(sorting);
    // Albums the artist is credited on but does not own: compilations and guest appearances.
    if let Some(person) = call.opt::<Uuid>("appearsOnArtistId")? {
        let Some(libraries) = scope(&allowed, library_id) else { return Ok(empty_page(paging.0, paging.1)) };
        return appears_on(app, person, libraries, order, ascending, paging).await;
    }
    if let Some(artist) = call.opt::<Uuid>("artistId")? {
        if find::<Person>(&app.pool, artist).await?.is_none() {
            return Ok(empty_page(paging.0, paging.1));
        }
        // The albums of an artist come from every library the caller may see.
        let libraries = allowed.map(|ids| ids.into_iter().collect());
        let mut request = Browse::new(libraries, order, ascending, paging);
        request.person = Some(("person_entity_id", artist));
        return browse::<Album>(&app.pool, request).await;
    }
    let Some(libraries) = scope(&allowed, library_id) else { return Ok(empty_page(paging.0, paging.1)) };
    browse::<Album>(&app.pool, Browse::new(libraries, order, ascending, paging)).await
}

/// An `exists` and no join, so that an album with several tracks of the artist stays one row.
async fn appears_on(
    app: &App,
    person: Uuid,
    libraries: Option<Vec<Uuid>>,
    order: &'static str,
    ascending: bool,
    (number, size): (i64, i64),
) -> ApiResult<Json> {
    const APPEARS_ON: &str = "from album_entity a
        where a.person_entity_id <> $1
          and ($2::uuid[] is null or a.library_entity_id = any($2))
          and exists (select 1 from track_entity t where t.album_entity_id = a.id
                      and (t.person_entity_id = $1
                           or exists (select 1 from track_credit_entity c
                                      where c.track_entity_id = t.id and c.person_entity_id = $1)))";
    let direction = if ascending { "asc" } else { "desc" };
    let albums: Vec<Album> = sqlx::query_as(ister_db::sql(format!(
        "select {} {APPEARS_ON} order by a.{order} {direction}, a.id asc limit $3 offset $4",
        common::prefixed("a", Album::COLUMNS)
    )))
    .bind(person)
    .bind(&libraries)
    .bind(size)
    .bind(number * size)
    .fetch_all(&app.pool)
    .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!("select count(*) {APPEARS_ON}")))
        .bind(person)
        .bind(&libraries)
        .fetch_one(&app.pool)
        .await?;
    Ok(page(entities(&albums)?, total, number, size))
}

async fn artist(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Person>(&call, "personEntityId").await
}

/// The album's own year is only there when its folder carries a "(YYYY)"; for every other
/// album the year is in the metadata read from the tags or from MusicBrainz.
async fn release_year(call: Call<'_, App>) -> ApiResult<Json> {
    load_release_year(&call, "Album.releaseYear", "album_entity_id").await
}

async fn date_added(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "dateCreated")
}

async fn tracks(call: Call<'_, App>) -> ApiResult<Json> {
    load_children::<Track>(&call, "Album.tracks", "album_entity_id", "disc_number asc, number asc, id asc").await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Album.metadata", "album_entity_id").await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    load_images(&call, "Album.images", "album_entity_id").await
}
