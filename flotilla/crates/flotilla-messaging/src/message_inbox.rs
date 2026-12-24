use flotilla_resources::*;

use std::{collections::BTreeMap, sync::Arc};

use flotilla_resources::{
    lifecycle_reads::LifecycleReads,
    terminal_reads::{self, TerminalRead},
};
use flotilla_store::kind_ports::{KindKeyed, KindListed, KindQueried};

use crate::{ResourceError, ResourceObject};

/// What receiver resolution reads: the convoys and the terminal sessions holding their roles,
/// each selected by the addresses resolved.
#[derive(Clone)]
pub struct ReceiverReads {
    pub convoys: Arc<dyn KindQueried<Convoy>>,
    pub sessions: Arc<dyn LifecycleReads>,
}

/// Every convoy and terminal session, for the readers that resolve every receiver at once: the
/// operator's address book and a brief's, never a controller's wake.
#[derive(Clone)]
pub struct ReceiverCatalog {
    pub convoys: Arc<dyn KindListed<Convoy>>,
    pub sessions: Arc<dyn LifecycleReads>,
}

impl ReceiverCatalog {
    /// Its reads of the receivers a request names.
    pub fn reads(&self) -> ReceiverReads {
        ReceiverReads { convoys: Arc::clone(&self.convoys) as Arc<dyn KindQueried<Convoy>>, sessions: Arc::clone(&self.sessions) }
    }
}

/// Each standing role's current generations among `convoys`, by project and role: the newest live
/// convoy of each ensure the role is ensured from. Derived from the generations alone (#3108).
fn standing_generations<'a>(
    convoys: impl IntoIterator<Item = &'a crate::ResourceObject<Convoy>>,
) -> BTreeMap<(String, String), Vec<String>> {
    let mut standing = BTreeMap::<_, Vec<String>>::new();
    for convoy in crate::open_standing_convoys(convoys).into_values() {
        standing.entry((convoy.spec.project_ref.clone(), convoy.spec.role.clone())).or_default().push(convoy.metadata.name.clone());
    }
    standing
}

/// Receiver evidence frozen for one batch. Shared view generations avoid
/// retaining a fresh inventory copy for each batch.
#[derive(Debug)]
pub struct MessageReceiverSnapshot {
    convoys: Arc<crate::ReadResourceList<Convoy>>,
    terminals: Arc<Vec<TerminalRead>>,
    /// Each standing role's current generations in this batch, by project and role: the newest
    /// live convoy of each ensure holding it. More than one is an ambiguous holder.
    standing: BTreeMap<(String, String), Vec<String>>,
}

impl MessageReceiverSnapshot {
    /// Load exactly the receivers named by a request, reading each holder kind once.
    pub async fn load_for_addresses(reads: &ReceiverReads, namespace: &str, addresses: &[String]) -> Result<Self, ResourceError> {
        let mut convoy_names = std::collections::BTreeSet::new();
        let mut standing_queries = Vec::new();
        let mut standing_roles = std::collections::BTreeSet::new();
        // The convoys whose crews hold the roles addressed.
        let mut holders = std::collections::BTreeSet::new();
        for address in addresses {
            validate_message_address(address)?;
            let parts: Vec<_> = address.split('/').collect();
            match parts.as_slice() {
                [_, segment, _, _] => {
                    let convoy = flotilla_resources::convoy_of_segment(segment);
                    holders.insert(convoy.clone());
                    convoy_names.insert(convoy);
                }
                [project, role] => {
                    // The role's live ensured convoys; the newest per ensure is its holder.
                    standing_queries.push(crate::StoreQuery {
                        present: vec![format!("metadata.annotations.\"{}\"", crate::ENSURED_FROM_ANNOTATION)],
                        fields: BTreeMap::from([("spec.project_ref".into(), (*project).into()), ("spec.role".into(), (*role).into())]),
                        ..crate::live_convoys_query()
                    });
                    standing_roles.insert(((*project).to_string(), (*role).to_string()));
                }
                _ => {}
            }
        }
        // One Convoy read: the named convoys and the standing roles' live generations.
        let mut convoy_queries = standing_queries;
        if !convoy_names.is_empty() {
            convoy_queries.push(crate::StoreQuery {
                field_values: BTreeMap::from([("metadata.name".into(), convoy_names.iter().cloned().collect())]),
                ..Default::default()
            });
        }
        let convoys = if convoy_queries.is_empty() {
            Vec::new()
        } else {
            reads
                .convoys
                .query(namespace, &crate::StoreQuery { any_of: Some(convoy_queries), include_replicas: true, ..Default::default() })
                .await?
        };
        // Only the requested roles' generations: a named convoy may itself be one, but a
        // four-part address needs no standing-role holders.
        holders.extend(
            standing_generations(convoys.iter().map(|row| &row.object))
                .into_iter()
                .filter(|(key, _)| standing_roles.contains(key))
                .flat_map(|(_, names)| names),
        );
        let mut terminals = Vec::new();
        for convoy in holders {
            terminals.extend(terminal_reads::of_convoy(reads.sessions.as_ref(), &convoy).map_err(ResourceError::other)?);
        }
        Ok(Self::from_observations(convoys, terminals))
    }

    pub async fn load(catalog: &ReceiverCatalog, namespace: &str) -> Result<Self, ResourceError> {
        // Batch reconciliation needs every receiver holder in the namespace.
        let convoys = catalog.convoys.listed(namespace).await?;
        let terminals = terminal_reads::listed(catalog.sessions.as_ref()).map_err(ResourceError::other)?;
        Ok(Self::from_observations(convoys, terminals))
    }

    /// Reuse receiver observations already taken by a larger projection.
    pub fn from_observations(convoys: Vec<crate::ReadResourceObject<Convoy>>, terminals: Vec<TerminalRead>) -> Self {
        Self::from_shared_observations(Arc::new(crate::ReadResourceList { items: convoys }), Arc::new(terminals))
    }

    /// Freeze a receiver batch using the caller's immutable watch generations.
    pub fn from_shared_observations(convoys: Arc<crate::ReadResourceList<Convoy>>, terminals: Arc<Vec<TerminalRead>>) -> Self {
        let standing = standing_generations(convoys.items.iter().map(|source| &source.object));
        Self { convoys, terminals, standing }
    }

    /// Cheap candidate filter before resolving message addresses. Two-part roles
    /// remain candidates because their standing holder can belong here.
    pub fn may_address_convoy(&self, address: &str, project: &str, convoy: &str) -> bool {
        let parts = address.split('/').collect::<Vec<_>>();
        match parts.as_slice() {
            [p, c, _, _] => *p == project && flotilla_resources::convoy_of_segment(c) == convoy,
            [p, role] if *p == project => self
                .standing
                .get(&(project.to_string(), (*role).to_string()))
                .is_some_and(|generations| generations.iter().any(|name| name == convoy)),
            _ => false,
        }
    }

    pub(crate) fn convoys(&self) -> &[crate::ReadResourceObject<Convoy>] {
        &self.convoys.items
    }
    /// The sessions of this batch, at every home.
    pub fn terminals(&self) -> &[TerminalRead] {
        &self.terminals
    }

    pub fn resolve(&self, address: &str) -> Result<Option<TerminalRead>, ResourceError> {
        validate_message_address(address)?;
        self.resolve_validated(address)
    }

    fn resolve_validated(&self, address: &str) -> Result<Option<TerminalRead>, ResourceError> {
        let parts: Vec<_> = address.split('/').collect();
        let convoys = &self.convoys.items;
        let launch = match parts.as_slice() {
            [_, segment, _, _] => Some(flotilla_resources::convoy_of_segment(segment)),
            _ => None,
        };
        let (project, convoy, vessel, role) = match parts.as_slice() {
            [project, _, vessel, role] => (*project, launch.as_deref(), Some(*vessel), *role),
            [project, role] => (*project, None, None, *role),
            // Principal and system addresses never guess an agent terminal.
            _ => return Ok(None),
        };
        let declared_convoy = if convoy.is_none() {
            // A role with no live generation has no holder.
            let Some(generations) = self.standing.get(&(project.to_string(), role.to_string())) else { return Ok(None) };
            let [name] = generations.as_slice() else {
                return Err(ResourceError::invalid("project role has multiple holder declarations"));
            };
            Some(name.clone())
        } else {
            None
        };
        let mut candidates: Vec<_> = convoys
            .iter()
            .filter(|source| {
                let object = &source.object;
                object.spec.project_ref == project
                    && object.status.as_ref().is_none_or(|status| !status.phase.is_terminal())
                    && convoy.map_or_else(|| declared_convoy.as_ref() == Some(&object.metadata.name), |name| object.metadata.name == name)
            })
            .collect();
        candidates.sort_by_key(|source| std::cmp::Reverse(source.object.spec.generation));
        let Some(convoy) = candidates.first() else {
            return Ok(None);
        };
        if candidates.get(1).is_some_and(|other| other.object.spec.generation == convoy.object.spec.generation) {
            return Err(ResourceError::invalid("role address has multiple current convoy holders"));
        }
        let mut holders = self
            .terminals
            .iter()
            .filter(|session| {
                session.convoy() == Some(convoy.object.metadata.name.as_str())
                // Four-part addresses constrain both vessel and role. A project role
                // names the declared standing convoy's unique agent holder.
                && vessel.is_none_or(|vessel| session.seats(vessel, role))
                && session.launch.is_agent()
            })
            .collect::<Vec<_>>();
        // Each vessel launch has its own session, and an ended one stays listed: a
        // relaunched vessel's earlier session, Failed or Lost, sits beside its
        // successor's. A live launch holds the role; with none live, the newest
        // vessel launch's session does, as the vessel's single session did before
        // launches, so a refusal can still name why it ended.
        if holders.len() > 1 {
            let ended = |session: &&TerminalRead| session.launch.reading.ended();
            if holders.iter().any(|holder| !ended(holder)) {
                holders.retain(|holder| !ended(holder));
            } else {
                let launch = |session: &&TerminalRead| session.holder.as_ref().map(|vessel| vessel.launch_number());
                if let Some(newest) = holders.iter().map(launch).max().flatten() {
                    holders.retain(|holder| launch(holder) == Some(newest));
                }
            }
        }
        // Local authority shadows a self-origin replica; the read resolver already
        // deduplicates that pair. Multiple independent holders are not a guess.
        match holders.len() {
            0 => Ok(None),
            1 => Ok(holders.pop().cloned()),
            _ => Err(ResourceError::invalid(format!("role address `{address}` has multiple current holders"))),
        }
    }
}

/// Single-address compatibility seam; batch callers load one snapshot instead.
pub async fn resolve_message_receiver(
    reads: &ReceiverReads,
    namespace: &str,
    address: &str,
) -> Result<Option<TerminalRead>, ResourceError> {
    validate_message_address(address)?;
    MessageReceiverSnapshot::load_for_addresses(reads, namespace, &[address.to_string()]).await?.resolve_validated(address)
}

/// The receiver spelling an inbox's holder records are read by: `P/R` for a project's role, and
/// `P/C/V/R` for a convoy's crew member, read on the convoy record by its name and the vessel its
/// workflow seats the role on. `None` for an inbox no crew or project role holds, or whose convoy
/// is not held. Goes when terminal sessions name their holders by inbox (#3108).
pub async fn inbox_receiver(
    convoys: &dyn KindKeyed<Convoy>,
    namespace: &str,
    inbox: &flotilla_address::Address,
) -> Result<Option<String>, ResourceError> {
    use flotilla_address::Kind;
    let (Some(project), Kind::Role) = (inbox.get(Kind::Project), inbox.kind()) else { return Ok(None) };
    let role = inbox.name();
    if inbox.get(Kind::Convoy).is_none() {
        return Ok(Some(format!("{project}/{role}")));
    }
    let Some(convoy) = inbox_convoy(convoys, namespace, inbox).await? else { return Ok(None) };
    Ok(seated_vessel(&convoy.object, role).map(|vessel| crew_role_address(project, &convoy.object.metadata.name, &vessel, role)))
}

/// The convoy record a crew member's inbox is under, local or replicated, read by its name; `None`
/// when no such convoy is held.
pub async fn inbox_convoy(
    convoys: &dyn KindKeyed<Convoy>,
    namespace: &str,
    inbox: &flotilla_address::Address,
) -> Result<Option<crate::ReadResourceObject<Convoy>>, ResourceError> {
    for name in flotilla_resources::convoy::engine::convoy_records(inbox) {
        match convoys.get_read(namespace, &name).await {
            Ok(convoy) => return Ok(Some(convoy)),
            Err(ResourceError::NotFound { .. }) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// The vessel `convoy`'s workflow seats `role` on, once its workflow is frozen.
pub fn seated_vessel(convoy: &ResourceObject<Convoy>, role: &str) -> Option<String> {
    let workflow = convoy.status.as_ref()?.workflow_snapshot.as_ref()?;
    workflow.vessels.iter().find(|vessel| vessel.crew.iter().any(|member| member.role == role)).map(|vessel| vessel.name.clone())
}
