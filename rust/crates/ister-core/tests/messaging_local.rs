//! The messaging rules on the queues inside the process: what a server that runs alone has
//! instead of RabbitMQ. No service is needed, so these always run.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::{
    Broker, Consumers, DEAD_LETTER_QUEUE, DeadLetterFilter, DeadLetters, Handler, Listener, MessageSender,
    RetryPolicy,
};
use ister_core::status::{ClusterStatus, run_listener};
use ister_wire::EventType;
use ister_wire::messages::MovieFoundData;
use uuid::Uuid;

struct Counting {
    calls: Arc<AtomicUsize>,
    fail: Arc<AtomicBool>,
}

#[async_trait]
impl Handler for Counting {
    type Message = MovieFoundData;

    fn handles(&self) -> EventType {
        EventType::MovieFound
    }

    async fn handle(&self, _message: MovieFoundData) -> Result<(), HandlerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) { Err(anyhow::anyhow!("no such movie").into()) } else { Ok(()) }
    }
}

fn fast() -> RetryPolicy {
    RetryPolicy { max_attempts: 3, initial_interval: Duration::from_millis(5), multiplier: 2.0 }
}

fn movie() -> MovieFoundData {
    MovieFoundData {
        event_type: Some(EventType::MovieFound),
        movie_id: Some(Uuid::new_v4()),
        ..MovieFoundData::default()
    }
}

async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

struct World {
    broker: Broker,
    sender: MessageSender,
    queue: String,
    calls: Arc<AtomicUsize>,
    fail: Arc<AtomicBool>,
    running: tokio::task::JoinHandle<()>,
}

async fn world(fail: bool) -> World {
    let broker = Broker::local();
    let sender = MessageSender::new(broker.clone());
    let queue = EventType::MovieFound.scoped_queue("movies").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let fail = Arc::new(AtomicBool::new(fail));
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(Counting { calls: calls.clone(), fail: fail.clone() }, vec![queue.clone()], 3));
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());
    World { broker, sender, queue, calls, fail, running }
}

#[tokio::test]
async fn a_message_is_handled_once() {
    let world = world(false).await;
    for _ in 0..5 {
        world.sender.send_to_queue(&world.queue, &movie()).await.unwrap();
    }
    eventually("five messages handled", async || world.calls.load(Ordering::SeqCst) == 5).await;
    eventually("the queue is empty", async || {
        world.broker.queue_info(&world.queue).await.unwrap() == Some((0, 3))
    })
    .await;
    assert_eq!(world.calls.load(Ordering::SeqCst), 5);
    world.running.abort();
}

#[tokio::test]
async fn a_failing_message_is_dead_lettered_and_can_be_replayed() {
    let world = world(true).await;
    let dead_letters = DeadLetters::new(world.broker.clone(), world.sender.clone());
    let status = Arc::new(ClusterStatus::default());
    let listening = tokio::spawn(run_listener(world.broker.clone(), status.clone()));
    tokio::time::sleep(Duration::from_millis(20)).await;

    world.sender.send_to_queue(&world.queue, &movie()).await.unwrap();
    eventually("the message is dead-lettered", async || dead_letters.count().await.unwrap() == 1).await;
    assert_eq!(world.calls.load(Ordering::SeqCst), 3);

    let listed = dead_letters.list(10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].event_type.as_deref(), Some("MovieFoundData"));
    assert_eq!(listed[0].queue.as_deref(), Some(world.queue.as_str()));
    assert_eq!(listed[0].error_message.as_deref(), Some("no such movie"));
    // Listing took nothing off the queue.
    assert_eq!(dead_letters.count().await.unwrap(), 1);
    eventually("the failure was broadcast", async || status.recent_failures.snapshot().len() == 1).await;

    // Somebody else's dead letter stays when ours is replayed.
    let other = DeadLetterFilter { queue: Some("app.ister.server.Other".into()), ..Default::default() };
    assert_eq!(dead_letters.replay(&other).await.unwrap(), 0);
    assert_eq!(dead_letters.count().await.unwrap(), 1);

    world.fail.store(false, Ordering::SeqCst);
    assert_eq!(dead_letters.replay(&DeadLetterFilter::default()).await.unwrap(), 1);
    eventually("the replayed message is handled", async || world.calls.load(Ordering::SeqCst) == 4).await;
    assert_eq!(dead_letters.count().await.unwrap(), 0);

    listening.abort();
    world.running.abort();
}

#[tokio::test]
async fn a_message_under_way_when_the_consumers_stop_waits_for_the_next_start() {
    struct Slow(Arc<AtomicUsize>);

    #[async_trait]
    impl Handler for Slow {
        type Message = MovieFoundData;

        fn handles(&self) -> EventType {
            EventType::MovieFound
        }

        async fn handle(&self, _message: MovieFoundData) -> Result<(), HandlerError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(())
        }
    }

    let broker = Broker::local();
    let sender = MessageSender::new(broker.clone());
    let queue = EventType::MovieFound.queue_base().unwrap().to_string();
    let started = Arc::new(AtomicUsize::new(0));
    let mut consumers = Consumers::new(broker.clone(), sender.clone(), "test-node", fast());
    consumers.add(Listener::new(Slow(started.clone()), vec![queue.clone()], 1));
    consumers.declare_all().await.unwrap();
    let running = tokio::spawn(consumers.run());
    sender.send_to_queue(&queue, &movie()).await.unwrap();
    eventually("the handler started", async || started.load(Ordering::SeqCst) == 1).await;

    running.abort();
    let _ = running.await;

    let local = broker.as_local().unwrap();
    assert_eq!(local.info(&queue), Some((1, 0)));
    assert_eq!(local.info(DEAD_LETTER_QUEUE), Some((0, 0)));
}
