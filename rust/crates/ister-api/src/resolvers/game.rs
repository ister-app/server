//! Games: browsing, how a client starts one, where it keeps its saves, and what the caller
//! played, saved and unlocked. The files themselves, the save archives and the icons of
//! achievements travel over REST.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ister_db::rows::{Game, GameAchievement, GameSave, Image, Library, WatchStatus};
use ister_domain::{continue_watching, users, watch_status};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use super::support::media_common::{
    self as common, Browse, browse, children, domain_error, empty_page, find, load_images, load_metadata,
    load_parent_row, may_see, optional, or_empty, page_args, parent_instant, prefixed, require_user, scope, signed_in,
    sort_args, sort_column,
};
use super::support::media_games::{self as games, PLATFORMS, SavePath};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::time::instant;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("gameById", game_by_id)
        .query("games", games)
        .query("gamePlatforms", game_platforms)
        .query("recentAchievements", recent_achievements)
        .mutation("recordGamePlayed", record_game_played)
        .mutation("updateGameSavePaths", update_save_paths)
        .mutation("restoreGameSave", restore_save)
        .mutation("deleteGameSave", delete_save)
        .field("Game", "title", title)
        .field("Game", "steamAppId", steam_app_id)
        .field("Game", "version", version)
        .field("Game", "steamBuildId", steam_build_id)
        .field("Game", "updatedAt", updated_at)
        .field("Game", "sizeBytes", size_bytes)
        .field("Game", "launcher", launcher)
        .field("Game", "savePaths", save_paths)
        .field("Game", "savePathSource", save_path_source)
        .field("Game", "savePathOverride", save_path_override)
        .field("Game", "library", library)
        .field("Game", "images", images)
        .field("Game", "metadata", metadata)
        .field("Game", "lastPlayed", last_played)
        .field("Game", "playTimeMs", play_time)
        .field("Game", "saves", saves)
        .field("Game", "achievements", achievements)
        .field("GameSave", "createdAt", save_created_at)
        .field("GameSave", "sizeBytes", size_bytes)
        .field("GameAchievement", "icon", achievement_icon)
        .field("GameAchievement", "game", achievement_game);
}

/// The game, when it exists and the caller may see its library.
async fn visible_game(call: &Call<'_, App>, id: Uuid) -> ApiResult<Option<Game>> {
    let principal = require_user(call)?;
    let Some(game) = find::<Game>(&call.state.pool, id).await? else { return Ok(None) };
    let allowed = common::allowed(call.state, principal).await?;
    Ok(may_see(&allowed, game.library_entity_id).then_some(game))
}

async fn game_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    optional(visible_game(&call, call.arg("id")?).await?.as_ref())
}

async fn games(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let paging = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let platform: Option<String> = call.opt("platform")?;
    let allowed = common::allowed(app, principal).await?;
    let Some(libraries) = scope(&allowed, call.opt("libraryId")?) else { return Ok(empty_page(paging.0, paging.1)) };
    let mut request = Browse::new(libraries, sort_column(sorting), ascending, paging);
    request.text = platform.map(|platform| ("platform", platform));
    browse::<Game>(&app.pool, request).await
}

async fn game_platforms(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    Ok(PLATFORMS.iter().map(|platform| platform.info()).collect())
}

/// An achievement as a client reads it: what it is, and when the caller unlocked it.
fn achievement(definition: &GameAchievement, unlocked_at: Option<DateTime<Utc>>) -> ApiResult<Json> {
    let mut json = entity(definition)?;
    if let Json::Object(fields) = &mut json {
        fields.insert("unlockedAt".to_string(), json!(unlocked_at.map(instant)));
    }
    Ok(json)
}

/// What the caller unlocked last, in games they may still see.
async fn recent_achievements(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let limit = call.opt::<i64>("limit")?.unwrap_or(20).clamp(1, 100);
    let user = app.user(Some(principal)).await?;
    let rows = sqlx::query(ister_db::sql(format!(
        "select u.unlocked_at, g.library_entity_id as of_library, {}
         from user_game_achievement_entity u
         join game_achievement_entity a on a.id = u.game_achievement_entity_id
         join game_entity g on g.id = a.game_entity_id
         where u.user_entity_id = $1 order by u.unlocked_at desc limit $2",
        prefixed("a", GameAchievement::COLUMNS)
    )))
    .bind(user.id)
    .bind(limit)
    .fetch_all(&app.pool)
    .await?;
    let allowed = common::allowed(app, principal).await?;
    let mut recent = Vec::new();
    for row in rows {
        if may_see(&allowed, sqlx::Row::try_get(&row, "of_library")?) {
            recent.push(achievement(&GameAchievement::from_row(&row)?, Some(sqlx::Row::try_get(&row, "unlocked_at")?))?);
        }
    }
    Ok(Json::Array(recent))
}

/// Adds a session to the caller's play time of a game and makes now the moment it was last
/// played.
async fn record_game_played(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let duration: i64 = call.arg("durationMs")?;
    let game = visible_game(&call, call.arg("gameId")?).await?.ok_or(ApiError::NotFound)?;
    let mut transaction = app.pool.begin().await?;
    let user = users::get_or_create(&mut transaction, &app::caller(principal)).await.map_err(domain_error)?;
    let status = watch_status::get_or_create_for_game(&mut transaction, user.id, game.id).await?;
    let saved: WatchStatus = sqlx::query_as(ister_db::sql(format!(
        "update watch_status_entity
         set play_time_ms = play_time_ms + $2, progress_in_milliseconds = play_time_ms + $2, date_updated = $3
         where id = $1 returning {}",
        WatchStatus::COLUMNS
    )))
    .bind(status.id)
    .bind(duration.max(0))
    .bind(Utc::now())
    .fetch_one(&mut *transaction)
    .await?;
    continue_watching::on_watch_status_changed(&mut transaction, &saved).await?;
    transaction.commit().await?;
    entity(&saved)
}

/// The admin's own save locations of a game, which go before what the manifest says; an
/// empty list takes them away again.
async fn update_save_paths(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let paths: Vec<String> = call.arg("savePaths")?;
    let cleaned: Vec<SavePath> = paths
        .iter()
        .map(|path| path.trim())
        .filter(|path| !path.is_empty())
        .map(|path| SavePath { path: path.to_string(), os: None })
        .collect();
    let column = (!cleaned.is_empty()).then(|| games::save_paths_column(&cleaned));
    let game: Option<Game> = sqlx::query_as(ister_db::sql(format!(
        "update game_entity set save_paths = $2,
           date_updated = case when save_paths is distinct from $2 then $3 else date_updated end
         where id = $1 returning {}",
        Game::COLUMNS
    )))
    .bind(call.arg::<Uuid>("gameId")?)
    .bind(column)
    .bind(Utc::now())
    .fetch_optional(&call.state.pool)
    .await?;
    entity(&game.ok_or(ApiError::NotFound)?)
}

/// The save cloud of this server, which is where the files of the libraries are.
fn save_cloud<'a>(call: &Call<'a, App>) -> ApiResult<&'a ister_files::FilesDeps> {
    let files = call.state.files.as_deref();
    files.ok_or_else(|| ApiError::internal(anyhow::anyhow!("this server has no files to keep saves with")))
}

/// A failure of the save cloud as a client of the API reads it.
fn save_error(error: ister_files::FilesError) -> ApiError {
    match error {
        ister_files::FilesError::NotFound => ApiError::NotFound,
        ister_files::FilesError::BadRequest(message) => ApiError::BadRequest(message),
        other => ApiError::internal(other),
    }
}

/// Copies an older snapshot of the caller to a new head version, so that the history stays
/// linear; what the new head is.
async fn restore_save(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let deps = save_cloud(&call)?;
    let version: i32 = call.arg("version")?;
    let game = visible_game(&call, call.arg("gameId")?).await?.ok_or(ApiError::NotFound)?;
    let user = call.state.user(Some(principal)).await?;
    let restored = ister_files::games::saves::restore(deps, user.id, game.id, version, None).await;
    entity(&restored.map_err(save_error)?)
}

/// Removes a snapshot of the caller with its archive; false when there is no such version.
async fn delete_save(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let deps = save_cloud(&call)?;
    let version: i32 = call.arg("version")?;
    let game = visible_game(&call, call.arg("gameId")?).await?.ok_or(ApiError::NotFound)?;
    let user = call.state.user(Some(principal)).await?;
    let Some(save) = ister_files::games::saves::version(&call.state.pool, user.id, game.id, version).await? else {
        return Ok(json!(false));
    };
    ister_files::games::saves::delete(deps, &save).await.map_err(save_error)?;
    Ok(json!(true))
}

/// What a provider or the game itself calls it, else the name of its folder.
async fn title(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(match call.parent_field::<Option<String>>("title")? {
        Some(title) if !title.trim().is_empty() => json!(title),
        _ => call.parent_field("name")?,
    })
}

async fn steam_app_id(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<i64>>("steamAppId")?.map(|id| id.to_string())))
}

async fn steam_build_id(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<i64>>("steamBuildId")?.map(|id| id.to_string())))
}

async fn version(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(games::version(
        call.parent_field("steamBuildId")?,
        call.parent_field("sizeBytes")?,
        call.parent_field("fileCount")?,
        call.parent_field("dateUpdated")?,
    )))
}

async fn updated_at(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "dateUpdated")
}

/// A size in bytes, of a game or of a save: a number with a fraction, as sizes are everywhere.
async fn size_bytes(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<i64>("sizeBytes")? as f64))
}

async fn launcher(call: Call<'_, App>) -> ApiResult<Json> {
    let name: String = call.parent_field("platform")?;
    let platform = games::platform(&name)
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("a game of the unknown platform {name}")))?;
    Ok(platform.launcher_hint())
}

fn paths_of(call: &Call<'_, App>, key: &str) -> ApiResult<Vec<SavePath>> {
    Ok(games::save_paths(call.parent_field::<Option<String>>(key)?.as_deref()))
}

fn paths_json(paths: &[SavePath]) -> Json {
    paths.iter().map(SavePath::json).collect()
}

/// The admin's locations when there are any, else those of the manifest.
async fn save_paths(call: Call<'_, App>) -> ApiResult<Json> {
    let own = paths_of(&call, "savePaths")?;
    Ok(paths_json(&if own.is_empty() { paths_of(&call, "manifestSavePaths")? } else { own }))
}

async fn save_path_source(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(if !paths_of(&call, "savePaths")?.is_empty() {
        "ADMIN"
    } else if paths_of(&call, "manifestSavePaths")?.is_empty() {
        "NONE"
    } else {
        "MANIFEST"
    }))
}

async fn save_path_override(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(paths_json(&paths_of(&call, "savePaths")?))
}

async fn library(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Library>(&call, "libraryEntityId").await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    load_images(&call, "Game.images", "game_entity_id").await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Game.metadata", "game_entity_id").await
}

/// The caller's one row per game, as `[lastPlayed, playTimeMs]`; null for a game never played.
async fn played(call: &Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let principal = signed_in(call)?;
    call.batch
        .load("Game.played", call.parent_field::<Uuid>("id")?, |ids| async move {
            let user = app.user(Some(principal)).await?;
            let rows: Vec<(Uuid, DateTime<Utc>, i64)> = sqlx::query_as(
                "select game_entity_id, date_updated, play_time_ms from watch_status_entity
                 where user_entity_id = $1 and game_entity_id = any($2) order by date_created desc, id desc",
            )
            .bind(user.id)
            .bind(&ids)
            .fetch_all(&app.pool)
            .await?;
            // The oldest row of a game, should there ever be two, is the one that counts.
            Ok(rows.into_iter().map(|(game, updated, time)| (game, json!([instant(updated), time as f64]))).collect())
        })
        .await
}

async fn last_played(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(played(&call).await?.get(0).cloned().unwrap_or(Json::Null))
}

async fn play_time(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(played(&call).await?.get(1).cloned().unwrap_or(json!(0.0)))
}

/// The caller's save snapshots of a game, the newest first.
async fn saves(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let principal = signed_in(&call)?;
    let loaded = call
        .batch
        .load("Game.saves", call.parent_field::<Uuid>("id")?, |ids| async move {
            let user = app.user(Some(principal)).await?;
            let rows: Vec<GameSave> = sqlx::query_as(ister_db::sql(format!(
                "select {} from game_save_entity where user_entity_id = $1 and game_entity_id = any($2)
                 order by version desc",
                GameSave::COLUMNS
            )))
            .bind(user.id)
            .bind(&ids)
            .fetch_all(&app.pool)
            .await?;
            let mut by_game: HashMap<Uuid, Vec<GameSave>> = HashMap::new();
            for save in rows {
                by_game.entry(save.game_entity_id).or_default().push(save);
            }
            by_game.into_iter().map(|(game, saves)| Ok((game, entities(&saves)?))).collect()
        })
        .await?;
    Ok(or_empty(loaded))
}

/// Every achievement of a game, with the moment the caller unlocked it where they did.
async fn achievements(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let principal = signed_in(&call)?;
    let summary = call
        .batch
        .load("Game.achievements", call.parent_field::<Uuid>("id")?, |ids| async move {
            let user = app.user(Some(principal)).await?;
            let definitions =
                children::<GameAchievement>(&app.pool, "game_entity_id", "sort_order asc, name asc, id asc", &ids)
                    .await?;
            let unlocked: HashMap<Uuid, DateTime<Utc>> = sqlx::query_as(
                "select u.game_achievement_entity_id, u.unlocked_at from user_game_achievement_entity u
                 join game_achievement_entity a on a.id = u.game_achievement_entity_id
                 where u.user_entity_id = $1 and a.game_entity_id = any($2)",
            )
            .bind(user.id)
            .bind(&ids)
            .fetch_all(&app.pool)
            .await?
            .into_iter()
            .collect();
            let mut summaries = HashMap::new();
            for (game, definitions) in definitions {
                let list = definitions
                    .iter()
                    .map(|definition| achievement(definition, unlocked.get(&definition.id).copied()))
                    .collect::<ApiResult<Vec<_>>>()?;
                let count = definitions.iter().filter(|definition| unlocked.contains_key(&definition.id)).count();
                summaries.insert(game, json!({"total": definitions.len(), "unlocked": count, "list": list}));
            }
            Ok(summaries)
        })
        .await?;
    Ok(if summary.is_null() { json!({"total": 0, "unlocked": 0, "list": []}) } else { summary })
}

async fn save_created_at(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "dateCreated")
}

async fn achievement_icon(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Image>(&call, "iconImageEntityId").await
}

async fn achievement_game(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Game>(&call, "gameEntityId").await
}
