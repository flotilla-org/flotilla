//! Bounded host filesystem probes. A blocked privacy prompt must not occupy an
//! async worker, or create an unbounded queue of abandoned blocking tasks.
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use tokio::sync::Semaphore;

use crate::own_thread;

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn blocking<T: Send + 'static>(
    name: &'static str,
    timeout: Duration,
    probe: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Arc::new(Semaphore::new(8)));
    blocking_with_slots(name, timeout, probe, Arc::clone(slots)).await
}

/// [`blocking`] within the caller's own budget, `slots`.
pub async fn blocking_with_slots<T: Send + 'static>(
    name: &'static str,
    timeout: Duration,
    probe: impl FnOnce() -> Result<T, String> + Send + 'static,
    slots: Arc<Semaphore>,
) -> Result<T, String> {
    // Fail immediately rather than queue unrelated work behind pending prompts.
    let permit = slots.try_acquire_owned().map_err(|_| format!("{name} probe capacity exhausted"))?;
    let span = tracing::Span::current();
    tokio::time::timeout(timeout, async {
        // A thread of its own: a call that never returns must not keep one of the runtime's.
        own_thread::run(name, move || {
            // Retain the slot even if the caller times out. Blocking OS calls
            // cannot be cancelled; bounded capacity prevents retry storms.
            let _permit = permit;
            span.in_scope(probe)
        })
        .await
        .map_err(|error| format!("{name} probe task failed: {error}"))?
    })
    .await
    .map_err(|_| format!("{name} probe timed out after {timeout:?}"))?
}

pub async fn canonicalize(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let path = path.to_path_buf();
    blocking("canonicalize", PROBE_TIMEOUT, move || {
        std::fs::canonicalize(&path).map_err(|error| format!("resolve {}: {error}", path.display()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Saturated OS capacity fails promptly and never invokes a new OS call.
    #[tokio::test]
    async fn saturated_capacity_is_distinct_from_os_timeout() {
        let slots = Arc::new(Semaphore::new(1));
        let held = Arc::clone(&slots).acquire_owned().await.unwrap();
        let result = blocking_with_slots(
            "isolated",
            Duration::from_secs(5),
            || -> Result<(), String> {
                panic!("saturated probe must not start");
            },
            Arc::clone(&slots),
        )
        .await;
        assert_eq!(result.unwrap_err(), "isolated probe capacity exhausted");
        drop(held);
        assert_eq!(blocking_with_slots("isolated", Duration::from_secs(1), || Ok(42), slots).await, Ok(42));
    }
}
