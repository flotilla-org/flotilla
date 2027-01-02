//! The client's logic: which sessions it is attached to, their views, the
//! daemon's directory, and when to connect again.
//!
//! It opens nothing, reads no clock and encodes nothing. Its caller says what
//! happened, with the time where that matters, and then does what
//! [`Client::next_action`] gives until there is no more. After a change that
//! someone looking would see, [`Client::take_changed`] is true once. While
//! [`Client::deadline`] has a time, the caller calls [`Client::tick`] then.
//!
//! Times count from any one moment the caller chooses, because a browser has
//! no `Instant`.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    time::Duration,
};

use cleat_protocol::{
    clipboard::ClipboardEvent,
    image_backing::ImageBacking,
    image_delivery::{Image, RenderBundle},
    limit::{Refusal, Rights},
    message::{ClientMessage, DaemonMessage, InvalidImage},
    packet::{
        ActivityEvent, ChannelRole, CloseChannel, DirectoryDaemon, DirectoryDelta, DirectoryEntry, DirectorySnapshot, ImageFile,
        ImageFileResult, ObservationEvent, OpenAttachment, OpenChannel, OpenView, RecognizerObservation, RenderPacket, Resize, RoleRequest,
        RoleState, SessionObservation, SizeVote, CHANNEL_CONTROL, DEFAULT_VIEW, VIEWS_PROTOCOL_VERSION,
    },
    program_status::ProgramStatusSource,
    protocol::{AttachmentIdentity, ChildExit},
    provider::{
        DirtyState, TerminalInputEvent, TerminalKeyAction, TerminalMouseEvent, TerminalMouseEventKind, TerminalRenderUpdate,
        TerminalResizeEvent, TerminalScrollbackExtent, TerminalScrollbarState, TerminalViewLink, TerminalViewportKind, ViewState,
        ViewStatus, ViewportCommand,
    },
    screen_activity::ScreenActivity,
};
use serde::Serialize;

use crate::{
    attachment::{Attachment, RenderAck, View},
    handshake::Connected,
};

const RECONNECT_BACKOFF_START: Duration = Duration::from_millis(100);
const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(2);
/// How often in a row a connection may open and end again at once, each time
/// without an error, before that counts as one ([`Retry::UntilFailure`]).
const QUICK_ENDS: u32 = 5;
/// A connection that held this long was not one of those.
const SETTLED: Duration = Duration::from_secs(2);

/// What to do when the connection cannot be opened or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Open it again, however it ended.
    Always,
    /// Open it again only after an end without an error, and not for ever: for
    /// a transport whose failure a person must look at. After
    /// [`Client::disconnected`] it waits for [`Client::ended`].
    UntilFailure,
}

/// What the caller must do next.
#[derive(Debug)]
pub enum Action {
    /// Open a connection, then call [`Client::connected`] or
    /// [`Client::connect_failed`].
    Connect,
    /// Close the connection, then call [`Client::disconnected`].
    Disconnect,
    Send(ClientMessage),
    /// Open an image file the daemon offered, then call
    /// [`Client::image_opened`].
    OpenImage {
        channel: u32,
        file: ImageFile,
    },
}

/// The connection as someone looking at it sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConnectionStatus {
    pub connected: bool,
    /// Why it is down.
    pub error: Option<String>,
    /// Why, where a daemon refused this client for a reason that has a name.
    pub refusal: Option<Refusal>,
    /// What the daemon warned of as the connection opened, e.g. that cycle
    /// protection does not cover remote relationships. Never part of the
    /// rendered content.
    pub warning: Option<String>,
    /// False once the connection is no longer opened again.
    pub retrying: bool,
}

/// How far a view is from showing its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// Nothing has arrived to show.
    Connecting,
    Streaming,
    Disconnected,
    /// The session, its attachment or the view is gone.
    Closed,
}

/// What is known of the program in a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Unknown,
    Running,
    Exited(ChildExit),
}

/// A frame for one view to show.
#[derive(Debug)]
pub struct Frame {
    pub update: TerminalRenderUpdate,
    pub images: Vec<Image>,
    pub links: Vec<TerminalViewLink>,
}

/// The daemon's sessions.
#[derive(Debug, Default)]
pub struct Directory {
    pub daemon: Option<DirectoryDaemon>,
    pub entries: HashMap<String, DirectoryEntry>,
    /// Goes up with every change, so that a reader can tell that there was one.
    pub generation: u64,
}

impl Directory {
    fn replace(&mut self, snapshot: DirectorySnapshot) {
        self.daemon = snapshot.daemon;
        self.entries = snapshot.sessions.into_iter().map(|entry| (entry.session_id.clone(), entry)).collect();
        self.generation = self.generation.wrapping_add(1);
    }

    fn apply(&mut self, delta: DirectoryDelta) {
        if let Some(daemon) = delta.daemon {
            self.daemon = Some(daemon);
        }
        for entry in delta.upserted {
            self.entries.insert(entry.session_id.clone(), entry);
        }
        for session_id in delta.removed_session_ids {
            self.entries.remove(&session_id);
        }
        self.generation = self.generation.wrapping_add(1);
    }
}

/// What the daemon last said it sees of a session, on this connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub session: SessionObservation,
    /// The daemon says all of it. Otherwise it is an older one, pieced together from its
    /// activity events: `None` in [`SessionObservation::output_changed_at_unix_ms`] means
    /// that it does not say, and a recognizer has only its id, from the session's tags, and
    /// its roles.
    pub whole: bool,
}

/// The sessions' observations, on a connection opened for them.
#[derive(Debug, Default)]
pub struct Observations {
    /// Empty while the connection is down: what was last seen is not what is.
    pub sessions: HashMap<String, Observation>,
    /// Why the daemon stopped observing for this connection.
    pub refused: Option<String>,
    exits: Vec<(String, ChildExit)>,
}

impl Observations {
    fn observed(&mut self, event: ObservationEvent) {
        match event {
            ObservationEvent::Observed(session) => {
                self.sessions.insert(session.session_id.clone(), Observation { session, whole: true });
            }
            ObservationEvent::Exited { session_id, exit_code } => {
                self.sessions.remove(&session_id);
                self.exits.push((session_id, exit_code.map_or(ChildExit::Unknown, ChildExit::Code)));
            }
            _ => {}
        }
    }

    /// An older daemon's event. Once a newer process has the session, the older one's say
    /// nothing more of it.
    fn older(&mut self, event: ActivityEvent) {
        match event {
            ActivityEvent::ActivityChanged { session, .. } | ActivityEvent::MembershipAdded { session, .. } => {
                self.edit(session.session_id, session.tags, |known| {
                    known.activity = session.activity;
                    known.stable_since_unix_ms = session.stable_since_unix_ms;
                });
            }
            ActivityEvent::MembershipRemoved { session_id, .. } => {
                if self.sessions.get(&session_id).is_some_and(|known| !known.whole) {
                    self.sessions.remove(&session_id);
                }
            }
            // An older daemon's records do not say whether the program reported before.
            ActivityEvent::ProgramStatusChanged { session, .. } => self.edit(session.session_id, session.tags, |known| {
                known.program_reported |= session.records.iter().any(|record| record.source == ProgramStatusSource::Osc7501);
                known.program_status = session.records;
            }),
            ActivityEvent::RolesChanged { session_id, tags, roles, .. } => self.edit(session_id, tags, |known| {
                if let Some(recognizer) = &mut known.recognizer {
                    recognizer.roles = roles.into_iter().map(Into::into).collect();
                }
            }),
            _ => {}
        }
    }

    /// What an older daemon's event comes to, as an observation: for a daemon
    /// that passes them on to a client with no word for such events.
    pub fn translate(&mut self, event: ActivityEvent) -> Option<ObservationEvent> {
        let session_id = match &event {
            ActivityEvent::ActivityChanged { session, .. } | ActivityEvent::MembershipAdded { session, .. } => session.session_id.clone(),
            ActivityEvent::ProgramStatusChanged { session, .. } => session.session_id.clone(),
            ActivityEvent::RolesChanged { session_id, .. } => session_id.clone(),
            _ => return None,
        };
        self.older(event);
        self.sessions.get(&session_id).map(|known| ObservationEvent::Observed(known.session.clone()))
    }

    fn edit(&mut self, session_id: String, tags: Vec<String>, edit: impl FnOnce(&mut SessionObservation)) {
        let known = self.sessions.entry(session_id).or_insert_with_key(|id| Observation {
            session: SessionObservation {
                session_id: id.clone(),
                tags: Vec::new(),
                activity: ScreenActivity::Stable,
                stable_since_unix_ms: 0,
                output_changed_at_unix_ms: None,
                program_status: Vec::new(),
                program_reported: false,
                recognizer: None,
            },
            whole: false,
        });
        if known.whole {
            return;
        }
        let session = &mut known.session;
        let id = tags.iter().find_map(|tag| tag.strip_prefix("recognizer:"));
        if session.recognizer.as_ref().map(|recognizer| recognizer.id.as_str()) != id {
            session.recognizer = id.map(|id| RecognizerObservation { id: id.into(), revision: 0, error: None, roles: Vec::new() });
        }
        session.tags = tags;
        edit(session);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting {
        until: Duration,
    },
    Connecting,
    Connected {
        since: Duration,
        /// When to say that this client is still there, and how often.
        alive: Option<(Duration, Duration)>,
    },
    /// Down, until [`Client::ended`] says how it ended.
    Ending {
        held: Duration,
    },
    GivenUp,
}

fn viewless_unsupported() -> String {
    format!("the daemon predates views (protocol {VIEWS_PROTOCOL_VERSION}) and cannot attach without a default view")
}

fn views_unsupported() -> String {
    format!("the daemon predates views (protocol {VIEWS_PROTOCOL_VERSION}); open another session handle instead")
}

const DOWN: &str = "daemon connection is down";
const CHANNEL_CLOSED: &str = "session channel is closed";

/// One connection to a daemon and everything attached over it.
#[derive(Debug)]
pub struct Client {
    retry: Retry,
    phase: Phase,
    backoff: Duration,
    /// A caller has reason to believe that the daemon can be reached now, so
    /// the next failure is not waited out.
    retry_now: bool,
    quick_ends: u32,
    status: ConnectionStatus,
    /// The daemon has views: each has its own messages, and live ones share
    /// the attachment's stream. Without them a channel has its default view.
    views: bool,
    next_channel: u32,
    attachments: BTreeMap<u32, Attachment>,
    directory: Directory,
    observations: Observations,
    /// Channels that a daemon of the previous release is about to close
    /// because their session moved.
    moved: HashSet<u32>,
    actions: VecDeque<Action>,
    changed: bool,
}

impl Client {
    pub fn new(retry: Retry) -> Self {
        Self {
            retry,
            phase: Phase::Waiting { until: Duration::ZERO },
            backoff: RECONNECT_BACKOFF_START,
            retry_now: false,
            quick_ends: 0,
            status: ConnectionStatus { retrying: true, ..Default::default() },
            views: false,
            next_channel: 1,
            attachments: BTreeMap::new(),
            directory: Directory::default(),
            observations: Observations::default(),
            moved: HashSet::new(),
            actions: VecDeque::new(),
            changed: false,
        }
    }

    pub fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// When to call [`Self::tick`], if nothing happens before.
    pub fn deadline(&self) -> Option<Duration> {
        match self.phase {
            Phase::Waiting { until } => Some(until),
            Phase::Connected { alive, .. } => alive.map(|(next, _)| next),
            _ => None,
        }
    }

    pub fn tick(&mut self, now: Duration) {
        match &mut self.phase {
            Phase::Waiting { until } if *until <= now => self.connect(),
            Phase::Connected { alive: Some((next, every)), .. } if *next <= now => {
                *next = now + *every;
                self.actions.push_back(Action::Send(ClientMessage::Alive));
            }
            _ => {}
        }
    }

    fn connect(&mut self) {
        self.phase = Phase::Connecting;
        self.actions.push_back(Action::Connect);
    }

    /// The connection is open. Everything attached is attached again.
    pub fn connected(&mut self, now: Duration, connected: Connected) {
        self.phase = Phase::Connected { since: now, alive: connected.alive_every.map(|every| (now + every, every)) };
        self.backoff = RECONNECT_BACKOFF_START;
        self.retry_now = false;
        self.status = ConnectionStatus { connected: true, error: None, refusal: None, warning: connected.warning, retrying: true };
        self.views = connected.views;
        self.moved.clear();
        self.directory.replace(connected.directory);
        self.observations.refused = None;
        // A closed channel stays closed: its session is gone, and to open it
        // again would only fail again on every connection.
        let open: Vec<u32> =
            self.attachments.iter().filter(|(_, attachment)| attachment.closed.is_none()).map(|(channel, _)| *channel).collect();
        for channel in open {
            self.open_channel(channel);
        }
        self.changed = true;
    }

    pub fn connect_failed(&mut self, now: Duration, reason: String) {
        self.connect_refused(now, None, reason);
    }

    /// As [`Self::connect_failed`], with why the daemon refused if it did. It
    /// is asked again all the same: an update may have replaced it.
    pub fn connect_refused(&mut self, now: Duration, refusal: Option<Refusal>, reason: String) {
        self.changed |= self.status.refusal != refusal;
        self.status.refusal = refusal;
        if self.retry == Retry::UntilFailure {
            return self.give_up(reason);
        }
        self.changed |= self.status.error.as_ref() != Some(&reason);
        self.status.error = Some(reason);
        let wait = if std::mem::take(&mut self.retry_now) { Duration::ZERO } else { self.backoff };
        self.phase = Phase::Waiting { until: now + wait };
        self.backoff = (self.backoff * 2).min(RECONNECT_BACKOFF_MAX);
    }

    pub fn disconnected(&mut self, now: Duration) {
        let Phase::Connected { since, .. } = self.phase else { return };
        self.status.connected = false;
        self.status.error = Some("connection closed".into());
        self.actions.clear();
        self.observations.sessions.clear();
        // The grants, and anything on its way, died with the connection.
        for attachment in self.attachments.values_mut() {
            attachment.clipboard.clear();
            for view in attachment.views.values_mut() {
                view.granted_role = None;
                view.asked_to_drive = false;
            }
        }
        self.changed = true;
        match self.retry {
            Retry::Always => self.connect(),
            Retry::UntilFailure => self.phase = Phase::Ending { held: now.saturating_sub(since) },
        }
    }

    /// How a connection that [`Self::disconnected`] ended: whether without an
    /// error, and the transport's own reason.
    pub fn ended(&mut self, clean: bool, reason: String) {
        let Phase::Ending { held } = self.phase else { return };
        self.quick_ends = if held >= SETTLED { 0 } else { self.quick_ends + 1 };
        if !clean || self.quick_ends >= QUICK_ENDS {
            return self.give_up(reason);
        }
        self.status.error = Some(reason);
        self.connect();
    }

    fn give_up(&mut self, reason: String) {
        self.phase = Phase::GivenUp;
        self.status.error = Some(reason);
        self.status.retrying = false;
        self.changed = true;
    }

    pub fn views(&self) -> bool {
        self.views
    }

    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    pub fn observations(&self) -> &Observations {
        &self.observations
    }

    /// The programs that ended since the last call, in order. A connection opened for
    /// observations must take them; an older daemon only removes the session.
    pub fn take_exits(&mut self) -> Vec<(String, ChildExit)> {
        std::mem::take(&mut self.observations.exits)
    }

    fn send(&mut self, message: ClientMessage) -> Result<(), String> {
        if !self.status.connected {
            return Err(DOWN.into());
        }
        self.actions.push_back(Action::Send(message));
        Ok(())
    }

    /// As [`Self::send`], for a message that names `view`.
    fn send_for(&mut self, view: u32, message: ClientMessage) -> Result<(), String> {
        if self.status.connected && !self.views && view != DEFAULT_VIEW {
            return Err(views_unsupported());
        }
        self.send(message)
    }

    // --- attachments and views ---------------------------------------------

    /// Attach to a session. `view` is the default view's size and role;
    /// without it the attachment opens with no views, which a daemon that
    /// predates them refuses: here if it is known to, or by closing the
    /// attachment as it connects. The attachment opens now or on the next
    /// connection, and the daemon answers with a role and a whole frame.
    pub fn attach(
        &mut self,
        session_id: String,
        identity: AttachmentIdentity,
        view: Option<(TerminalResizeEvent, ChannelRole)>,
    ) -> Result<u32, String> {
        self.attach_with(session_id, identity, view.map(|(geometry, role)| (geometry, Rights::new(role, true))))
    }

    /// As [`Self::attach`], saying all that the view is to do. One that types
    /// without a vote still says its size: it is what the vote would be.
    pub fn attach_with(
        &mut self,
        session_id: String,
        identity: AttachmentIdentity,
        view: Option<(TerminalResizeEvent, Rights)>,
    ) -> Result<u32, String> {
        let attachment = match view {
            Some((geometry, rights)) => Attachment::new(session_id, identity, geometry, rights),
            None if self.status.connected && !self.views => return Err(viewless_unsupported()),
            None => Attachment::without_views(session_id, identity),
        };
        Ok(self.insert(attachment))
    }

    fn insert(&mut self, attachment: Attachment) -> u32 {
        let channel = self.next_channel;
        self.next_channel = self.next_channel.wrapping_add(1).max(1);
        self.attachments.insert(channel, attachment);
        if self.status.connected {
            self.open_channel(channel);
        } else {
            // The caller may have just started the daemon.
            self.retry_now();
        }
        channel
    }

    /// Give up an attachment, for another connection to [`Self::carry`] on
    /// with once its session has moved there. The host it leaves is not told.
    pub fn release(&mut self, channel: u32) -> Option<Attachment> {
        self.attachments.remove(&channel)
    }

    /// Attach as `attachment` was attached elsewhere, with all its views, and
    /// say on which channel.
    pub fn carry(&mut self, mut attachment: Attachment) -> u32 {
        (attachment.closed, attachment.refusal, attachment.exit) = (None, None, None);
        attachment.reset_for_reopen();
        self.insert(attachment)
    }

    /// Do not wait before connecting again.
    fn retry_now(&mut self) {
        match &mut self.phase {
            Phase::Waiting { until } => *until = Duration::ZERO,
            _ => self.retry_now = true,
        }
    }

    /// Leave a session. Its views report that they are closed.
    pub fn detach(&mut self, channel: u32) {
        if self.attachments.remove(&channel).is_some() {
            let _ = self.send(ClientMessage::CloseChannel(CloseChannel { channel, reason: None }));
        }
    }

    pub fn attachment(&self, channel: u32) -> Option<&Attachment> {
        self.attachments.get(&channel)
    }

    /// Open a channel with its views on a new connection. The daemon does not
    /// resize as it opens, so each view then says what size it wants: a session
    /// created with nobody attached comes up at the view's size. A watcher's is
    /// kept for when it is promoted, and does not size the terminal.
    fn open_channel(&mut self, channel: u32) {
        let views = self.views;
        let Some(attachment) = self.attachments.get_mut(&channel) else { return };
        attachment.reset_for_reopen();
        attachment.views_protocol = views;
        let mut others = Vec::new();
        for (id, view) in attachment.views.iter_mut().filter(|(id, _)| **id != DEFAULT_VIEW) {
            view.closed = (!views).then(views_unsupported);
            if views {
                others.push((*id, view.desired_geometry, view.desired_rights));
            }
        }
        let default = attachment.view(DEFAULT_VIEW).map(|view| (view.desired_geometry, view.desired_rights));
        let (session_id, identity) = (attachment.session_id.clone(), attachment.identity.clone());
        let opened = match default {
            Some((geometry, rights)) => self
                .send(ClientMessage::OpenChannel(OpenChannel {
                    channel,
                    session_id,
                    role: rights.role(),
                    take: false,
                    identity,
                    size_vote: rights.size_vote(),
                }))
                .and_then(|()| self.send_size(channel, DEFAULT_VIEW, geometry)),
            None if views => self.send(ClientMessage::OpenAttachment(OpenAttachment { channel, session_id, identity })),
            None => {
                attachment.closed = Some(viewless_unsupported());
                self.changed = true;
                return;
            }
        };
        if opened.is_ok() {
            for (view, geometry, rights) in others {
                let _ = self.send_open_view(channel, view, geometry, rights);
            }
        }
    }

    fn send_open_view(&mut self, channel: u32, view: u32, geometry: TerminalResizeEvent, rights: Rights) -> Result<(), String> {
        let open = OpenView { view, role: rights.role(), take: false, size_vote: rights.size_vote() };
        self.send(ClientMessage::OpenView { channel, open })?;
        self.send_size(channel, view, geometry)
    }

    /// A view's size with its cells' pixels, which only an input event carries.
    fn send_size(&mut self, channel: u32, view: u32, geometry: TerminalResizeEvent) -> Result<(), String> {
        self.send_for(view, ClientMessage::Input { channel, view, event: TerminalInputEvent::Resize(geometry) })
    }

    /// Open another view on an attachment, now or on the next connection.
    /// `None` when the attachment is closed. On a daemon that predates views
    /// the view reports that it is closed, and why.
    pub fn open_view(&mut self, channel: u32, geometry: TerminalResizeEvent, role: ChannelRole) -> Option<u32> {
        self.open_view_with(channel, geometry, Rights::new(role, true))
    }

    /// As [`Self::open_view`], saying all that the view is to do.
    pub fn open_view_with(&mut self, channel: u32, geometry: TerminalResizeEvent, rights: Rights) -> Option<u32> {
        let (connected, views) = (self.status.connected, self.views);
        let attachment = self.attachments.get_mut(&channel).filter(|attachment| attachment.closed.is_none())?;
        let id = attachment.next_view;
        attachment.next_view = id.checked_add(1)?;
        let mut view = View::new(geometry, rights);
        view.closed = (connected && !views).then(views_unsupported);
        attachment.views.insert(id, view);
        if connected && views {
            let _ = self.send_open_view(channel, id, geometry, rights);
        }
        Some(id)
    }

    /// Close one view. Its attachment and the other views stay open. A daemon
    /// that predates views cannot close the default one.
    pub fn close_view(&mut self, channel: u32, view: u32) -> Result<(), String> {
        let (connected, views) = (self.status.connected, self.views);
        let attachment = self.attachments.get_mut(&channel).ok_or(CHANNEL_CLOSED)?;
        if connected && !views && view == DEFAULT_VIEW {
            return Err(views_unsupported());
        }
        attachment.views.remove(&view).ok_or("view is closed")?;
        if connected && views {
            self.send(ClientMessage::CloseView { channel, view })?;
        }
        Ok(())
    }

    /// Why a view cannot be served, if it cannot.
    pub fn closed_reason(&self, channel: u32, view: u32) -> Option<&str> {
        self.attachments.get(&channel).map_or(Some("session handle was destroyed"), |attachment| attachment.view_closed(view))
    }

    /// Why the daemon closed the attachment, where the reason has a name.
    pub fn refusal(&self, channel: u32) -> Option<Refusal> {
        self.attachments.get(&channel)?.refusal
    }

    pub fn stream(&self, channel: u32, view: u32) -> Stream {
        match self.attachments.get(&channel) {
            Some(attachment) if attachment.view_closed(view).is_none() => {
                if !self.status.connected {
                    Stream::Disconnected
                } else if attachment.view_streaming(view) {
                    Stream::Streaming
                } else {
                    Stream::Connecting
                }
            }
            _ => Stream::Closed,
        }
    }

    /// Unknown while disconnected, and when the channel closed for another
    /// reason than the program's end.
    pub fn program(&self, channel: u32) -> Program {
        match self.attachments.get(&channel) {
            Some(Attachment { exit: Some(exit), .. }) => Program::Exited(*exit),
            Some(Attachment { closed: None, .. }) if self.status.connected => Program::Running,
            _ => Program::Unknown,
        }
    }

    /// Whether the program is a shell waiting at its prompt with nothing
    /// running under it, as far as the daemon says.
    pub fn at_prompt(&self, channel: u32) -> bool {
        self.live_entry(channel).is_some_and(|entry| entry.at_prompt)
    }

    /// The name of what runs in the terminal, or under its waiting shell, as
    /// far as the daemon says.
    pub fn running(&self, channel: u32) -> Option<&str> {
        self.live_entry(channel)?.running.as_deref()
    }

    /// What the daemon lists of a session whose program hasn't ended.
    fn live_entry(&self, channel: u32) -> Option<&DirectoryEntry> {
        match self.attachments.get(&channel) {
            Some(Attachment { exit: None, closed: None, session_id, .. }) if self.status.connected => {
                self.directory.entries.get(session_id)
            }
            _ => None,
        }
    }

    // --- roles, size and input ---------------------------------------------

    /// The role the daemon granted, once it has.
    pub fn role(&self, channel: u32, view: u32) -> Option<ChannelRole> {
        self.view(channel, view)?.granted_role
    }

    /// Whether what is typed in the view is sent: it drives, or has asked to
    /// and has not been refused.
    pub fn drives(&self, channel: u32, view: u32) -> bool {
        self.view(channel, view).is_some_and(|view| view.granted_role == Some(ChannelRole::Controller) || view.asked_to_drive)
    }

    pub fn role_state(&self, channel: u32, view: u32) -> Option<&RoleState> {
        self.view(channel, view)?.role_state.as_ref()
    }

    pub fn view_state(&self, channel: u32, view: u32) -> Option<&ViewState> {
        Some(&self.view(channel, view)?.view_state)
    }

    /// Whether the view has control that it, or a view before it, took. Every
    /// other view then watches.
    pub fn is_exclusive(&self, channel: u32, view: u32) -> bool {
        self.role_state(channel, view).is_some_and(|state| state.role == ChannelRole::Controller && state.exclusive.is_some())
    }

    /// The newest protocol of the process that has the attachment's session,
    /// while the daemon says.
    pub fn session_protocol(&self, channel: u32) -> Option<u16> {
        let session = &self.attachments.get(&channel).filter(|_| self.status.connected)?.session_id;
        self.directory.entries.get(session).map(|entry| entry.protocol)
    }

    fn view(&self, channel: u32, view: u32) -> Option<&View> {
        self.attachments.get(&channel)?.view(view)
    }

    fn view_mut(&mut self, channel: u32, view: u32) -> Option<&mut View> {
        self.attachments.get_mut(&channel)?.view_mut(view)
    }

    /// Ask for a role; `take` asks for control alone, and every other
    /// controller then watches. The daemon's answer is [`Self::role`].
    pub fn request_role(&mut self, channel: u32, view: u32, role: ChannelRole, take: bool) -> Result<(), String> {
        self.request_rights(channel, view, Rights::new(role, true), take)
    }

    /// As [`Self::request_role`], saying all that the view is to do. The
    /// answer, and every later change, is [`Self::role_state`]: less than was
    /// asked for under a limit, or a vote that lapsed while the daemon heard
    /// nothing.
    pub fn request_rights(&mut self, channel: u32, view: u32, rights: Rights, take: bool) -> Result<(), String> {
        if let Some(reason) = self.closed_reason(channel, view) {
            return Err(reason.to_string());
        }
        let slot = self.view_mut(channel, view).ok_or("view is closed")?;
        // Kept for the next connection, which asks without `take`: control
        // lost with a connection is taken back only when someone asks.
        let before = std::mem::replace(&mut slot.desired_rights, rights);
        let geometry = slot.desired_geometry;
        let request = RoleRequest { role: rights.role(), take, size_vote: rights.size_vote() };
        self.send_for(view, ClientMessage::Role { channel, view, request })?;
        if let Some(slot) = self.view_mut(channel, view) {
            slot.asked_to_drive = rights.role() == ChannelRole::Controller;
        }
        if rights.size_vote() && !before.size_vote() {
            // Not every daemon was told it before.
            self.send_size(channel, view, geometry)?;
        }
        Ok(())
    }

    /// Input is dropped, with an error, while the daemon would not take it:
    /// what someone typed at a dead connection must not arrive later.
    pub fn input(&mut self, channel: u32, view: u32, event: TerminalInputEvent) -> Result<(), String> {
        if !self.status.connected {
            return Err(format!("{DOWN}; input was not sent"));
        }
        if let Some(reason) = self.closed_reason(channel, view) {
            return Err(reason.to_string());
        }
        let any_role = matches!(
            event,
            TerminalInputEvent::Focus(_)
                | TerminalInputEvent::Resize(_)
                | TerminalInputEvent::Mouse(TerminalMouseEvent { kind: TerminalMouseEventKind::Wheel, .. })
        );
        if let Some(attachment) = self.attachments.get(&channel).filter(|attachment| attachment.history().is_some()) {
            let scrolled = attachment.view(view).is_some_and(|view| view.place.is_some());
            if let TerminalInputEvent::Mouse(event) = &event {
                let modes = attachment.modes();
                let reported = modes.mouse_tracking || modes.active_alternate_screen && modes.alternate_scroll;
                let drives = self.role(channel, view) == Some(ChannelRole::Controller);
                match event.kind {
                    TerminalMouseEventKind::Wheel if scrolled || !drives || !reported => {
                        let rows = if event.wheel_delta_y.is_finite() { event.wheel_delta_y.round() as i64 } else { 0 };
                        return self.scroll(channel, view, ViewportCommand::DeltaRows(rows.saturating_neg()));
                    }
                    // The program has none of the rows that it points at.
                    TerminalMouseEventKind::Press | TerminalMouseEventKind::Move if scrolled => return Ok(()),
                    _ => {}
                }
            }
        }
        if !any_role && matches!(self.program(channel), Program::Exited(_)) {
            return Err("the session's program has exited; input was not sent".into());
        }
        if !any_role && !self.drives(channel, view) {
            return Err("session is not driving; input was not sent".into());
        }
        let types = match &event {
            TerminalInputEvent::Key(key) => key.action == TerminalKeyAction::Press,
            TerminalInputEvent::Text(_) | TerminalInputEvent::Paste(_) | TerminalInputEvent::RawBytes(_) => true,
            _ => false,
        };
        if types && self.attachments.get(&channel).is_some_and(|attachment| attachment.history().is_some()) {
            self.scroll(channel, view, ViewportCommand::Bottom)?;
        }
        self.send_for(view, ClientMessage::Input { channel, view, event })
    }

    /// The view's size in cells, said again on every connection. False when
    /// there is no such view.
    pub fn resize(&mut self, channel: u32, view: u32, cols: u16, rows: u16) -> bool {
        let Some(slot) = self.view_mut(channel, view) else { return false };
        (slot.desired_geometry.cols, slot.desired_geometry.rows) = (cols, rows);
        let _ = self.send_for(view, ClientMessage::Resize { channel, view, size: Resize { cols, rows } });
        true
    }

    /// The size of the view's cells in pixels, kept as [`Self::resize`] keeps
    /// the grid.
    pub fn set_cell_size(&mut self, channel: u32, view: u32, width_px: f32, height_px: f32) -> bool {
        let Some(slot) = self.view_mut(channel, view) else { return false };
        (slot.desired_geometry.cell_width_px, slot.desired_geometry.cell_height_px) = (width_px, height_px);
        let geometry = slot.desired_geometry;
        let _ = self.input(channel, view, TerminalInputEvent::Resize(geometry));
        true
    }

    /// Fix the session's size for every client, or give it back to its
    /// controllers. Any controlling view of the attachment may.
    pub fn set_fixed_size(&mut self, channel: u32, fixed: Option<Resize>) -> Result<(), String> {
        if !self.attachments.get(&channel).ok_or(CHANNEL_CLOSED)?.has_sizer() {
            return Err("session is not driving, or has no say in the size".into());
        }
        self.send(ClientMessage::SizePolicy { channel, fixed })
    }

    /// Move a view through its history. Where it came to is in the next frame.
    pub fn scroll(&mut self, channel: u32, view: u32, command: ViewportCommand) -> Result<(), String> {
        if self.status.connected {
            if let Some(attachment) = self.attachments.get_mut(&channel).filter(|attachment| attachment.history().is_some()) {
                attachment.scroll(view, command);
                self.follow_history(channel);
                self.changed = true;
                return Ok(());
            }
        }
        self.send_for(view, ClientMessage::Viewport { channel, view, command })
    }

    fn follow_history(&mut self, channel: u32) {
        let say = self.attachments.get_mut(&channel).map(|attachment| attachment.follow_history(channel));
        for (view, message) in say.into_iter().flatten() {
            let _ = self.send_for(view, message);
        }
    }

    // --- frames ------------------------------------------------------------

    pub fn dirty(&self, channel: u32, view: u32) -> DirtyState {
        self.attachments.get(&channel).map_or(DirtyState::Clean, |attachment| attachment.dirty(view))
    }

    /// The next frame for a view, if there is one. The daemon sends one at a
    /// time and waits until it is taken, so a slow client gets the newest state
    /// rather than a queue.
    pub fn take_frame(&mut self, channel: u32, view: u32) -> Option<Frame> {
        let consumed = self.attachments.get_mut(&channel)?.consume(view)?;
        let _ = match consumed.ack {
            Some(RenderAck::Channel(generation)) => self.send(ClientMessage::Ack { channel, generation }),
            Some(RenderAck::View(view, generation)) => self.send_for(view, ClientMessage::ViewAck { channel, view, generation }),
            None => Ok(()),
        };
        self.follow_history(channel);
        Some(Frame { update: consumed.update, images: consumed.images, links: consumed.links })
    }

    /// An update that says the last frame taken still stands.
    pub fn unchanged_frame(&self, channel: u32, view: u32) -> Option<TerminalRenderUpdate> {
        self.view(channel, view).map(|view| view.last.clean_update())
    }

    pub fn scrollbar(&self, channel: u32, view: u32) -> TerminalScrollbarState {
        self.view(channel, view)
            .map_or_else(|| TerminalScrollbarState::for_live_viewport(TerminalViewportKind::LiveNormal, 0), |view| view.last.scrollbar)
    }

    pub fn scrollback_extent(&self, channel: u32, view: u32) -> TerminalScrollbackExtent {
        self.view(channel, view).map_or(
            TerminalScrollbackExtent { normal_scrollback_rows: 0, live_rows: 0, alternate_screen: false },
            |view| TerminalScrollbackExtent {
                normal_scrollback_rows: view.last.scrollbar.total_rows.saturating_sub(u64::from(view.last.rows)),
                live_rows: view.last.rows,
                alternate_screen: view.last.terminal_modes.active_alternate_screen,
            },
        )
    }

    // --- clipboard ---------------------------------------------------------

    /// Whether the session can write to this client's clipboard.
    pub fn clipboard_supported(&self, channel: u32) -> bool {
        self.attachments.get(&channel).is_some_and(|attachment| {
            attachment.closed.is_none()
                && attachment.views.values().any(|view| view.role_state.as_ref().is_some_and(|role| role.clipboard_writes))
        })
    }

    pub fn take_clipboard(&mut self, channel: u32) -> Option<ClipboardEvent> {
        let attachment = self.attachments.get_mut(&channel)?;
        if attachment.closed.is_some() || !attachment.has_controller() {
            return None;
        }
        attachment.clipboard.pop()
    }

    /// How many clipboard writes were lost, here and at the daemon.
    pub fn clipboard_dropped(&self, channel: u32) -> u64 {
        self.attachments
            .get(&channel)
            .map_or(0, |attachment| attachment.clipboard.dropped.saturating_add(attachment.clipboard_upstream_dropped))
    }

    // --- from the daemon ---------------------------------------------------

    pub fn received(&mut self, message: DaemonMessage) {
        match message {
            DaemonMessage::Directory(snapshot) => {
                self.directory.replace(snapshot);
                self.changed = true;
            }
            DaemonMessage::DirectoryChanged(delta) => {
                for session_id in &delta.removed_session_ids {
                    self.observations.sessions.remove(session_id);
                }
                self.directory.apply(delta);
                self.changed = true;
            }
            DaemonMessage::Moved { channel } => {
                self.moved.insert(channel);
            }
            DaemonMessage::Exited(exit) => {
                if let Some(attachment) = self.attachments.get_mut(&exit.channel) {
                    attachment.exit = Some(exit.exit_code.map_or(ChildExit::Unknown, ChildExit::Code));
                    self.changed = true;
                }
            }
            DaemonMessage::ChannelError(error) => {
                if self.moved.remove(&error.channel) || error.reason == Some(Refusal::StaleHolder) {
                    // The session is at the same address, which a new
                    // connection finds: there every channel opens again.
                    self.actions.push_back(Action::Disconnect);
                } else if let Some(attachment) = self.attachments.get_mut(&error.channel) {
                    attachment.clipboard.clear();
                    (attachment.closed, attachment.refusal) = (Some(error.message), error.reason);
                    self.changed = true;
                } else if error.channel == CHANNEL_CONTROL {
                    self.observations.sessions.clear();
                    self.observations.refused = Some(error.message);
                    self.changed = true;
                }
            }
            DaemonMessage::Observation(event) => {
                self.observations.observed(event);
                self.changed = true;
            }
            DaemonMessage::ActivitySnapshot(snapshot) => {
                for session in snapshot.sessions {
                    self.observations.older(ActivityEvent::MembershipAdded { session, changed_at_unix_ms: 0 });
                }
                self.changed = true;
            }
            DaemonMessage::Activity(event) => {
                self.observations.older(event);
                self.changed = true;
            }
            DaemonMessage::ImageFile { channel, file } => self.image_offered(channel, file),
            DaemonMessage::Image { channel, chunk } => {
                let taken = match self.attachments.get_mut(&channel) {
                    None => Err("image chunk for unknown channel".into()),
                    Some(Attachment { closed: Some(_), .. }) => Err("image chunk for closed channel".into()),
                    Some(attachment) => attachment.images.chunk(chunk),
                };
                if let Err(reason) = taken {
                    self.fail_channel(channel, reason);
                }
            }
            DaemonMessage::SharedImage { channel, image } => {
                let attachment = self.attachments.get_mut(&channel).filter(|attachment| attachment.closed.is_none());
                if let Some(Err(reason)) = attachment.map(|attachment| attachment.images.shared(image)) {
                    self.fail_channel(channel, reason);
                }
            }
            DaemonMessage::Render { channel, packet } => self.rendered(channel, None, packet),
            DaemonMessage::ViewRender { channel, view, packet } => self.rendered(channel, Some(view), packet),
            DaemonMessage::ViewState { channel, view, state } => self.view_state_changed(channel, view, state),
            DaemonMessage::Role { channel, view, state } => self.role_granted(channel, view, state),
            DaemonMessage::Opened { .. } => {}
            DaemonMessage::History { channel, rows } => {
                if let Some(attachment) = self.attachments.get_mut(&channel).filter(|attachment| attachment.closed.is_none()) {
                    attachment.history_arrived(rows);
                    self.follow_history(channel);
                    self.changed = true;
                }
            }
            DaemonMessage::ViewRefused { channel, view } => {
                if let Some(view) = self.view_mut(channel, view) {
                    view.closed = Some("the daemon refused this view (an attachment holds at most 64 views)".into());
                    view.reset();
                }
                self.changed = true;
            }
            DaemonMessage::Clipboard { channel, event } => {
                // Clipboard effects belong to the attachment: one copy while
                // any of its views drives.
                let taker = self.attachments.get_mut(&channel).filter(|to| to.closed.is_none() && to.has_controller());
                if let Some(attachment) = taker {
                    attachment.clipboard.push(event);
                    self.changed = true;
                }
            }
            DaemonMessage::ClipboardLoss { channel, loss } => {
                if let Some(attachment) = self.attachments.get_mut(&channel) {
                    attachment.clipboard_upstream_dropped = loss.dropped;
                    self.changed = true;
                }
            }
        }
    }

    /// The daemon waits for an answer to every offer, and sends the bytes when
    /// the answer is no.
    fn image_offered(&mut self, channel: u32, file: ImageFile) {
        match self.attachments.get(&channel) {
            None => self.fail_channel(channel, "image offer for unknown channel".into()),
            Some(Attachment { closed: Some(_), .. }) => self.fail_channel(channel, "image offer for closed channel".into()),
            Some(attachment) if attachment.images.accepts(&file) => self.actions.push_back(Action::OpenImage { channel, file }),
            Some(_) => self.answer_image(channel, &file, false),
        }
    }

    /// The file asked for with [`Action::OpenImage`], or `None` when it cannot
    /// be opened here.
    pub fn image_opened(&mut self, channel: u32, file: &ImageFile, opened: Option<ImageBacking>) {
        let acquired = match (self.attachments.get_mut(&channel), opened) {
            (Some(attachment), Some(backing)) => attachment.images.insert(file, backing),
            _ => false,
        };
        self.answer_image(channel, file, acquired);
    }

    fn answer_image(&mut self, channel: u32, file: &ImageFile, acquired: bool) {
        let result = ImageFileResult { image_id: file.image_id, generation: file.generation, acquired };
        let _ = self.send(ClientMessage::ImageFile { channel, result });
    }

    /// An image message for a channel could not be read.
    pub fn received_invalid_image(&mut self, invalid: InvalidImage) {
        self.fail_channel(invalid.channel, invalid.reason);
    }

    /// Close a channel whose images went wrong, here and at the daemon, which
    /// then stops waiting for it.
    fn fail_channel(&mut self, channel: u32, reason: String) {
        if let Some(attachment) = self.attachments.get_mut(&channel) {
            attachment.closed = Some(reason.clone());
            attachment.reset_for_reopen();
        }
        let _ = self.send(ClientMessage::CloseChannel(CloseChannel { channel, reason: Some(reason) }));
        self.changed = true;
    }

    /// `view` is `None` for the frame of the attachment's one stream.
    fn rendered(&mut self, channel: u32, view: Option<u32>, packet: RenderPacket) {
        let Some(attachment) = self.attachments.get_mut(&channel).filter(|attachment| attachment.closed.is_none()) else { return };
        let images = match attachment.images.commit(&packet.update.image_resources) {
            Ok(images) => images,
            Err(reason) => return self.fail_channel(channel, reason),
        };
        let drawn = view.filter(|_| packet.view.status == ViewStatus::History).zip(packet.history);
        if packet.history.is_some() || view.is_none() {
            attachment.framed(packet.history, &packet.update);
        }
        if let Some((view, _)) = drawn.filter(|(view, extent)| !attachment.wants_drawn(*view, *extent, &packet.update)) {
            // It has gone elsewhere since, and the daemon waits for an answer.
            let generation = packet.update.render_generation;
            let _ = self.send_for(view, ClientMessage::ViewAck { channel, view, generation });
            let _ = self.send_for(view, ClientMessage::Viewport { channel, view, command: ViewportCommand::Bottom });
        } else if view.is_none() && attachment.views_protocol {
            for view in attachment.views.values_mut().filter(|view| !view.history && view.place.is_none()) {
                view.view_state = packet.view.clone();
            }
            attachment.live_pending = Some(RenderBundle { packet, images });
        } else if let Some(slot) = attachment.view_mut(view.unwrap_or(DEFAULT_VIEW)) {
            slot.history = view.is_some() && packet.view.status == ViewStatus::History;
            slot.pending_images = images;
            slot.pending_links = packet.links;
            slot.view_state = packet.view;
            slot.pending = Some(packet.update);
        }
        self.follow_history(channel);
        self.changed = true;
    }

    fn view_state_changed(&mut self, channel: u32, view: u32, state: ViewState) {
        let Some(attachment) = self.attachments.get_mut(&channel) else { return };
        let views = attachment.views_protocol;
        if attachment.history().is_some() && state.status == ViewStatus::Live {
            attachment.returned_to_live(view, state);
        } else if let Some(view) = attachment.view_mut(view) {
            // This is how a daemon with views sends one back to the live
            // stream: drop its own frame and catch up from the live one.
            if views && state.status == ViewStatus::Live && view.history {
                view.history = false;
                view.live_generation = 0;
                view.pending = None;
                view.pending_images.clear();
                view.pending_links.clear();
            }
            view.view_state = state;
        }
        self.changed = true;
    }

    fn role_granted(&mut self, channel: u32, view: u32, state: RoleState) {
        let Some(attachment) = self.attachments.get_mut(&channel) else { return };
        if let Some(view) = attachment.view_mut(view) {
            view.granted_role = Some(state.role);
            view.asked_to_drive &= state.role == ChannelRole::Controller || (state.denial_reason.is_none() && !state.limited);
            view.desired_rights = Rights::new(state.role, state.size_vote != SizeVote::None);
            view.role_state = Some(state);
        }
        if !attachment.has_controller() {
            attachment.clipboard.clear();
        }
        self.changed = true;
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
