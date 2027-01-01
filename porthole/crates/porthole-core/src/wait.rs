use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::element::Stopped;

/// Conditions that `wait` can block on.
///
/// `threshold_pct` on Stable and Dirty is the percentage of pixels (0.0–100.0)
/// that must differ between consecutive samples (Stable) or from the initial
/// sample (Dirty) to count as a "real" change. Tolerates things like blinking
/// terminal cursors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WaitCondition {
    Stable {
        #[serde(default = "default_stable_window_ms")]
        window_ms: u64,
        #[serde(default = "default_threshold_pct")]
        threshold_pct: f64,
    },
    Dirty {
        #[serde(default = "default_threshold_pct")]
        threshold_pct: f64,
    },
    Exists,
    Gone,
    TitleMatches {
        pattern: String,
    },
    /// Something in the surface matches `selector`.
    Element {
        selector: String,
    },
}

impl WaitCondition {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Stable { .. } => "stable",
            Self::Dirty { .. } => "dirty",
            Self::Exists => "exists",
            Self::Gone => "gone",
            Self::TitleMatches { .. } => "title_matches",
            Self::Element { .. } => "element",
        }
    }
}

fn default_stable_window_ms() -> u64 {
    1500
}

fn default_threshold_pct() -> f64 {
    1.0
}

pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const WAIT_SAMPLE_INTERVAL: Duration = Duration::from_millis(100);

/// Outcome of a successful wait.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitOutcome {
    /// [`WaitCondition::name`]
    pub condition: String,
    pub elapsed_ms: u64,
}

/// Diagnostic payload returned with `wait_timeout` errors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LastObserved {
    FrameChange {
        last_change_ms_ago: u64,
        last_change_pct: f64,
    },
    Presence {
        alive: bool,
    },
    Title {
        title: Option<String>,
    },
    /// None when the surface could not be read.
    Element {
        present: Option<bool>,
    },
}

/// Returned by `Adapter::wait` when the deadline passes before the condition
/// is satisfied. Contains real diagnostics populated by the adapter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitTimeout {
    pub last_observed: LastObserved,
    pub elapsed_ms: u64,
}

/// Waits for `read` to find an element. A window often can't be read while it changes, so a
/// failed read is not the end of the wait.
pub async fn until_present<R: Future<Output = Result<bool, Stopped>>>(
    mut read: impl FnMut() -> R,
    deadline: Instant,
) -> Result<WaitOutcome, WaitTimeout> {
    let start = Instant::now();
    loop {
        let present = read().await.ok();
        let elapsed_ms = start.elapsed().as_millis() as u64;
        if present == Some(true) {
            return Ok(WaitOutcome {
                condition: "element".into(),
                elapsed_ms,
            });
        }
        if Instant::now() >= deadline {
            return Err(WaitTimeout {
                last_observed: LastObserved::Element { present },
                elapsed_ms,
            });
        }
        tokio::time::sleep(WAIT_SAMPLE_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorCode, PortholeError};

    fn unreadable() -> Result<bool, Stopped> {
        Err(PortholeError::new(ErrorCode::InternalError, "the window changed").into())
    }

    #[tokio::test(start_paused = true)]
    async fn an_element_may_take_a_moment_and_the_window_be_unreadable_meanwhile() {
        let mut reads = [Ok(false), unreadable(), Ok(true)].into_iter();
        let deadline = Instant::now() + Duration::from_secs(3600);
        let waited = until_present(|| std::future::ready(reads.next().unwrap()), deadline).await;
        assert_eq!(waited.unwrap().condition, "element");
        assert!(reads.next().is_none());
    }

    #[tokio::test]
    async fn a_wait_that_runs_out_says_whether_the_window_could_be_read() {
        for (read, present) in [(Ok(false), Some(false)), (unreadable(), None)] {
            let mut read = Some(read);
            let waited = until_present(|| std::future::ready(read.take().unwrap()), Instant::now()).await;
            assert_eq!(waited.unwrap_err().last_observed, LastObserved::Element { present });
        }
    }

    #[test]
    fn stable_condition_uses_defaults() {
        let json = r#"{"type":"stable"}"#;
        let c: WaitCondition = serde_json::from_str(json).unwrap();
        assert!(matches!(c, WaitCondition::Stable { window_ms: 1500, threshold_pct } if (threshold_pct - 1.0).abs() < 1e-9));
    }

    #[test]
    fn dirty_condition_uses_default_threshold() {
        let json = r#"{"type":"dirty"}"#;
        let c: WaitCondition = serde_json::from_str(json).unwrap();
        assert!(matches!(c, WaitCondition::Dirty { threshold_pct } if (threshold_pct - 1.0).abs() < 1e-9));
    }

    #[test]
    fn title_matches_requires_pattern() {
        let json = r#"{"type":"title_matches","pattern":"^foo"}"#;
        let c: WaitCondition = serde_json::from_str(json).unwrap();
        assert!(matches!(c, WaitCondition::TitleMatches { pattern } if pattern == "^foo"));
    }

    #[test]
    fn exists_and_gone_serialize_as_tagged_empties() {
        let exists_json = serde_json::to_string(&WaitCondition::Exists).unwrap();
        assert_eq!(exists_json, r#"{"type":"exists"}"#);
        let gone_json = serde_json::to_string(&WaitCondition::Gone).unwrap();
        assert_eq!(gone_json, r#"{"type":"gone"}"#);
    }

    #[test]
    fn an_element_wait_says_what_it_last_saw() {
        let condition: WaitCondition = serde_json::from_str(r#"{"type":"element","selector":"button"}"#).unwrap();
        assert_eq!(condition, WaitCondition::Element { selector: "button".into() });
        let seen = |present| serde_json::to_string(&LastObserved::Element { present }).unwrap();
        assert_eq!(seen(Some(false)), r#"{"kind":"element","present":false}"#);
        assert_eq!(seen(None), r#"{"kind":"element","present":null}"#);
    }
}
