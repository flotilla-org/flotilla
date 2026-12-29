//! Attentions: a fleet role telling a person about one record. The writer of a fact raises its
//! attention while the fact holds, naming when this episode of it began, and clears it when the
//! fact ends; a person acknowledges it. One is open until then, and is known by its sender and
//! subject. An acknowledgement answers its episode: the next episode is told again.
//!
//! The port names records as the old store does, by name in a namespace; each implementation maps
//! them onto its own records.

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};

/// How long a standing convoy's hold stays open before it counts as escalated.
pub const HOLD_ESCALATES_AFTER: Duration = Duration::minutes(15);

/// The fleet role an attention is sent as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sender {
    Standing,
    Teardown,
    Capabilities,
    TurnRules,
    StallJudge,
    Vessels,
}

impl Sender {
    pub const ALL: [Sender; 6] =
        [Sender::Standing, Sender::Teardown, Sender::Capabilities, Sender::TurnRules, Sender::StallJudge, Sender::Vessels];

    /// The fleet role's name.
    pub fn role(self) -> &'static str {
        match self {
            Sender::Standing => "standing",
            Sender::Teardown => "teardown",
            Sender::Capabilities => "capabilities",
            Sender::TurnRules => "turn-rules",
            Sender::StallJudge => "stall-judge",
            Sender::Vessels => "vessels",
        }
    }

    pub fn from_role(role: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sender| sender.role() == role)
    }
}

/// The record an attention is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Subject {
    Convoy {
        convoy: String,
    },
    /// A project's standing role, as its ConvoyEnsure declares it.
    StandingRole {
        project: String,
        role: String,
    },
    Vessel {
        convoy: String,
        vessel: String,
    },
    ConvoyRole {
        convoy: String,
        role: String,
    },
    /// A checkout, by its record name at the host that holds it.
    Checkout {
        host: String,
        checkout: String,
    },
    /// A host, for what holds of it as a whole.
    Host {
        host: String,
    },
}

impl Subject {
    pub fn convoy(convoy: impl Into<String>) -> Self {
        Subject::Convoy { convoy: convoy.into() }
    }

    /// Whether this is `scope`, or a record under it.
    pub fn within(&self, scope: &Subject) -> bool {
        match (self, scope) {
            (Subject::Vessel { convoy, .. } | Subject::ConvoyRole { convoy, .. }, Subject::Convoy { convoy: scope }) => convoy == scope,
            _ => self == scope,
        }
    }
}

/// The fact an attention tells, as its writer knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact {
    /// A standing role's convoy is held.
    Hold { ensure: String, convoy: String },
    /// A standing role's declaration differs from what its running convoy was admitted with.
    Drift { ensure: String, project: String, role: String, convoy: String },
    /// A standing role's admission was refused [`LOCAL_RETRY_LIMIT`](crate::LOCAL_RETRY_LIMIT)
    /// times in a row with the same declaration and dependencies; it waits for an event.
    Refused { ensure: String, project: String, role: String },
    /// Reclaiming one of a finished convoy's resources keeps failing: what could not be removed,
    /// as `what` names it, and why the reason says. Its release goes on trying.
    ReclaimRefused { convoy: String, what: Reclaiming },
    /// A vessel's credentials stop refreshing: each failing credential, with why.
    CredentialRefresh { convoy: String, vessel: String, failures: BTreeMap<String, String> },
    /// Turns to a crew session's convoy role are held until a person rules.
    DeliveryHeld { session: String, convoy: String, role: String },
    /// A stall reached a person: about a convoy role, or the convoy for one about no seat. `person`
    /// is the principal its supervision ladder names; without one its dispatching principal hears it.
    Stalled { convoy: String, role: Option<String>, person: Option<String> },
    /// A convoy role's account reached its usage limit and the crew stopped, under the fleet's
    /// `at_limit: ask` (#5046), or under `move` with no other account usable.
    AccountLimit { convoy: String, role: String },
    /// A convoy failed because its vessel could not be made ready, or failed. It is told of a
    /// convoy that ended, so the end does not withdraw it.
    VesselFailed { convoy: String, vessel: String },
    /// A vessel's agent has not answered its host for a while: its crew runs on, but nothing
    /// keeps its credentials or its checks up.
    AgentUnreachable { convoy: String, vessel: String },
    /// Crews running on a host have conversations their host is not saving. One fact a host, for
    /// every crew and cause there: the reason names them.
    ConversationsUnsaved { host: String },
    /// A crew's vessel was lost before the end of its conversation was saved. Nothing brings it
    /// back, so it stands until a person acknowledges it.
    ConversationEndLost { convoy: String, role: String },
}

impl Fact {
    pub fn sender(&self) -> Sender {
        match self {
            Fact::Hold { .. } | Fact::Drift { .. } | Fact::Refused { .. } => Sender::Standing,
            Fact::ReclaimRefused { .. } => Sender::Teardown,
            Fact::CredentialRefresh { .. } | Fact::AccountLimit { .. } => Sender::Capabilities,
            Fact::DeliveryHeld { .. } => Sender::TurnRules,
            Fact::Stalled { .. } | Fact::VesselFailed { .. } => Sender::StallJudge,
            Fact::AgentUnreachable { .. } | Fact::ConversationsUnsaved { .. } | Fact::ConversationEndLost { .. } => Sender::Vessels,
        }
    }

    pub fn subject(&self) -> Subject {
        match self {
            Fact::Hold { convoy, .. } => Subject::convoy(convoy.clone()),
            Fact::ReclaimRefused { convoy, what } => match what {
                Reclaiming::Convoy => Subject::convoy(convoy.clone()),
                Reclaiming::Vessel { vessel } => Subject::Vessel { convoy: convoy.clone(), vessel: vessel.clone() },
                Reclaiming::Checkout { host, checkout } => Subject::Checkout { host: host.clone(), checkout: checkout.clone() },
            },
            Fact::Drift { project, role, .. } | Fact::Refused { project, role, .. } => {
                Subject::StandingRole { project: project.clone(), role: role.clone() }
            }
            Fact::CredentialRefresh { convoy, vessel, .. }
            | Fact::VesselFailed { convoy, vessel }
            | Fact::AgentUnreachable { convoy, vessel } => Subject::Vessel { convoy: convoy.clone(), vessel: vessel.clone() },
            Fact::Stalled { convoy, role: None, .. } => Subject::convoy(convoy.clone()),
            Fact::DeliveryHeld { convoy, role, .. }
            | Fact::Stalled { convoy, role: Some(role), .. }
            | Fact::AccountLimit { convoy, role }
            | Fact::ConversationEndLost { convoy, role } => Subject::ConvoyRole { convoy: convoy.clone(), role: role.clone() },
            Fact::ConversationsUnsaved { host } => Subject::Host { host: host.clone() },
        }
    }

    /// The convoy whose dispatching principal hears it, unless a stall names another person. A
    /// refused admission has none, and neither has a host's fact: the principal admission would
    /// have stamped hears it.
    pub fn convoy(&self) -> Option<&str> {
        match self {
            Fact::Hold { convoy, .. }
            | Fact::Drift { convoy, .. }
            | Fact::ReclaimRefused { convoy, .. }
            | Fact::CredentialRefresh { convoy, .. }
            | Fact::DeliveryHeld { convoy, .. }
            | Fact::Stalled { convoy, .. }
            | Fact::AccountLimit { convoy, .. }
            | Fact::ConversationEndLost { convoy, .. }
            | Fact::VesselFailed { convoy, .. }
            | Fact::AgentUnreachable { convoy, .. } => Some(convoy),
            Fact::Refused { .. } | Fact::ConversationsUnsaved { .. } => None,
        }
    }
}

/// What a reclaim that keeps failing is about: something the convoy holds as a whole, something
/// one of its vessels holds, or a checkout, by its record name at the host that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reclaiming {
    Convoy,
    Vessel { vessel: String },
    Checkout { host: String, checkout: String },
}

/// One attention to raise: its fact, the reason a person reads, and when this episode of the fact
/// began, on the clock of the home that raises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attention {
    pub fact: Fact,
    pub reason: String,
    pub began_at: DateTime<Utc>,
}

impl Attention {
    pub fn new(fact: Fact, reason: impl Into<String>, began_at: DateTime<Utc>) -> Self {
        Self { fact, reason: reason.into(), began_at }
    }

    /// A vessel's failing credentials, one line each.
    pub fn credential_refresh(convoy: &str, vessel: &str, failures: BTreeMap<String, String>, began_at: DateTime<Utc>) -> Self {
        let reason = failures.iter().map(|(credential, why)| format!("{credential}: {why}")).collect::<Vec<_>>().join("\n");
        Self { fact: Fact::CredentialRefresh { convoy: convoy.into(), vessel: vessel.into(), failures }, reason, began_at }
    }
}

/// An open attention, as a reader sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAttention {
    pub sender: Sender,
    pub subject: Subject,
    pub reason: String,
    pub raised_at: DateTime<Utc>,
}

impl OpenAttention {
    /// A standing convoy's hold.
    pub fn is_hold(&self) -> bool {
        self.sender == Sender::Standing && matches!(self.subject, Subject::Convoy { .. })
    }

    /// A standing convoy's hold left open past [`HOLD_ESCALATES_AFTER`].
    pub fn escalated_at(&self, now: DateTime<Utc>) -> bool {
        self.is_hold() && now - self.raised_at >= HOLD_ESCALATES_AFTER
    }
}

/// The attentions port.
///
/// Each fact has one writer, at one home, which raises and clears it; callers serialize the
/// raises and clears of one fact (a reconciler's pass, or one periodic task). An attention homed
/// at another home is read, but only its own home supersedes or withdraws it. Each write is one
/// store write per record it tells or withdraws.
#[async_trait]
pub trait Attentions: Send + Sync {
    /// Tells a person, unless the same attention is open or a person acknowledged one from the
    /// same sender about the same subject at or after `began_at`: that answered this episode. One
    /// open for another reason is replaced.
    async fn raise(&self, namespace: &str, attention: &Attention) -> Result<(), String>;

    /// Withdraws the open attention from `sender` about `subject`: its fact ended. An acknowledged
    /// one stays as it was. None is no error.
    async fn clear(&self, namespace: &str, sender: Sender, subject: &Subject) -> Result<(), String>;

    /// The open attentions from `from`, or every sender, about `scope` or a record under it, or
    /// about every record.
    async fn open(&self, namespace: &str, from: Option<Sender>, scope: Option<&Subject>) -> Result<Vec<OpenAttention>, String>;

    /// The reason a person acknowledged, when they acknowledged an attention from `sender` about
    /// `subject` at or after `began_at`: the episode that began then is answered. The latest, when
    /// several were.
    async fn acknowledged(
        &self,
        namespace: &str,
        sender: Sender,
        subject: &Subject,
        began_at: DateTime<Utc>,
    ) -> Result<Option<String>, String>;

    /// A signal after an attention is raised, cleared or acknowledged here, or arrives from another
    /// home, for a reader to read them again; none where the store's own watch says so.
    fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        None
    }

    /// A signal after a person acknowledges an attention here, for its writer; none where the
    /// store's own watch says so.
    fn acknowledgements(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_hold_escalates() {
        let raised_at = DateTime::<Utc>::UNIX_EPOCH;
        let open = |sender, subject| OpenAttention { sender, subject, reason: String::new(), raised_at };
        let later = raised_at + HOLD_ESCALATES_AFTER;
        assert!(open(Sender::Standing, Subject::convoy("demo")).escalated_at(later));
        assert!(!open(Sender::Standing, Subject::convoy("demo")).escalated_at(later - Duration::seconds(1)));
        assert!(!open(Sender::Teardown, Subject::convoy("demo")).escalated_at(later));
        assert!(!open(Sender::Standing, Subject::StandingRole { project: "p".into(), role: "r".into() }).escalated_at(later));
    }
}
