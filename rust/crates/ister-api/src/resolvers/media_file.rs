//! What a file says about itself.

use std::collections::HashMap;

use ister_db::rows::MediaFileSegment;
use serde_json::json;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .field("MediaFile", "format", format)
        .field("MediaFile", "size", size)
        .field("MediaFile", "segments", segments);
}

/// The extension of the path in capitals, so that a client can pick a reader (epub, cbz, pdf)
/// without taking the path apart. Null for a path without one.
async fn format(call: Call<'_, App>) -> ApiResult<Json> {
    let path: String = call.parent_field("path")?;
    Ok(extension(&path).map_or(Json::Null, Json::String))
}

fn extension(path: &str) -> Option<String> {
    let dot = path.rfind('.')?;
    if dot == path.len() - 1 || path.rfind('/').is_some_and(|slash| slash > dot) {
        return None;
    }
    Some(path[dot + 1..].to_uppercase())
}

/// The schema has the size as a float: a file is larger than an `Int` can say.
async fn size(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<i64>("size")? as f64))
}

/// The intro and outro ranges found in the file; none until detection has run for it.
async fn segments(call: Call<'_, App>) -> ApiResult<Json> {
    let file: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let segments = call
        .batch
        .load("MediaFile.segments", file, |files| async move {
            let rows: Vec<MediaFileSegment> = sqlx::query_as(ister_db::sql(format!(
                "select {} from media_file_segment_entity where media_file_entity_id = any($1)
                 order by start_in_milliseconds, id",
                MediaFileSegment::COLUMNS
            )))
            .bind(files)
            .fetch_all(pool)
            .await?;
            let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in rows {
                lists.entry(row.media_file_entity_id).or_default().push(json!({
                    "id": row.id,
                    "type": row.r#type,
                    "startInMilliseconds": row.start_in_milliseconds as f64,
                    "endInMilliseconds": row.end_in_milliseconds as f64,
                    "episodeId": row.episode_entity_id,
                }));
            }
            Ok(lists.into_iter().map(|(file, list)| (file, Json::Array(list))).collect())
        })
        .await?;
    Ok(if segments.is_null() { json!([]) } else { segments })
}

#[cfg(test)]
mod tests {
    use super::extension;

    #[test]
    fn the_format_is_the_extension_in_capitals() {
        assert_eq!(extension("/books/Author/Book.epub").as_deref(), Some("EPUB"));
        assert_eq!(extension("s3://bucket/a/film.MkV").as_deref(), Some("MKV"));
        assert_eq!(extension("/comics/v1.0/volume"), None);
        assert_eq!(extension("/films/film."), None);
        assert_eq!(extension("/films/film"), None);
    }
}
