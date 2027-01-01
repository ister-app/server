//! Presence for what has no play queue: reading a book or a comic, playing a game. The
//! client reports under a session id of its own making, and the session shows in the same
//! now-playing list as playback.

use ister_db::rows::{Book, Game};
use ister_wire::enums::{ActivityKind, MediaType, PlayState};
use ister_wire::messages::PlaybackStatusData;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::support::playback_common::{Who, who};
use super::support::playback_session::{images_by, pick};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

/// A client draws the label; a stray long one must not weigh on every list of sessions.
/// Counted as UTF-16 units, as clients count.
const MAX_LABEL_LENGTH: usize = 80;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.mutation("reportActivity", report).mutation("endActivity", end);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    session_id: Uuid,
    media_type: MediaType,
    media_id: Uuid,
    media_file_id: Option<Uuid>,
    progress_fraction: Option<f64>,
    progress_label: Option<String>,
    play_state: Option<PlayState>,
    device_id: Option<Uuid>,
}

async fn report(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let report: Report = call.args_as()?;
    let kind = match report.media_type {
        MediaType::Book | MediaType::Comic => ActivityKind::Reading,
        MediaType::Game => ActivityKind::Game,
        other => {
            return Err(ApiError::bad_request(format!(
                "Not an activity media type: {} (playback sessions report through updatePlayQueue)",
                ister_playback::enums::name(&other)
            )));
        }
    };
    let app = call.state;
    // A session id belongs to whoever reported under it first.
    if app.status.sessions.find(report.session_id).is_some_and(|session| session.user_id != Some(who.user.id)) {
        return Err(ApiError::Forbidden);
    }
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let (title, artwork_image_id) = presentation(app, &mut connection, &who, report.media_type, report.media_id).await?;
    let device_name = app.playback.session_device_name(&mut connection, who.user.id, report.device_id).await?;
    drop(connection);
    let game = kind == ActivityKind::Game;
    app.publisher
        .playback(PlaybackStatusData {
            play_queue_id: Some(report.session_id),
            user_id: Some(who.user.id),
            user_external_id: Some(who.user.external_id.clone()),
            user_name: who.user.name.clone(),
            media_type: Some(report.media_type),
            media_id: Some(report.media_id),
            media_file_id: report.media_file_id,
            title: Some(title),
            artwork_image_id,
            progress_in_milliseconds: 0,
            play_state: report.play_state,
            control_allowed_user_ids: Some(Vec::new()),
            device_id: report.device_id,
            device_name,
            activity_kind: Some(kind),
            progress_fraction: report.progress_fraction.filter(|_| !game).map(|fraction| fraction.clamp(0.0, 1.0)),
            progress_label: report.progress_label.as_deref().filter(|_| !game).and_then(trim_label),
            ..PlaybackStatusData::default()
        })
        .await
        .map_err(ApiError::Internal)?;
    Ok(json!(true))
}

async fn end(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let session_id: Uuid = call.arg("sessionId")?;
    let app = call.state;
    // Gone already, or never seen by this node: nothing to drop.
    let Some(session) = app.status.sessions.find(session_id) else { return Ok(json!(true)) };
    if session.user_id != Some(who.user.id) {
        return Err(ApiError::Forbidden);
    }
    app.publisher.playback_ended(session_id, who.user.id).await.map_err(ApiError::Internal)?;
    Ok(json!(true))
}

/// Title and cover of what the session is about. Something in a library the caller may not
/// see is not found, like something that does not exist.
async fn presentation(
    app: &App,
    conn: &mut PgConnection,
    who: &Who,
    media_type: MediaType,
    media_id: Uuid,
) -> ApiResult<(String, Option<Uuid>)> {
    if media_type == MediaType::Game {
        let game: Option<Game> =
            sqlx::query_as(ister_db::sql(format!("select {} from game_entity where id = $1", Game::COLUMNS)))
                .bind(media_id)
                .fetch_optional(&mut *conn)
                .await?;
        let game = game.ok_or(ApiError::NotFound)?;
        if !app.library_access.can_access(conn, Some(game.library_entity_id), &who.domain).await? {
            return Err(ApiError::NotFound);
        }
        let images = images_by(conn, "game_entity_id", game.id).await?;
        return Ok((first_non_blank(game.title, game.name), pick(&images)));
    }
    let book: Option<Book> =
        sqlx::query_as(ister_db::sql(format!("select {} from book_entity where id = $1", Book::COLUMNS)))
            .bind(media_id)
            .fetch_optional(&mut *conn)
            .await?;
    let book = book.ok_or(ApiError::NotFound)?;
    if !app.library_access.can_access(conn, Some(book.library_entity_id), &who.domain).await? {
        return Err(ApiError::NotFound);
    }
    let mut images = images_by(conn, "book_entity_id", book.id).await?;
    if let (true, Some(series)) = (images.is_empty(), book.series_entity_id) {
        // A volume of a comic seldom has a cover of its own; that of its series stands in.
        images = images_by(conn, "series_entity_id", series).await?;
    }
    Ok((first_non_blank(book.title, book.name), pick(&images)))
}

fn first_non_blank(preferred: Option<String>, fallback: String) -> String {
    preferred.filter(|text| !text.trim().is_empty()).unwrap_or(fallback)
}

/// The label without the space around it, cut to its longest; `None` when nothing is left.
fn trim_label(label: &str) -> Option<String> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut units = 0;
    let kept: String = trimmed
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= MAX_LABEL_LENGTH
        })
        .collect();
    Some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_trimmed_and_cut() {
        assert_eq!(trim_label("  Chapter 3  ").as_deref(), Some("Chapter 3"));
        assert_eq!(trim_label("   "), None);
        assert_eq!(trim_label(&"x".repeat(200)).map(|label| label.len()), Some(80));
        assert_eq!(first_non_blank(Some(" ".into()), "Folder".into()), "Folder");
        assert_eq!(first_non_blank(Some("Title".into()), "Folder".into()), "Title");
    }
}
