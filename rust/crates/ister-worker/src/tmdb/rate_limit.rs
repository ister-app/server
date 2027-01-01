//! Keeps the requests to TMDB under its limit.

use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(1);

/// At most `max_requests_per_second` requests start in any one-second window, over all
/// handlers. TMDB allows roughly 40 per second; the default of 30 keeps a safe margin.
#[derive(Debug)]
pub struct TmdbRateLimiter {
    max_requests_per_second: u32,
    window: Mutex<Window>,
}

#[derive(Debug, Default)]
struct Window {
    started: Option<Instant>,
    requests: u32,
}

impl TmdbRateLimiter {
    pub fn new(max_requests_per_second: u32) -> Self {
        Self { max_requests_per_second, window: Mutex::new(Window::default()) }
    }

    /// Returns when a slot in the current window is free.
    pub async fn acquire(&self) {
        loop {
            let remaining = {
                // A poisoned lock leaves a counter and an instant, both still usable.
                let mut window = self.window.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = Instant::now();
                let started = match window.started {
                    Some(started) if now.duration_since(started) < WINDOW => started,
                    _ => {
                        window.started = Some(now);
                        window.requests = 0;
                        now
                    }
                };
                if window.requests < self.max_requests_per_second {
                    window.requests += 1;
                    return;
                }
                WINDOW.saturating_sub(now.duration_since(started))
            };
            tokio::time::sleep(remaining).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn acquires_within_limit_do_not_block() {
        let subject = TmdbRateLimiter::new(10);
        let start = Instant::now();
        for _ in 0..10 {
            subject.acquire().await;
        }
        let elapsed = start.elapsed().as_millis();
        assert!(elapsed < 500, "10 acquires within the limit should not block, took {elapsed}ms");
    }

    #[tokio::test]
    async fn acquire_beyond_limit_waits_for_next_window() {
        let subject = TmdbRateLimiter::new(2);
        let start = Instant::now();
        subject.acquire().await;
        subject.acquire().await;
        subject.acquire().await; // the third has to wait for the next one-second window
        let elapsed = start.elapsed().as_millis();
        assert!(elapsed >= 900, "third acquire should wait for the next window, took {elapsed}ms");
    }
}
