//! The messaging rules against a real RabbitMQ. Runs when `ISTER_TEST_AMQP` names one
//! (`amqp://user:password@localhost:5672/%2F`), as the CI job does; skipped otherwise.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use ister_core::HandlerError;
use ister_core::messaging::{
    Broker, Consumers, DEAD_LETTER_QUEUE, HEADER_DEAD_LETTER_ID, HEADER_EXCEPTION_MESSAGE,
    HEADER_ORIGINAL_ROUTING_KEY, Handler, Listener, MessageSender, RetryPolicy, STATUS_EXCHANGE,
};
use ister_wire::EventType;
use ister_wire::messages::{EventFailureStatusData, MovieFoundData, PreTranscodeRecentlyWatchedData};
use lapin::options::*;
use lapin::types::{AMQPValue, FieldTable};
use uuid::Uuid;

struct Counting {
    event: EventType,
    calls: Arc<AtomicUsize>,
    fail: bool,
}

#[async_trait]
impl Handler for Counting {
    type Message = MovieFoundData;

    fn handles(&self) -> EventType {
        self.event
    }

    async fn handle(&self, _message: MovieFoundData) -> Result<(), HandlerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail { Err(anyhow::anyhow!("no such movie").into()) } else { Ok(()) }
    }
}

struct Periodic(Arc<AtomicUsize>);

#[async_trait]
impl Handler for Periodic {
    type Message = PreTranscodeRecentlyWatchedData;

    fn handles(&self) -> EventType {
        EventType::PreTranscodeRecentlyWatched
    }

    async fn handle(&self, _message: PreTranscodeRecentlyWatchedData) -> Result<(), HandlerError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::anyhow!("nothing to pre-transcode with").into())
    }
}

fn broker() -> Option<Broker> {
    std::env::var("ISTER_TEST_AMQP").ok().map(|uri| Broker::from_uri(&uri))
}

fn fast() -> RetryPolicy {
    RetryPolicy { max_attempts: 3, initial_interval: Duration::from_millis(20), multiplier: 2.0 }
}

fn movie(event: EventType) -> MovieFoundData {
    MovieFoundData { event_type: Some(event), movie_id: Some(Uuid::new_v4()), ..MovieFoundData::default() }
}

async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

/// The dead letter of `queue`, taken out of the shared dead-letter queue; others are put back.
async fn dead_letter_of(broker: &Broker, queue: &str) -> Option<lapin::message::BasicGetMessage> {
    let channel = broker.channel().await.unwrap();
    let mut others = Vec::new();
    let mut found = None;
    while let Some(message) = channel.basic_get(DEAD_LETTER_QUEUE.into(), BasicGetOptions::default()).await.unwrap() {
        let is_ours = message.delivery.properties.headers().as_ref().is_some_and(|headers| {
            matches!(headers.inner().get(HEADER_ORIGINAL_ROUTING_KEY),
                Some(AMQPValue::LongString(key)) if key.as_bytes() == queue.as_bytes())
        });
        if is_ours && found.is_none() {
            message.delivery.ack(BasicAckOptions::default()).await.unwrap();
            found = Some(message);
        } else {
            others.push(message);
        }
    }
    for other in others {
        other.delivery.nack(BasicNackOptions { requeue: true, ..BasicNackOptions::default() }).await.unwrap();
    }
    found
}

async fn depth(broker: &Broker, queue: &str) -> u32 {
    let channel = broker.channel().await.unwrap();
    channel
        .queue_declare(queue.into(), QueueDeclareOptions { passive: true, ..QueueDeclareOptions::durable() }, FieldTable::default())
        .await
        .unwrap()
        .message_count()
}

async fn cleanup(broker: &Broker, queue: &str) {
    let channel = broker.channel().await.unwrap();
    let _ = channel.queue_delete(queue.into(), QueueDeleteOptions::default()).await;
}

#[tokio::test]
async fn a_message_is_handled_once_and_acknowledged() {
    let Some(broker) = broker() else { return };
    let queue = EventType::MovieFound.scoped_queue(&Uuid::new_v4().to_string()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = MessageSender::new(broker.clone());
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(
        Counting { event: EventType::MovieFound, calls: calls.clone(), fail: false },
        vec![queue.clone()],
        3,
    ));
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());

    for _ in 0..5 {
        sender.send_to_queue(&queue, &movie(EventType::MovieFound)).await.unwrap();
    }

    eventually("five messages handled", async || calls.load(Ordering::SeqCst) == 5).await;
    eventually("the queue is empty", async || depth(&broker, &queue).await == 0).await;
    running.abort();
    cleanup(&broker, &queue).await;
}

#[tokio::test]
async fn a_failing_message_is_tried_three_times_and_dead_lettered_with_its_cause() {
    let Some(broker) = broker() else { return };
    let queue = EventType::MovieFound.scoped_queue(&Uuid::new_v4().to_string()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = MessageSender::new(broker.clone());
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(
        Counting { event: EventType::MovieFound, calls: calls.clone(), fail: true },
        vec![queue.clone()],
        1,
    ));
    consumers.declare_all().await.unwrap();

    // What every node sees of it, live.
    let status = broker.channel().await.unwrap();
    let status_queue = status
        .queue_declare("".into(), QueueDeclareOptions { exclusive: true, auto_delete: true, ..Default::default() }, FieldTable::default())
        .await
        .unwrap();
    status
        .queue_bind(status_queue.name().clone(), STATUS_EXCHANGE.into(), "".into(), QueueBindOptions::default(), FieldTable::default())
        .await
        .unwrap();
    let mut statuses = status
        .basic_consume(status_queue.name().clone(), "".into(), BasicConsumeOptions { no_ack: true, ..Default::default() }, FieldTable::default())
        .await
        .unwrap();

    let running = tokio::spawn(consumers.run());
    let sent = movie(EventType::MovieFound);
    sender.send_to_queue(&queue, &sent).await.unwrap();

    let mut dead = None;
    eventually("the message is dead-lettered", async || {
        dead = dead_letter_of(&broker, &queue).await;
        dead.is_some()
    })
    .await;
    let dead = dead.unwrap().delivery;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(serde_json::from_slice::<MovieFoundData>(&dead.data).unwrap(), sent);
    let headers = dead.properties.headers().as_ref().unwrap().inner().clone();
    let text = |name: &str| match headers.get(name) {
        Some(AMQPValue::LongString(value)) => String::from_utf8_lossy(value.as_bytes()).into_owned(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(text(HEADER_EXCEPTION_MESSAGE), "no such movie");
    assert_eq!(text("__TypeId__"), "app.ister.core.eventdata.MovieFoundData");
    assert!(Uuid::parse_str(&text(HEADER_DEAD_LETTER_ID)).is_ok());
    assert_eq!(depth(&broker, &queue).await, 0);

    let failure = loop {
        let delivery = tokio::time::timeout(Duration::from_secs(5), statuses.next()).await.unwrap().unwrap().unwrap();
        let failure: EventFailureStatusData = serde_json::from_slice(&delivery.data).unwrap();
        if failure.queue.as_deref() == Some(queue.as_str()) {
            break failure;
        }
    };
    assert_eq!(failure.node_name.as_deref(), Some("test-node"));
    assert_eq!(failure.event_type.as_deref(), Some("MovieFoundData"));
    assert_eq!(failure.error_message.as_deref(), Some("no such movie"));

    running.abort();
    cleanup(&broker, &queue).await;
}

#[tokio::test]
async fn a_message_of_another_type_is_dead_lettered_without_a_retry() {
    let Some(broker) = broker() else { return };
    let queue = EventType::MovieFound.scoped_queue(&Uuid::new_v4().to_string()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = MessageSender::new(broker.clone());
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(
        Counting { event: EventType::MovieFound, calls: calls.clone(), fail: false },
        vec![queue.clone()],
        1,
    ));
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());

    sender.send_to_queue(&queue, &movie(EventType::ShowFound)).await.unwrap();

    let mut dead = None;
    eventually("the message is dead-lettered", async || {
        dead = dead_letter_of(&broker, &queue).await;
        dead.is_some()
    })
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    running.abort();
    cleanup(&broker, &queue).await;
}

#[tokio::test]
async fn a_disabled_event_waits_on_its_queue() {
    let Some(broker) = broker() else { return };
    let queue = EventType::MovieFound.scoped_queue(&Uuid::new_v4().to_string()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = MessageSender::new(broker.clone());
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers
        .add(Listener::new(
            Counting { event: EventType::MovieFound, calls: calls.clone(), fail: false },
            vec![queue.clone()],
            1,
        ))
        .disable([EventType::MovieFound]);
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());

    sender.send_to_queue(&queue, &movie(EventType::MovieFound)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(depth(&broker, &queue).await, 1);
    running.abort();
    cleanup(&broker, &queue).await;
}

#[tokio::test]
async fn a_failed_periodic_event_is_dropped() {
    let Some(broker) = broker() else { return };
    let queue = EventType::PreTranscodeRecentlyWatched.scoped_queue(&Uuid::new_v4().to_string()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = MessageSender::new(broker.clone());
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(Periodic(calls.clone()), vec![queue.clone()], 1));
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());

    let message = PreTranscodeRecentlyWatchedData {
        event_type: Some(EventType::PreTranscodeRecentlyWatched),
        ..Default::default()
    };
    sender.send_to_queue(&queue, &message).await.unwrap();

    eventually("three attempts", async || calls.load(Ordering::SeqCst) == 3).await;
    eventually("the queue is empty", async || depth(&broker, &queue).await == 0).await;
    assert!(dead_letter_of(&broker, &queue).await.is_none());
    running.abort();
    cleanup(&broker, &queue).await;
}

#[tokio::test]
async fn a_message_for_a_queue_nobody_declared_does_not_fail_the_sender() {
    let Some(broker) = broker() else { return };
    let sender = MessageSender::new(broker);
    sender.send_to_queue(&format!("app.ister.server.Nowhere.{}", Uuid::new_v4()), &movie(EventType::MovieFound)).await.unwrap();
}

mod dead_letters {
    use super::*;
    use ister_core::messaging::{DeadLetterFilter, DeadLetters};
    use lapin::BasicProperties;

    async fn queue_with(broker: &Broker, letters: &[(&str, &str, &str)]) -> (DeadLetters, String, String) {
        let suffix = Uuid::new_v4().simple().to_string();
        let (dead, origin) = (format!("test.dead.{suffix}"), format!("test.origin.{suffix}"));
        let channel = broker.channel().await.unwrap();
        for name in [&dead, &origin] {
            let options = QueueDeclareOptions { durable: true, auto_delete: false, ..Default::default() };
            channel.queue_declare(name.as_str().into(), options, FieldTable::default()).await.unwrap();
        }
        let sender = MessageSender::new(broker.clone());
        for (id, type_id, body) in letters {
            let mut headers = FieldTable::default();
            headers.insert("__TypeId__".into(), AMQPValue::LongString((*type_id).into()));
            headers.insert("x-ister-dead-letter-id".into(), AMQPValue::LongString((*id).into()));
            headers.insert("x-original-routingKey".into(), AMQPValue::LongString(origin.as_str().into()));
            headers.insert("x-original-exchange".into(), AMQPValue::LongString("".into()));
            headers.insert("x-exception-message".into(), AMQPValue::LongString("boom".into()));
            let properties = BasicProperties::default().with_headers(headers);
            sender.publish_raw("", &dead, body.as_bytes(), properties).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        (DeadLetters::of_queue(broker.clone(), sender, dead.clone()), dead, origin)
    }

    async fn depth(broker: &Broker, queue: &str) -> u32 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let channel = broker.channel().await.unwrap();
        let options = QueueDeclareOptions { passive: true, durable: true, ..Default::default() };
        channel.queue_declare(queue.into(), options, FieldTable::default()).await.unwrap().message_count()
    }

    #[tokio::test]
    async fn listing_consumes_nothing_and_a_replay_takes_only_what_was_selected() {
        let Some(broker) = broker() else { return };
        let letters = [
            ("a", "app.ister.core.eventdata.MovieFoundData", "{\"n\":1}"),
            ("b", "app.ister.core.eventdata.ShowFoundData", "{\"n\":2}"),
            ("c", "app.ister.core.eventdata.MovieFoundData", "{\"n\":3}"),
        ];
        let (service, dead, origin) = queue_with(&broker, &letters).await;

        assert_eq!(service.count().await.unwrap(), 3);
        let listed = service.list(2).await.unwrap();
        assert_eq!(listed.iter().map(|letter| letter.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(listed[0].event_type.as_deref(), Some("MovieFoundData"));
        assert_eq!(listed[0].queue.as_deref(), Some(origin.as_str()));
        assert_eq!(listed[0].error_message.as_deref(), Some("boom"));
        assert_eq!(listed[0].payload.as_deref(), Some("{\"n\":1}"));
        assert_eq!(depth(&broker, &dead).await, 3);

        let movies = DeadLetterFilter { event_type: Some("MovieFoundData".into()), ..Default::default() };
        assert_eq!(service.replay(&movies).await.unwrap(), 2);
        assert_eq!(depth(&broker, &dead).await, 1);
        assert_eq!(depth(&broker, &origin).await, 2);

        // What went back carries its type and nothing of the failure.
        let channel = broker.channel().await.unwrap();
        let back = channel.basic_get(origin.as_str().into(), BasicGetOptions { no_ack: true }).await.unwrap().unwrap();
        let headers = back.delivery.properties.headers().clone().unwrap();
        let names: Vec<&str> = headers.inner().keys().map(|name| name.as_str()).collect();
        assert_eq!(names, ["__TypeId__"]);

        let one = DeadLetterFilter { ids: Some(vec!["b".into()]), ..Default::default() };
        assert_eq!(service.discard(&one).await.unwrap(), 1);
        assert_eq!(depth(&broker, &dead).await, 0);
        for name in [&dead, &origin] {
            channel.queue_delete(name.as_str().into(), QueueDeleteOptions::default()).await.unwrap();
        }
    }
}
