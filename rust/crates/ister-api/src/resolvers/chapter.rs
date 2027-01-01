//! The chapters of an audiobook.

use ister_db::rows::{Book, Chapter, Person};

use super::support::media_common::{
    self as common, find, load_media_files, load_metadata, load_parent_row, load_watch_statuses, may_see, optional,
    require_user,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("chapterById", chapter_by_id)
        .field("Chapter", "author", author)
        .field("Chapter", "book", book)
        .field("Chapter", "metadata", metadata)
        .field("Chapter", "mediaFile", media_file)
        .field("Chapter", "watchStatus", watch_status);
}

async fn chapter_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let pool = &call.state.pool;
    let Some(chapter) = find::<Chapter>(pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let Some(book) = find::<Book>(pool, chapter.book_entity_id).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, book.library_entity_id).then_some(&chapter))
}

async fn author(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Person>(&call, "personEntityId").await
}

async fn book(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Book>(&call, "bookEntityId").await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Chapter.metadata", "chapter_entity_id").await
}

async fn media_file(call: Call<'_, App>) -> ApiResult<Json> {
    load_media_files(&call, "Chapter.mediaFile", "chapter_entity_id").await
}

async fn watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    load_watch_statuses(&call, "Chapter.watchStatus", "chapter_entity_id").await
}
