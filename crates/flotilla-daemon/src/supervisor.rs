//! Bounded restart supervision: a controller run that ends with an error, such as a source of its
//! wakes stopping, is started again with exponential backoff and a capped budget.

use std::{future::Future, time::Duration};

use flotilla_resources::ResourceError;
use tracing::{error, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartBudgetExhausted {
    pub controller: &'static str,
    pub error: ResourceError,
    pub attempts: usize,
}

/// Bounded restart + exponential backoff config for [`supervise`].
#[derive(Debug, Clone)]
pub struct ControllerSupervision {
    /// Maximum number of consecutive failed runs before the supervisor gives up.
    pub max_consecutive_failures: usize,
    /// Long backoff before replenishing an exhausted budget.
    pub recovery_backoff: Duration,
    /// Backoff applied after the first failure; doubles each consecutive failure.
    pub initial_backoff: Duration,
    /// Cap on the doubled backoff.
    pub max_backoff: Duration,
    /// If a run survives at least this long before erroring, the consecutive-failure
    /// counter resets — a controller that runs for a minute and then trips on a
    /// new error is treated as fresh, not as accumulating toward exhaustion.
    pub success_reset_after: Duration,
}

impl Default for ControllerSupervision {
    fn default() -> Self {
        Self {
            max_consecutive_failures: 10,
            recovery_backoff: Duration::from_secs(300),
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(30),
            success_reset_after: Duration::from_secs(60),
        }
    }
}

/// Run `make_run` repeatedly with bounded restart + exponential backoff.
///
/// Returns when the controller returns `Ok(())` (clean shutdown — all watch
/// streams closed) or when the consecutive-failure budget is exhausted.
pub async fn supervise<F, Fut>(name: &'static str, config: ControllerSupervision, mut make_run: F) -> Result<(), RestartBudgetExhausted>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), ResourceError>>,
{
    let mut consecutive_failures: usize = 0;
    let mut backoff = config.initial_backoff;
    loop {
        let started_at = tokio::time::Instant::now();
        match make_run().await {
            Ok(()) => return Ok(()),
            Err(err) => {
                if started_at.elapsed() >= config.success_reset_after {
                    consecutive_failures = 0;
                    backoff = config.initial_backoff;
                }
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures >= config.max_consecutive_failures {
                    error!(
                        controller = name,
                        %err,
                        attempts = consecutive_failures,
                        "controller exhausted restart budget; caller must report health and schedule recovery",
                    );
                    return Err(RestartBudgetExhausted { controller: name, error: err, attempts: consecutive_failures });
                }
                warn!(
                    controller = name,
                    %err,
                    attempt = consecutive_failures,
                    backoff_ms = backoff.as_millis() as u64,
                    "controller errored; restarting after backoff",
                );
                tokio::time::sleep(backoff).await;
                backoff = backoff.saturating_mul(2).min(config.max_backoff);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use super::*;

    fn fast_config(max_consecutive_failures: usize) -> ControllerSupervision {
        ControllerSupervision {
            max_consecutive_failures,
            recovery_backoff: Duration::from_secs(300),
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(4),
            success_reset_after: Duration::from_secs(60),
        }
    }

    #[tokio::test]
    async fn supervise_returns_on_clean_ok() {
        let attempts = Arc::new(AtomicUsize::new(0));
        supervise("test", fast_config(3), {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        })
        .await
        .expect("clean run should not exhaust its budget");
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn supervise_restarts_until_run_succeeds() {
        let attempts = Arc::new(AtomicUsize::new(0));
        supervise("test", fast_config(5), {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        Err(ResourceError::other("flap"))
                    } else {
                        Ok(())
                    }
                }
            }
        })
        .await
        .expect("eventually successful run should not exhaust its budget");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn supervise_gives_up_after_max_consecutive_failures() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let exhausted = supervise("test", fast_config(2), {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err::<(), _>(ResourceError::other("permanent"))
                }
            }
        })
        .await
        .expect_err("permanent failure should exhaust its budget");
        // Budget of 2 means: 1st failure (cf=1, 1>=2 false) retries; 2nd (cf=2, 2>=2) gives up.
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(exhausted.controller, "test");
        assert_eq!(exhausted.attempts, 2);
        assert_eq!(exhausted.error, ResourceError::other("permanent"));
    }

    #[tokio::test(start_paused = true)]
    async fn supervise_resets_budget_after_long_run() {
        // Budget of 2 gives up on the 2nd consecutive failure. Scenario: 1 quick fail (cf=1),
        // 1 long fail that exceeds `success_reset_after` so cf resets to 0 then increments to 1,
        // then 1 quick fail (cf=2 → give up). Total 3 calls. Without the reset the supervisor
        // would have given up after call 2.
        let config = ControllerSupervision {
            max_consecutive_failures: 2,
            recovery_backoff: Duration::from_secs(300),
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(1),
            success_reset_after: Duration::from_millis(20),
        };
        let attempts = Arc::new(AtomicUsize::new(0));
        supervise("test", config, {
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n == 1 {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    Err::<(), _>(ResourceError::other("flap"))
                }
            }
        })
        .await
        .expect_err("third failure should exhaust the reset budget");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }
}
