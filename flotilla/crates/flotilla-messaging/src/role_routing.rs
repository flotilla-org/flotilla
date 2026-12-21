use flotilla_resources::*;

// Live subscription routing. Role names carry no routing semantics: local
// presence, inherited shape, ancestry and subscription priority determine reach.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use serde::{Deserialize, Serialize};

use crate::{
    CascadeCatalog, CascadeDeclarations, CascadeSources, Convoy, MessageReceiverSnapshot, Project, ReceiverCatalog, ResolvedCascade,
    ResourceError, TerminalSession, CONVOY_LABEL, ROLE_LABEL, VESSEL_LABEL,
};

pub const FLEET_STORE_SENDER: &str = "system:fleet-store";

/// A charter notice's record name: one per receiver, sender and charter revision.
pub fn charter_notice_name(inbox: &flotilla_address::Address, sender: &flotilla_address::Address, revision: &str) -> String {
    flotilla_address::message_record_name(inbox.as_str(), sender.as_str(), &format!("charter@{revision}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleContact {
    pub address: String,
    pub relation: crate::MessageRelation,
    pub project: String,
    pub terminal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewAddressBook {
    pub own_address: String,
    pub supervision: Vec<RoleContact>,
    pub contacts: Vec<RoleContact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_issue: Option<String>,
    /// What `--title` resolved to (#4959), when it was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titled: Option<crate::TitledContacts>,
}

impl CrewAddressBook {
    pub fn render(&self) -> String {
        let mut text = format!("## Address book\n\nOwn address: `{}`\n\nSupervision path:\n", self.own_address);
        for contact in &self.supervision {
            writeln!(text, "- `{}` (supervisor, project `{}`)", contact.address, contact.project).expect("String write");
        }
        if let Some(issue) = &self.routing_issue {
            writeln!(text, "- Routing configuration: {issue}").expect("String write");
        } else if self.supervision.is_empty() {
            text.push_str("- No current subscriber; inspect the charter's subscriptions and holder declarations.\n");
        }
        for contact in &self.contacts {
            writeln!(text, "- `{}` ({:?}, project `{}`)", contact.address, contact.relation, contact.project).expect("String write");
        }
        if let Some(titled) = &self.titled {
            text.push_str(&titled.render());
        }
        text.push_str("\nRefresh with `flotilla message contacts`.\n");
        text
    }
}

/// `topic:<project>/<name>` is an address, independent of any role spelling.
/// Resolve nearest-first supervision recipients, skipping absent holders. Within
/// a Project, priorities express the charter's governor/operator/owner sequence.
/// A source holder is excluded so a stalled governor advances rather than loops; with no
/// sender, every holder is listed.
/// A pass over many senders reads `declarations` and `receivers` once and resolves each here.
pub fn supervision_path(
    declarations: &CascadeDeclarations,
    receivers: &MessageReceiverSnapshot,
    project: &str,
    sender: Option<&str>,
) -> Result<Vec<RoleContact>, ResourceError> {
    topic_candidates_from_declarations(
        TopicRouting::builder().project(project).topic("supervision").maybe_sender(sender).reach(TopicReach::Ancestors).build(),
        ReceiverPresence::Current(receivers),
        declarations,
    )
}

/// Every address supervision of `project` may route to among its and its ancestors' declared
/// roles, held or not: the receivers [`supervision_path`] resolves.
pub fn supervision_addresses(declarations: &CascadeDeclarations, project: &str) -> Result<Vec<String>, ResourceError> {
    let routing = TopicRouting::builder().project(project).topic("supervision").reach(TopicReach::Ancestors).build();
    Ok(topic_candidates_from_declarations(routing, ReceiverPresence::Declared, declarations)?
        .into_iter()
        .map(|contact| contact.address)
        .collect())
}

/// Ordinary topics reach subtree subscribers; supervision can fall back through
/// every ancestor regardless of subtree reach.
#[derive(Debug, Clone, Copy, Default)]
pub enum TopicReach {
    #[default]
    SubtreeSubscriptions,
    Ancestors,
}

#[derive(Debug, Clone, Copy, bon::Builder)]
pub struct TopicRouting<'a> {
    pub project: &'a str,
    pub topic: &'a str,
    pub sender: Option<&'a str>,
    #[builder(default)]
    pub reach: TopicReach,
}

#[derive(Clone, Copy)]
enum ReceiverPresence<'a> {
    Current(&'a MessageReceiverSnapshot),
    /// Every declared role, held or not.
    Declared,
}

fn topic_candidates_from_declarations(
    routing: TopicRouting<'_>,
    receivers: ReceiverPresence<'_>,
    declarations: &CascadeDeclarations,
) -> Result<Vec<RoleContact>, ResourceError> {
    let TopicRouting { project, topic, sender, reach } = routing;
    let projects = declarations.projects();
    if !projects.iter().any(|object| object.metadata.name == project) {
        return Ok(Vec::new());
    }
    let ancestors = declarations.hierarchy().ancestors(project)?;
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for (depth, name) in std::iter::once(project.to_string()).chain(ancestors).enumerate() {
        let object = projects.iter().find(|object| object.metadata.name == name).ok_or_else(|| ResourceError::not_found(&name))?;
        let cascade = declarations.resolve(&name, &object.spec)?;
        let mut local = Vec::new();
        for (role, definition) in &cascade.roles {
            for subscription in definition.subscriptions.iter().flatten() {
                if subscription.topic != topic || (matches!(reach, TopicReach::SubtreeSubscriptions) && depth > 0 && !subscription.subtree)
                {
                    continue;
                }
                // Shape inherits, presence stays local: an inherited owner
                // principal must not invent a recipient in every child Project.
                if definition.principal.is_some()
                    && object.spec.role_definitions.get(role).and_then(|role| role.principal.as_ref()).is_none()
                {
                    continue;
                }
                let address = definition.principal.as_deref().map_or_else(|| format!("{name}/{role}"), str::to_owned);
                let holder = match receivers {
                    ReceiverPresence::Current(receivers) if definition.principal.is_none() => receivers.resolve(&address)?,
                    _ => None,
                };
                // Principal roles are declared terminal recipients. Automated roles
                // exist only with current holders, not merely inherited definitions.
                if matches!(receivers, ReceiverPresence::Current(_)) && holder.is_none() && definition.principal.is_none() {
                    continue;
                }
                if sender.is_some_and(|sender| {
                    sender == address || holder.as_ref().is_some_and(|holder| terminal_has_address(&holder.object, &name, sender))
                }) {
                    continue;
                }
                local.push((
                    subscription.priority,
                    RoleContact {
                        address,
                        relation: crate::MessageRelation::Supervisor,
                        project: name.clone(),
                        terminal: holder.map(|holder| holder.object.metadata.name),
                    },
                ));
            }
        }
        local.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.address.cmp(&b.1.address)));
        result.extend(local.into_iter().map(|(_, contact)| contact).filter(|contact| seen.insert(contact.address.clone())));
    }
    Ok(result)
}

fn terminal_has_address(terminal: &crate::ResourceObject<TerminalSession>, project: &str, address: &str) -> bool {
    matches!(flotilla_resources::parse_crew_role_address(address), Some((p, convoy, vessel, role))
        if p == project
        && terminal.metadata.labels.get(CONVOY_LABEL).is_some_and(|value| *value == convoy)
        && terminal.metadata.labels.get(VESSEL_LABEL).is_some_and(|value| value == vessel)
        && terminal.metadata.labels.get(ROLE_LABEL).is_some_and(|value| value == role))
}

pub async fn crew_address_book(
    receivers: &ReceiverCatalog,
    cascade: &CascadeCatalog,
    namespace: &str,
    own_address: &str,
) -> Result<CrewAddressBook, ResourceError> {
    crate::validate_message_address(own_address)?;
    let parts: Vec<_> = own_address.split('/').collect();
    let project = parts.first().copied().ok_or_else(|| ResourceError::invalid("crew address requires a Project"))?;
    let receivers = MessageReceiverSnapshot::load(receivers, namespace).await?;
    let declarations = CascadeDeclarations::load(cascade, namespace).await?;
    let supervision = topic_candidates_from_declarations(
        TopicRouting::builder().project(project).topic("supervision").sender(own_address).reach(TopicReach::Ancestors).build(),
        ReceiverPresence::Current(&receivers),
        &declarations,
    )?;
    let mut contacts = Vec::new();
    let convoys = receivers.convoys();
    let hierarchy = declarations.hierarchy();
    let projects = declarations.projects();
    let subtree = if let Some(object) = projects.iter().find(|object| object.metadata.name == project) {
        let cascade = declarations.resolve(project, &object.spec)?;
        hierarchy.fleet() == Some(project)
            || parts.last().is_some_and(|role| {
                cascade.roles.get(*role).is_some_and(|role| role.subscriptions.iter().flatten().any(|subscription| subscription.subtree))
            })
    } else {
        false
    };
    let mut visible_projects = BTreeSet::from([project.to_string()]);
    if subtree {
        visible_projects.extend(hierarchy.descendants(project)?);
    }
    for source in convoys {
        let convoy = &source.object;
        let candidate_project = convoy.spec.project_ref.as_str();
        if !visible_projects.contains(candidate_project) || convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal()) {
            continue;
        }
        if !subtree && parts.len() == 4 && parts[1] != convoy.metadata.name {
            continue;
        }
        if let Some(status) = &convoy.status {
            for (vessel, crew) in &status.crew_work {
                for role in crew.keys() {
                    let address = flotilla_resources::crew_role_address(candidate_project, &convoy.metadata.name, vessel, role);
                    if address != own_address {
                        let holder = receivers.resolve(&address)?;
                        contacts.push(RoleContact {
                            address,
                            relation: crate::MessageRelation::Peer,
                            project: candidate_project.into(),
                            terminal: holder.map(|holder| holder.object.metadata.name),
                        });
                    }
                }
            }
        }
    }
    contacts.sort_by(|a, b| a.address.cmp(&b.address));
    let routing_issue = (!projects.iter().any(|object| object.metadata.name == project)).then(|| format!("unknown Project `{project}`"));
    Ok(CrewAddressBook { own_address: own_address.into(), supervision, contacts, routing_issue, titled: None })
}

/// Rendering belongs to the brief owner; resource reconciliation owns durable
/// notification identity and supersession. The inputs are one observed revision.
#[derive(Debug, Clone, Copy, bon::Builder)]
pub struct CharterBriefInput<'a> {
    pub project: &'a crate::ResourceObject<Project>,
    pub convoy: Option<&'a crate::ResourceObject<Convoy>>,
    pub holder: &'a crate::ResourceObject<TerminalSession>,
    pub role: &'a str,
    pub revision: &'a str,
    pub cascade: &'a ResolvedCascade,
}

#[async_trait::async_trait]
pub trait CharterBriefRenderer: Send + Sync {
    async fn render(&self, input: CharterBriefInput<'_>) -> Result<String, ResourceError>;
}

/// The storage contract's renderer is useful for holders whose first-turn
/// lifecycle is owned externally (for example an adopted attended session).
pub struct CharterProseRenderer;

#[async_trait::async_trait]
impl CharterBriefRenderer for CharterProseRenderer {
    async fn render(&self, input: CharterBriefInput<'_>) -> Result<String, ResourceError> {
        let prose = input
            .project
            .spec
            .charter_prose
            .get("*")
            .into_iter()
            .chain(input.project.spec.charter_prose.get(input.role))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(format!("Charter revision: `{}`\n\n{prose}", input.revision))
    }
}

/// Where charter notifications are admitted (#3317): the engine's inbox. One pass at a time.
#[async_trait::async_trait]
pub trait CharterNotices: Send + Sync {
    fn namespace(&self) -> &str;
    fn pass(&self) -> std::sync::Arc<tokio::sync::Mutex<()>>;
    /// The fleet-store role's inbox, which sends the notices; `None` until the fleet is designated,
    /// when nothing is admitted.
    async fn sender(&self) -> Result<Option<flotilla_address::Address>, ResourceError>;
    /// Whether `inbox` holds `name`.
    async fn existing(&self, inbox: &flotilla_address::Address, name: &str) -> Result<bool, ResourceError>;
    /// Admits `intent` as `name`, superseding the newest open notification from its sender in its
    /// inbox about its subject, its project's charter, as the admission's own write finds it.
    async fn admit(&self, name: &str, intent: &crate::Intent) -> Result<(), ResourceError>;
}

/// Applied revisions generate receiver-homed notifications. Deterministic IDs make a restart
/// idempotent; ordinary subject supersession coalesces revisions until the holder reaches a turn
/// boundary. Reuses the receiver evidence the leaf engine already holds.
pub async fn reconcile_charter_notifications_with_receivers(
    inbox: &dyn CharterNotices,
    renderer: &dyn CharterBriefRenderer,
    sources: &CascadeSources,
    receivers: &MessageReceiverSnapshot,
    projects: &crate::ReadResourceList<Project>,
) -> Result<(), ResourceError> {
    let pass = inbox.pass();
    let _charter_pass = pass.lock().await;
    reconcile_charter_notifications_from_receivers(
        inbox,
        renderer,
        sources,
        receivers,
        projects.items.iter().map(|item| &item.object).collect(),
    )
    .await
}

async fn reconcile_charter_notifications_from_receivers(
    inbox: &dyn CharterNotices,
    renderer: &dyn CharterBriefRenderer,
    sources: &CascadeSources,
    receivers: &MessageReceiverSnapshot,
    projects: Vec<&ResourceObject<Project>>,
) -> Result<(), ResourceError> {
    use crate::{Intent, IntentExpectation, IntentReference, MessageRelation, ResourceProvenance, TerminalSessionSource};
    let namespace = inbox.namespace();
    // Nothing is admitted before the fleet is designated.
    let Some(sender) = inbox.sender().await? else { return Ok(()) };
    let convoys = receivers.convoys();
    let mut cascades = BTreeMap::new();
    for holder in receivers.terminals() {
        if !matches!(holder.provenance, ResourceProvenance::Local) {
            continue;
        }
        let TerminalSessionSource::Agent { context, .. } = &holder.object.spec.source else { continue };
        let labels = &holder.object.metadata.labels;
        let convoy = convoys.iter().find(|convoy| convoy.object.metadata.name == context.convoy).map(|source| &source.object);
        let Some(project) = convoy.map(|convoy| &convoy.spec.project_ref) else { continue };
        let (Some(vessel), Some(role)) = (labels.get(VESSEL_LABEL), labels.get(ROLE_LABEL)) else { continue };
        let (project_name, role, receiver) =
            (project.clone(), role.clone(), flotilla_resources::crew_role_address(project, &context.convoy, vessel, role));
        let Some(project) = projects.iter().find(|project| project.metadata.name == project_name) else { continue };
        let Some(revision) = flotilla_resources::role_cascade::project_charter_revision(project) else { continue };
        // Its brief was rendered from its convoy's frozen workflow cascade.
        let briefed = convoy
            .and_then(|convoy| convoy.status.as_ref())
            .and_then(|status| status.workflow_snapshot.as_ref())
            .and_then(|workflow| workflow.cascade.as_ref())
            .and_then(|cascade| cascade.charter_commit.as_ref());
        if briefed == Some(&revision) {
            continue;
        }
        let receiver_inbox = flotilla_resources::convoy::engine::role_inbox(&receiver).map_err(ResourceError::invalid)?;
        let name = charter_notice_name(&receiver_inbox, &sender, &revision);
        if inbox.existing(&receiver_inbox, &name).await? {
            continue;
        }
        if !cascades.contains_key(&project_name) {
            let cascade = sources.cascade(namespace, &project_name, &project.spec).await?;
            cascades.insert(project_name.clone(), cascade);
        }
        let cascade = cascades.get(&project_name).expect("loaded Project cascade");
        let subject = IntentReference::subject(
            flotilla_address::Address::project(&project_name).map_err(|error| ResourceError::invalid(error.to_string()))?,
            flotilla_address::Revision::new(revision.clone()).map_err(|error| ResourceError::invalid(error.to_string()))?,
        );
        let rendered = renderer
            .render(
                CharterBriefInput::builder()
                    .project(project)
                    .maybe_convoy(convoy)
                    .holder(&holder.object)
                    .role(&role)
                    .revision(&revision)
                    .cascade(cascade)
                    .build(),
            )
            .await?;
        let body = format!("Project charter updated: charter@{revision}\n\n{rendered}");
        let mut intent = Intent::new(sender.clone(), receiver_inbox, MessageRelation::System, body);
        intent.references = vec![subject];
        intent.expectation = IntentExpectation::Nothing;
        inbox.admit(&name, &intent).await?;
    }
    Ok(())
}
