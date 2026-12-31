//! Presentation gate for synchronized output (DEC mode 2026).
//!
//! A program brackets a repaint with begin/end synchronized update so its
//! terminal shows the finished frame, never an intermediate one. Transports
//! may split that repaint anywhere, so the engine can be observed mid-batch.
//! The engine keeps parsing and answering queries throughout; this gate sits
//! at the publication boundary and keeps consumers on the last completed
//! presentation until the batch ends.
//!
//! Behaviour, following Ghostty's application renderer:
//! - While held, nothing is published: the host keeps the last completed
//!   presentation, so no damage is acknowledged unseen.
//! - First frame: with no completed presentation to keep, one is rendered from
//!   current state; deferring would leave consumers with nothing.
//! - Engine damage is never consumed while held: renders are skipped and
//!   the daemon's screen-activity flush records activity only, so the
//!   completed frame carries every row written during the batch.
//! - Full-grid state reads (`FullSnapshot`) are not gated: they serve
//!   diagnostics and read/wait verbs rather than presentation.
//! - Resize and full reset end the batch inside the engine (Ghostty resets
//!   mode 2026 on both), so the next publication is immediate.
//! - An abandoned batch is ended after [`SYNCHRONIZED_OUTPUT_DEADLINE`] from
//!   when it was first observed, or as soon as the child exits. The host
//!   wakes for the deadline itself, without waiting for further output.

use std::time::{Duration, Instant};

#[cfg(all(test, feature = "ghostty-vt"))]
use cleat_protocol::provider::{DirtyState, TerminalRenderUpdate};

/// Recovery deadline for a batch that never ends; Ghostty uses the same.
pub(crate) const SYNCHRONIZED_OUTPUT_DEADLINE: Duration = Duration::from_millis(1000);

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum GateTransition {
    Unchanged,
    Held,
    Released,
}

#[derive(Debug, Default)]
pub(crate) struct PresentationGate {
    held_since: Option<Instant>,
    /// Whether a completed presentation has been published.
    published: bool,
}

impl PresentationGate {
    pub(crate) fn is_held(&self) -> bool {
        self.held_since.is_some()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.held_since.map(|since| since + SYNCHRONIZED_OUTPUT_DEADLINE)
    }

    pub(crate) fn expired(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|deadline| now >= deadline)
    }

    /// Follow the engine's synchronized-output mode. The deadline runs from
    /// the first observation of a batch; a batch ended and restarted within
    /// one read is indistinguishable from a continuing one.
    pub(crate) fn reconcile(&mut self, synchronized: bool, now: Instant) -> GateTransition {
        match (self.held_since, synchronized) {
            (None, true) => {
                self.held_since = Some(now);
                GateTransition::Held
            }
            (Some(_), false) => {
                self.held_since = None;
                GateTransition::Released
            }
            _ => GateTransition::Unchanged,
        }
    }

    /// True when a publication must be withheld: a batch is open and a
    /// completed presentation exists to stand in for it.
    pub(crate) fn withholding(&self) -> bool {
        self.is_held() && self.published
    }

    /// Record that a presentation was published.
    pub(crate) fn published(&mut self) {
        self.published = true;
    }
}

/// Drive `gate` the way the session actor does: reconcile after output was
/// fed, then publish. `None` while withheld. For tests that stand an engine in
/// for a session.
#[cfg(all(test, feature = "ghostty-vt"))]
pub(crate) fn publish_from_engine(
    gate: &mut PresentationGate,
    engine: &mut dyn crate::vt::VtEngine,
    dirty: DirtyState,
) -> Option<TerminalRenderUpdate> {
    gate.reconcile(engine.synchronized_output_active().unwrap(), Instant::now());
    if gate.withholding() {
        return None;
    }
    let update = engine.render_update(dirty).unwrap();
    gate.published();
    Some(update)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_from_first_observation_until_the_batch_ends() {
        let start = Instant::now();
        let mut gate = PresentationGate::default();
        assert_eq!(gate.reconcile(false, start), GateTransition::Unchanged);
        assert_eq!(gate.reconcile(true, start), GateTransition::Held);
        // Continued output inside the batch does not extend the deadline.
        assert_eq!(gate.reconcile(true, start + Duration::from_millis(900)), GateTransition::Unchanged);
        assert_eq!(gate.deadline(), Some(start + SYNCHRONIZED_OUTPUT_DEADLINE));
        assert!(!gate.expired(start + Duration::from_millis(999)));
        assert!(gate.expired(start + SYNCHRONIZED_OUTPUT_DEADLINE));
        assert_eq!(gate.reconcile(false, start + Duration::from_millis(950)), GateTransition::Released);
        assert_eq!(gate.deadline(), None);
    }

    #[test]
    fn withholds_only_after_a_completed_presentation() {
        let mut gate = PresentationGate::default();
        gate.reconcile(true, Instant::now());
        assert!(!gate.withholding(), "a first frame has nothing to stand in for it");
        gate.published();
        assert!(gate.withholding());
        gate.reconcile(false, Instant::now());
        assert!(!gate.withholding());
    }

    #[cfg(feature = "ghostty-vt")]
    mod ghostty {
        use super::super::*;
        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};

        fn text(update: &TerminalRenderUpdate) -> String {
            update
                .ops
                .iter()
                .flat_map(|op| &op.rows)
                .flat_map(|row| &row.cells)
                .flat_map(|cell| cell.graphemes.iter().copied())
                .filter_map(char::from_u32)
                .collect()
        }

        fn ready() -> (GhosttyVtEngine, PresentationGate) {
            let mut engine = GhosttyVtEngine::new(20, 3);
            let mut gate = PresentationGate::default();
            engine.feed(b"ready\x1b[?25h").unwrap();
            assert!(publish_from_engine(&mut gate, &mut engine, DirtyState::Full).unwrap().cursor.visible);
            (engine, gate)
        }

        #[test]
        fn synchronized_repaint_does_not_publish_hidden_cursor_mid_batch() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?2026h\x1b[?25l").unwrap();
            let during = publish_from_engine(&mut gate, &mut engine, DirtyState::Partial);
            engine.feed(b"x\x1b[?25h\x1b[?2026l").unwrap();
            let after = publish_from_engine(&mut gate, &mut engine, DirtyState::Partial).expect("the batch ended");
            assert!(during.is_none(), "published intermediate hidden cursor inside synchronized repaint");
            assert!(after.cursor.visible);
        }

        #[test]
        fn cells_written_mid_batch_are_withheld_then_delivered_whole() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?2026h\x1b[?25l\rhalf").unwrap();
            let during = publish_from_engine(&mut gate, &mut engine, DirtyState::Partial);
            assert!(during.is_none(), "mid-batch cells were published");
            // The withheld render never consumed the engine's damage, so the
            // completed frame still carries the rows written before the split.
            engine.feed(b"-done\x1b[?25h\x1b[?2026l").unwrap();
            let after = publish_from_engine(&mut gate, &mut engine, DirtyState::Partial).unwrap();
            assert!(text(&after).contains("half-done"), "completed frame lost mid-batch damage: {:?}", text(&after));
            assert!(after.cursor.visible);
        }

        #[test]
        fn whole_batch_in_one_delivery_publishes_the_completed_frame() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?2026h\x1b[?25l\rwhole\x1b[?25h\x1b[?2026l").unwrap();
            let update = publish_from_engine(&mut gate, &mut engine, DirtyState::Partial).unwrap();
            assert!(!gate.is_held());
            assert!(update.cursor.visible);
            assert!(text(&update).contains("whole"));
        }

        #[test]
        fn unsynchronized_cursor_hiding_is_published() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?25l").unwrap();
            assert!(!publish_from_engine(&mut gate, &mut engine, DirtyState::Partial).unwrap().cursor.visible);
        }

        #[test]
        fn first_frame_mid_batch_renders_current_state() {
            let mut engine = GhosttyVtEngine::new(20, 3);
            let mut gate = PresentationGate::default();
            engine.feed(b"\x1b[?2026hfirst").unwrap();
            let update = publish_from_engine(&mut gate, &mut engine, DirtyState::Full).unwrap();
            assert!(gate.is_held());
            assert!(text(&update).contains("first"));
        }

        #[test]
        fn resize_ends_the_batch() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?2026h\x1b[?25l").unwrap();
            publish_from_engine(&mut gate, &mut engine, DirtyState::Partial);
            assert!(gate.is_held());
            engine.resize(24, 4).unwrap();
            let update = publish_from_engine(&mut gate, &mut engine, DirtyState::Full).unwrap();
            assert!(!gate.is_held());
            assert_eq!((update.cols, update.rows), (24, 4));
        }

        #[test]
        fn ending_an_abandoned_batch_releases_the_engine_mode() {
            let (mut engine, mut gate) = ready();
            engine.feed(b"\x1b[?2026h").unwrap();
            publish_from_engine(&mut gate, &mut engine, DirtyState::Partial);
            engine.end_synchronized_output().unwrap();
            assert!(!engine.synchronized_output_active().unwrap());
            publish_from_engine(&mut gate, &mut engine, DirtyState::Partial);
            assert!(!gate.is_held());
            // A later batch is recognized afresh.
            engine.feed(b"\x1b[?2026h").unwrap();
            assert!(engine.synchronized_output_active().unwrap());
        }
    }
}
