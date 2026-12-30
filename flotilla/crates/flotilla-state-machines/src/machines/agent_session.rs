//! AgentSession (ADR 0064's table, `specs/primitives/machines/agent_session.qnt`).
//!
//! A session is Live with a channel that attaches and detaches as observed,
//! until its end is observed: then it is Ended, carrying the reason, so a
//! listing shows whether it completed or was lost. An ended session that
//! nothing holds any more retires, keeping what it ended with: its home stops
//! keeping it in memory, while it still reads by name. The session's name is its identity. A receipt is the session's
//! [`Receive`] edge (R4, G11): Live to the same Live, refused once the session
//! has ended. Its master is the message it is for, so the message's gates read
//! the receipts about it. "Running" is a judgement, not a state.
//!
//! The stored kind is `Resource<AgentSession>` (code `as`), declared by
//! [`AgentSessionSpec`]: the state and the edge log as `history`, receipts
//! among its edges.

use std::collections::BTreeSet;

use flotilla_schema::{Address, Described, Part, Reach, Stored, Text, Timestamp};
use rigging_alloc::held::HeapBytes;
use serde::{Deserialize, Serialize};

use crate::{
    edges,
    machines::{
        consumer::{Consumer, ConsumerKind},
        convoy::ConvoyId,
        vessel::Vessel,
    },
    states, Admission, EdgeDef, Ended, Handle, Kind, Machine, MachineDef, NoRecords, Ref, Resource, Source, Table, Transport, Version,
    WrongState,
};

/// A vessel, at its home.
type VesselRef = flotilla_schema::Ref<Resource<Vessel>>;

/// Whether a channel to a Live session is attached (spec `Channel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Stored)]
pub enum Channel {
    #[store(code = "de")]
    Detached,
    #[store(code = "at")]
    Attached,
}

/// How a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
pub enum EndReason {
    #[store(code = "co")]
    Completed,
    #[store(code = "lo")]
    Lost,
}

/// The latest hook observation; absent until a hook reports activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityObservation {
    pub activity: Activity,
    pub activity_since: Timestamp,
    pub activity_cause: Text,
    /// The harness's own notice that it stopped the turn, when the hook carried one.
    pub stop: Option<StopNotice>,
}

/// A harness's own notice that it stopped its turn on an error (#4906), as it reported it: Claude
/// Code's `StopFailure` hook, such as a usage limit's "You've hit your weekly limit · resets Dec 20,
/// 6pm (UTC)". Read from the harness, never inferred from a quiet session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopNotice {
    /// The notice's text, as the harness wrote it.
    pub text: Text,
    /// When the limit the notice names resets, where the notice states it.
    pub resets_at: Option<Timestamp>,
}

states! {
    /// Lifecycle labels are Live, Ended and Retired; activity, the harness and
    /// the harness's thread id are observed data, absent until observed. The `stop_*` fields are
    /// the harness's own notice that it stopped its turn ([`StopNotice`]), absent unless the
    /// activity was observed with one.
    pub enum AgentSessionState => AgentSessionLabel {
        Live {
            channel: Channel,
            activity: Option<Activity>,
            activity_since: Option<Timestamp>,
            activity_cause: Option<Text>,
            stop_notice: Option<Text>,
            stop_resets_at: Option<Timestamp>,
            harness: Option<Text>,
            thread_id: Option<Text>,
        } = "li",
        Ended {
            reason: EndReason,
            activity: Option<Activity>,
            activity_since: Option<Timestamp>,
            activity_cause: Option<Text>,
            stop_notice: Option<Text>,
            stop_resets_at: Option<Timestamp>,
            harness: Option<Text>,
            thread_id: Option<Text>,
        } = "en",
        /// Ended, and nothing holds it any more. It keeps what Ended carried, so the session
        /// still reads by name as it ended.
        Retired {
            reason: EndReason,
            activity: Option<Activity>,
            activity_since: Option<Timestamp>,
            activity_cause: Option<Text>,
            stop_notice: Option<Text>,
            stop_resets_at: Option<Timestamp>,
            harness: Option<Text>,
            thread_id: Option<Text>,
        } = "re",
    }
}

impl AgentSessionState {
    pub fn observation(&self) -> Option<ActivityObservation> {
        let (activity, activity_since, activity_cause, stop_notice, stop_resets_at) = match self {
            Self::Live { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. }
            | Self::Ended { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. }
            | Self::Retired { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. } => {
                (activity, activity_since, activity_cause, stop_notice, stop_resets_at)
            }
        };
        let stop = stop_notice.as_ref().map(|text| StopNotice { text: text.clone(), resets_at: *stop_resets_at });
        Some(ActivityObservation {
            activity: (*activity)?,
            activity_since: (*activity_since)?,
            activity_cause: activity_cause.clone()?,
            stop,
        })
    }

    pub fn with_observation(mut self, observation: Option<ActivityObservation>) -> Self {
        let (activity, activity_since, activity_cause, stop_notice, stop_resets_at) = match &mut self {
            Self::Live { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. }
            | Self::Ended { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. }
            | Self::Retired { activity, activity_since, activity_cause, stop_notice, stop_resets_at, .. } => {
                (activity, activity_since, activity_cause, stop_notice, stop_resets_at)
            }
        };
        let stop = observation.as_ref().and_then(|o| o.stop.clone());
        *activity = observation.as_ref().map(|o| o.activity);
        *activity_since = observation.as_ref().map(|o| o.activity_since);
        *activity_cause = observation.map(|o| o.activity_cause);
        *stop_resets_at = stop.as_ref().and_then(|stop| stop.resets_at);
        *stop_notice = stop.map(|stop| stop.text);
        self
    }

    /// The harness and its thread id, as `from` observed them.
    pub fn with_identity_of(mut self, from: &Self) -> Self {
        let (Self::Live { harness: from_harness, thread_id: from_thread, .. }
        | Self::Ended { harness: from_harness, thread_id: from_thread, .. }
        | Self::Retired { harness: from_harness, thread_id: from_thread, .. }) = from;
        let (Self::Live { harness, thread_id, .. } | Self::Ended { harness, thread_id, .. } | Self::Retired { harness, thread_id, .. }) =
            &mut self;
        harness.clone_from(from_harness);
        thread_id.clone_from(from_thread);
        self
    }

    pub fn live(channel: Channel) -> Self {
        Self::Live {
            channel,
            activity: None,
            activity_since: None,
            activity_cause: None,
            stop_notice: None,
            stop_resets_at: None,
            harness: None,
            thread_id: None,
        }
    }

    pub fn ended(reason: EndReason) -> Self {
        Self::Ended {
            reason,
            activity: None,
            activity_since: None,
            activity_cause: None,
            stop_notice: None,
            stop_resets_at: None,
            harness: None,
            thread_id: None,
        }
    }

    /// The channel, while Live.
    pub fn channel(&self) -> Option<Channel> {
        match self {
            AgentSessionState::Live { channel, .. } => Some(*channel),
            AgentSessionState::Ended { .. } | AgentSessionState::Retired { .. } => None,
        }
    }

    /// The harness and its thread id, once observed.
    pub fn identity(&self) -> Option<(&str, &str)> {
        let (Self::Live { harness, thread_id, .. } | Self::Ended { harness, thread_id, .. } | Self::Retired { harness, thread_id, .. }) =
            self;
        Some((harness.as_deref()?, thread_id.as_deref()?))
    }

    /// The reason, once Ended, and kept once Retired.
    pub fn end_reason(&self) -> Option<EndReason> {
        match self {
            AgentSessionState::Ended { reason, .. } | AgentSessionState::Retired { reason, .. } => Some(*reason),
            AgentSessionState::Live { .. } => None,
        }
    }
}

/// A channel to the session was observed present (spec `Attach`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attach {
    pub observed: Ref<ChannelPresence>,
}

/// The channel was observed absent (spec `Detach`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detach {
    pub observed: Ref<ChannelPresence>,
}

/// The session ended for `reason`, as observed (spec `End`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub reason: EndReason,
    pub observed: Ref<SessionEnd>,
}

/// An ended session that nothing holds any more retires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retire {
    /// The holds its home read, recorded with the edge.
    pub holds: Ref<Holds>,
}

/// The consumer took a turn for `message`, reached by `transport` (spec
/// `Receive`). The message is the edge's master: the log entry is about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receive {
    /// The message's name at its home. An address: plain interned text until
    /// a later layer adopts `flotilla-address`.
    pub message: String,
    pub transport: Transport,
}

edges! {
    pub enum AgentSessionEdge => AgentSessionEdgeKind {
        Attach(Attach) = "at",
        Detach(Detach) = "de",
        End(End) = "en",
        Receive(Receive) = "rv",
        Observe(Observe) = "ob",
        Identify(Identify) = "id",
        Retire(Retire) = "re",
    }
}

/// The observed end of a session and its reason; absent while it runs.
pub struct SessionEnd;
impl Kind for SessionEnd {
    const NAME: &'static str = "session_end";
    type Value = EndReason;
}

/// Whether a channel to the session is observed present.
pub struct ChannelPresence;
impl Kind for ChannelPresence {
    const NAME: &'static str = "channel_presence";
    type Value = bool;
}

/// The spec's `Refusal`, variant for variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentSessionRefusal {
    AlreadyEnded,
    WrongChannel,
    MissingEvidence,
    UnchangedActivity,
    /// An observation other than the next turn's Working, or another stop, while the harness's
    /// stop notice stands (#4906): the harness waits at its prompt until a person starts a turn,
    /// and a screen read of its menu says no more than the notice does.
    StopHeld,
    AlreadyIdentified,
    /// Retire on a Live session: only an ended one retires.
    NotEnded,
    /// Retire while these dependents still hold the session.
    Held(BTreeSet<String>),
    /// Retire without the holds read: absent is not "nothing holds it".
    HoldsUnread,
}

impl From<Ended<AgentSessionLabel>> for AgentSessionRefusal {
    fn from(_: Ended<AgentSessionLabel>) -> Self {
        AgentSessionRefusal::AlreadyEnded
    }
}

/// Retire leaves Ended only; every other edge leaves Live only.
impl From<WrongState<AgentSessionLabel, AgentSessionEdgeKind>> for AgentSessionRefusal {
    fn from(wrong: WrongState<AgentSessionLabel, AgentSessionEdgeKind>) -> Self {
        match wrong.edge {
            AgentSessionEdgeKind::Retire => AgentSessionRefusal::NotEnded,
            _ => AgentSessionRefusal::AlreadyEnded,
        }
    }
}

/// What still holds an ended session, as its home read the hold indexes: one
/// entry per dependent record, named `kind:name`. Empty when nothing holds it;
/// absent when the holds were not read.
pub struct Holds;
impl Kind for Holds {
    const NAME: &'static str = "session-holds";
    type Value = BTreeSet<String>;
}

/// What session gates read.
pub trait AgentSessionWorld: Source<SessionEnd> + Source<ChannelPresence> + Source<Holds> {}
impl<T: Source<SessionEnd> + Source<ChannelPresence> + Source<Holds> + ?Sized> AgentSessionWorld for T {}

/// An in-memory session world, for tests, replay and conformance.
#[derive(Default)]
pub struct MemoryAgentSessionWorld {
    pub ends: Table<SessionEnd>,
    pub channels: Table<ChannelPresence>,
    pub holds: Table<Holds>,
}

impl Source<SessionEnd> for MemoryAgentSessionWorld {
    fn lookup(&self, reference: &Ref<SessionEnd>) -> Option<(Version, &EndReason)> {
        self.ends.lookup(reference)
    }
}

impl Source<ChannelPresence> for MemoryAgentSessionWorld {
    fn lookup(&self, reference: &Ref<ChannelPresence>) -> Option<(Version, &bool)> {
        self.channels.lookup(reference)
    }
}

impl Source<Holds> for MemoryAgentSessionWorld {
    fn lookup(&self, reference: &Ref<Holds>) -> Option<(Version, &BTreeSet<String>)> {
        self.holds.lookup(reference)
    }
}

pub struct AgentSession;

/// What a session with a terminal to attach to reads as.
const ATTACHABLE: &str = "Attachable";
const NO_TERMINAL_REASON: &str = "this session has no terminal";
const NOT_RUNNING_REASON: &str = "this session's terminal is not running";

/// Activity observed by a harness hook, independent of session machine state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum Activity {
    #[store(code = "wo")]
    Working,
    /// The agent is waiting on a person: a permission prompt, an elicitation
    /// or a question. Attention lives here, not on a terminal, because
    /// agents without a terminal report it too.
    #[store(code = "ni")]
    NeedsInput,
    #[store(code = "id")]
    Idle,
    #[store(code = "in")]
    Interrupted,
}

/// Records a hook's activity only when it changes. Cause is the native event
/// name, never tool arguments, call identifiers or transcript contents.
/// Since and cause identify the first event in the current activity run:
/// later hooks with that activity are refused and preserve both fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observe {
    pub activity: Activity,
    pub cause: String,
    /// The harness's own notice that it stopped the turn, when the hook carried one (#4906).
    /// Absent from an older build's edge, and skipped when absent, so an older build reads this
    /// build's edges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<ObservedStop>,
}

/// A stop notice as an [`Observe`] edge carries it: [`StopNotice`]'s argument form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedStop {
    pub notice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Timestamp>,
}

impl ObservedStop {
    fn notice(&self) -> StopNotice {
        StopNotice { text: self.notice.as_str().into(), resets_at: self.resets_at }
    }
}

/// The session's harness and its thread id were observed (spec `Identify`): from a hook on a
/// terminal, from the feeder for a feeder's session. A thread the harness moves to within the
/// session (a clear, a resume) replaces the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identify {
    pub harness: String,
    pub thread_id: String,
}

/// The thread and tool call that started a convoy or a session (#4959): the harness thread that
/// asked, as session logs key it (a `StreamKey`: `harness` and `thread`), the tool call within it
/// when a tool call asked, and the starter's own session, for routing and listing. Fearnought's
/// `parent` on a subagent's run names a child thread the same way, so a child thread, a seat's
/// session and a convoy are linked by one shape. Absent when a person or an ensure started it.
/// Set at creation and never changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored, HeapBytes)]
pub struct StartedBy {
    /// The starting thread's harness, as its `StreamKey` names it, interned (domain `hn`).
    #[store(intern = "hn")]
    pub harness: Text,
    /// The starting thread's id within its harness.
    pub thread: Text,
    /// The tool call that started it; absent when a typed command did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Text>,
    /// The starter's AgentSession, by address.
    pub session: Address,
}

/// The session's name is its identity (kind code `as`). A crew's acts for a role of its convoy,
/// maybe on a vessel; one flotilla did not start ([`is_outside`]) sits directly under its home. Identity removal checks every reference column, so each has an index.
#[derive(Clone, Debug, PartialEq, Eq, Default, Stored)]
#[store(
    kind = "AgentSession",
    code = "as",
    state = AgentSessionState,
    index(name = "by_convoy", eq(convoy), when(convoy is_some)),
    index(name = "by_vessel", eq(vessel), when(vessel is_some))
)]
pub struct AgentSessionSpec {
    /// None on a session flotilla did not start ([`is_outside`]), and on one an older build
    /// created.
    pub convoy: Option<ConvoyId>,
    pub vessel: Option<VesselRef>,
    /// None where `convoy` is.
    #[store(intern = "rl")]
    pub role: Option<Text>,
    /// The session and thread that asked for this session's seat (#4959): absent when a person or
    /// an ensure did, and on a session an older build created.
    #[store(flatten)]
    pub started_by: Option<StartedBy>,
    /// Whom the session said it works for, such as `person:robert`: a claim, not proof, that
    /// grants nothing (#5323). Absent when it said none, on a crew's session, and on a session an
    /// older build created. Set at creation and never changed.
    pub on_behalf_of: Option<Address>,
}

/// How the name of a session flotilla did not start begins. A crew's session is named as its
/// launch, `<launch>#<n>`, and no launch is named so.
const OUTSIDE: &str = "outside-";

/// The name of a new session flotilla did not start, made unique by `id`.
pub fn outside_name(id: &str) -> String {
    format!("{OUTSIDE}{id}")
}

/// Whether session `name` is one flotilla did not start, such as a conversation in Claude desktop
/// that calls through `flotilla mcp` (#5323). It has no convoy or role, as a session an older
/// build created has none; its name tells the two apart.
pub fn is_outside(name: &str) -> bool {
    name.starts_with(OUTSIDE) && !name.contains('#')
}

/// What a session is created with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionRequest {
    Crew(AgentSessionRequest),
    /// One flotilla did not start, named by [`outside_name`], and whom it says it works for.
    Outside {
        on_behalf_of: Option<Address>,
    },
}

impl From<AgentSessionRequest> for SessionRequest {
    fn from(request: AgentSessionRequest) -> Self {
        Self::Crew(request)
    }
}

/// What a crew's session is created with: each has its convoy and role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSessionRequest {
    pub convoy: ConvoyId,
    pub role: String,
    pub vessel: Option<VesselRef>,
    /// The session that asked for this session's seat (#4959): absent when a person or an ensure
    /// did.
    pub started_by: Option<StartedBy>,
}

impl Machine for AgentSession {
    const NAME: &'static str = "AgentSession";
    const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Agent sessions",
            holds: "Every agent at work or once at work: its role, its convoy, and whether it is busy.",
        },
        Described::Link { table: "agent_session", fields: &[("started_by_session", "address")] },
        // The convoy subject table is the resource view, keyed by the launch's name.
        Described::Parent { column: "convoy", table: "convoys", key: "metadata.name" },
        Described::Role { column: "role", role: "caption" },
        Described::Role { column: "activity", role: "badge" },
        // Its own address begins at its home; messages to it name its project's convoy.
        Described::Joined { table: "convoy", on: Some("convoy"), columns: &[("project", "project")] },
        Described::Computed { column: "inbox", parts: &[Part::Seat { project: "project", convoy: "convoy", role: "role" }] },
        Described::Role { column: "inbox", role: "inbox" },
        // Its terminal launch is named and homed as the session, and always has a working directory;
        // a session with none, such as a feeder's, has no terminal to attach to. `flotilla attach`
        // takes a session's launch only while it runs, which is while it holds its Cleat
        // session's name (`identity`), so Attach is reachable exactly then.
        Described::Joined {
            table: "terminal_session",
            on: None,
            columns: &[("cwd", "cwd"), ("terminal", "identity"), ("terminal_ended", "ending_reason")],
        },
        Described::Computed { column: "attachable", parts: &[Part::Present("terminal"), Part::Text(ATTACHABLE)] },
        Described::Computed {
            column: "terminal_reason",
            parts: &[Part::Otherwise { field: "terminal_ended", parts: &[Part::Present("cwd"), Part::Text(NOT_RUNNING_REASON)] }],
        },
        Described::Computed {
            column: "unattachable",
            parts: &[Part::Absent("terminal"), Part::Otherwise { field: "terminal_reason", parts: &[Part::Text(NO_TERMINAL_REASON)] }],
        },
        // One route to the session's terminal; `terminal_session`'s `cleat-session` facet is the other.
        Described::Command {
            label: "Attach",
            argv: &["flotilla", "attach", "{address}"],
            presentation: Some("terminal"),
            reach: Some(Reach { state: "attachable", reachable: &[ATTACHABLE], reason: "unattachable" }),
        },
        Described::Retired { column: "state", state: "Retired" },
    ];
    type Request = SessionRequest;
    type Spec = AgentSessionSpec;
    type State = AgentSessionState;
    type Edge = AgentSessionEdge;
    type Write = NoRecords;
    type Refusal = AgentSessionRefusal;
    type World = dyn AgentSessionWorld;

    fn definition() -> MachineDef<Self> {
        use AgentSessionLabel::*;
        MachineDef::new(Live)
            .edge(
                EdgeDef::<Self, Attach>::new()
                    .from([Live])
                    .to([Live])
                    .changes(["channel"])
                    .gate("the channel is detached and is observed present", gate_attach)
                    .effect(|_, state, _| {
                        AgentSessionState::live(Channel::Attached).with_observation(state.observation()).with_identity_of(&state)
                    }),
            )
            .edge(
                EdgeDef::<Self, Detach>::new()
                    .from([Live])
                    .to([Live])
                    .changes(["channel"])
                    .gate("the channel is attached and is observed absent", gate_detach)
                    .effect(|_, state, _| {
                        AgentSessionState::live(Channel::Detached).with_observation(state.observation()).with_identity_of(&state)
                    }),
            )
            .edge(
                EdgeDef::<Self, Receive>::new()
                    .from([Live])
                    .to([Live])
                    .about(|receive| &receive.message)
                    .ungated("a receipt reports a turn the consumer took; the message's own gates judge it")
                    .effect(|_, state, _| state),
            )
            .edge(
                EdgeDef::<Self, Observe>::new()
                    .from([Live])
                    .to([Live])
                    .changes(["activity", "activity_since", "activity_cause", "stop_notice", "stop_resets_at"])
                    .gate(
                        "the observed activity, or the harness's stop notice with it, differs from the current; and a held stop \
                         notice ends only with the next turn's Working, or another stop",
                        |h, edge| {
                            let stop = edge.stop.as_ref().map(ObservedStop::notice);
                            let Some(old) = h.state().observation() else { return Ok(()) };
                            if old.activity == edge.activity && (stop.is_none() || old.stop == stop) {
                                Err(AgentSessionRefusal::UnchangedActivity)
                            } else if old.stop.is_some() && stop.is_none() && edge.activity != Activity::Working {
                                Err(AgentSessionRefusal::StopHeld)
                            } else {
                                Ok(())
                            }
                        },
                    )
                    .effect(|h, state, edge| {
                        AgentSessionState::live(state.channel().expect("observe is Live only"))
                            .with_observation(Some(ActivityObservation {
                                activity: edge.activity,
                                activity_since: h.now(),
                                activity_cause: edge.cause.as_str().into(),
                                stop: edge.stop.as_ref().map(ObservedStop::notice),
                            }))
                            .with_identity_of(&state)
                    }),
            )
            .edge(
                EdgeDef::<Self, Identify>::new()
                    .from([Live])
                    .to([Live])
                    .changes(["harness", "thread_id"])
                    .gate("the session's harness and thread are not those observed", |h, edge| match h.state() {
                        AgentSessionState::Live { harness, thread_id, .. }
                            if harness.as_deref() == Some(edge.harness.as_str())
                                && thread_id.as_deref() == Some(edge.thread_id.as_str()) =>
                        {
                            Err(AgentSessionRefusal::AlreadyIdentified)
                        }
                        _ => Ok(()),
                    })
                    .effect(|_, state, edge| match state {
                        AgentSessionState::Live {
                            channel, activity, activity_since, activity_cause, stop_notice, stop_resets_at, ..
                        } => AgentSessionState::Live {
                            channel,
                            activity,
                            activity_since,
                            activity_cause,
                            stop_notice,
                            stop_resets_at,
                            harness: Some(edge.harness.as_str().into()),
                            thread_id: Some(edge.thread_id.as_str().into()),
                        },
                        ended => ended,
                    }),
            )
            .edge(
                EdgeDef::<Self, End>::new()
                    .from([Live])
                    .to([Ended])
                    .changes(["reason"])
                    .gate("the session's end is observed with this reason", gate_end)
                    .effect(|_, state, end| {
                        AgentSessionState::ended(end.reason).with_observation(state.observation()).with_identity_of(&state)
                    }),
            )
            .edge(EdgeDef::<Self, Retire>::new().from([Ended]).to([Retired]).gate("ended, and nothing holds it", gate_retire).effect(
                |_, state, _| match state {
                    AgentSessionState::Ended {
                        reason,
                        activity,
                        activity_since,
                        activity_cause,
                        stop_notice,
                        stop_resets_at,
                        harness,
                        thread_id,
                    } => AgentSessionState::Retired {
                        reason,
                        activity,
                        activity_since,
                        activity_cause,
                        stop_notice,
                        stop_resets_at,
                        harness,
                        thread_id,
                    },
                    other => other,
                },
            ))
            .end(Retired, "the session ended and nothing holds it")
    }

    fn admit(
        _: &mut Admission<'_, AgentSession>,
        request: SessionRequest,
    ) -> Result<(AgentSessionSpec, AgentSessionState), AgentSessionRefusal> {
        let spec = match request {
            SessionRequest::Crew(AgentSessionRequest { convoy, role, vessel, started_by }) => {
                AgentSessionSpec { convoy: Some(convoy), vessel, role: Some(role.into()), started_by, on_behalf_of: None }
            }
            SessionRequest::Outside { on_behalf_of } => AgentSessionSpec { on_behalf_of, ..AgentSessionSpec::default() },
        };
        Ok((spec, AgentSessionState::live(Channel::Detached)))
    }
}

impl Consumer for AgentSession {
    const CONSUMER: ConsumerKind = ConsumerKind::AgentSession;
    const RECEIVE: AgentSessionEdgeKind = AgentSessionEdgeKind::Receive;

    fn receipt(edge: &AgentSessionEdge) -> Option<(&str, Transport)> {
        match edge {
            AgentSessionEdge::Receive(receive) => Some((&receive.message, receive.transport)),
            _ => None,
        }
    }
}

// Spec: `channel != Detached` refuses WrongChannel, then `o.channelPresent`.
fn gate_attach(h: &mut Handle<'_, AgentSession>, edge: &Attach) -> Result<(), AgentSessionRefusal> {
    if h.state().channel() != Some(Channel::Detached) {
        return Err(AgentSessionRefusal::WrongChannel);
    }
    if h.read(&edge.observed) == Some(&true) {
        Ok(())
    } else {
        Err(AgentSessionRefusal::MissingEvidence)
    }
}

// Spec: `channel != Attached` refuses WrongChannel, then `o.channelAbsent`.
// No observation is not an observed absence.
fn gate_detach(h: &mut Handle<'_, AgentSession>, edge: &Detach) -> Result<(), AgentSessionRefusal> {
    if h.state().channel() != Some(Channel::Attached) {
        return Err(AgentSessionRefusal::WrongChannel);
    }
    if h.read(&edge.observed) == Some(&false) {
        Ok(())
    } else {
        Err(AgentSessionRefusal::MissingEvidence)
    }
}

// Spec: `o.observed`, an end observation carrying the edge's reason.
fn gate_end(h: &mut Handle<'_, AgentSession>, edge: &End) -> Result<(), AgentSessionRefusal> {
    if h.read(&edge.observed) == Some(&edge.reason) {
        Ok(())
    } else {
        Err(AgentSessionRefusal::MissingEvidence)
    }
}

fn gate_retire(h: &mut Handle<'_, AgentSession>, retire: &Retire) -> Result<(), AgentSessionRefusal> {
    match h.read(&retire.holds) {
        None => Err(AgentSessionRefusal::HoldsUnread),
        Some(holds) if !holds.is_empty() => Err(AgentSessionRefusal::Held(holds.clone())),
        Some(_) => Ok(()),
    }
}
