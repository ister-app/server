//! Who may see and who may steer the caller's sessions: the defaults of the account with an
//! allowlist for each, and an override of the steering for one session.

use std::collections::HashSet;

use chrono::Utc;
use ister_playback::enums::{SharingCapability, SharingScope};
use ister_playback::sharing::OwnerSharing;
use ister_wire::enums::RemoteControlScope;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::support::playback_common::{name, playback_error, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("playbackSharingSettings", settings)
        .query("shareableUsers", shareable_users)
        .mutation("updatePlaybackSharingSettings", update_settings)
        .mutation("setSessionSharing", set_session_sharing);
}

/// The allowlists in a fixed order; the tables keep none.
fn settings_json(sharing: &OwnerSharing) -> Json {
    let sorted = |ids: &HashSet<Uuid>| {
        let mut ids: Vec<Uuid> = ids.iter().copied().collect();
        ids.sort();
        ids
    };
    json!({
        "nowPlayingScope": sharing.now_playing_scope,
        "controlScope": sharing.control_scope,
        "nowPlayingAllowedUserIds": sorted(&sharing.view_allowed),
        "controlAllowedUserIds": sorted(&sharing.control_allowed),
    })
}

async fn settings(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    Ok(settings_json(&app.sharing.for_owner(&mut connection, who.user.id).await.map_err(playback_error)?))
}

/// Everybody but the caller, by id and name only.
async fn shareable_users(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let mut connection = call.state.pool.acquire().await.map_err(ApiError::internal)?;
    let users = ister_domain::users::all(&mut connection).await?;
    Ok(users
        .iter()
        .filter(|user| user.id != who.user.id)
        .map(|user| json!({"id": user.id, "name": user.name}))
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsInput {
    now_playing_scope: SharingScope,
    control_scope: RemoteControlScope,
    now_playing_allowed_user_ids: Option<Vec<Uuid>>,
    control_allowed_user_ids: Option<Vec<Uuid>>,
}

async fn update_settings(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let input: SettingsInput = call.arg("input")?;
    let app = call.state;
    let owner = who.user.id;
    let mut tx = app.pool.begin().await?;
    let now = Utc::now();
    let stored: Option<(Uuid, String, String)> = sqlx::query_as(
        "select id, now_playing_scope, control_scope from user_sharing_settings where user_entity_id = $1",
    )
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?;
    let (now_playing_scope, control_scope) = (name(&input.now_playing_scope), name(&input.control_scope));
    match stored {
        Some((_, now_playing, control)) if now_playing == now_playing_scope && control == control_scope => {}
        Some((id, _, _)) => {
            sqlx::query(
                "update user_sharing_settings set now_playing_scope = $2, control_scope = $3, date_updated = $4
                 where id = $1",
            )
            .bind(id)
            .bind(&now_playing_scope)
            .bind(&control_scope)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query(
                "insert into user_sharing_settings
                   (id, date_created, date_updated, user_entity_id, now_playing_scope, control_scope)
                 values ($1, $2, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(owner)
            .bind(&now_playing_scope)
            .bind(&control_scope)
            .execute(&mut *tx)
            .await?;
        }
    }
    rewrite_account_grants(&mut tx, owner, SharingCapability::View, input.now_playing_allowed_user_ids.as_deref()).await?;
    rewrite_account_grants(&mut tx, owner, SharingCapability::Control, input.control_allowed_user_ids.as_deref()).await?;
    app.sharing.invalidate_cache();
    let sharing = app.sharing.for_owner(&mut tx, owner).await.map_err(playback_error)?;
    tx.commit().await?;
    // Whoever asked in between remembered what was there before the commit.
    app.sharing.invalidate_cache();
    Ok(settings_json(&sharing))
}

/// Replaces whom the owner granted one capability. The owner is never a grantee of their
/// own, and an id that is no user is left out.
async fn rewrite_account_grants(
    conn: &mut PgConnection,
    owner: Uuid,
    capability: SharingCapability,
    grantees: Option<&[Uuid]>,
) -> sqlx::Result<()> {
    sqlx::query("delete from user_sharing_grant where owner_entity_id = $1 and capability = $2")
        .bind(owner)
        .bind(name(&capability))
        .execute(&mut *conn)
        .await?;
    let grantees = distinct_others(grantees, owner);
    if grantees.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "insert into user_sharing_grant (id, date_created, date_updated, owner_entity_id, grantee_entity_id, capability)
         select gen_random_uuid(), $4, $4, $1, u.id, $3
         from unnest($2::uuid[]) with ordinality as wanted(id, place)
         join user_entity u on u.id = wanted.id
         order by wanted.place",
    )
    .bind(owner)
    .bind(&grantees)
    .bind(name(&capability))
    .bind(Utc::now())
    .execute(conn)
    .await?;
    Ok(())
}

/// The ids once each, in the order given, without the owner.
fn distinct_others(ids: Option<&[Uuid]>, owner: Uuid) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.unwrap_or_default().iter().copied().filter(|id| *id != owner && seen.insert(*id)).collect()
}

/// Who may steer one of the caller's own sessions, apart from what the account says; no
/// scope puts the session back under the account's.
async fn set_session_sharing(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let control_scope: Option<RemoteControlScope> = call.opt("controlScope")?;
    let allowed_user_ids: Option<Vec<Uuid>> = call.opt("allowedUserIds")?;
    let mut tx = call.state.pool.begin().await?;
    let queue: Option<(Uuid, Option<String>)> =
        sqlx::query_as("select user_entity_id, control_scope_override from play_queue_entity where id = $1")
            .bind(play_queue_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((owner, stored_scope)) = queue else { return Err(ApiError::bad_request("Play queue not found")) };
    if owner != who.user.id {
        return Err(ApiError::Forbidden);
    }
    let scope = control_scope.as_ref().map(name);
    if scope != stored_scope {
        sqlx::query("update play_queue_entity set control_scope_override = $2, date_updated = $3 where id = $1")
            .bind(play_queue_id)
            .bind(&scope)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
    }
    // The session's own allowlist only counts under an allowlist override.
    sqlx::query("delete from play_queue_control_grant where play_queue_entity_id = $1")
        .bind(play_queue_id)
        .execute(&mut *tx)
        .await?;
    let grantees = distinct_others(allowed_user_ids.as_deref(), owner);
    if control_scope == Some(RemoteControlScope::Allowlist) && !grantees.is_empty() {
        sqlx::query(
            "insert into play_queue_control_grant
               (id, date_created, date_updated, play_queue_entity_id, grantee_entity_id)
             select gen_random_uuid(), $3, $3, $1, u.id
             from unnest($2::uuid[]) with ordinality as wanted(id, place)
             join user_entity u on u.id = wanted.id
             order by wanted.place",
        )
        .bind(play_queue_id)
        .bind(&grantees)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(json!(true))
}
