//! Pinning: Keys the Grid holds at an edge of an axis, drawn in a pinned
//! Strip of their own while the scrolling Strip skips them.

use crate::effect::Effect;
use crate::grid::Grid;
use crate::grouping::GRAND_TOTAL;
use crate::notice::placement;
use crate::snapshot::ScrollAnchor;
use crate::sort::Located;
use crate::types::{Axis, Edge, Key, Position};
use crate::view::single;

impl Grid {
    /// Pins the items with `keys` on `axis` to `edge`, in that order, drawn
    /// just before the pinned `before` (after the last for `None`).
    pub(crate) fn pin_before(&mut self, axis: Axis, edge: Edge, keys: &[Key], before: Option<Key>) {
        let was = self.pin_lists(axis);
        for &key in keys {
            if self.axis_mut(axis).pin_before(edge, key, before) {
                if self.axis(axis).measure().position_of(key).is_none() {
                    self.locate_pin(axis, key);
                }
                self.pending_damage.layout = true;
            }
        }
        self.announce_pins(axis, was);
    }

    /// Pins the item with `key` on `axis` to `edge`: it is drawn in that
    /// edge's pinned Strip, after the Keys pinned there before, however the
    /// axis is sorted or scrolled. A Key pinned already moves to the end of
    /// `edge`'s list. A Key outside the Window is found with `Locate`, and
    /// drawn once `located` answers.
    pub fn pin(&mut self, axis: Axis, edge: Edge, key: Key) {
        self.pin_before(axis, edge, &[key], None);
    }

    /// How far, along `axis`, the zone at each end of its scrolling region
    /// reaches while headers are dragged: a drop there, or past it over the
    /// Header Band or beyond the viewport, pins to that edge when its pinned
    /// Strip is empty; 0 turns that off. Default a quarter of the axis's
    /// default item size, which leaves the first item's first half room to
    /// drop before it; it follows `set_default_size` until the host sets a
    /// zone of another size (one set to exactly that quarter still follows).
    /// Values that are not finite and non-negative are ignored.
    pub fn set_pin_zone(&mut self, axis: Axis, size: f32) {
        if self.axis_mut(axis).set_pin_zone(size) {
            self.pending_damage.selection = true;
        }
    }

    /// Unpins the item with `key` on `axis`: it goes back to its Position in
    /// the scrolling Strip, and the Scroll Anchor stays where it is.
    pub fn unpin(&mut self, axis: Axis, key: Key) {
        let before = self.pin_lists(axis);
        if self.axis_mut(axis).unpin(key) {
            self.pending_damage.layout = true;
            self.resume_focus();
            self.announce_pins(axis, before);
        }
    }

    /// Makes `keys` the pins of `edge` on `axis`, in that order, say to
    /// restore a saved layout: Keys pinned there before and not listed are
    /// unpinned, a listed Key pinned to the other edge moves here, and a
    /// Key listed twice counts once. A Key outside the Window is found with
    /// `Locate`, and one the Table Source does not have sleeps as a dormant
    /// pin until it comes back.
    pub fn set_pins(&mut self, axis: Axis, edge: Edge, keys: &[Key]) {
        let before = self.pin_lists(axis);
        let st = self.axis_mut(axis);
        let mut listed: Vec<Key> = Vec::new();
        for &key in keys {
            if !listed.contains(&key) {
                listed.push(key);
            }
        }
        let unlisted: Vec<Key> = (st.pins(edge)).filter(|k| !listed.contains(k)).collect();
        let unpinned = !unlisted.is_empty();
        for key in unlisted {
            st.unpin(key);
        }
        let mut new = Vec::new();
        for &key in &listed {
            let pinned = st.is_pinned(key);
            st.pin(edge, key);
            if !pinned && st.measure().position_of(key).is_none() {
                new.push(key);
            }
        }
        for key in new {
            self.locate_pin(axis, key);
        }
        if self.pin_lists(axis) != before {
            self.pending_damage.layout = true;
            if unpinned {
                self.resume_focus();
            }
            self.announce_pins(axis, before);
        }
    }

    /// Pins the Grand Total of `axis` at the trailing edge, or unpins it:
    /// say to restore a saved layout after its View Spec is requested,
    /// which pins a Grand Total placed after by default. Pinning does
    /// nothing unless the latest View Spec places the one Grand Total after.
    pub fn set_grand_total_pinned(&mut self, axis: Axis, pinned: bool) {
        let i = axis.index();
        if !pinned {
            self.unpin(axis, GRAND_TOTAL);
            if single(self.latest_view(), axis)
                && !self.view.totals_pinned[i].contains(&GRAND_TOTAL)
            {
                self.view.totals_pinned[i].push(GRAND_TOTAL);
            }
        } else if single(self.latest_view(), axis) {
            self.pin_grand_total(axis);
        }
    }

    /// Pins the Grand Total of `axis` at the trailing edge, recorded as
    /// pinned by default so that an unpin of the user's sticks.
    pub(crate) fn pin_grand_total(&mut self, axis: Axis) {
        self.pin_before(axis, Edge::Trailing, &[GRAND_TOTAL], None);
        let pinned = &mut self.view.totals_pinned[axis.index()];
        if !pinned.contains(&GRAND_TOTAL) {
            pinned.push(GRAND_TOTAL);
        }
    }

    /// The Keys pinned to each edge of `axis`, in pin order.
    fn pin_lists(&self, axis: Axis) -> [Vec<Key>; 2] {
        let st = self.axis(axis);
        Edge::ALL.map(|edge| st.pins(edge).collect())
    }

    /// Queues `PinsChanged` for each edge of `axis` whose pins differ from
    /// `before`, in place of one queued for it already.
    fn announce_pins(&mut self, axis: Axis, before: [Vec<Key>; 2]) {
        let now = self.pin_lists(axis);
        for (edge, keys) in Edge::ALL.into_iter().zip(now) {
            if keys == before[edge.index()] {
                continue;
            }
            self.effects.retain(|s| {
                !matches!(&s.effect, Effect::PinsChanged { axis: a, edge: e, .. } if (*a, *e) == (axis, edge))
            });
            self.push(Effect::PinsChanged { axis, edge, keys });
        }
    }

    /// Whether a pin on either axis waits for `Locate`: focus moves wait
    /// too, since the order items are drawn in, which they step through,
    /// is not known until it answers.
    pub(crate) fn pins_waiting(&self) -> bool {
        (self.axes.iter()).any(|st| st.pins_waiting())
    }

    /// "Freeze up to here": pins every item from the start of `axis` to the
    /// one with `key`, in their current order, to the leading edge after the
    /// Keys pinned there already. Items pinned already keep their places,
    /// and only what fits whole in the scrolling region as it stands, less
    /// room for one item of the default size to scroll, is pinned, so on a
    /// long way to `key` the freeze stops short. On a
    /// leading pin it unpins the pins after it instead; on a trailing pin
    /// it does nothing, as on a Key outside the Window. If the Window does
    /// not hold every Key to freeze, the axis scrolls to its start and the
    /// freeze finishes once the next Window does; a Change Notice on the axis
    /// first drops it.
    pub fn freeze(&mut self, axis: Axis, key: Key) {
        self.freezing[axis.index()] = None;
        let st = self.axis(axis);
        let leading: Vec<Key> = st.pins(Edge::Leading).collect();
        if let Some(i) = leading.iter().position(|&k| k == key) {
            for &key in &leading[i + 1..] {
                self.unpin(axis, key);
            }
            return;
        }
        if st.pins(Edge::Trailing).any(|k| k == key) {
            return;
        }
        let Some(last) = (st.measure().position_of(key)).and_then(|p| st.fits_through(p)) else {
            return;
        };
        let ready = st.freeze_ready(last);
        self.freezing[axis.index()] = Some(last);
        if !ready {
            self.axis_mut(axis).place_anchor(ScrollAnchor::default());
            self.pending_damage.layout = true;
            return;
        }
        self.finish_freeze(axis);
    }

    /// Pins what a freeze waits for, once the Window holds every Key of it.
    pub(crate) fn finish_freeze(&mut self, axis: Axis) {
        let st = self.axis(axis);
        let Some(last) = self.freezing[axis.index()] else {
            return;
        };
        if !st.freeze_ready(last) {
            return;
        }
        let m = st.measure();
        let keys: Vec<Key> = (0..=last)
            .filter(|&p| !m.skipped(p))
            .filter_map(|p| m.key_at(p))
            .collect();
        self.freezing[axis.index()] = None;
        for key in keys {
            self.pin(axis, Edge::Leading, key);
        }
    }

    /// Asks where the pinned `key` on `axis` is now.
    fn locate_pin(&mut self, axis: Axis, key: Key) {
        let Some(due) = self.axis(axis).pin_due(key) else {
            return;
        };
        let due = self.request_locate(axis, key, due);
        self.axis_mut(axis).set_pin_due(key, due);
    }

    /// The pinned Keys on `axis` may have moved or left: each is asked
    /// about, and drawn at its last known Position until the answer.
    pub(crate) fn locate_pins(&mut self, axis: Axis) {
        let st = self.axis(axis);
        let keys: Vec<Key> = Edge::ALL.into_iter().flat_map(|e| st.pins(e)).collect();
        for key in keys {
            self.locate_pin(axis, key);
        }
    }

    /// Items were inserted on `axis`: a dormant pin's Key may be among them,
    /// so each dormant pin is asked about again.
    pub(crate) fn locate_dormant_pins(&mut self, axis: Axis) {
        let keys = self.axis(axis).dormant_pins();
        for key in keys {
            self.locate_pin(axis, key);
        }
    }

    /// A `located` answer about a pinned Key: found, it is drawn at its new
    /// Position; gone, the pin goes dormant until its Key comes back.
    pub(crate) fn pin_located(&mut self, axis: Axis, key: Key, answer: Located) {
        let count = self.axis(axis).measure().count();
        let st = self.axis_mut(axis);
        let Some(due) = st.pin_due(key).filter(|&due| due > 0) else {
            return;
        };
        st.set_pin_due(key, due - 1);
        if due > 1 {
            return;
        }
        st.place_pin(key, placement(answer, count).ok());
        self.pending_damage.layout = true;
        self.resume_focus();
    }

    /// Items were inserted or removed on `axis`: each pin moves with its
    /// item, and one whose item was removed goes dormant.
    pub(crate) fn shift_pins(&mut self, axis: Axis, map: impl Fn(Position) -> Option<Position>) {
        self.axis_mut(axis).shift_pins(map);
    }
}
