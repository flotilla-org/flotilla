//! Pinning: Keys the Grid holds at an edge of an axis, drawn in a pinned
//! Strip of their own while the scrolling Strip skips them.

use std::ops::Range;

use super::AxisState;
use crate::focus::FocusEnd;
use crate::snapshot::StripItem;
use crate::types::{Edge, Key, Position};

/// A pinned Key and what the axis knows of its Position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pin {
    pub(super) key: Key,
    /// Its last known Position, or `None` while it is dormant: its Key has
    /// left the axis, and the pin waits for it to come back.
    pub(super) at: Option<Position>,
    /// `Locate` answers still to come; only the last one is current.
    pub(super) due: u32,
    /// Whether a Window has held its Key since it was last asked about, so
    /// `at` is right though answers are due.
    pub(super) seen: bool,
}

impl AxisState {
    /// Pins `key` to `edge`, drawn just before the pinned `before` (at the
    /// end of the list for `None`, or if `before` is not pinned there),
    /// moving it there if it was pinned already. Returns whether anything
    /// changed.
    ///
    /// A Key outside the Window is drawn once its Position is known: from a
    /// Window that holds it, or from [`AxisState::place_pin`].
    pub fn pin_before(&mut self, edge: Edge, key: Key, before: Option<Key>) -> bool {
        if before == Some(key) {
            return false;
        }
        let was = self.pins.clone();
        let pin = self.take_pin(key).unwrap_or(Pin {
            key,
            at: self.measure.position_of(key),
            due: 0,
            seen: false,
        });
        let list = &mut self.pins[edge.index()];
        let at = (before.and_then(|b| list.iter().position(|p| p.key == b))).unwrap_or(list.len());
        list.insert(at, pin);
        if self.pins == was {
            return false;
        }
        self.sync_pins();
        true
    }

    /// Where a header dragged to `v` would be pinned: into the pinned Strip
    /// of the edge `v` is over, drawn before the pinned item whose first
    /// half `v` is in (`None` past the last), or into an edge whose Strip is
    /// empty while `v` is in its pin zone or past it, out of the scrolling
    /// region. `None` over the scrolling region.
    pub(crate) fn pin_slot(&self, v: f32) -> Option<(Edge, Option<Key>)> {
        let edge = Edge::ALL.into_iter().find(|&edge| {
            let empty = self.drawn_pins(edge).next().is_none();
            let zone = self.pin_zone > 0.0;
            match (edge, empty) {
                (Edge::Leading, true) => zone && v < self.header + self.pin_zone,
                (Edge::Leading, false) => v < self.scroll_start(),
                (Edge::Trailing, true) => zone && v >= self.extent - self.pin_zone,
                (Edge::Trailing, false) => v >= self.scroll_end(),
            }
        })?;
        let before = (self.pinned_items(edge))
            .find(|it| v < it.offset + it.size / 2.0)
            .and_then(|it| it.key);
        Some((edge, before))
    }

    /// Pins `key` to the end of `edge`'s list, as
    /// [`AxisState::pin_before`] does.
    pub fn pin(&mut self, edge: Edge, key: Key) -> bool {
        self.pin_before(edge, key, None)
    }

    /// Unpins `key`: it goes back to its Position in the scrolling Strip.
    /// Returns whether it was pinned.
    pub fn unpin(&mut self, key: Key) -> bool {
        let gone = self.take_pin(key).is_some();
        self.sync_pins();
        gone
    }

    fn take_pin(&mut self, key: Key) -> Option<Pin> {
        self.pins.iter_mut().find_map(|list| {
            let i = list.iter().position(|p| p.key == key)?;
            Some(list.remove(i))
        })
    }

    fn pin_mut(&mut self, key: Key) -> Option<&mut Pin> {
        self.pins.iter_mut().flatten().find(|p| p.key == key)
    }

    /// The Keys pinned to `edge`, in pin order, dormant pins included.
    pub fn pins(&self, edge: Edge) -> impl Iterator<Item = Key> + '_ {
        self.pins[edge.index()].iter().map(|p| p.key)
    }

    /// Whether `key` is pinned to either edge.
    pub fn is_pinned(&self, key: Key) -> bool {
        self.pins.iter().flatten().any(|p| p.key == key)
    }

    /// Says where the pinned `key` is now, for a Key the Window does not
    /// hold: at `at`, or (`None`) gone from the axis, so that the pin is
    /// dormant until it comes back. Does nothing for a Key not pinned.
    pub fn place_pin(&mut self, key: Key, at: Option<Position>) {
        if let Some(pin) = self.pin_mut(key) {
            pin.at = at;
            self.sync_pins();
        }
    }

    /// The `Locate` answers still due about the pinned `key`, if it is
    /// pinned.
    pub(crate) fn pin_due(&self, key: Key) -> Option<u32> {
        self.pins
            .iter()
            .flatten()
            .find(|p| p.key == key)
            .map(|p| p.due)
    }

    /// The pinned `key` was asked about, with `due` answers to come: until
    /// one or a Window places it, the scrolling Strip no longer skips it.
    pub(crate) fn pin_asked(&mut self, key: Key, due: u32) {
        if let Some(pin) = self.pin_mut(key) {
            pin.due = due;
            pin.seen = false;
            self.sync_pins();
        }
    }

    /// Sets the `Locate` answers still due about the pinned `key`.
    pub(crate) fn set_pin_due(&mut self, key: Key, due: u32) {
        if let Some(pin) = self.pin_mut(key) {
            pin.due = due;
        }
    }

    /// Whether a `Locate` about any pin is still due.
    pub(crate) fn pins_waiting(&self) -> bool {
        self.pins.iter().flatten().any(|p| p.due > 0)
    }

    /// The pinned Keys whose Position is not known: dormant pins.
    pub(crate) fn dormant_pins(&self) -> Vec<Key> {
        (self.pins.iter().flatten())
            .filter(|p| p.at.is_none())
            .map(|p| p.key)
            .collect()
    }

    /// Items were inserted or removed: each pin moves with its item, and
    /// one whose item was removed goes dormant.
    pub(crate) fn shift_pins(&mut self, map: impl Fn(Position) -> Option<Position>) {
        for pin in self.pins.iter_mut().flatten() {
            pin.at = pin.at.and_then(&map);
        }
        self.sync_pins();
    }

    /// The Key of the pinned item at Position `p`, if any.
    pub fn pinned_at(&self, p: Position) -> Option<Key> {
        let mut pins = self.pins.iter().flatten();
        pins.find(|pin| self.trusted(pin) == Some(p))
            .map(|pin| pin.key)
    }

    /// The pin's Position, when the Grid can act on it: the Window shows
    /// its Key there, or shows no other Key there and either no `Locate`
    /// about it is due or a Window has held it since it was asked about. A
    /// pin waiting for `Locate` is still drawn at its last known Position,
    /// but nothing is done at a Position it may have left.
    pub(super) fn trusted(&self, pin: &Pin) -> Option<Position> {
        let m = &self.measure;
        let p = pin.at.filter(|&p| p < m.count())?;
        match m.key_at(p) {
            Some(k) => (k == pin.key).then_some(p),
            None => (pin.due == 0 || pin.seen).then_some(p),
        }
    }

    /// The Key at `p`: from the Window, else from a pin drawn there.
    pub fn key_at(&self, p: Position) -> Option<Key> {
        self.measure.key_at(p).or_else(|| self.pinned_at(p))
    }

    /// Brings the pins up to date with the Window, which counts as an
    /// answer for any pinned Key it holds, and tells the measure which
    /// Positions the scrolling Strip skips: a pin's, unless the Window
    /// shows another Key there. Returns whether those Positions changed.
    pub(crate) fn sync_pins(&mut self) -> bool {
        let m = &self.measure;
        for pin in self.pins.iter_mut().flatten() {
            if let Some(p) = m.position_of(pin.key) {
                pin.at = Some(p);
                pin.seen = true;
            }
        }
        let skipped: Vec<Position> = (self.pins.iter().flatten())
            .filter_map(|pin| self.trusted(pin))
            .collect();
        self.measure.set_skipped(skipped)
    }

    /// The pins of `edge` that are drawn, in pin order: dormant pins are
    /// left out, and so are pins whose last known Position the count no
    /// longer reaches, unless a `Locate` about them is due: until it
    /// answers they are drawn as they were.
    pub(crate) fn drawn_pins(
        &self,
        edge: Edge,
    ) -> impl DoubleEndedIterator<Item = (Key, Position)> + '_ {
        let count = self.measure.count();
        (self.pins[edge.index()].iter())
            .filter_map(move |pin| Some((pin.key, pin.at.filter(|&p| p < count || pin.due > 0)?)))
    }

    /// Scrolls the least distance that shows the focused item, as
    /// [`AxisState::reveal`] does, unless its Key is drawn pinned, where it
    /// always shows: even while a `Locate` is due and the Window has moved
    /// past it, so its Position is not trusted.
    pub(crate) fn reveal_focused(&mut self, end: FocusEnd) -> bool {
        let pinned = |edge| self.drawn_pins(edge).any(|(k, _)| Some(k) == end.key);
        if Edge::ALL.into_iter().any(pinned) {
            return false;
        }
        self.reveal(end.position)
    }

    /// The pins of `edge` the Grid can act on, in pin order, at their
    /// trusted Positions (see [`AxisState::trusted`]): the Positions the
    /// scrolling Strip skips. Focus and the selection range step through
    /// these, never onto a pin whose `Locate` is still due.
    pub(crate) fn trusted_pins(&self, edge: Edge) -> impl Iterator<Item = (Key, Position)> + '_ {
        (self.pins[edge.index()].iter()).filter_map(|pin| Some((pin.key, self.trusted(pin)?)))
    }

    /// The pinned Strip of `edge` in pin order with a Gap between items, as
    /// it would draw unclipped: the leading one laid out from the Header
    /// Band, the trailing one laid out back from the viewport's far end, so
    /// its last item ends flush with it, or the End Gap before it.
    fn laid_out(&self, edge: Edge) -> Vec<StripItem> {
        let gap = self.measure.gap();
        let item = |(key, position)| StripItem {
            position,
            key: Some(key),
            offset: 0.0,
            size: self.measure.size_of(key),
        };
        let mut items: Vec<StripItem> = self.drawn_pins(edge).map(item).collect();
        match edge {
            Edge::Leading => {
                let mut offset = self.header;
                for it in &mut items {
                    it.offset = offset;
                    offset += it.size + gap;
                }
            }
            Edge::Trailing => {
                let mut end = self.far_end();
                for it in items.iter_mut().rev() {
                    it.offset = end - it.size;
                    end = it.offset - gap;
                }
            }
        }
        items
    }

    /// The pinned Strip of `edge` as drawn: laid out as [`Self::laid_out`]
    /// does, slid to show its focused item. Its items are clipped to
    /// [`Self::pinned_region`].
    pub(crate) fn pinned_items(&self, edge: Edge) -> impl Iterator<Item = StripItem> + '_ {
        let mut items = self.laid_out(edge);
        let slide = self.slide[edge.index()];
        for it in &mut items {
            match edge {
                Edge::Leading => it.offset -= slide,
                Edge::Trailing => it.offset += slide,
            }
        }
        items.into_iter()
    }

    /// Where the pinned Strips of both edges may draw. Together with their
    /// Edge Gaps they take at most the viewport past the Header Band (and
    /// short of the End Gap, with a trailing Strip), less the minimum
    /// scrolling region: the leading Strip first, then the
    /// trailing one, unless the focused item is in the trailing one, which
    /// then keeps room for it. Each clips at its inside end, and a Strip
    /// clipped whole keeps its Edge Gap.
    pub(crate) fn pinned_regions(&self) -> [Range<f32>; 2] {
        // Read every frame, so it steps as `laid_out` does and keeps nothing.
        let gap = self.measure.gap();
        let (mut offset, mut lead_items_end) = (self.header, None);
        for (key, _) in self.drawn_pins(Edge::Leading) {
            let size = self.measure.size_of(key);
            lead_items_end = Some(offset + size);
            offset += size + gap;
        }
        let far = self.far_end();
        let mut trail_items_start = None;
        for (key, _) in self.drawn_pins(Edge::Trailing).rev() {
            let end = trail_items_start.map_or(far, |start| start - gap);
            trail_items_start = Some(end - self.measure.size_of(key));
        }
        let want = [
            lead_items_end.map_or(0.0, |end| end - self.header),
            trail_items_start.map_or(0.0, |start| far - start),
        ];
        let empty = [lead_items_end.is_none(), trail_items_start.is_none()];
        let edge_gap = empty.map(|empty| if empty { 0.0 } else { self.edge_gap() });
        let focused =
            (self.focused).filter(|&key| self.drawn_pins(Edge::Trailing).any(|(k, _)| k == key));
        // The End Gap is kept past a trailing Strip only.
        let end = if empty[1] { self.extent } else { far };
        let room = (end - self.header - self.min_scrolling).max(0.0);
        // The trailing Strip keeps its Edge Gap, so its edge still shows.
        let kept = focused.map_or(0.0, |key| self.measure.size_of(key).min(want[1])) + edge_gap[1];
        let lead = (room - edge_gap[0] - kept).max(0.0);
        // A leading Strip that clips leaves the trailing one only what was
        // kept for its focused item: anything more is rounding.
        let trail = if want[0] > lead {
            kept - edge_gap[1]
        } else {
            (room - (want[0] + edge_gap[0]) - edge_gap[1]).max(0.0)
        };
        // Unclipped, each ends where its items do.
        let lead_end = match lead_items_end {
            Some(items_end) if want[0] <= lead => items_end,
            _ => self.header + lead.min(want[0]),
        };
        let trail_start = match trail_items_start {
            Some(items_start) if want[1] <= trail => items_start,
            _ => far - trail.min(want[1]),
        };
        // Sums round, so the regions are kept apart and inside the viewport.
        let lead_end = lead_end.min(end).max(self.header);
        let trail_start = (trail_start.max(lead_end + edge_gap[0] + edge_gap[1])).min(end);
        [self.header..lead_end, trail_start..end]
    }

    /// Where the pinned Strip of `edge` may draw.
    pub(crate) fn pinned_region(&self, edge: Edge) -> Range<f32> {
        self.pinned_regions()[edge.index()].clone()
    }

    /// How far the pinned Strip of `edge` slides to show the focused item,
    /// if that item is in it and clipped: so the item ends at the inside
    /// end of the region, or starts at its start if it is longer.
    pub(super) fn slide_for(&self, edge: Edge) -> f32 {
        let Some(key) = self.focused else {
            return 0.0;
        };
        let items = self.laid_out(edge);
        let Some(it) = items.iter().find(|it| it.key == Some(key)) else {
            return 0.0;
        };
        let region = self.pinned_region(edge);
        match edge {
            Edge::Leading => (it.end() - region.end)
                .min(it.offset - region.start)
                .max(0.0),
            Edge::Trailing => (region.start - it.offset).max(0.0),
        }
    }

    /// The last Position "freeze up to here" on the item at `p` pins: the
    /// items from the start to `p` not pinned already, as far as they fit
    /// whole after the leading pinned Strip and still leave the scrolling
    /// region, past the Edge Gap, room for an item of the default size and
    /// the minimum scrolling region.
    /// `None` if not even the first fits.
    pub(crate) fn fits_through(&self, p: Position) -> Option<Position> {
        let (m, end) = (&self.measure, self.scroll_end());
        let mut offset =
            (self.laid_out(Edge::Leading).last()).map_or(self.header, |it| it.end() + m.gap());
        let scrolls = m.default_size().max(self.min_scrolling);
        let mut last = None;
        for q in 0..=p.min(m.count().saturating_sub(1)) {
            if m.skipped(q) {
                continue;
            }
            let size = m.size_at(q);
            if offset + size + self.edge_gap() + scrolls > end {
                break;
            }
            offset += size + m.gap();
            last = Some(q);
        }
        last
    }

    /// Whether the Window holds every Key a freeze through `last` waits
    /// for.
    pub(crate) fn freeze_ready(&self, last: Position) -> bool {
        (0..=last).all(|p| self.measure.skipped(p) || self.measure.key_at(p).is_some())
    }

    /// Where the scrolling Strip starts: past the Header Band and the
    /// leading pinned Strip's region, with the Edge Gap after it.
    pub fn scroll_start(&self) -> f32 {
        if self.drawn_pins(Edge::Leading).next().is_none() {
            return self.header;
        }
        self.pinned_region(Edge::Leading).end + self.edge_gap()
    }

    /// Where the scrolling Strip ends: at the viewport's far end, or the
    /// Edge Gap before the trailing pinned Strip's region.
    pub fn scroll_end(&self) -> f32 {
        if self.drawn_pins(Edge::Trailing).next().is_none() {
            return self.extent;
        }
        self.pinned_region(Edge::Trailing).start - self.edge_gap()
    }
}
