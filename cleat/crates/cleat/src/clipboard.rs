//! Which attached client a session's live clipboard writes go to.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, MutexGuard,
};

use cleat_protocol::clipboard::{ClipboardEvent, ClipboardQueue};

pub(crate) struct ClipboardRouter {
    pub(crate) target: Option<u128>,
    epoch: [u8; 16],
    connection_epoch: u64,
    sequence: u64,
    suspended: bool,
    pub(crate) queue: ClipboardQueue,
}
impl Default for ClipboardRouter {
    fn default() -> Self {
        Self {
            target: None,
            epoch: uuid::Uuid::new_v4().into_bytes(),
            connection_epoch: 0,
            sequence: 0,
            suspended: false,
            queue: Default::default(),
        }
    }
}
impl ClipboardRouter {
    fn advance_connection_epoch(&mut self) {
        if let Some(epoch) = self.connection_epoch.checked_add(1) {
            self.connection_epoch = epoch;
        } else {
            // Rotate the identity namespace instead of reusing an old epoch.
            self.epoch = uuid::Uuid::new_v4().into_bytes();
            self.connection_epoch = 0;
            self.sequence = 0;
        }
    }
    pub(crate) fn set_target(&mut self, target: Option<u128>) {
        if target != self.target {
            self.queue.clear();
            self.advance_connection_epoch();
            self.target = target;
        }
    }
    #[cfg(unix)]
    pub(crate) fn suspend(&mut self) {
        self.queue.clear();
        self.advance_connection_epoch();
        self.suspended = true;
    }
    #[cfg(unix)]
    pub(crate) fn resume(&mut self) {
        self.suspended = false;
    }
    pub(crate) fn accept(&mut self, mut event: ClipboardEvent) -> bool {
        let Some(sequence) = self.sequence.checked_add(1) else {
            self.queue.dropped = self.queue.dropped.saturating_add(1);
            return false;
        };
        self.sequence = sequence;
        if self.target.is_none() || self.suspended {
            self.queue.dropped = self.queue.dropped.saturating_add(1);
            return false;
        }
        event.session_epoch = self.epoch;
        event.connection_epoch = self.connection_epoch;
        event.sequence = self.sequence;
        self.queue.push(event)
    }
    pub(crate) fn pop_for(&mut self, target: u128) -> Option<ClipboardEvent> {
        if self.target == Some(target) {
            self.queue.pop()
        } else {
            None
        }
    }
    pub(crate) fn drain(&mut self, target: u128) -> Vec<ClipboardEvent> {
        if self.target != Some(target) {
            return Vec::new();
        }
        std::iter::from_fn(|| self.queue.pop()).collect()
    }
}

/// The router shared between a session actor, which mutates it, and the
/// session handle, which polls it without a round trip. The lock is held only
/// for queue operations, never across a blocking call.
#[derive(Clone, Default)]
pub(crate) struct SharedClipboard(Arc<SharedClipboardInner>);
#[derive(Default)]
struct SharedClipboardInner {
    router: Mutex<ClipboardRouter>,
    /// Fixed for the life of the session's VT engine; published once at startup.
    supported: AtomicBool,
}
impl SharedClipboard {
    pub(crate) fn lock(&self) -> MutexGuard<'_, ClipboardRouter> {
        // Queue operations leave the router consistent, so poison is harmless.
        self.0.router.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    pub(crate) fn set_supported(&self, supported: bool) {
        self.0.supported.store(supported, Ordering::Release);
    }
    pub(crate) fn supported(&self) -> bool {
        self.0.supported.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(text: Option<String>) -> ClipboardEvent {
        ClipboardEvent { session_epoch: [0; 16], connection_epoch: 0, sequence: 0, destination: 0, text }
    }
    #[test]
    fn pop_for_delivers_in_order_to_the_target_only_and_counts_invalid_writes() {
        let shared = SharedClipboard::default();
        let mut router = shared.lock();
        router.set_target(Some(7));
        for text in ["a", "b"] {
            assert!(router.accept(event(Some(text.into()))));
        }
        assert!(!router.accept(event(Some(String::new()))), "empty text is invalid");
        assert_eq!(router.queue.dropped, 1);
        assert!(router.pop_for(8).is_none(), "a non-target receives nothing");
        let first = router.pop_for(7).unwrap();
        let second = router.pop_for(7).unwrap();
        assert_eq!((first.text.as_deref(), first.sequence), (Some("a"), 1));
        assert_eq!((second.text.as_deref(), second.sequence), (Some("b"), 2));
        assert_eq!(first.session_epoch, second.session_epoch);
        assert!(router.pop_for(7).is_none());
    }
    #[test]
    fn exhausted_connection_epoch_rotates_identity_and_discards_pending() {
        let mut router = ClipboardRouter::default();
        router.set_target(Some(1));
        router.connection_epoch = u64::MAX;
        assert!(router.accept(event(None)));
        let old_epoch = router.epoch;
        router.set_target(Some(2));
        assert!(router.drain(2).is_empty());
        assert!(router.accept(event(None)));
        let next = router.drain(2).pop().unwrap();
        assert_ne!(next.session_epoch, old_epoch);
        assert_eq!(next.connection_epoch, 0);
        assert_eq!(next.sequence, 1);
        #[cfg(unix)]
        {
            router.connection_epoch = u64::MAX;
            router.suspend();
            assert_ne!(router.epoch, next.session_epoch);
            assert_eq!(router.connection_epoch, 0);
        }
    }
    #[test]
    fn exhausted_sequence_drops_without_reusing_identity() {
        let mut router = ClipboardRouter::default();
        router.set_target(Some(1));
        router.sequence = u64::MAX - 1;
        assert!(router.accept(event(None)));
        assert_eq!(router.drain(1)[0].sequence, u64::MAX);
        assert!(!router.accept(event(None)));
        assert!(!router.accept(event(None)));
        assert!(router.drain(1).is_empty());
        assert_eq!(router.queue.dropped, 2);
    }
    #[test]
    fn controller_epoch_fences_pending_effects_and_transfer() {
        // Every target change discards old effects; watchers and late/reconnected
        // controllers never receive a pending event from an earlier activation.
        let mut router = ClipboardRouter::default();
        assert!(!router.accept(event(Some("unattached".into()))));
        router.set_target(Some(1));
        assert!(router.accept(event(Some("first".into()))));
        assert!(router.drain(2).is_empty());
        router.set_target(Some(2));
        assert!(router.drain(1).is_empty());
        assert!(router.drain(2).is_empty());
        assert!(router.accept(event(None)));
        let first = router.drain(2).pop().unwrap();
        assert!(router.drain(2).is_empty());
        router.set_target(None);
        router.set_target(Some(2));
        assert!(router.accept(event(Some("new connection".into()))));
        let second = router.drain(2).pop().unwrap();
        assert!(second.connection_epoch > first.connection_epoch);
        assert!(second.sequence > first.sequence);
        assert_eq!(second.session_epoch, first.session_epoch);
        #[cfg(unix)]
        {
            assert!(router.accept(event(None)));
            router.suspend();
            assert!(!router.accept(event(None)));
            assert!(router.drain(2).is_empty());
            router.resume();
            assert!(router.accept(event(None)));
            assert!(router.drain(2)[0].connection_epoch > second.connection_epoch);
        }
        assert_ne!(ClipboardRouter::default().epoch, router.epoch);
    }
}
