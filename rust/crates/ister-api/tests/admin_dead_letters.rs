mod common;

use common::{admin, api, user};
use lapin::BasicProperties;
use lapin::options::{QueueDeclareOptions, QueueDeleteOptions};
use lapin::types::{AMQPValue, FieldTable};
use serde_json::json;

#[tokio::test]
async fn dead_letters_are_for_admins_to_see_replay_and_discard() {
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        return;
    }
    let Some(api) = api().await else { return };
    let channel = api.broker.channel().await.unwrap();
    let options = QueueDeclareOptions { durable: true, ..Default::default() };
    channel.queue_declare(api.dead_letter_queue.as_str().into(), options, FieldTable::default()).await.unwrap();
    for id in ["a", "b"] {
        let mut headers = FieldTable::default();
        headers.insert("__TypeId__".into(), AMQPValue::LongString("app.ister.core.eventdata.MovieFoundData".into()));
        headers.insert("x-ister-dead-letter-id".into(), AMQPValue::LongString(id.into()));
        let properties = BasicProperties::default().with_headers(headers);
        api.app.sender.publish_raw("", &api.dead_letter_queue, b"{}", properties).await.unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let boss = admin("boss");
    assert_eq!(api.refusal("{ deadLetterCount }", Some(&user("u"))).await, "FORBIDDEN");
    assert_eq!(api.refusal("mutation { replayDeadLetters }", None).await, "UNAUTHORIZED");
    assert_eq!(api.data("{ deadLetterCount }", Some(&boss)).await, json!({"deadLetterCount": 2}));
    let listed = api.data("{ deadLetters(limit: 1) { id eventType queue payload occurredAt } }", Some(&boss)).await;
    assert_eq!(
        listed["deadLetters"],
        json!([{"id": "a", "eventType": "MovieFoundData", "queue": null, "payload": "{}", "occurredAt": null}])
    );
    // Without an origin a message cannot go back, and stays.
    assert_eq!(api.data("mutation { replayDeadLetters }", Some(&boss)).await, json!({"replayDeadLetters": 0}));
    let discarded = api.data("mutation { discardDeadLetters(filter: {ids: [\"b\"]}) }", Some(&boss)).await;
    assert_eq!(discarded, json!({"discardDeadLetters": 1}));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(api.data("{ deadLetterCount }", Some(&boss)).await, json!({"deadLetterCount": 1}));

    channel.queue_delete(api.dead_letter_queue.as_str().into(), QueueDeleteOptions::default()).await.unwrap();
    api.db.close().await;
}
