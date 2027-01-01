mod common;

use chrono::Utc;
use common::{admin, api, principal, user};
use futures_util::StreamExt;
use ister_web::Role;
use ister_wire::messages::{EventFailureStatusData, NodeActivityStatusData, PlaybackStatusData, QueueStat, QueueStatsStatusData};
use ister_wire::WireMessage;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn server_info_is_public_and_shows_its_nodes_to_users_only() {
    let Some(api) = api().await else { return };
    sqlx::query("insert into node_entity (id, date_created, date_updated, name, url, version) values (gen_random_uuid(), now(), now(), 'a', 'http://a', '1.2.3')")
        .execute(&api.db.pool)
        .await
        .unwrap();
    let query = "{ getServerInfo { name url openIdUrl burnInTextSubtitles burnInBitmapSubtitles nodes { name url version } } }";

    let anonymous = api.data(query, None).await;
    assert_eq!(
        anonymous["getServerInfo"],
        json!({
            "name": "Test cluster", "url": "http://localhost:8080",
            "openIdUrl": "http://issuer.test/.well-known/openid-configuration",
            "burnInTextSubtitles": true, "burnInBitmapSubtitles": false, "nodes": []
        })
    );
    let node = principal("n", &[Role::Node]);
    assert_eq!(api.data(query, Some(&node)).await["getServerInfo"]["nodes"], json!([]));
    let signed_in = api.data(query, Some(&user("u"))).await;
    assert_eq!(signed_in["getServerInfo"]["nodes"], json!([{"name": "a", "url": "http://a", "version": "1.2.3"}]));
    api.db.close().await;
}

fn heartbeat(queue: Uuid, owner: Uuid) -> PlaybackStatusData {
    PlaybackStatusData {
        play_queue_id: Some(queue),
        user_id: Some(owner),
        title: Some("A film".into()),
        node_name: Some("a".into()),
        timestamp: Some(Utc::now()),
        play_state: Some(ister_wire::enums::PlayState::Playing),
        progress_in_milliseconds: 1500,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_snapshot_is_for_users_and_shows_only_sessions_shared_with_the_viewer() {
    let Some(api) = api().await else { return };
    let query = "{ serverActivitySnapshot {
        nodes { type nodeName processedCount processing { queue } }
        queueStats { queue depth consumers }
        recentFailures { queue errorMessage occurredAt }
        nowPlaying { playQueueId title playState activityKind controllable followerCount progressInMilliseconds }
        transcodes { nodeName } transcodeCapacity { nodeName } endedTranscodes { nodeName }
    } }";
    assert_eq!(api.refusal(query, None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(query, Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");

    let (me, other) = (user("me"), user("other"));
    let (my_id, other_id) = (api.user_id(&me).await, api.user_id(&other).await);
    // Sessions are for everybody to see until their owner says otherwise.
    sqlx::query(
        "insert into user_sharing_settings (id, date_created, date_updated, user_entity_id, now_playing_scope, control_scope)
         values (gen_random_uuid(), now(), now(), $1, 'PRIVATE', 'PRIVATE')",
    )
    .bind(other_id)
    .execute(&api.db.pool)
    .await
    .unwrap();
    let status = &api.app.status;
    let (mine, theirs) = (Uuid::new_v4(), Uuid::new_v4());
    status.accept(PlaybackStatusData::TYPE_ID, &heartbeat(mine, my_id).to_body()).unwrap();
    status.accept(PlaybackStatusData::TYPE_ID, &heartbeat(theirs, other_id).to_body()).unwrap();
    let node = NodeActivityStatusData { node_name: Some("a".into()), processed_count: 7, ..Default::default() };
    status.accept(NodeActivityStatusData::TYPE_ID, &node.to_body()).unwrap();
    let stats = QueueStatsStatusData {
        node_name: Some("a".into()),
        stats: Some(vec![QueueStat { queue: Some("app.ister.server.MovieFound".into()), depth: 3, consumers: 1 }]),
        ..Default::default()
    };
    status.accept(QueueStatsStatusData::TYPE_ID, &stats.to_body()).unwrap();
    let failure = EventFailureStatusData { queue: Some("q".into()), error_message: Some("boom".into()), ..Default::default() };
    status.accept(EventFailureStatusData::TYPE_ID, &failure.to_body()).unwrap();

    let snapshot = api.data(query, Some(&me)).await["serverActivitySnapshot"].clone();
    assert_eq!(snapshot["nodes"], json!([{"type": "NODE_ACTIVITY", "nodeName": "a", "processedCount": 7, "processing": []}]));
    assert_eq!(snapshot["queueStats"], json!([{"queue": "app.ister.server.MovieFound", "depth": 3, "consumers": 1}]));
    assert_eq!(snapshot["recentFailures"], json!([{"queue": "q", "errorMessage": "boom", "occurredAt": "null"}]));
    assert_eq!(
        snapshot["nowPlaying"],
        json!([{
            "playQueueId": mine.to_string(), "title": "A film", "playState": "PLAYING", "activityKind": "PLAYBACK",
            "controllable": true, "followerCount": 0, "progressInMilliseconds": 1500
        }])
    );
    assert_eq!(snapshot["transcodes"], json!([]));
    api.db.close().await;
}

#[tokio::test]
async fn the_subscriptions_start_with_the_current_state() {
    let Some(api) = api().await else { return };
    let me = admin("me");
    let my_id = api.user_id(&me).await;
    let queue = Uuid::new_v4();
    api.app.status.accept(PlaybackStatusData::TYPE_ID, &heartbeat(queue, my_id).to_body()).unwrap();
    let failure = EventFailureStatusData { node_name: Some("a".into()), queue: Some("q".into()), ..Default::default() };
    api.app.status.accept(EventFailureStatusData::TYPE_ID, &failure.to_body()).unwrap();

    let request = |query: &str| async_graphql::Request::new(query).data(me.clone());
    let mut playing = api.engine.schema.execute_stream(request("subscription { nowPlaying { playQueueId title } }"));
    let first = serde_json::to_value(playing.next().await.unwrap()).unwrap();
    assert_eq!(first["data"]["nowPlaying"], json!([{"playQueueId": queue.to_string(), "title": "A film"}]));

    let ended = PlaybackStatusData { play_queue_id: Some(queue), ended: true, ..Default::default() };
    api.app.status.accept(PlaybackStatusData::TYPE_ID, &ended.to_body()).unwrap();
    let second = serde_json::to_value(playing.next().await.unwrap()).unwrap();
    assert_eq!(second["data"]["nowPlaying"], json!([]));

    let mut activity =
        api.engine.schema.execute_stream(request("subscription { serverActivity { type nodeName failure { queue } } }"));
    let latest = serde_json::to_value(activity.next().await.unwrap()).unwrap();
    assert_eq!(latest["data"]["serverActivity"], json!({"type": "FAILURE", "nodeName": "a", "failure": {"queue": "q"}}));

    let anonymous = api.engine.schema.execute_stream(async_graphql::Request::new("subscription { nowPlaying { title } }"));
    let refused: Vec<_> = anonymous.collect().await;
    let refused = serde_json::to_value(&refused[0]).unwrap();
    assert_eq!(refused["errors"][0]["extensions"]["classification"], "UNAUTHORIZED");
    api.db.close().await;
}
