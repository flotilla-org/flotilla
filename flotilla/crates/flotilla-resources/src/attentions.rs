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

use crate::{convoy_records::ConvoyRecord, stall_evidence};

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
    /// A project's standing role.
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
    Hold { convoy: String },
    /// A standing role's declaration differs from what its running crew was started with.
    Drift { project: String, role: String, convoy: String },
    /// Starting a standing role's crew in its convoy was refused [`LOCAL_RETRY_LIMIT`](crate::LOCAL_RETRY_LIMIT)
    /// times in a row with the same declaration and dependencies; it waits for an event.
    Refused { project: String, role: String, convoy: String },
    /// Reclaiming one of a finished convoy's resources keeps failing: what could not be removed,
    /// as `what` names it, and why the reason says. Its release goes on trying.
    ReclaimRefused { convoy: String, what: Reclaiming },
    /// A vessel's credentials stop refreshing: each failing credential, with why.
    CredentialRefresh { convoy: String, vessel: String, failures: BTreeMap<String, String> },
    /// Turns to a crew session's convoy role are held until a person rules.
    DeliveryHeld { session: String, convoy: String, role: String },
    /// A stall reached a person: about a convoy role, or the convoy for one about no seat. `person`
    /// is the person its supervision ladder names; without one whoever started it hears it.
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
    /// A crew's next launch started a new conversation, the saved one being missing or damaged. Nothing
    /// brings it back, so nothing clears it: it stands until a person acknowledges it, or the crew's
    /// next [`Self::ConversationEndLost`], which is about the same crew, replaces it, as it does that.
    ConversationStartedAnew { convoy: String, role: String },
    /// An ended convoy's checkout, by its record name at the host that held it, went with its vessel
    /// before it was removed. Nothing brings it back, so it stands until a person acknowledges it.
    CheckoutLost { convoy: String, host: String, checkout: String },
    /// A convoy's checkout, by its launch's record name at the host that holds it, is kept with the vessel
    /// that stopped under its crew, and no crew can be told: nobody could look at it, or it holds work that exists nowhere else.
    CheckoutKept { convoy: String, host: String, checkout: String },
}

impl Fact {
    pub fn sender(&self) -> Sender {
        match self {
            Fact::Hold { .. } | Fact::Drift { .. } | Fact::Refused { .. } => Sender::Standing,
            Fact::ReclaimRefused { .. } => Sender::Teardown,
            Fact::CredentialRefresh { .. } | Fact::AccountLimit { .. } => Sender::Capabilities,
            Fact::DeliveryHeld { .. } => Sender::TurnRules,
            Fact::Stalled { .. } | Fact::VesselFailed { .. } => Sender::StallJudge,
            Fact::AgentUnreachable { .. }
            | Fact::ConversationsUnsaved { .. }
            | Fact::ConversationEndLost { .. }
            | Fact::ConversationStartedAnew { .. }
            | Fact::CheckoutLost { .. }
            | Fact::CheckoutKept { .. } => Sender::Vessels,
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
            | Fact::ConversationEndLost { convoy, role }
            | Fact::ConversationStartedAnew { convoy, role } => Subject::ConvoyRole { convoy: convoy.clone(), role: role.clone() },
            Fact::ConversationsUnsaved { host } => Subject::Host { host: host.clone() },
            Fact::CheckoutLost { host, checkout, .. } | Fact::CheckoutKept { host, checkout, .. } => {
                Subject::Checkout { host: host.clone(), checkout: checkout.clone() }
            }
        }
    }

    /// The convoy whose starter hears it, unless a stall names another person. A host's fact has none:
    /// the operator hears it.
    pub fn convoy(&self) -> Option<&str> {
        match self {
            Fact::Hold { convoy, .. }
            | Fact::Drift { convoy, .. }
            | Fact::Refused { convoy, .. }
            | Fact::ReclaimRefused { convoy, .. }
            | Fact::CredentialRefresh { convoy, .. }
            | Fact::DeliveryHeld { convoy, .. }
            | Fact::Stalled { convoy, .. }
            | Fact::AccountLimit { convoy, .. }
            | Fact::ConversationEndLost { convoy, .. }
            | Fact::ConversationStartedAnew { convoy, .. }
            | Fact::CheckoutLost { convoy, .. }
            | Fact::CheckoutKept { convoy, .. }
            | Fact::VesselFailed { convoy, .. }
            | Fact::AgentUnreachable { convoy, .. } => Some(convoy),
            Fact::ConversationsUnsaved { .. } => None,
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

/// What happened, as the first line of a message to a person says it after whom it happened to.
/// [`reason_of`] knows the line by these.
const HELD: &str = "couldn't be started again";
const REFUSED: &str = "couldn't start";
const NOT_RECLAIMED: &str = "ended, but not all it used could be removed";
const CREDENTIALS_FAILING: &str = "has credentials that can't be refreshed";
const NOT_DELIVERED: &str = "isn't taking its messages";
const AT_PROMPT: &str = "needs your input";
const STOPPED: &str = "stopped and needs you";
const ACCOUNT_LIMIT: &str = "stopped at its account's usage limit";
const FAILED: &str = "failed";
const UNREACHABLE: &str = "can't be reached in its vessel";
const END_LOST: &str = "lost the end of its conversation";
const STARTED_ANEW: &str = "started a new conversation";
const CHECKOUT_LOST: &str = "ended, and lost a checkout with its vessel";
const HAPPENED: [&str; 13] = [
    HELD,
    REFUSED,
    NOT_RECLAIMED,
    CREDENTIALS_FAILING,
    NOT_DELIVERED,
    AT_PROMPT,
    STOPPED,
    ACCOUNT_LIMIT,
    FAILED,
    UNREACHABLE,
    END_LOST,
    STARTED_ANEW,
    CHECKOUT_LOST,
];

impl Attention {
    /// What a person reads: a line saying what happened and to which crew of `convoy`, by the name
    /// people know it by, then the reason. A drift's reason and a host's say that themselves.
    pub fn told(&self, convoy: Option<&ConvoyRecord>) -> String {
        let of_crew = |role: &str| convoy.map(|convoy| convoy.crew_called(role));
        let (who, happened) = match &self.fact {
            Fact::Drift { .. } | Fact::ConversationsUnsaved { .. } => (None, ""),
            Fact::Hold { .. } => (convoy.map(ConvoyRecord::called), HELD),
            Fact::Refused { .. } => (convoy.map(ConvoyRecord::called), REFUSED),
            Fact::ReclaimRefused { .. } | Fact::CheckoutKept { .. } => (convoy.map(ConvoyRecord::called), NOT_RECLAIMED),
            Fact::CheckoutLost { .. } => (convoy.map(ConvoyRecord::called), CHECKOUT_LOST),
            Fact::CredentialRefresh { .. } => (convoy.map(ConvoyRecord::called), CREDENTIALS_FAILING),
            Fact::VesselFailed { .. } => (convoy.map(ConvoyRecord::called), FAILED),
            Fact::AgentUnreachable { .. } => (convoy.map(ConvoyRecord::called), UNREACHABLE),
            Fact::DeliveryHeld { role, .. } => (of_crew(role), NOT_DELIVERED),
            Fact::AccountLimit { role, .. } => (of_crew(role), ACCOUNT_LIMIT),
            Fact::ConversationEndLost { role, .. } => (of_crew(role), END_LOST),
            Fact::ConversationStartedAnew { role, .. } => (of_crew(role), STARTED_ANEW),
            Fact::Stalled { role, .. } => (
                role.as_deref().map_or_else(|| convoy.map(ConvoyRecord::called), of_crew),
                if stall_evidence::asked(&self.reason).is_some() { AT_PROMPT } else { STOPPED },
            ),
        };
        match who {
            Some(who) => format!("{}\n\n{}", sentence(&format!("{who} {happened}")), self.reason),
            None => self.reason.clone(),
        }
    }
}

/// The reason of the attention a person reads as `told`: what follows its first line, where
/// [`Attention::told`] wrote that line.
pub fn reason_of(told: &str) -> &str {
    match told.split_once("\n\n") {
        Some((line, reason)) if !line.contains('\n') && HAPPENED.iter().any(|happened| line.ends_with(&format!(" {happened}"))) => reason,
        _ => told,
    }
}

/// `line` on one line, its article capitalised where it opens with one; a name stays as it is written.
pub fn sentence(line: &str) -> String {
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    for (article, capital) in [("the ", "The "), ("a ", "A ")] {
        if let Some(rest) = line.strip_prefix(article) {
            return format!("{capital}{rest}");
        }
    }
    line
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
    /// same sender about the same subject at or after `began_at`: that answered this episode. A
    /// reply to one about a crew that waits at a prompt does not. One open for another reason is replaced.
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
