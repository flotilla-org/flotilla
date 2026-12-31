//! The engine's Message path as code above the engine reads and admits Messages (#3317).

use async_trait::async_trait;

/// Where a message named by another stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageResolution {
    /// Held in this home's replica or at its home.
    Found,
    /// Every home answered that it holds no such message.
    Absent,
    /// Unanswered: a home could not be reached, or the read failed.
    Unknown(String),
}

/// What a change to the messages wrote to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxChange {
    /// Messages in these inboxes were written.
    Touched(std::collections::BTreeSet<flotilla_address::Address>),
    /// A home's messages must be read again whole: a snapshot cut or a replica reset.
    Rescanned,
}

/// A crew's inbox, and the messages in it that no completion claim covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UncoveredWork {
    /// The inbox the crew's messages are admitted to; none until the fleet is designated.
    pub inbox: Option<flotilla_address::Address>,
    /// The messages, by name.
    pub messages: std::collections::BTreeSet<String>,
}

/// Where a question a crew asks by stalling stands (#5060, #5152). The stall alone does not say:
/// an answer sent to its message reaches the crew and leaves the stall as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionStanding {
    /// It waits in this message, which `message.answer` answers.
    Waits(flotilla_address::Address),
    /// This replica holds no message it waits in.
    Untold,
    /// It was answered.
    Answered,
}

/// A session flotilla did not start, as a convoy it started reads it (#5459).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideSession {
    /// Whom it says it works for, `person:<name>`; none when it says none.
    pub on_behalf_of: Option<flotilla_address::Address>,
    pub ended: bool,
}

/// How a question sent to a session stands, as this replica holds its message (#5459).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedSession {
    /// The session has not received it.
    Waits,
    /// The session received it.
    Taken,
    /// A reply to it is held here.
    Answered,
    /// It was withdrawn or dropped unanswered.
    Gone,
    /// This replica holds no such message yet.
    Unheld,
}

/// A question a crew homed here asks the session that started its convoy, unanswered (#5459).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQuestion {
    /// The message it waits in, in the session's inbox.
    pub message: flotilla_address::Address,
    /// The asking crew role.
    pub seat: flotilla_address::Address,
    pub asked_at: chrono::DateTime<chrono::Utc>,
    /// What the crew reported when it declared the stall.
    pub text: String,
    pub reason: Option<flotilla_protocol::StallReason>,
    pub proposed_disposition: Option<flotilla_protocol::StallProposedDisposition>,
}

/// What a stalled seat's supervision send is about (#3108): the stalled crew role or canonical
/// convoy address, and the stall's evidence, which its stall record carries to every home. The
/// evidence is none for an inferred stall, where no crew declared anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StallOf {
    pub about: String,
    /// What the crew reported when it declared.
    pub report: Option<String>,
    pub reason: Option<flotilla_protocol::StallReason>,
    pub proposed_disposition: Option<flotilla_protocol::StallProposedDisposition>,
}

/// One message in a crew seat's inbox as the stall judge reads it (#3108): where it stands, and
/// nothing else of the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatMessage {
    /// The seat (an old crew address) whose inbox holds it, as it was asked for.
    pub seat: String,
    /// Its record name.
    pub name: String,
    pub phase: flotilla_resources::MessagePhase,
    pub reason: Option<String>,
    /// The home that admitted it.
    pub home: String,
    /// Its place in its home's admission order to its inbox: no order with another home's.
    pub accepted_sequence: u64,
    pub created: chrono::DateTime<chrono::Utc>,
    /// When it entered its phase.
    pub since: chrono::DateTime<chrono::Utc>,
    /// When it was delivered, once it was.
    pub delivered_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The latest of `rows`, read by `admitted` as the home that admitted each, its place in that
/// home's admission order, and when it was created: of one home's, the last it admitted; of several
/// homes' last, whose admission orders say nothing of each other, the one created last, then by home.
pub fn latest_admitted<T, C: Ord>(rows: impl IntoIterator<Item = T>, admitted: impl Fn(&T) -> (String, u64, C)) -> Option<T> {
    let mut last: std::collections::BTreeMap<String, (u64, C, T)> = std::collections::BTreeMap::new();
    for row in rows {
        let (home, sequence, created) = admitted(&row);
        if last.get(&home).is_none_or(|(held, _, _)| sequence > *held) {
            last.insert(home, (sequence, created, row));
        }
    }
    last.into_iter().max_by(|(left, (_, at, _)), (right, (_, other, _))| (at, left).cmp(&(other, right))).map(|(_, (_, _, row))| row)
}

/// A message read by its exact identity, where it stands with what it says: what a crew member
/// was sent (#3108).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    pub standing: SeatMessage,
    pub body: String,
    /// The record name of the message it supersedes, if it names one.
    pub supersedes: Option<String>,
}

/// Where a message admitted under a name stands, read by its exact identity (#3108).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedMessage {
    /// The home it is held at: its receiver's, which admitted it.
    pub home: String,
    /// The message that superseded it, if one did.
    pub superseded_by: Option<String>,
}

/// The engine's Messages, as crew code reads and admits them (#3317). Crew
/// code never reaches the engine: it sees engine messages in the old shape
/// through this port, which the composition root implements over the decided
/// store.
#[async_trait]
pub trait EngineMessages: Send + Sync {
    /// Whether `inbox` holds the message `record`, local or replicated, read by its exact identity
    /// without loading it.
    async fn holds(&self, inbox: &flotilla_address::Address, record: &str) -> Result<bool, flotilla_resources::ResourceError>;
    /// The inbox of fleet role `role` (`fleet:<fleet>/role:<role>`), read on the FleetDesignation
    /// by its name; refused for a role the fleet does not declare.
    async fn fleet_role(&self, namespace: &str, role: &str) -> Result<flotilla_address::Address, flotilla_resources::ResourceError>;
    /// The person a charter means by `name`, as records say them, or `name` where nobody has it (#5370).
    fn person_named(&self, name: &str) -> String {
        name.to_owned()
    }
    /// The inbox of the role person `principal` holds in `project`, or under the fleet with no
    /// project: the one role the project's charter says they hold, else the person role named as
    /// they are, else the operator role. Read on the project's declaration by its name.
    async fn person(
        &self,
        namespace: &str,
        person: Option<&str>,
        project: Option<&str>,
    ) -> Result<flotilla_address::Address, flotilla_resources::ResourceError>;
    /// Where the message `record` in `inbox` stands, local or replicated.
    async fn admitted(
        &self,
        inbox: &flotilla_address::Address,
        record: &str,
    ) -> Result<Option<AdmittedMessage>, flotilla_resources::ResourceError>;
    /// The delivered message in `intent`'s inbox that suppresses `intent`, if one does: one from
    /// the same sender about the same subject revision, awaiting a reply or an outcome
    /// (ADR 0055). Its record name.
    async fn open_superseded(&self, intent: &crate::Intent) -> Result<Option<String>, flotilla_resources::ResourceError>;
    /// The last message admitted to `intent`'s inbox from its sender that is still waiting for
    /// delivery, local or replicated.
    async fn undelivered_from(&self, intent: &crate::Intent) -> Result<Option<SentMessage>, flotilla_resources::ResourceError>;
    /// The last open message admitted to `inbox` from `sender` that expects a reply and refers to
    /// one of `about`, at any revision, local or replicated: its record name.
    async fn awaited_reply_from(
        &self,
        sender: &flotilla_address::Address,
        inbox: &flotilla_address::Address,
        about: &[flotilla_address::Address],
    ) -> Result<Option<String>, flotilla_resources::ResourceError>;
    /// The messages to `seats` (old crew addresses) still waiting for delivery that a supervisor
    /// sent and no fleet role did, local or replicated, in admission order.
    async fn queued_briefs(&self, namespace: &str, seats: &[String]) -> Result<Vec<SentMessage>, flotilla_resources::ResourceError>;
    /// The newest message delivered to `seat` (an old crew address) that a supervisor sent and no
    /// fleet role did, delivered after `after` when given, local or replicated: an operator's
    /// resume or a supervisor's guidance.
    async fn latest_guidance(
        &self,
        namespace: &str,
        seat: &str,
        after: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<SeatMessage>, flotilla_resources::ResourceError>;
    /// Those of `receivers` (old crew addresses) whose inbox holds a message this build cannot read,
    /// each with why: a reader that acts on what a seat does not hold waits for them.
    async fn unread_seats(
        &self,
        namespace: &str,
        receivers: &[String],
    ) -> Result<std::collections::BTreeMap<String, String>, flotilla_resources::ResourceError>;
    /// What the stall judge reads of crew seats' inboxes, local or replicated: for each of
    /// `receivers` (old crew addresses), its open messages, the last one admitted among those
    /// settled and the one delivered last and not dropped since; then each `named` (receiver,
    /// record) message by its exact identity. A seat of [`Self::unread_seats`] is given none.
    async fn seat_standings(
        &self,
        namespace: &str,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Vec<SeatMessage>, flotilla_resources::ResourceError>;
    /// Each `named` (receiver, record) message by its exact identity, local or replicated, read
    /// as in the receiver (an old crew address) it was asked for; one not held is left out.
    async fn sent_messages(
        &self,
        namespace: &str,
        named: &[(String, String)],
    ) -> Result<Vec<SentMessage>, flotilla_resources::ResourceError>;
    /// Admits an intent at this home, its receiver's; a repeated name is the message already
    /// admitted, and a delivered message about the same subject may answer instead (ADR 0055).
    async fn admit(&self, name: &str, intent: &crate::Intent) -> Result<crate::Admitted, flotilla_resources::ResourceError>;
    /// Where the message `intent` replies to stands, read as its admission
    /// reads it: in this home's replica, or at its home on a miss. With no
    /// `in_reply_to` it is absent.
    async fn resolve_in_reply_to(&self, intent: &crate::Intent) -> MessageResolution;
    /// An operator withdraws a queued message to `receiver` (an old address) homed here, on the
    /// convoy's authority.
    async fn withdraw(&self, namespace: &str, receiver: &str, record: &str, convoy: &str) -> Result<(), String>;
    /// The home this path admits at: this daemon's.
    fn home(&self) -> String;
    /// Records the sender's half of a send expecting a reply or an outcome,
    /// once it is admitted at `home` (#3587 layer 7): an AwaitingReply record
    /// of `kind` at this home, the sender's, about a stall and carrying its
    /// evidence when `stall` is given.
    async fn await_reply(
        &self,
        namespace: &str,
        name: &str,
        intent: &crate::Intent,
        home: &str,
        kind: &str,
        stall: Option<&StallOf>,
    ) -> Result<bool, String>;
    /// Why delivery waits, when the fleet's FleetDesignation is missing or invalid.
    async fn delivery_wait(&self, namespace: &str) -> Result<Option<String>, String>;
    /// Withdraws this home's open stall records about `seats` (crew role
    /// addresses) once the old stall status shows them not stalled (#3730
    /// review); a seat that shares a `stalled` seat's record subject keeps its
    /// records. Returns the records withdrawn.
    async fn end_stalls(&self, namespace: &str, seats: &[String], stalled: &[String], reason: &str) -> Result<Vec<String>, String>;
    /// `receiver`'s (a crew role address) inbox, and the messages in it from people and other
    /// agents that it has not taken up, with those it took up since `claimed`, where that is given.
    async fn uncovered_work(
        &self,
        namespace: &str,
        receiver: &str,
        claimed: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<UncoveredWork, String>;
    /// A tick for each change to the messages after this call, local or replicated, heard from
    /// the store's commits: nothing is listed to hear it.
    fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, flotilla_resources::ResourceError>;
    /// The inboxes each change to the messages after this call wrote to, local or replicated,
    /// read from the store's log: a reader holding some inboxes' messages reads only those
    /// again.
    fn inbox_changes(&self) -> Result<futures::stream::BoxStream<'static, InboxChange>, flotilla_resources::ResourceError>;
    /// Withdraws the open questions homed here that `seats` (crew role addresses) ask the sessions
    /// that started their convoys (#5459). Returns the records withdrawn.
    async fn end_questions(&self, namespace: &str, seats: &[String], reason: &str) -> Result<Vec<String>, String> {
        let _ = (namespace, seats, reason);
        Ok(Vec::new())
    }
    /// The unanswered questions homed here that crews ask the sessions that started their convoys.
    fn open_questions(&self) -> Result<Vec<SessionQuestion>, String> {
        Ok(Vec::new())
    }
    /// The people `seat` (a crew role address) homed here sent a message expecting a reply they have
    /// not given: a person by the role they hold, or the session flotilla did not start that they
    /// work in. A stall's supervision is not among them.
    async fn awaited_people(&self, namespace: &str, seat: &str) -> Result<Vec<String>, String> {
        let _ = (namespace, seat);
        Ok(Vec::new())
    }
    /// The session at `session`, one flotilla did not start; none when this replica holds none.
    fn outside_session(&self, session: &flotilla_address::Address) -> Result<Option<OutsideSession>, String> {
        let _ = session;
        Ok(None)
    }
    /// How question `message`, sent to a session, stands in this replica.
    fn asked_session(&self, message: &flotilla_address::Address) -> Result<AskedSession, String> {
        let _ = message;
        Ok(AskedSession::Unheld)
    }
    /// Whether a wait of the session `message` is to was handed it, as the session's home answers.
    async fn listening(&self, message: &flotilla_address::Address) -> bool {
        let _ = message;
        false
    }
    /// Where charter notifications are admitted on this path.
    fn charter_notices(self: std::sync::Arc<Self>, namespace: &str) -> Box<dyn crate::CharterNotices>;
}
