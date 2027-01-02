//! An attention: a fleet role telling a person about one record. It is an ordinary Message from
//! that role to the person's role in the record's context, about that record as its one subject,
//! expecting nothing; it is open while Pending, and is known by its sender and subject.

use flotilla_address::{Address, Kind};
use flotilla_state_machines::machines::message::{MessageBody, MessageReference, MessageSpec, Relation};

use super::{
    admission::{SESSION_UNBOUND_AFTER, UNBOUND_AFTER},
    roles::{FleetRole, FleetRoles, CAPABILITIES, STALL_JUDGE, STANDING, TEARDOWN, TURN_RULES, VESSELS},
};

/// A record an attention names, at the revision its sender read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub address: Address,
    pub revision: String,
}

/// What an attention is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// A standing role's convoy is held.
    Hold { convoy: Read },
    /// A standing role's declaration differs from what its convoy was admitted with.
    Drift { role: Read, convoy: Read },
    /// A standing role's admission is refused past the retry limit; it waits for an event.
    Refused { role: Read },
    /// Reclaiming one of a finished convoy's resources keeps failing: the convoy, its vessel or
    /// its checkout.
    ReclaimRefused { subject: Read },
    /// A vessel's credentials stop refreshing.
    CredentialRefresh { vessel: Read },
    /// Turns to a convoy role are held until a person rules.
    DeliveryHeld { role: Read },
    /// A stall reached a person: the convoy role it is about, or its convoy for one about no seat.
    Stalled { subject: Read },
    /// A convoy role's account reached its usage limit and the crew waits for a person (#5046).
    AccountLimit { role: Read },
    /// A convoy failed with its vessel.
    VesselFailed { vessel: Read },
    /// A vessel's agent has not answered its host for a while.
    AgentUnreachable { vessel: Read },
    /// Crews running on a host have conversations it is not saving.
    ConversationsUnsaved { host: Read },
    /// A convoy role's vessel was lost before the end of its conversation was saved.
    ConversationEndLost { role: Read },
    /// A convoy role's crew started a new conversation, the saved one being missing or damaged.
    ConversationStartedAnew { role: Read },
    /// An ended convoy's checkout went with its vessel before it was removed.
    CheckoutLost { checkout: Read },
    /// An ended convoy's checkout is kept with the vessel that stopped under its crew.
    CheckoutKept { checkout: Read },
    /// A crew session ended, or its daemon restarted, with messages it could not confirm. What it is
    /// about is where the store holds which session each was typed into.
    Unconfirmed { session: Read, messages: Vec<Read> },
    /// A convoy ended before its crew took this message up; its sender is told.
    Untaken { message: Read },
}

impl Cause {
    /// The fleet role that sends it.
    pub fn sender(&self) -> FleetRole {
        match self {
            Cause::Hold { .. } | Cause::Drift { .. } | Cause::Refused { .. } => STANDING,
            Cause::ReclaimRefused { .. } => TEARDOWN,
            Cause::CredentialRefresh { .. } | Cause::AccountLimit { .. } => CAPABILITIES,
            Cause::DeliveryHeld { .. } | Cause::Unconfirmed { .. } | Cause::Untaken { .. } => TURN_RULES,
            Cause::Stalled { .. } | Cause::VesselFailed { .. } => STALL_JUDGE,
            Cause::AgentUnreachable { .. }
            | Cause::ConversationsUnsaved { .. }
            | Cause::ConversationEndLost { .. }
            | Cause::ConversationStartedAnew { .. }
            | Cause::CheckoutLost { .. }
            | Cause::CheckoutKept { .. } => VESSELS,
        }
    }

    pub fn subject(&self) -> &Read {
        match self {
            Cause::Hold { convoy } => convoy,
            Cause::ReclaimRefused { subject } | Cause::Stalled { subject } => subject,
            Cause::Drift { role, .. } | Cause::Refused { role } => role,
            Cause::CredentialRefresh { vessel } | Cause::VesselFailed { vessel } | Cause::AgentUnreachable { vessel } => vessel,
            Cause::DeliveryHeld { role }
            | Cause::AccountLimit { role }
            | Cause::ConversationEndLost { role }
            | Cause::ConversationStartedAnew { role } => role,
            Cause::Unconfirmed { session, .. } => session,
            Cause::ConversationsUnsaved { host } => host,
            Cause::CheckoutLost { checkout } | Cause::CheckoutKept { checkout } => checkout,
            Cause::Untaken { message } => message,
        }
    }

    fn context(&self) -> &[Read] {
        match self {
            Cause::Drift { convoy, .. } => std::slice::from_ref(convoy),
            Cause::Unconfirmed { messages, .. } => messages,
            _ => &[],
        }
    }
}

/// One attention: what it is about, and the reason a person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attention {
    pub cause: Cause,
    pub reason: String,
}

impl Attention {
    /// The message it is sent as, to `inbox`: a person role, or who sent the message it is about.
    pub fn spec(&self, roles: &FleetRoles, inbox: Address) -> Result<MessageSpec, String> {
        let sender = self.cause.sender();
        let sender = roles.address(sender.name).ok_or_else(|| format!("the fleet declares no `{}` role", sender.name))?;
        let reference = |read: &Read, subject| {
            if read.revision.is_empty() {
                return Err(format!("{} is read at no revision", read.address));
            }
            Ok(MessageReference { address: read.address.clone(), revision: read.revision.as_str().into(), subject })
        };
        let mut references = vec![reference(self.cause.subject(), true)?];
        for context in self.cause.context() {
            references.push(reference(context, false)?);
        }
        Ok(MessageSpec {
            references,
            unbound_after: match flotilla_resources::outside_session(&inbox) {
                Some(_) => SESSION_UNBOUND_AFTER,
                None => UNBOUND_AFTER,
            }
            .num_microseconds()
            .expect("bounded"),
            ..MessageSpec::new(
                sender,
                inbox,
                Relation::System,
                MessageBody::text(self.reason.clone()).map_err(|error| format!("body: {error}"))?,
            )
        })
    }
}

/// The convoy `address` is in, or is.
pub(crate) fn convoy_of(address: &Address) -> Option<Address> {
    let mut at = address.clone();
    while at.kind() != Kind::Convoy {
        at = at.parent()?;
    }
    Some(at)
}

/// Where an answer to the message `spec` goes (#5060): back to its sender, unless the sender is
/// one of `roles`, which hears no replies. A stall the stall-judge told a person of is the stalled
/// seat's question, so the answer goes to that seat, the convoy role it is about. Any other fleet
/// role's message, or one about no seat (a convoy that failed has none left), is refused, saying why.
pub fn answer_receiver(roles: &FleetRoles, spec: &MessageSpec) -> Result<Address, String> {
    let Some(role) = roles.role_of(&spec.sender) else { return Ok(spec.sender.clone()) };
    if role != STALL_JUDGE.name {
        return Err(format!(
            "it is from the fleet's `{role}` role, which hears no replies; acknowledge it instead, or send to the crew it is about"
        ));
    }
    spec.subject()
        .map(|subject| &subject.address)
        .filter(|seat| seat.kind() == Kind::Role && seat.parent().is_some_and(|convoy| convoy.kind() == Kind::Convoy))
        .cloned()
        .ok_or_else(|| "it is about no seat, so no crew hears its answer; acknowledge it instead".to_owned())
}

/// The standing convoy the message `spec` says runs with settings its role's declaration no longer
/// gives; none when it says something else.
pub fn drifted_convoy<'a>(roles: &FleetRoles, spec: &'a MessageSpec) -> Option<&'a Address> {
    if roles.role_of(&spec.sender) != Some(STANDING.name) {
        return None;
    }
    // A held role's message names its convoy too, as what it is about.
    spec.references
        .iter()
        .find(|reference| !reference.subject && reference.address.kind() == Kind::Convoy)
        .map(|reference| &reference.address)
}

#[cfg(test)]
mod tests {
    use flotilla_state_machines::machines::message::Expectation;

    use super::*;

    fn read(address: &str) -> Read {
        Read { address: address.parse().expect("address"), revision: "7".into() }
    }

    #[test]
    fn each_cause_is_sent_by_its_role_about_its_subject() {
        let roles = FleetRoles::declared("lab").expect("roles");
        let inbox: Address = "project:flotilla/role:operator".parse().expect("inbox");
        let convoy = read("project:flotilla/convoy:standing-gui");
        let cases = [
            (Cause::Hold { convoy: convoy.clone() }, "fleet:lab/role:standing", "project:flotilla/convoy:standing-gui"),
            (
                Cause::Drift { role: read("project:flotilla/role:gui"), convoy: convoy.clone() },
                "fleet:lab/role:standing",
                "project:flotilla/role:gui",
            ),
            (Cause::Refused { role: read("project:flotilla/role:gui") }, "fleet:lab/role:standing", "project:flotilla/role:gui"),
            (Cause::ReclaimRefused { subject: convoy.clone() }, "fleet:lab/role:teardown", "project:flotilla/convoy:standing-gui"),
            (
                Cause::ReclaimRefused { subject: read("host:kiwi/checkout:demo-work") },
                "fleet:lab/role:teardown",
                "host:kiwi/checkout:demo-work",
            ),
            (
                Cause::CredentialRefresh { vessel: read("project:flotilla/convoy:demo/vessel:work") },
                "fleet:lab/role:capabilities",
                "project:flotilla/convoy:demo/vessel:work",
            ),
            (
                Cause::AgentUnreachable { vessel: read("project:flotilla/convoy:demo/vessel:work") },
                "fleet:lab/role:vessels",
                "project:flotilla/convoy:demo/vessel:work",
            ),
            (Cause::ConversationsUnsaved { host: read("host:kiwi") }, "fleet:lab/role:vessels", "host:kiwi"),
            (
                Cause::ConversationEndLost { role: read("project:flotilla/convoy:demo/role:coder") },
                "fleet:lab/role:vessels",
                "project:flotilla/convoy:demo/role:coder",
            ),
            (
                Cause::ConversationStartedAnew { role: read("project:flotilla/convoy:demo/role:coder") },
                "fleet:lab/role:vessels",
                "project:flotilla/convoy:demo/role:coder",
            ),
            (
                Cause::CheckoutLost { checkout: read("host:kiwi/checkout:demo-work") },
                "fleet:lab/role:vessels",
                "host:kiwi/checkout:demo-work",
            ),
            (
                Cause::CheckoutKept { checkout: read("host:kiwi/checkout:demo-work") },
                "fleet:lab/role:vessels",
                "host:kiwi/checkout:demo-work",
            ),
            (
                Cause::DeliveryHeld { role: read("project:flotilla/convoy:demo/role:coder") },
                "fleet:lab/role:turn-rules",
                "project:flotilla/convoy:demo/role:coder",
            ),
            (
                Cause::Stalled { subject: read("project:flotilla/convoy:demo/role:coder") },
                "fleet:lab/role:stall-judge",
                "project:flotilla/convoy:demo/role:coder",
            ),
        ];
        for (cause, sender, subject) in cases {
            let spec = Attention { cause: cause.clone(), reason: "why".into() }.spec(&roles, inbox.clone()).expect("spec");
            assert_eq!(spec.sender.as_str(), sender, "{cause:?}");
            assert_eq!(spec.inbox, inbox);
            assert_eq!(spec.relation, Relation::System);
            assert_eq!(spec.expectation, Expectation::Nothing);
            assert_eq!(spec.deadline, None);
            assert_eq!(spec.subject().map(|reference| reference.address.as_str()), Some(subject), "{cause:?}");
            let others: Vec<_> = spec.references.iter().filter(|reference| !reference.subject).map(|r| r.address.as_str()).collect();
            let expected: &[&str] = if matches!(cause, Cause::Drift { .. }) { &["project:flotilla/convoy:standing-gui"] } else { &[] };
            assert_eq!(others, expected, "{cause:?}");
            let drifted = matches!(cause, Cause::Drift { .. }).then_some("project:flotilla/convoy:standing-gui");
            assert_eq!(drifted_convoy(&roles, &spec).map(|convoy| convoy.as_str()), drifted, "{cause:?}");
        }
    }

    // Behaviour (#5060): an answer goes back to its sender, except that a fleet role hears no
    // replies: the stall-judge's message is the stalled seat's question, so its answer goes to that
    // seat, and every other fleet role's message, or a stall about no seat, is refused with why.
    #[test]
    fn an_answer_goes_to_its_sender_or_to_the_seat_a_stall_is_about() {
        let roles = FleetRoles::declared("lab").expect("roles");
        let inbox: Address = "fleet:lab/role:operator".parse().expect("inbox");
        let seat = "project:flotilla/convoy:demo/role:coder";
        let told = |cause: Cause| Attention { cause, reason: "why".into() }.spec(&roles, inbox.clone()).expect("spec");
        let stalled = told(Cause::Stalled { subject: read(seat) });
        assert_eq!(answer_receiver(&roles, &stalled).expect("the seat").as_str(), seat);

        let escalated = MessageSpec::new(
            seat.parse().expect("seat"),
            inbox.clone(),
            Relation::Supervisor,
            MessageBody::text("Escalated from coder@work".to_owned()).expect("body"),
        );
        assert_eq!(answer_receiver(&roles, &escalated).expect("the sender").as_str(), seat, "a seat's escalation goes back to it");

        let about_no_seat = told(Cause::Stalled { subject: read("project:flotilla/convoy:demo") });
        let refused = answer_receiver(&roles, &about_no_seat).expect_err("no seat");
        assert!(refused.contains("about no seat"), "{refused}");

        let convoy = read("project:flotilla/convoy:standing-gui");
        for (cause, role) in [
            (Cause::Hold { convoy: convoy.clone() }, "standing"),
            (Cause::ReclaimRefused { subject: convoy.clone() }, "teardown"),
            (Cause::CredentialRefresh { vessel: read("project:flotilla/convoy:demo/vessel:work") }, "capabilities"),
            (Cause::DeliveryHeld { role: read(seat) }, "turn-rules"),
        ] {
            let refused = answer_receiver(&roles, &told(cause)).expect_err("a fleet role hears no replies");
            assert!(refused.contains(&format!("`{role}` role, which hears no replies")), "{refused}");
        }
    }

    #[test]
    fn a_record_read_at_no_revision_is_refused() {
        let roles = FleetRoles::declared("lab").expect("roles");
        let cause = Cause::Hold { convoy: Read { revision: String::new(), ..read("project:flotilla/convoy:c") } };
        let refused = Attention { cause, reason: "why".into() }.spec(&roles, "fleet:lab/role:operator".parse().expect("inbox"));
        assert!(refused.is_err());
    }
}
