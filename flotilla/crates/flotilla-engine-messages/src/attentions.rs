//! Attentions on the engine: ordinary Messages from a fleet role to the person role of their
//! context, about one subject, expecting nothing. Raising sends one, or supersedes an open one
//! whose reason changed; clearing withdraws it on its subject's authority; a person's receipt
//! settles it, and answers every raise of an episode that began before.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind};
use flotilla_inbox::InboxBackend;
use flotilla_messaging::QuestionStanding;
use flotilla_resources::{
    attentions::{self, Attentions, Fact, OpenAttention, Reclaiming, Sender, Subject},
    convoy::engine::{convoy_reference_address, split_launch, standing_name},
    outside_session, ConvoyEnsure, Project, ResourceObject,
};
use flotilla_schema::{
    read::{EngineRead, RefIn},
    ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::message::{sent, DropReason, Message, MessageBody, MessageLabel, MessageRef, MessageSpec, MessageState},
    Resource, Version,
};

use super::{
    attention::{convoy_of, Attention, Cause, Read},
    keyed_reads::HeldConvoy,
    moot,
    roles::FleetRoles,
    sweep::already_ended,
    MessagePrimitives,
};

/// One attention message in this replica, with its home, what it is and the reason it gives.
struct Held {
    home: String,
    sender: Sender,
    sender_address: Address,
    subject: Subject,
    subject_address: Address,
    reason: String,
    message: Resource<Message>,
}

impl Held {
    fn reason(&self) -> String {
        self.reason.clone()
    }

    /// When it was raised; an unreadable time reads as now, so it never counts as long open.
    fn raised_at(&self) -> DateTime<Utc> {
        self.message.since().to_datetime().unwrap_or_else(|| {
            tracing::debug!(message_name = self.message.name(), "an attention's time is unreadable; it reads as raised now");
            flotilla_resources::clock::now()
        })
    }

    fn pending(&self) -> bool {
        *self.message.state() == MessageState::Pending
    }

    /// Whether a person acknowledged it at or after `began_at`.
    fn answers(&self, began_at: DateTime<Utc>) -> bool {
        moot::acknowledged(&self.message).is_some_and(|at| at >= Timestamp::from_datetime(&began_at))
    }
}

/// The old-shaped subject an engine address names, its convoy named by the record `records` gives
/// for the convoy's address, else by its segment.
fn subject_of(address: &Address, records: &BTreeMap<Address, String>) -> Option<Subject> {
    let name = address.name().to_owned();
    let convoy = || {
        let at = convoy_of(address)?;
        Some(records.get(&at).cloned().unwrap_or_else(|| at.name().to_owned()))
    };
    match (address.kind(), address.get(Kind::Convoy)) {
        (Kind::Convoy, _) => Some(Subject::Convoy { convoy: convoy()? }),
        (Kind::Vessel, Some(_)) => Some(Subject::Vessel { convoy: convoy()?, vessel: name }),
        (Kind::Role, Some(_)) => Some(Subject::ConvoyRole { convoy: convoy()?, role: name }),
        (Kind::Role, None) => Some(Subject::StandingRole { project: address.get(Kind::Project)?.to_owned(), role: name }),
        (Kind::Checkout, _) => Some(Subject::Checkout { host: address.get(Kind::Host)?.to_owned(), checkout: name }),
        (Kind::Host, _) => Some(Subject::Host { host: name }),
        _ => None,
    }
}

fn child(parent: &Address, kind: Kind, name: &str) -> Result<Address, String> {
    parent.child(kind, name).map_err(|error| format!("{parent} {kind:?} `{name}`: {error}"))
}

impl MessagePrimitives {
    /// The attention messages in the person roles' inboxes, from an attention's sender, about
    /// one subject: those pending, read through each inbox's index, and with `answered_since`
    /// those a person settled at or after it, read down each inbox's settled index to it.
    async fn held(&self, namespace: &str, answered_since: Option<DateTime<Utc>>) -> Result<Vec<Held>, String> {
        // Raising an attention names its sender's fleet role, so an undesignated fleet holds
        // none: clearing one then has nothing to clear, rather than failing the caller.
        let Ok(roles) = self.roles_or_wait(namespace).await? else { return Ok(Vec::new()) };
        let mut messages = Vec::new();
        for inbox in self.person_inboxes(namespace).await? {
            messages.extend(self.readable_in(&inbox, MessageLabel::Pending)?);
            if let Some(since) = answered_since {
                messages.extend(self.settled_since(&inbox, Timestamp::from_datetime(&since))?);
            }
        }
        self.attentions_among(namespace, &roles, messages.into_iter()).await
    }
}

impl MessagePrimitives {
    /// Where the question seat `role` of convoy `convoy` has asked since `began` stands (#5060):
    /// the message it waits in, whose address `message.answer` takes, or answered, once a reply to
    /// that message is held here (#5152). The message is the escalation the stall recorded as
    /// `escalation`, its record name, in the supervising seat's inbox (`supervisor`, a convoy
    /// record and role) or a person role's; else the stall-judge's message about the seat, which
    /// no escalation names, or, where no person was told, the question in the inbox of `starter`,
    /// the session flotilla did not start that started the convoy.
    pub async fn question_standing(
        &self,
        namespace: &str,
        (convoy, role): (&str, &str),
        began: DateTime<Utc>,
        escalation: Option<&str>,
        supervisor: Option<(&str, &str)>,
        starter: Option<&Address>,
    ) -> Result<QuestionStanding, String> {
        let waits = |id: &str| id.parse::<Address>().map(QuestionStanding::Waits).map_err(|error| error.to_string());
        let Some(record) = escalation else {
            let seat = Subject::ConvoyRole { convoy: convoy.to_owned(), role: role.to_owned() };
            let told = |held: &Held| held.sender == Sender::StallJudge && held.subject == seat;
            if let Some(held) = self.held(namespace, None).await?.into_iter().find(told) {
                return waits(held.message.name());
            }
            // Answering takes the message, so an answered one is no longer open.
            for held in self.held(namespace, Some(began)).await?.into_iter().filter(told) {
                if self.answered(held.message.name(), held.home)? {
                    return Ok(QuestionStanding::Answered);
                }
            }
            // No person was told: the session that started the convoy may have it (#5459).
            let Some(starter) = starter.filter(|starter| outside_session(starter).is_some()) else { return Ok(QuestionStanding::Untold) };
            let Some(held) = self.keyed_reads().convoy(convoy).await? else { return Ok(QuestionStanding::Untold) };
            let seat = child(&convoy_reference_address(convoy, &held.convoy.launch.project)?, Kind::Role, role)?;
            return Ok(match self.question_to_session(starter, &seat, began)? {
                Some((_, true)) => QuestionStanding::Answered,
                Some((message, false)) => QuestionStanding::Waits(message),
                None => QuestionStanding::Untold,
            });
        };
        let mut inboxes = Vec::new();
        if let Some((convoy, role)) = supervisor {
            if let Some(held) = self.keyed_reads().convoy(convoy).await? {
                inboxes.push(child(&convoy_reference_address(convoy, &held.convoy.launch.project)?, Kind::Role, role)?);
            }
        }
        inboxes.extend(self.person_inboxes(namespace).await?);
        for inbox in inboxes {
            let Some((id, home)) = self.locate_in(&inbox, record)? else { continue };
            return match self.answered(&id, home)? {
                true => Ok(QuestionStanding::Answered),
                false => waits(&id),
            };
        }
        Ok(QuestionStanding::Untold)
    }

    /// Whether a reply to message `id`, homed at `home`, is held here.
    pub(crate) fn answered(&self, id: &str, home: String) -> Result<bool, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let replied = replied_to(&read.in_place(), id, &home);
        replied.map_err(|error| error.to_string())
    }

    /// The attentions among `messages`: from an attention's sender, about one subject, in text.
    /// A launch is addressed by its one address (#3108 R4), whose segment is not a standing
    /// launch's record name, so each convoy subject is named by [`convoy_record`]: one listing of
    /// the ensure declarations when any subject is a launch.
    async fn attentions_among(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        messages: impl Iterator<Item = (String, Resource<Message>)>,
    ) -> Result<Vec<Held>, String> {
        let attentions: Vec<_> = messages
            .filter_map(|(home, message)| {
                let spec = message.spec();
                let sender = Sender::from_role(roles.role_of(&spec.sender)?)?;
                let subject_address = spec.subject()?.address.clone();
                // An attention's body is always text; a typed request is no attention.
                let MessageBody::Text(reason) = spec.body.value() else { return None };
                Some((home, sender, subject_address, reason.clone(), message))
            })
            .collect();
        let convoys: BTreeSet<Address> = attentions.iter().filter_map(|(_, _, subject, _, _)| convoy_of(subject)).collect();
        let standing = if convoys.iter().any(|convoy| split_launch(convoy.name()).is_some()) {
            self.standing_roles(namespace).await?
        } else {
            BTreeSet::new()
        };
        let records =
            convoys.into_iter().map(|convoy| Ok((convoy.clone(), convoy_record(&convoy, &standing)?))).collect::<Result<_, String>>()?;
        Ok(attentions
            .into_iter()
            .filter_map(|(home, sender, subject_address, reason, message)| {
                Some(Held {
                    reason,
                    home,
                    sender,
                    sender_address: message.spec().sender.clone(),
                    subject: subject_of(&subject_address, &records)?,
                    subject_address,
                    message,
                })
            })
            .collect())
    }

    /// The standing roles the ensures declare, by project and role. An attention may be about a
    /// generation never launched, or retired, so a role is told standing by its declaration, not
    /// by a launch.
    async fn standing_roles(&self, namespace: &str) -> Result<BTreeSet<(String, String)>, String> {
        let ensures = self.keyed_reads().kinds().ensure_declarations.definitions(namespace).await.map_err(|error| error.to_string())?;
        Ok(ensures.into_iter().map(|ensure| (ensure.spec.project_ref, ensure.spec.role)).collect())
    }
}

/// Whether a reply to message `id`, homed at `home`, is held: one that cannot be read is still the
/// reply.
pub fn replied_to(read: &impl EngineRead, id: &str, home: &str) -> Result<bool, ReadError> {
    Ok(read.walk(MessageSpec::by_reply(RefIn::new(id, home)))?.next().transpose()?.is_some())
}

/// The convoy record launch address `convoy` names: `project:P/convoy:R%23n` is launch `n` of
/// standing role `R` when `standing` declares it in `P`, else the record its segment names.
fn convoy_record(convoy: &Address, standing: &BTreeSet<(String, String)>) -> Result<String, String> {
    let segment = convoy.name();
    if let (Some((of, n)), Some(project)) = (split_launch(segment), convoy.get(Kind::Project)) {
        if standing.contains(&(project.to_owned(), of.to_owned())) {
            return Ok(format!("{}#{n}", standing_name(project, of)?));
        }
    }
    Ok(segment.to_owned())
}

impl MessagePrimitives {
    /// The attentions from `sender` about `subject`: pending, and with `answered_since` those
    /// answered at or after it.
    async fn about(
        &self,
        namespace: &str,
        sender: Sender,
        subject: &Subject,
        answered_since: Option<DateTime<Utc>>,
    ) -> Result<Vec<Held>, String> {
        let held = self.held(namespace, answered_since).await?;
        Ok(held.into_iter().filter(|held| held.sender == sender && &held.subject == subject).collect())
    }

    /// `principal`'s role in `project`, on the project's declaration read by its name.
    pub(crate) async fn person_inbox(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        principal: &str,
        project: Option<&str>,
    ) -> Result<Address, String> {
        let declared: Option<ResourceObject<Project>> = match project {
            Some(project) => self.keyed_reads().project(namespace, project).await.map_err(|error| error.to_string())?,
            None => None,
        };
        // The roles the project's own charter declares the principal holds.
        let held = declared
            .into_iter()
            .flat_map(|declared| declared.spec.role_definitions)
            .filter(|(_, definition)| definition.principal.as_deref() == Some(principal))
            .map(|(role, _)| role)
            .collect();
        roles.principal_role(principal, project, held)
    }

    /// The engine's cause and person inbox for a fact, read from the records it names.
    async fn cause(&self, namespace: &str, roles: &FleetRoles, attention: &attentions::Attention) -> Result<(Cause, Address), String> {
        let fact = &attention.fact;
        let Some(name) = fact.convoy() else {
            // No convoy was admitted, or the fact is of many: the principal admission would have
            // stamped hears it.
            let principal = format!("principal:{}", flotilla_protocol::PrincipalRef::implicit_for_namespace(namespace).name);
            return match fact {
                // In the role's project, as the other standing attentions are addressed.
                Fact::Refused { ensure, project, role } => {
                    let inbox = self.person_inbox(namespace, roles, &principal, Some(project)).await?;
                    Ok((Cause::Refused { role: self.standing_role(namespace, ensure, project, role).await? }, inbox))
                }
                // A host's crews are of any project: under the fleet. A host has no record every
                // home versions alike, so it is read as of when this episode began.
                Fact::ConversationsUnsaved { host } => {
                    let address = Address::root(Kind::Host, host).map_err(|error| format!("host `{host}`: {error}"))?;
                    let host = Read { address, revision: attention.began_at.timestamp_micros().to_string() };
                    Ok((Cause::ConversationsUnsaved { host }, self.person_inbox(namespace, roles, &principal, None).await?))
                }
                _ => unreachable!("every other fact names its convoy"),
            };
        };
        let (convoy, held) = self.convoy_read(name).await?.ok_or_else(|| format!("convoy `{name}` is not in this home's records"))?;
        let principal = match fact {
            Fact::Stalled { person: Some(person), .. } => person.clone(),
            _ => format!("principal:{}", convoy.convoy.launch.dispatching_principal(namespace).name),
        };
        let inbox = self.person_inbox(namespace, roles, &principal, Some(&convoy.convoy.launch.project)).await?;
        let cause = match fact {
            Fact::Hold { .. } => Cause::Hold { convoy: held },
            // What could not be removed is read at the convoy's revision that finished it, as a
            // convoy role is.
            Fact::ReclaimRefused { what, .. } => Cause::ReclaimRefused {
                subject: match what {
                    Reclaiming::Convoy => held,
                    Reclaiming::Vessel { vessel } => Read { address: child(&held.address, Kind::Vessel, vessel)?, revision: held.revision },
                    Reclaiming::Checkout { host, checkout } => {
                        let at = Address::root(Kind::Host, host).map_err(|error| format!("host `{host}`: {error}"))?;
                        Read { address: child(&at, Kind::Checkout, checkout)?, revision: held.revision }
                    }
                },
            },
            Fact::Drift { ensure, project, role, .. } => {
                Cause::Drift { role: self.standing_role(namespace, ensure, project, role).await?, convoy: held }
            }
            Fact::Refused { .. } | Fact::ConversationsUnsaved { .. } => unreachable!("it names no convoy"),
            Fact::CredentialRefresh { vessel, .. } | Fact::VesselFailed { vessel, .. } | Fact::AgentUnreachable { vessel, .. } => {
                // A vessel's view is versioned by its launch, so its newest launch is its revision.
                let launch = self
                    .keyed_reads()
                    .vessel(name, &convoy.convoy.launch.home, vessel)
                    .await?
                    .ok_or_else(|| format!("convoy `{name}` has no vessel `{vessel}`"))?;
                let vessel = Read { address: child(&held.address, Kind::Vessel, vessel)?, revision: launch.name };
                match fact {
                    Fact::VesselFailed { .. } => Cause::VesselFailed { vessel },
                    Fact::AgentUnreachable { .. } => Cause::AgentUnreachable { vessel },
                    _ => Cause::CredentialRefresh { vessel },
                }
            }
            Fact::DeliveryHeld { role, .. } => {
                Cause::DeliveryHeld { role: Read { address: child(&held.address, Kind::Role, role)?, revision: held.revision } }
            }
            Fact::Stalled { role, .. } => {
                let address = role.as_ref().map_or_else(|| Ok(held.address.clone()), |role| child(&held.address, Kind::Role, role))?;
                Cause::Stalled { subject: Read { address, revision: held.revision } }
            }
            Fact::AccountLimit { role, .. } => {
                Cause::AccountLimit { role: Read { address: child(&held.address, Kind::Role, role)?, revision: held.revision } }
            }
            Fact::ConversationEndLost { role, .. } => {
                Cause::ConversationEndLost { role: Read { address: child(&held.address, Kind::Role, role)?, revision: held.revision } }
            }
        };
        Ok((cause, inbox))
    }

    /// Convoy `name` as this home reads it, and its address at that revision.
    pub(crate) async fn convoy_read(&self, name: &str) -> Result<Option<(HeldConvoy, Read)>, String> {
        let Some(convoy) = self.keyed_reads().convoy(name).await? else { return Ok(None) };
        let read =
            Read { address: super::convoy_reference_address(name, &convoy.convoy.launch.project)?, revision: convoy.convoy.revision() };
        Ok(Some((convoy, read)))
    }

    /// Sends attention `spec` in place of `replaced`, the open ones homed here that it says again.
    /// One that says a convoy is stalled holds only `while_open`, that launch: none is sent once it
    /// has ended.
    pub(crate) async fn send_replacing(
        &self,
        mut spec: MessageSpec,
        replaced: &[Resource<Message>],
        while_open: Option<&str>,
    ) -> Result<(), String> {
        if let Some(older) = replaced.first() {
            // The supersede gate asks that the sender saw the message it replaces, at its version.
            let reference = MessageRef::new(older.name(), self.home.clone());
            self.world.update(|world| world.sent.put_at(&sent(&reference), (), Version(older.version().0)));
            spec.supersedes = Some(reference);
        }
        let id = match while_open {
            Some(launch) => {
                let admitted = self.inbox.enqueue_while_open(spec, launch.to_owned()).await.map_err(|error| error.to_string())?;
                let Some(id) = admitted else { return Ok(()) };
                id
            }
            None => self.inbox.enqueue(spec).await.map_err(|error| error.to_string())?,
        };
        for older in replaced {
            self.supersede(older.name(), &id, false).await;
        }
        let _ = self.attention_changes.send(());
        Ok(())
    }

    /// The standing role `ensure` declares, read at its declaration's revision.
    async fn standing_role(&self, namespace: &str, ensure: &str, project: &str, role: &str) -> Result<Read, String> {
        let ensure: ResourceObject<ConvoyEnsure> =
            self.keyed_reads().kinds().ensures.get(namespace, ensure).await.map_err(|error| error.to_string())?;
        let project = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        Ok(Read { address: child(&project, Kind::Role, role)?, revision: ensure.metadata.resource_version })
    }

    /// Withdraws the open ones homed here, each on its subject's authority; the others stay, as does
    /// one that ends first.
    async fn withdraw_open(&self, held: Vec<Held>) -> Result<(), String> {
        for held in held.into_iter().filter(Held::pending) {
            if held.home != self.home {
                tracing::debug!(message_name = held.message.name(), home = %held.home, "an attention homed elsewhere is cleared there");
                continue;
            }
            // The withdraw gate asks that the sender holds authority over the subject; the writer of
            // an attention does, and this home's world is told so before the edge.
            let authority = held.subject_address.clone();
            self.world.update(|world| world.authority.put(&flotilla_state_machines::Ref::new(authority.as_str()), true));
            let reason = DropReason::Withdrawn { by: held.sender_address.clone(), authority };
            match self.inbox.drop(held.message.name(), reason).await {
                Ok(()) => {
                    let _ = self.attention_changes.send(());
                }
                // It ended after it was read here, as by a person's receipt or the sweep at its
                // convoy's end: nothing is left to withdraw.
                Err(error) if already_ended(&error) => {
                    tracing::debug!(message_name = held.message.name(), "an attention to withdraw had ended already");
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }
}

#[async_trait]
impl Attentions for MessagePrimitives {
    async fn raise(&self, namespace: &str, attention: &attentions::Attention) -> Result<(), String> {
        let (sender, subject) = (attention.fact.sender(), attention.fact.subject());
        let about = self.about(namespace, sender, &subject, Some(attention.began_at)).await?;
        if about.iter().any(|held| held.answers(attention.began_at)) {
            return Ok(());
        }
        let open: Vec<Held> = about.into_iter().filter(Held::pending).collect();
        if open.iter().any(|held| held.reason() == attention.reason) {
            return Ok(());
        }
        let roles = self.roles(namespace).await?;
        let (cause, inbox) = self.cause(namespace, &roles, attention).await?;
        let spec = Attention { cause, reason: attention.reason.clone() }.spec(&roles, inbox)?;
        let replaced: Vec<_> = open.into_iter().filter(|held| held.home == self.home).map(|held| held.message).collect();
        let while_open = match &attention.fact {
            Fact::Stalled { convoy, .. } => Some(convoy.as_str()),
            _ => None,
        };
        self.send_replacing(spec, &replaced, while_open).await
    }

    async fn clear(&self, namespace: &str, sender: Sender, subject: &Subject) -> Result<(), String> {
        self.withdraw_open(self.about(namespace, sender, subject, None).await?).await
    }

    async fn open(&self, namespace: &str, from: Option<Sender>, scope: Option<&Subject>) -> Result<Vec<OpenAttention>, String> {
        Ok(self
            .held(namespace, None)
            .await?
            .into_iter()
            .filter(|held| {
                held.pending() && from.is_none_or(|from| from == held.sender) && scope.is_none_or(|scope| held.subject.within(scope))
            })
            .map(|held| OpenAttention { sender: held.sender, reason: held.reason(), raised_at: held.raised_at(), subject: held.subject })
            .collect())
    }

    async fn acknowledged(
        &self,
        namespace: &str,
        sender: Sender,
        subject: &Subject,
        began_at: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let about = self.about(namespace, sender, subject, Some(began_at)).await?;
        let latest = about.iter().filter(|held| held.answers(began_at)).max_by_key(|held| (held.message.since(), held.message.name()));
        Ok(latest.map(Held::reason))
    }

    fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        Some(self.attention_changes.subscribe())
    }

    fn acknowledgements(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        Some(self.acknowledgements.subscribe())
    }
}
