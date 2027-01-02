//! What a client holds of a session it is attached to: each view's role, size
//! and place in the history, and the frames still to be shown.

use std::collections::BTreeMap;

use crate::history::{Kept, Need, Scrolled};
use cleat_protocol::{
    clipboard::ClipboardQueue,
    history::{HistoryExtent, HistoryRows},
    image_delivery::{Image, ImageReceiver, RenderBundle},
    limit::{Refusal, Rights},
    message::ClientMessage,
    packet::{ChannelRole, RoleState, SizeVote, DEFAULT_VIEW},
    protocol::{AttachmentIdentity, ChildExit},
    provider::{
        DirtyState, TerminalCursor, TerminalRenderUpdate, TerminalRenderUpdateOpKind, TerminalResizeEvent, TerminalScrollbarState,
        TerminalViewLink, TerminalViewportKind, TerminalVirtualPlacement, ViewState, ViewStatus, ViewportCommand,
    },
    render_cache::PacketRenderCache,
    vt::TerminalModeState,
};

/// State the last consumed render packet left behind. Used to answer
/// scrollbar/extent queries between packets and to synthesize a clean update
/// when the caller asks for one while nothing is pending.
#[derive(Clone, Debug)]
pub(crate) struct LastKnown {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) viewport_kind: TerminalViewportKind,
    pub(crate) scrollback_offset_rows: u64,
    pub(crate) scrollbar: TerminalScrollbarState,
    pub(crate) terminal_modes: TerminalModeState,
    pub(crate) cursor: TerminalCursor,
    pub(crate) render_generation: u64,
    pub(crate) virtual_placements: Vec<TerminalVirtualPlacement>,
}

impl LastKnown {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            viewport_kind: TerminalViewportKind::LiveNormal,
            scrollback_offset_rows: 0,
            scrollbar: TerminalScrollbarState::for_live_viewport(TerminalViewportKind::LiveNormal, rows),
            terminal_modes: TerminalModeState::default(),
            cursor: TerminalCursor::default(),
            render_generation: 0,
            virtual_placements: Vec::new(),
        }
    }

    pub(crate) fn absorb(&mut self, update: &TerminalRenderUpdate) {
        self.cols = update.cols;
        self.rows = update.rows;
        self.viewport_kind = update.viewport_kind;
        self.scrollback_offset_rows = update.scrollback_offset_rows;
        self.scrollbar = update.scrollbar;
        self.terminal_modes = update.terminal_modes;
        self.cursor = update.cursor;
        self.render_generation = update.render_generation;
        self.virtual_placements = update.virtual_placements.clone();
    }

    pub(crate) fn clean_update(&self) -> TerminalRenderUpdate {
        TerminalRenderUpdate {
            cols: self.cols,
            rows: self.rows,
            geometry: Default::default(),
            viewport_kind: self.viewport_kind,
            scrollback_offset_rows: self.scrollback_offset_rows,
            scrollbar: self.scrollbar,
            terminal_modes: self.terminal_modes,
            render_generation: self.render_generation,
            cursor: self.cursor,
            dirty: DirtyState::Clean,
            ops: Vec::new(),
            image_resources: Vec::new(),
            image_placements: Vec::new(),
            virtual_placements: self.virtual_placements.clone(),
        }
    }
}

/// One attachment to a session: a channel, and one or more views of it. The
/// default view opens with the channel.
#[derive(Debug)]
pub struct Attachment {
    pub(crate) session_id: String,
    pub(crate) clipboard: ClipboardQueue,
    pub(crate) clipboard_upstream_dropped: u64,
    pub(crate) images: ImageReceiver,
    pub(crate) identity: AttachmentIdentity,
    /// Set when the daemon reported an error for this channel (e.g. the
    /// session went away).
    pub(crate) closed: Option<String>,
    /// Why it closed, where the daemon refused it for a reason it has a name for.
    pub(crate) refusal: Option<Refusal>,
    /// Set when the daemon reported that the session's program exited.
    pub(crate) exit: Option<ChildExit>,
    /// The current connection speaks the views protocol: per-view messages
    /// are wrapped and live views share the attachment's live stream.
    pub(crate) views_protocol: bool,
    /// Views protocol: the latest live render nobody has consumed yet. The
    /// first live view to consume it acks it.
    pub(crate) live_pending: Option<RenderBundle>,
    /// Views protocol: the attachment's live frame, so a view that is behind
    /// (or new) catches up with one coalesced update.
    live: PacketRenderCache,
    /// The scrollback, from a daemon that gives its rows by position.
    kept: Kept,
    pub(crate) views: BTreeMap<u32, View>,
    pub(crate) next_view: u32,
}

/// One view of an attachment: its own role, size, history position and
/// presented frame.
#[derive(Debug)]
pub(crate) struct View {
    /// Latest un-consumed render addressed to this view: a legacy channel's
    /// render, or a history frame. The ack-gated protocol guarantees at most
    /// one arrives before we ack, and we ack on consumption.
    pub(crate) pending: Option<TerminalRenderUpdate>,
    pub(crate) pending_images: Vec<Image>,
    pub(crate) pending_links: Vec<TerminalViewLink>,
    pub(crate) view_state: ViewState,
    pub(crate) role_state: Option<RoleState>,
    pub(crate) last: LastKnown,
    /// Size the caller wants; re-asserted after every reconnect.
    pub(crate) desired_geometry: TerminalResizeEvent,
    /// What the caller wants to do; requested on every (re)open with take=false —
    /// control lost across a disconnect is re-taken explicitly, not silently.
    pub(crate) desired_rights: Rights,
    /// Role the daemon granted (None until the first RoleState arrives).
    pub(crate) granted_role: Option<ChannelRole>,
    /// Asked on this connection to drive, and not refused. The daemon reads
    /// the request before any input sent after it, so input need not wait for
    /// the answer; until that comes, `granted_role` may answer an earlier request.
    pub(crate) asked_to_drive: bool,
    /// Views protocol: showing a history frame rather than the live stream.
    pub(crate) history: bool,
    /// Where it is in the scrollback that the attachment keeps, if not live.
    pub(crate) place: Option<Scrolled>,
    /// The history and row that the daemon was last asked to draw it from.
    asked_at: Option<(u64, u64)>,
    /// Views protocol: the live frame generation this view last presented.
    pub(crate) live_generation: u64,
    /// Why this view cannot be served, e.g. the daemon predates views.
    pub(crate) closed: Option<String>,
}

impl View {
    pub(crate) fn new(geometry: TerminalResizeEvent, rights: Rights) -> Self {
        Self {
            pending: None,
            pending_images: Vec::new(),
            pending_links: Vec::new(),
            view_state: Default::default(),
            role_state: None,
            last: LastKnown::new(geometry.cols, geometry.rows),
            desired_geometry: geometry,
            desired_rights: rights,
            granted_role: None,
            asked_to_drive: false,
            history: false,
            place: None,
            asked_at: None,
            live_generation: 0,
            closed: None,
        }
    }

    /// The grant and anything in flight died with the connection or host.
    pub(crate) fn reset(&mut self) {
        self.granted_role = None;
        self.asked_to_drive = false;
        self.place = None;
        self.asked_at = None;
        self.follow_live();
    }

    /// Drop its own frames, and catch up from the live one.
    fn follow_live(&mut self) {
        self.pending = None;
        self.pending_images.clear();
        self.pending_links.clear();
        self.history = false;
        self.live_generation = 0;
    }

    fn go(&mut self, place: Option<Scrolled>, notice: Option<String>) {
        if place.is_none() && self.place.is_some() {
            self.live_generation = 0;
        }
        self.place = place;
        let status = if place.is_some() { ViewStatus::History } else { ViewStatus::Live };
        self.view_state = ViewState { status, notice };
    }
}

/// Which render credit a consumed render releases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderAck {
    /// The channel's unwrapped stream: a views attachment's live stream, or a
    /// legacy channel's one stream.
    Channel(u64),
    /// A views-protocol view's history frame.
    View(u32, u64),
}

/// A render taken for presentation by one view.
#[derive(Debug)]
pub(crate) struct Consumed {
    pub(crate) update: TerminalRenderUpdate,
    pub(crate) images: Vec<Image>,
    pub(crate) links: Vec<TerminalViewLink>,
    pub(crate) ack: Option<RenderAck>,
}

impl Attachment {
    pub(crate) fn new(session_id: String, identity: AttachmentIdentity, geometry: TerminalResizeEvent, rights: Rights) -> Self {
        let mut slot = Self::without_views(session_id, identity);
        slot.views.insert(DEFAULT_VIEW, View::new(geometry, rights));
        slot
    }

    /// An attachment that opens with no views; its first view opens later.
    pub(crate) fn without_views(session_id: String, identity: AttachmentIdentity) -> Self {
        Self {
            session_id,
            clipboard: Default::default(),
            clipboard_upstream_dropped: 0,
            images: Default::default(),
            identity,
            closed: None,
            refusal: None,
            exit: None,
            views_protocol: false,
            live_pending: None,
            live: Default::default(),
            kept: Kept::default(),
            views: BTreeMap::new(),
            next_view: DEFAULT_VIEW + 1,
        }
    }

    /// Who the daemon was told this attachment is for.
    pub fn identity(&self) -> &AttachmentIdentity {
        &self.identity
    }

    /// Whether it holds views beside its default one.
    pub fn has_other_views(&self) -> bool {
        self.views.keys().any(|view| *view != DEFAULT_VIEW)
    }

    pub(crate) fn view(&self, view: u32) -> Option<&View> {
        self.views.get(&view)
    }

    pub(crate) fn view_mut(&mut self, view: u32) -> Option<&mut View> {
        self.views.get_mut(&view)
    }

    pub(crate) fn has_controller(&self) -> bool {
        self.views.values().any(|view| view.granted_role == Some(ChannelRole::Controller))
    }

    /// Whether any view may say what size the session is.
    pub(crate) fn has_sizer(&self) -> bool {
        self.views
            .values()
            .filter_map(|view| view.role_state.as_ref().filter(|_| view.granted_role.is_some()))
            .any(|state| state.role == ChannelRole::Controller && state.size_vote != SizeVote::None)
    }

    /// A view's reason it cannot be served: its own, or the attachment's.
    pub(crate) fn view_closed(&self, view: u32) -> Option<&str> {
        self.closed.as_deref().or_else(|| self.views.get(&view).map_or(Some("view is closed"), |view| view.closed.as_deref()))
    }

    /// Whether `view` has presented, or can present, a frame.
    pub(crate) fn view_streaming(&self, view: u32) -> bool {
        let Some(slot) = self.views.get(&view) else {
            return false;
        };
        slot.pending.is_some()
            || slot.last.render_generation > 0
            || (self.views_protocol && !slot.history && (self.live_pending.is_some() || self.live.latest_generation().is_some()))
    }

    pub(crate) fn dirty(&self, view: u32) -> DirtyState {
        let Some(slot) = self.views.get(&view) else {
            return DirtyState::Clean;
        };
        if let Some(update) = &slot.pending {
            return update_dirty_state(update);
        }
        if !self.views_protocol || slot.history {
            return DirtyState::Clean;
        }
        if let Some(at) = slot.place {
            return match self.live.latest() {
                _ if self.live_pending.is_some() => DirtyState::Partial,
                Some(live) if !at.served && !at.shown && self.kept.has(at.top, live) => DirtyState::Full,
                _ => DirtyState::Clean,
            };
        }
        let cached = self.live.latest_generation();
        match &self.live_pending {
            Some(pending) if cached.is_none_or(|generation| generation == slot.live_generation) => {
                update_dirty_state(&pending.packet.update)
            }
            Some(_) => DirtyState::Full,
            None => match cached {
                Some(generation) if generation > slot.live_generation => {
                    if self.live.full_since(slot.live_generation) {
                        DirtyState::Full
                    } else {
                        DirtyState::Partial
                    }
                }
                _ => DirtyState::Clean,
            },
        }
    }

    /// Take the next render for `view`, or None when it has nothing new. A
    /// view that is in step with the live stream gets the daemon's update as
    /// sent; one that is behind gets a coalesced catch-up from the live frame.
    pub(crate) fn consume(&mut self, view: u32) -> Option<Consumed> {
        let views_protocol = self.views_protocol;
        let slot = self.views.get_mut(&view)?;
        if let Some(update) = slot.pending.take() {
            let ack =
                if views_protocol { RenderAck::View(view, update.render_generation) } else { RenderAck::Channel(update.render_generation) };
            let images = std::mem::take(&mut slot.pending_images);
            let links = std::mem::take(&mut slot.pending_links);
            return Some(slot.present(update, images, links, Some(ack), views_protocol));
        }
        if !views_protocol || slot.history {
            return None;
        }
        if let Some(at) = slot.place {
            let arrived = self.live_pending.take();
            let ack = arrived.as_ref().map(|live| RenderAck::Channel(live.packet.update.render_generation));
            if let Some(arrived) = arrived {
                self.live.store(arrived);
            }
            let live = self.live.latest()?;
            let (latest, height) = (live.packet.update.render_generation, live.packet.update.rows);
            let on_screen = at.top + u64::from(height) > live.packet.history.map_or(0, |history| history.end);
            let stands = at.shown && slot.last.rows == height && (!on_screen || slot.live_generation == latest);
            if !at.served && !stands && self.kept.has(at.top, live) {
                slot.live_generation = latest;
                slot.place = Some(Scrolled { shown: true, ..at });
                let (update, links) = self.kept.frame(at.top, self.live.since(0)?);
                return Some(slot.present(update, Vec::new(), links, ack, true));
            }
            // Nothing to draw, but the scrollback has grown beneath it.
            ack?;
            let mut update = slot.last.clean_update();
            if at.shown {
                update.scrollbar = self.kept.scrollbar(at.top, slot.last.rows);
                update.scrollback_offset_rows = update.scrollbar.viewport_top_row;
            }
            return Some(slot.present(update, Vec::new(), Vec::new(), ack, true));
        }
        let mut ack = None;
        let mut in_step = None;
        if let Some(pending) = self.live_pending.take() {
            ack = Some(RenderAck::Channel(pending.packet.update.render_generation));
            if self.live.latest_generation().is_none_or(|generation| generation == slot.live_generation) {
                in_step = Some(pending.packet.update.clone());
            }
            self.live.store(pending);
        }
        let latest = self.live.latest_generation()?;
        let update = match in_step {
            Some(update) => update,
            None if latest > slot.live_generation => self.live.since(slot.live_generation)?.packet.update,
            None => return None,
        };
        slot.live_generation = latest;
        let bundle = self.live.latest().expect("live frame stored above");
        let (images, links) = (bundle.images.clone(), bundle.packet.links.clone());
        Some(slot.present(update, images, links, ack, true))
    }

    /// Forget everything delivered over a connection that is gone.
    pub(crate) fn reset_for_reopen(&mut self) {
        self.clipboard.clear();
        self.images = Default::default();
        self.live_pending = None;
        self.live = Default::default();
        self.kept = Default::default();
        for view in self.views.values_mut() {
            view.reset();
        }
    }
}

/// Views that move through the scrollback which the attachment keeps.
impl Attachment {
    /// The scrollback as of the last frame, from a daemon that gives its rows by
    /// position.
    pub fn history(&self) -> Option<HistoryExtent> {
        self.kept.extent()
    }

    pub(crate) fn scroll(&mut self, view: u32, command: ViewportCommand) {
        if let Some(slot) = self.views.get_mut(&view) {
            let place = self.kept.moved(slot.place, command);
            slot.go(place, None);
        }
    }

    pub(crate) fn modes(&self) -> TerminalModeState {
        self.live_pending.as_ref().or(self.live.latest()).map(|live| live.packet.update.terminal_modes).unwrap_or_default()
    }

    /// Take the extent that a frame of any view came with.
    pub(crate) fn framed(&mut self, extent: Option<HistoryExtent>, update: &TerminalRenderUpdate) {
        let before: Vec<_> = self.views.values().map(|view| view.place).collect();
        let shape = (update.cols, update.terminal_modes.active_alternate_screen);
        self.kept.framed(extent, shape, self.views.values_mut().map(|view| &mut view.place));
        for (view, was) in self.views.values_mut().zip(before) {
            let (now, notice) = match (was, std::mem::replace(&mut view.place, was)) {
                (Some(_), None) => (None, "History was cleared; returned to live"),
                (Some(was), Some(now)) if was.top < now.top && self.kept.extent().is_some_and(|extent| extent.first == now.top) => {
                    (Some(now), "Earlier history was discarded")
                }
                (_, now) => {
                    view.place = now;
                    continue;
                }
            };
            view.go(now, Some(notice.into()));
        }
    }

    /// Whether a frame that the daemon drew for `view` is still wanted.
    /// `update` is its own, and `extent` was taken already.
    pub(crate) fn wants_drawn(&mut self, view: u32, extent: HistoryExtent, update: &TerminalRenderUpdate) -> bool {
        let Some(slot) = self.views.get_mut(&view).filter(|slot| slot.asked_at.is_some()) else { return false };
        if slot.asked_at.is_some_and(|(id, _)| id != extent.id) {
            let top = extent.first + update.scrollback_offset_rows;
            slot.asked_at = Some((extent.id, top));
            slot.place = Some(Scrolled { top, served: true, shown: true });
        }
        true
    }

    /// The daemon says that `view` is live.
    pub(crate) fn returned_to_live(&mut self, view: u32, state: ViewState) {
        let Some(slot) = self.views.get_mut(&view) else { return };
        if slot.place.is_some() && !slot.history {
            return;
        }
        if slot.history {
            (slot.place, slot.asked_at) = (None, None);
            slot.follow_live();
        }
        slot.view_state = state;
    }

    pub(crate) fn history_arrived(&mut self, rows: HistoryRows) {
        let tops: Vec<u64> = self.views.values().filter_map(|view| view.place.map(|at| at.top)).collect();
        self.kept.answered(rows, &tops);
    }

    /// What to say to the daemon so that every view can show its place.
    pub(crate) fn follow_history(&mut self, channel: u32) -> Vec<(u32, ClientMessage)> {
        let mut say = Vec::new();
        let Some(extent) = self.kept.extent() else { return say };
        let live = self.live.latest();
        let height = live.or(self.live_pending.as_ref()).map_or(0, |live| live.packet.update.rows);
        for (view, slot) in &mut self.views {
            if let Some(at) = slot.place.as_mut().filter(|at| !at.served) {
                match self.kept.needs(at.top, height, live) {
                    Need::Nothing => {}
                    Need::Frame => at.served = true,
                    Need::Rows(request) => {
                        self.kept.asking(request);
                        say.push((*view, ClientMessage::History { channel, request }));
                    }
                }
            }
            let wanted = slot.place.filter(|at| at.served).map(|at| (extent.id, at.top));
            if wanted != slot.asked_at {
                slot.asked_at = wanted;
                say.push((
                    *view,
                    match wanted {
                        Some((history, row)) => ClientMessage::ViewportAt { channel, view: *view, history, row },
                        None => {
                            slot.follow_live();
                            ClientMessage::Viewport { channel, view: *view, command: ViewportCommand::Bottom }
                        }
                    },
                ));
            }
        }
        say
    }
}

impl View {
    fn present(
        &mut self,
        mut update: TerminalRenderUpdate,
        images: Vec<Image>,
        links: Vec<TerminalViewLink>,
        ack: Option<RenderAck>,
        monotonic: bool,
    ) -> Consumed {
        // A view switching between history frames and the live stream must
        // not see its render generation go backwards.
        if monotonic && self.last.render_generation > 0 {
            update.render_generation = update.render_generation.max(self.last.render_generation.saturating_add(1));
        }
        self.last.absorb(&update);
        Consumed { update, images, links, ack }
    }
}

fn update_dirty_state(update: &TerminalRenderUpdate) -> DirtyState {
    let full = update.dirty == DirtyState::Full
        || update.ops.iter().any(|op| op.kind == TerminalRenderUpdateOpKind::FullVisibleReplace)
        || update.ops.iter().any(|op| op.kind == TerminalRenderUpdateOpKind::ScrollCopy);
    if full {
        DirtyState::Full
    } else {
        DirtyState::Partial
    }
}
