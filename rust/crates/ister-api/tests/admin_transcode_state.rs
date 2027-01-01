mod common;

use std::sync::Arc;

use common::{admin, api, api_built, user};
use futures_util::FutureExt;
use ister_wire::WireMessage;
use ister_wire::messages::{TranscodeActivityStatusData, TranscodePass};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn the_state_of_a_file_is_its_files_here_and_its_passes_everywhere() {
    let (file, other) = (Uuid::new_v4(), Uuid::new_v4());
    let query = format!(
        "{{ transcodeState(mediaFileId: \"{file}\") {{ mediaFileId nodeName localFiles viewers renditions {{ rendition }} running {{ nodeName quality }} ended {{ quality }} }} }}"
    );
    let Some(bare) = api().await else { return };
    assert_eq!(bare.refusal(&query, Some(&user("u"))).await, "FORBIDDEN");
    assert_eq!(bare.refusal(&query, Some(&admin("boss"))).await, "INTERNAL_ERROR");
    bare.db.close().await;

    let Some(api) = api_built(
        |_| {},
        |app| {
            app.transcode_state = Some(Arc::new(|id| {
                async move {
                    json!({"mediaFileId": id.to_string(), "nodeName": "a", "localFiles": true, "sharedTmp": false,
                           "masterPlaylist": true, "legacyTiming": null, "viewers": 1, "renditions": []})
                }
                .boxed()
            }));
        },
    )
    .await
    else {
        return;
    };
    let pass = |id: Uuid, quality: &str| TranscodePass {
        media_file_id: Some(id.to_string()),
        quality: Some(quality.into()),
        ..Default::default()
    };
    let activity = TranscodeActivityStatusData {
        node_name: Some("b".into()),
        passes: Some(vec![pass(file, "720p"), pass(other, "480p")]),
        ..Default::default()
    };
    api.app.status.accept(TranscodeActivityStatusData::TYPE_ID, &activity.to_body()).unwrap();

    assert_eq!(
        api.data(&query, Some(&admin("boss"))).await["transcodeState"],
        json!({
            "mediaFileId": file.to_string(), "nodeName": "a", "localFiles": true, "viewers": 1, "renditions": [],
            "running": [{"nodeName": "b", "quality": "720p"}], "ended": []
        })
    );
    api.db.close().await;
}
