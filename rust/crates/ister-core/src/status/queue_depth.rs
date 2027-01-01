//! Publishes the depth of this node's queues when it changes.

use std::time::Duration;

use chrono::Utc;
use ister_wire::messages::{QueueStat, QueueStatsStatusData};
use lapin::options::QueueDeclareOptions;
use lapin::types::{FieldTable, ShortString};

use crate::messaging::{Broker, MessageSender};

const QUEUE_PREFIX: &str = "app.ister.server.";

/// Asks the broker every five seconds how deep each of `queue_names` is, until the task is dropped.
pub async fn poll_queue_depths(broker: Broker, sender: MessageSender, node_name: String, queue_names: Vec<String>) {
    let mut names: Vec<String> = queue_names.into_iter().filter(|name| name.starts_with(QUEUE_PREFIX)).collect();
    names.sort();
    names.dedup();
    let mut last: Option<Vec<QueueStat>> = None;
    loop {
        let mut stats = Vec::with_capacity(names.len());
        for name in &names {
            if let Some(stat) = poll(&broker, name).await {
                stats.push(stat);
            }
        }
        if last.as_ref() != Some(&stats) {
            let data = QueueStatsStatusData {
                node_name: Some(node_name.clone()),
                timestamp: Some(Utc::now()),
                stats: Some(stats.clone()),
            };
            match sender.send_status(&data).await {
                Ok(()) => last = Some(stats),
                Err(error) => tracing::debug!("Could not publish the queue depths: {error:#}"),
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// `None` for a queue that does not exist (any more). A passive declare of a missing queue
/// closes its channel, hence a channel per question.
async fn poll(broker: &Broker, queue: &str) -> Option<QueueStat> {
    let channel = broker.channel().await.ok()?;
    let options = QueueDeclareOptions { passive: true, durable: true, ..QueueDeclareOptions::default() };
    let info = channel.queue_declare(ShortString::truncated(queue), options, FieldTable::default()).await.ok()?;
    let stat = QueueStat {
        queue: Some(queue.to_string()),
        depth: info.message_count() as i32,
        consumers: info.consumer_count() as i32,
    };
    let _ = channel.close(200, ShortString::truncated("OK")).await;
    Some(stat)
}
