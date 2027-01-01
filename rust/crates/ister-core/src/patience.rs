//! Waits out a database that cannot be reached, or a metadata provider that says it is busy,
//! before a failed handler is handed to the retry layer.
//!
//! The retry is three attempts within about six seconds, which is right for a race between two
//! handlers and far too short for a database restart or failover: every event that was being
//! handled at that moment would end up in the dead-letter queue although nothing was wrong with
//! it. While the database is away no handler can do anything useful, so the task may as well
//! wait here. The wait must not hold a database connection: a handler opens its transaction
//! inside `handle`.

use std::future::Future;
use std::time::Duration;

use crate::HandlerError;

/// About two and a half minutes in all, per attempt of the retry layer.
pub const WAITS: [Duration; 5] = [
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(40),
    Duration::from_secs(50),
];

/// Runs the handler, again after each wait for as long as it fails on an unreachable database
/// or a busy provider.
pub async fn run<F, Fut>(handler: F) -> Result<(), HandlerError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), HandlerError>>,
{
    run_with(handler, &WAITS, tokio::time::sleep).await
}

pub async fn run_with<F, Fut, S, SFut>(mut handler: F, waits: &[Duration], mut sleep: S) -> Result<(), HandlerError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), HandlerError>>,
    S: FnMut(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut waited = 0;
    loop {
        match handler().await {
            Ok(()) => return Ok(()),
            Err(error) => {
                if waited >= waits.len() || !error.is_worth_waiting_for() {
                    return Err(error);
                }
                let wait = waits[waited];
                waited += 1;
                let what = if matches!(error, HandlerError::ProviderBusy(_)) {
                    "A metadata provider is busy"
                } else {
                    "The database cannot be reached"
                };
                tracing::warn!(
                    "{what} ({error}); trying the handler again in {} s ({waited}/{})",
                    wait.as_secs(),
                    waits.len()
                );
                sleep(wait).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn waits_for_the_database_and_then_succeeds() {
        let calls = AtomicUsize::new(0);
        let slept = AtomicUsize::new(0);
        let result = run_with(
            || async {
                if calls.fetch_add(1, Ordering::SeqCst) < 2 { Err(sqlx::Error::PoolTimedOut.into()) } else { Ok(()) }
            },
            &WAITS,
            |_| async {
                slept.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(slept.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn gives_up_after_the_last_wait() {
        let calls = AtomicUsize::new(0);
        let result = run_with(
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(HandlerError::provider_busy("503"))
            },
            &WAITS,
            |_| async {},
        )
        .await;
        assert!(matches!(result, Err(HandlerError::ProviderBusy(_))));
        assert_eq!(calls.load(Ordering::SeqCst), WAITS.len() + 1);
    }

    #[tokio::test]
    async fn another_failure_is_not_waited_for() {
        let calls = AtomicUsize::new(0);
        let result = run_with(
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(HandlerError::from(anyhow::anyhow!("no such movie")))
            },
            &WAITS,
            |_| async {},
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
