//! One query for the same field of many parents.
//!
//! A list of fifty movies asks fifty times for `images`. The fields of siblings are resolved
//! side by side, so each hands in its key and lets the others do the same; the first to carry
//! on fetches for all of them at once.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex};

use tokio::sync::OnceCell;

use super::Json;
use crate::{ApiError, ApiResult};

/// The batches of one request.
#[derive(Default)]
pub struct Batcher {
    open: Mutex<HashMap<String, Arc<dyn std::any::Any + Send + Sync>>>,
}

struct Slot<K> {
    keys: Mutex<Vec<K>>,
    /// The error is kept as text: every waiter of the batch gets to report it.
    result: OnceCell<Result<HashMap<K, Json>, String>>,
}

impl Batcher {
    /// The value of `key` out of what `fetch` returns for all keys handed in under `name` at
    /// this moment. A key `fetch` does not return gives null.
    pub async fn load<K, F, Fut>(&self, name: &str, key: K, fetch: F) -> ApiResult<Json>
    where
        K: Clone + Eq + Hash + Send + Sync + 'static,
        F: FnOnce(Vec<K>) -> Fut,
        Fut: Future<Output = ApiResult<HashMap<K, Json>>>,
    {
        let slot: Arc<Slot<K>> = {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            let entry = open
                .entry(name.to_string())
                .or_insert_with(|| Arc::new(Slot::<K> { keys: Mutex::new(Vec::new()), result: OnceCell::new() }));
            match entry.clone().downcast::<Slot<K>>() {
                Ok(slot) => slot,
                Err(_) => return Err(ApiError::internal(anyhow::anyhow!("batch {name} is used with two key types"))),
            }
        };
        slot.keys.lock().unwrap_or_else(|e| e.into_inner()).push(key.clone());
        // Lets the siblings hand in their keys.
        tokio::task::yield_now().await;
        let result = slot
            .result
            .get_or_init(|| async {
                // Closed: who comes now starts the next batch.
                {
                    let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
                    if open.get(name).is_some_and(|current| {
                        current.clone().downcast::<Slot<K>>().is_ok_and(|current| Arc::ptr_eq(&current, &slot))
                    }) {
                        open.remove(name);
                    }
                }
                let mut keys = std::mem::take(&mut *slot.keys.lock().unwrap_or_else(|e| e.into_inner()));
                let mut seen = std::collections::HashSet::new();
                keys.retain(|key| seen.insert(key.clone()));
                fetch(keys).await.map_err(|error| {
                    if let ApiError::Internal(cause) = &error {
                        tracing::error!("Batch {name} failed: {cause:#}");
                    }
                    error.public_message()
                })
            })
            .await;
        match result {
            Ok(values) => Ok(values.get(&key).cloned().unwrap_or(Json::Null)),
            Err(message) => Err(ApiError::internal(anyhow::anyhow!("batch {name} failed: {message}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn siblings_are_fetched_at_once() {
        let batcher = Batcher::default();
        let fetches = AtomicUsize::new(0);
        let load = |key: i32| {
            let (batcher, fetches) = (&batcher, &fetches);
            async move {
                batcher
                    .load("Movie.images", key, |keys| async move {
                        fetches.fetch_add(1, Ordering::SeqCst);
                        Ok(keys.into_iter().filter(|key| *key != 3).map(|key| (key, Json::from(key * 10))).collect())
                    })
                    .await
            }
        };
        let (a, b, c, again) = tokio::join!(load(1), load(2), load(3), load(1));
        assert_eq!((a.unwrap(), b.unwrap(), c.unwrap(), again.unwrap()), (10.into(), 20.into(), Json::Null, 10.into()));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        // What comes afterwards is a batch of its own.
        assert_eq!(load(4).await.unwrap(), Json::from(40));
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_failed_fetch_fails_every_waiter() {
        let batcher = Batcher::default();
        let load = |key: i32| {
            let batcher = &batcher;
            async move { batcher.load("x", key, |_| async { Err(ApiError::NotFound) }).await }
        };
        let (a, b) = tokio::join!(load(1), load(2));
        assert!(a.is_err() && b.is_err());
    }
}
