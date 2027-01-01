//! One prepared contribution in, one retirement or receipt back.
//! The producer owns validation, preparation and reclamation. A host samples
//! at its own source boundary without waiting or taking ownership early.
use std::sync::Mutex;

struct State<T, R> {
    ready: Option<T>,
    retired: Option<R>,
}

/// Share one instance between a producer and a preparation owner. Observers
/// draw the owner's committed result, never competing to consume a proposal.
pub struct Handoff<T, R = T>(Mutex<State<T, R>>);

impl<T, R> Default for Handoff<T, R> {
    fn default() -> Self {
        Self(Mutex::new(State {
            ready: None,
            retired: None,
        }))
    }
}

impl<T, R> Handoff<T, R> {
    /// Producer only. Withdraw with None before preparing a replacement.
    /// Destruction of a superseded candidate happens outside the lock.
    pub fn publish(&self, candidate: Option<T>) -> Option<T> {
        std::mem::replace(&mut self.0.lock().unwrap().ready, candidate)
    }

    /// Producer only. A pending receipt prevents a second transfer.
    pub fn collect(&self) -> Option<R> {
        self.0.lock().unwrap().retired.take()
    }

    /// The closures run under the lock. Only test readiness and move values
    /// here. Return old resources to the producer instead of dropping them.
    pub fn try_apply(
        &self,
        due: impl FnOnce(&T) -> bool,
        apply: impl FnOnce(T) -> Option<R>,
    ) -> bool {
        let Ok(mut state) = self.0.try_lock() else {
            return false;
        };
        if state.retired.is_some() || !state.ready.as_ref().is_some_and(due) {
            return false;
        }
        let candidate = state.ready.take().unwrap();
        state.retired = apply(candidate);
        true
    }

    #[cfg(all(test, feature = "rehearsal", not(target_arch = "wasm32")))]
    pub(crate) fn pending(&self) -> bool {
        self.0.lock().unwrap().ready.is_some()
    }
}

#[test]
fn host_never_waits_or_discards_a_receipt() {
    let slot = Handoff::default();
    let mut current = 1;
    let mut observe =
        |tick| slot.try_apply(|v| *v <= tick, |v| Some(std::mem::replace(&mut current, v)));
    assert!(!observe(1));
    slot.publish(Some(2));
    {
        let _producer = slot.0.lock().unwrap();
        assert!(!observe(2));
    }
    assert_eq!(slot.publish(Some(3)), Some(2));
    assert!(!observe(2));
    assert!(observe(3));
    slot.publish(Some(4));
    assert!(!observe(4));
    assert_eq!(slot.collect(), Some(1));
    assert!(observe(5));
    assert_eq!(slot.collect(), Some(3));
    assert_eq!(current, 4);
}
