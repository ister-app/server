//! The live state of the cluster: what every node is busy with, the queues, recent failures,
//! transcodes, and who is playing what.

use std::collections::HashSet;

use futures_util::StreamExt;
use ister_core::status::ActivityEvent;
use ister_web::Role;
use ister_wire::enums::ActivityKind;
use ister_wire::messages::{
    Capacity, EndedPass, EventFailureStatusData, NodeActivityStatusData, NodeFacts, PlaybackStatusData, QueueStat,
    QueueStatsStatusData, TranscodeActivityStatusData, TranscodePass,
};
use serde_json::json;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers, SubscriptionStream};
use crate::time::instant_or_null;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("serverActivitySnapshot", snapshot)
        .subscription("serverActivity", server_activity)
        .subscription("nowPlaying", now_playing);
}

/// These are for users; an admin who is no user, and a node, have no business here.
fn require_user(call: &Call<'_, App>) -> ApiResult<()> {
    match call.principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.has(Role::User) => Ok(()),
        Some(_) => Err(ApiError::Forbidden),
    }
}

async fn snapshot(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let app = call.state;
    let viewer = app.user(call.principal).await?.id;
    let status = &app.status;
    let history = status.transcode_activity.history_snapshot();
    let mut ended: Vec<(Option<chrono::DateTime<chrono::Utc>>, Json)> = history
        .iter()
        .flat_map(|node| {
            node.ended.iter().flatten().map(|pass| (pass.ended_at, ended_pass(node.node_name.as_deref(), pass)))
        })
        .collect();
    ended.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(json!({
        "nodes": status.node_activity.nodes_snapshot().iter().map(node_activity).collect::<Vec<_>>(),
        "queueStats": status.queue_stats.snapshot().iter().map(queue_stat).collect::<Vec<_>>(),
        "recentFailures": status.recent_failures.snapshot().iter().map(failure).collect::<Vec<_>>(),
        "nowPlaying": visible_sessions(app, status.sessions.snapshot(), viewer).await?,
        "transcodes": status
            .transcode_activity
            .nodes_snapshot()
            .iter()
            .flat_map(|node| node.passes.iter().flatten().map(|pass| transcode_pass(node.node_name.as_deref(), pass)))
            .collect::<Vec<_>>(),
        "transcodeCapacity": history
            .iter()
            .filter_map(|node| node.capacity.as_ref().map(|capacity| transcode_capacity(node.node_name.as_deref(), capacity)))
            .collect::<Vec<_>>(),
        "endedTranscodes": ended.into_iter().map(|(_, pass)| pass).collect::<Vec<_>>(),
    }))
}

async fn server_activity(call: Call<'_, App>) -> ApiResult<SubscriptionStream> {
    require_user(&call)?;
    let (latest, live) = call.state.status.broadcaster.subscribe_activity();
    let live = futures_util::stream::unfold(live, |mut live| async move {
        loop {
            match live.recv().await {
                Ok(event) => return Some((event, live)),
                // A subscriber that cannot keep up misses events; the next one brings it up to date.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Ok(futures_util::stream::iter(latest).chain(live).map(|event| Ok(activity_event(&event))).boxed())
}

/// Each viewer sees only the sessions their owners shared with them, their own always. The
/// stream starts with the current list.
async fn now_playing(call: Call<'_, App>) -> ApiResult<SubscriptionStream> {
    require_user(&call)?;
    let app = call.state;
    let viewer = app.user(call.principal).await?.id;
    let pool = app.pool.clone();
    let sharing = app.sharing.clone();
    let followers = app.status.clone();
    let sessions = app.status.broadcaster.subscribe_now_playing();
    let stream = futures_util::stream::unfold((sessions, true), |(mut sessions, first)| async move {
        if !first && sessions.changed().await.is_err() {
            return None;
        }
        let current = sessions.borrow_and_update().clone();
        Some((current, (sessions, false)))
    })
    .then(move |current| {
        let (pool, sharing, status) = (pool.clone(), sharing.clone(), followers.clone());
        async move { visible(&pool, &sharing, &status, current, viewer).await }
    });
    Ok(stream.boxed())
}

async fn visible_sessions(app: &App, sessions: Vec<PlaybackStatusData>, viewer: Uuid) -> ApiResult<Json> {
    visible(&app.pool, &app.sharing, &app.status, sessions, viewer).await
}

async fn visible(
    pool: &sqlx::PgPool,
    sharing: &ister_playback::sharing::PlaybackSharing,
    status: &ister_core::status::ClusterStatus,
    sessions: Vec<PlaybackStatusData>,
    viewer: Uuid,
) -> ApiResult<Json> {
    let mut connection = pool.acquire().await.map_err(ApiError::internal)?;
    let mut visible = Vec::new();
    for session in sessions {
        if !sharing.can_view(&mut connection, Some(viewer), session.user_id).await.map_err(ApiError::internal)? {
            continue;
        }
        let playback = kind_of(&session) == ActivityKind::Playback;
        let (controllable, follower_count) = if playback {
            let allowed: HashSet<Uuid> = session.control_allowed_user_ids.iter().flatten().copied().collect();
            let controllable = sharing
                .can_control(
                    &mut connection,
                    Some(viewer),
                    session.user_id,
                    session.control_scope_override.map(Into::into),
                    Some(&allowed),
                )
                .await
                .map_err(ApiError::internal)?;
            let count = session.play_queue_id.map_or(0, |queue| status.followers.device_count(queue));
            (controllable, count)
        } else {
            // A reading or game session cannot be steered and has nobody following along.
            (false, 0)
        };
        visible.push(playback_session(&session, controllable, follower_count));
    }
    Ok(Json::Array(visible))
}

fn kind_of(session: &PlaybackStatusData) -> ActivityKind {
    session.activity_kind.unwrap_or(ActivityKind::Playback)
}

pub fn playback_session(session: &PlaybackStatusData, controllable: bool, follower_count: usize) -> Json {
    json!({
        "playQueueId": session.play_queue_id,
        "playQueueItemId": session.play_queue_item_id,
        "userId": session.user_id,
        "userName": session.user_name,
        "mediaType": session.media_type,
        "mediaId": session.media_id,
        "title": session.title,
        "durationInMilliseconds": session.duration_in_milliseconds,
        "artworkImageId": session.artwork_image_id,
        "progressInMilliseconds": session.progress_in_milliseconds,
        "playState": session.play_state,
        "nodeName": session.node_name,
        "updatedAt": instant_or_null(session.timestamp),
        "controllable": controllable,
        "followerCount": follower_count,
        "deviceId": session.device_id,
        "deviceName": session.device_name,
        "anchorPositionMs": session.anchor_position_ms,
        "anchorServerTimeMs": session.anchor_server_time_ms.map(|ms| ms as f64),
        "repeatMode": session.repeat_mode,
        "mediaFileId": session.media_file_id,
        "activityKind": kind_of(session),
        "progressFraction": session.progress_fraction,
        "progressLabel": session.progress_label,
        "volume": session.volume,
    })
}

fn activity_event(event: &ActivityEvent) -> Json {
    match event {
        ActivityEvent::NodeActivity(data) => node_activity(data),
        ActivityEvent::QueueStats(data) => queue_stats(data),
        ActivityEvent::Failure(data) => json!({
            "type": "FAILURE",
            "nodeName": data.node_name,
            "timestamp": instant_or_null(data.timestamp),
            "failure": failure(data),
        }),
        ActivityEvent::TranscodeActivity(data) => transcode_activity(data),
    }
}

fn node_activity(data: &NodeActivityStatusData) -> Json {
    json!({
        "type": "NODE_ACTIVITY",
        "nodeName": data.node_name,
        "timestamp": instant_or_null(data.timestamp),
        "processing": data
            .processing
            .iter()
            .flatten()
            .map(|item| json!({
                "queue": item.queue,
                "eventType": item.event_type,
                "startedAt": instant_or_null(item.started_at),
                "subject": item.subject,
                "step": item.step,
                "context": item.context,
                "contextType": item.context_type,
                "contextId": item.context_id,
                "directory": item.directory,
                "library": item.library,
            }))
            .collect::<Vec<_>>(),
        "processedCount": data.processed_count,
        "failedCount": data.failed_count,
        "nodeInfo": data.facts.as_ref().map(node_info),
    })
}

fn node_info(facts: &NodeFacts) -> Json {
    json!({
        "hostname": facts.hostname,
        "startedAt": facts.started_at.map(crate::time::instant),
        "javaVersion": facts.java_version,
        "availableProcessors": facts.available_processors,
        "maxMemoryBytes": facts.max_memory_bytes as f64,
        "directories": facts
            .directories
            .iter()
            .flatten()
            .map(|directory| json!({
                "name": directory.name,
                "path": directory.path,
                "type": directory.r#type,
                "library": directory.library,
                "totalBytes": directory.total_bytes.map(|bytes| bytes as f64),
                "freeBytes": directory.free_bytes.map(|bytes| bytes as f64),
                "writable": directory.writable,
            }))
            .collect::<Vec<_>>(),
        "helperDisks": facts
            .helper_disks
            .iter()
            .flatten()
            .map(|disk| json!({"name": disk.name, "jobs": disk.jobs.clone().unwrap_or_default()}))
            .collect::<Vec<_>>(),
        "offloadJobs": facts.offload_jobs.clone().unwrap_or_default(),
        "version": facts.version,
        "ffmpegMajorVersion": facts.ffmpeg_major_version,
        "dbPool": facts.db_pool.as_ref().map(|pool| json!({
            "max": pool.max,
            "active": pool.active,
            "idle": pool.idle,
            "waiting": pool.waiting,
            "peakActive": pool.peak_active,
            "peakWaiting": pool.peak_waiting,
        })),
    })
}

fn queue_stats(data: &QueueStatsStatusData) -> Json {
    json!({
        "type": "QUEUE_STATS",
        "nodeName": data.node_name,
        "timestamp": instant_or_null(data.timestamp),
        "queueStats": data.stats.iter().flatten().map(queue_stat).collect::<Vec<_>>(),
    })
}

fn queue_stat(stat: &QueueStat) -> Json {
    json!({"queue": stat.queue, "depth": stat.depth, "consumers": stat.consumers})
}

fn failure(data: &EventFailureStatusData) -> Json {
    json!({
        "nodeName": data.node_name,
        "queue": data.queue,
        "eventType": data.event_type,
        "errorMessage": data.error_message,
        "occurredAt": instant_or_null(data.timestamp),
    })
}

fn transcode_activity(data: &TranscodeActivityStatusData) -> Json {
    let node = data.node_name.as_deref();
    json!({
        "type": "TRANSCODE_ACTIVITY",
        "nodeName": data.node_name,
        "timestamp": instant_or_null(data.timestamp),
        "transcodes": data.passes.iter().flatten().map(|pass| transcode_pass(node, pass)).collect::<Vec<_>>(),
        "transcodeCapacity": data.capacity.as_ref().map(|capacity| transcode_capacity(node, capacity)),
        "endedTranscodes": data
            .ended
            .as_ref()
            .map(|ended| ended.iter().map(|pass| ended_pass(node, pass)).collect::<Vec<_>>()),
    })
}

pub(crate) fn transcode_pass(node_name: Option<&str>, pass: &TranscodePass) -> Json {
    json!({
        "nodeName": node_name,
        "mediaFileId": pass.media_file_id,
        "title": pass.title,
        "quality": pass.quality,
        "background": pass.background,
        "startedAt": instant_or_null(pass.started_at),
        "context": pass.context,
        "contextType": pass.context_type,
        "contextId": pass.context_id,
        "startSegment": pass.start_segment,
        "lastSegment": pass.last_segment,
        "segments": pass.segments,
    })
}

fn transcode_capacity(node_name: Option<&str>, capacity: &Capacity) -> Json {
    json!({
        "nodeName": node_name,
        "fileSlots": capacity.file_slots,
        "fileSlotsInUse": capacity.file_slots_in_use,
        "passThreads": capacity.pass_threads,
        "passesWaiting": capacity.passes_waiting,
    })
}

pub(crate) fn ended_pass(node_name: Option<&str>, pass: &EndedPass) -> Json {
    // A node of a later version may name an outcome this one does not know.
    let outcome = match pass.outcome.as_deref() {
        None => "FINISHED",
        Some(name @ ("FINISHED" | "STOPPED" | "PREEMPTED" | "FAILED")) => name,
        Some(_) => "STOPPED",
    };
    json!({
        "nodeName": node_name,
        "mediaFileId": pass.media_file_id,
        "title": pass.title,
        "quality": pass.quality,
        "background": pass.background,
        "startSegment": pass.start_segment,
        "firstSegment": pass.first_segment,
        "lastSegment": pass.last_segment,
        "segments": pass.segments,
        "startedAt": instant_or_null(pass.started_at),
        "endedAt": instant_or_null(pass.ended_at),
        "outcome": outcome,
        "reason": pass.reason,
    })
}
