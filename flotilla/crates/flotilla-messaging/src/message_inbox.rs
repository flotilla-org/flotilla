use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::held_convoys::SharedConvoys;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    convoy_records::ConvoyRecord,
    crew_sessions::{self, CrewSession},
    lifecycle_reads::LifecycleReads,
    *,
};

use crate::ResourceError;

/// Each standing role's current generations among `convoys`, by project and role: the newest live
/// convoy of each ensure the role is ensured from. Derived from the generations alone (#3108).
fn standing_generations<'a>(convoys: impl IntoIterator<Item = &'a ConvoyRead>) -> BTreeMap<(String, String), Vec<String>> {
    let mut standing = BTreeMap::<_, Vec<String>>::new();
    for convoy in crate::open_standing_convoys(convoys).into_values() {
        standing.entry((convoy.launch.project.clone(), convoy.role().to_owned())).or_default().push(convoy.name().to_owned());
    }
    standing
}

/// Where a batch's sessions come from.
enum Sessions {
    /// Read with the batch.
    Given(Arc<Vec<CrewSession>>),
    /// Read when an address is resolved, of the one convoy it names.
    Read(Arc<dyn LifecycleReads>),
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Given(sessions) => sessions.fmt(f),
            Self::Read(_) => f.write_str("read as they are resolved"),
        }
    }
}

/// Receiver evidence for one batch. Shared view generations avoid
/// retaining a fresh inventory copy for each batch.
#[derive(Debug)]
pub struct MessageReceiverSnapshot {
    convoys: SharedConvoys,
    sessions: Sessions,
    /// Each standing role's current generations in this batch, by project and role: the newest
    /// live convoy of each ensure holding it. More than one is an ambiguous holder.
    standing: BTreeMap<(String, String), Vec<String>>,
}

impl MessageReceiverSnapshot {
    /// Load exactly the receivers named by a request, reading each holder kind once.
    pub fn load_for_addresses(reads: &dyn LifecycleReads, addresses: &[String]) -> Result<Self, ResourceError> {
        let mut convoy_names = BTreeSet::new();
        let mut standing_roles = BTreeSet::new();
        // The convoys whose crews hold the roles addressed.
        let mut holders = BTreeSet::new();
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
                    standing_roles.insert(((*project).to_string(), (*role).to_string()));
                }
                _ => {}
            }
        }
        // The named convoys and the standing roles' live generations.
        let mut convoys = Vec::new();
        for name in &convoy_names {
            convoys.extend(convoy_reads::named(reads, name, None).map_err(ResourceError::other)?.convoys);
        }
        for (project, role) in &standing_roles {
            let live = convoy_reads::live_of_role(reads, project, role).map_err(ResourceError::other)?.convoys;
            convoys.extend(live.into_iter().filter(|convoy| convoy.launch.ensured_from().is_some()));
        }
        let convoys = convoy_reads::one_of_each(convoys);
        // Only the requested roles' generations: a named convoy may itself be one, but a
        // four-part address needs no standing-role holders.
        holders.extend(
            standing_generations(&convoys).into_iter().filter(|(key, _)| standing_roles.contains(key)).flat_map(|(_, names)| names),
        );
        let mut sessions = Vec::new();
        for convoy in holders {
            sessions.extend(crew_sessions::of_convoy(reads, &convoy).map_err(ResourceError::other)?);
        }
        Ok(Self::from_observations(convoys, sessions))
    }

    /// Every receiver, for the readers that resolve them all at once: the operator's address book
    /// and a brief's, never a controller's wake.
    pub fn load(reads: &dyn LifecycleReads) -> Result<Self, ResourceError> {
        let convoys = convoy_reads::one_of_each(convoy_reads::listed(reads).map_err(ResourceError::other)?.convoys);
        let sessions = crew_sessions::listed(reads).map_err(ResourceError::other)?;
        Ok(Self::from_observations(convoys, sessions))
    }

    /// The receivers in the convoys of `projects` that are not over, which are read by project.
    pub fn load_open_in(reads: &dyn LifecycleReads, projects: &BTreeSet<String>) -> Result<Self, ResourceError> {
        let mut convoys = Vec::new();
        for project in projects {
            convoys.extend(convoy_reads::live_in(reads, project).map_err(ResourceError::other)?.convoys);
        }
        let sessions = crew_sessions::listed(reads).map_err(ResourceError::other)?;
        Ok(Self::from_observations(convoy_reads::one_of_each(convoys), sessions))
    }

    /// Reuse receiver observations already taken by a larger projection.
    pub fn from_observations(convoys: Vec<ConvoyRead>, sessions: Vec<CrewSession>) -> Self {
        Self::from_shared_observations(Arc::new(convoys.into_iter().map(Arc::new).collect()), Arc::new(sessions))
    }

    /// Freeze a receiver batch using the caller's immutable watch generations.
    pub fn from_shared_observations(convoys: SharedConvoys, sessions: Arc<Vec<CrewSession>>) -> Self {
        Self::of(convoys, Sessions::Given(sessions))
    }

    /// The receivers in `convoys`, for a batch that resolves few of them: the sessions of a
    /// convoy an address names are read from `reads` as it is resolved, and no other's are.
    pub fn resolving(convoys: SharedConvoys, reads: Arc<dyn LifecycleReads>) -> Self {
        Self::of(convoys, Sessions::Read(reads))
    }

    fn of(convoys: SharedConvoys, sessions: Sessions) -> Self {
        let standing = standing_generations(convoys.iter().map(Arc::as_ref));
        Self { convoys, sessions, standing }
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

    pub(crate) fn convoys(&self) -> &[Arc<ConvoyRead>] {
        &self.convoys
    }

    /// The sessions of this batch in convoy `convoy`, at every home.
    fn sessions_of(&self, convoy: &str) -> Result<Vec<CrewSession>, ResourceError> {
        match &self.sessions {
            Sessions::Given(sessions) => Ok(sessions.iter().filter(|session| session.convoy() == Some(convoy)).cloned().collect()),
            Sessions::Read(reads) => crew_sessions::listed_of(reads.as_ref(), [&convoy.to_owned()]).map_err(ResourceError::other),
        }
    }

    pub fn resolve(&self, address: &str) -> Result<Option<CrewSession>, ResourceError> {
        validate_message_address(address)?;
        self.resolve_validated(address)
    }

    fn resolve_validated(&self, address: &str) -> Result<Option<CrewSession>, ResourceError> {
        let parts: Vec<_> = address.split('/').collect();
        let convoys = &self.convoys;
        let launch = match parts.as_slice() {
            [_, segment, _, _] => Some(flotilla_resources::convoy_of_segment(segment)),
            _ => None,
        };
        let (project, convoy, vessel, role) = match parts.as_slice() {
            [project, _, vessel, role] => (*project, launch.as_deref(), Some(*vessel), *role),
            [project, role] => (*project, None, None, *role),
            // Principal and system addresses never guess an agent session.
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
            .filter(|held| {
                held.launch.project == project
                    && !held.is_over()
                    && convoy.map_or_else(|| declared_convoy.as_deref() == Some(held.name()), |name| held.name() == name)
            })
            .collect();
        candidates.sort_by_key(|source| std::cmp::Reverse(source.launch.launch));
        let Some(convoy) = candidates.first() else {
            return Ok(None);
        };
        if candidates.get(1).is_some_and(|other| other.launch.launch == convoy.launch.launch) {
            return Err(ResourceError::invalid("role address has multiple current convoy holders"));
        }
        let mut holders = self
            .sessions_of(convoy.name())?
            .into_iter()
            .filter(|session| {
                session.convoy() == Some(convoy.name())
                // Four-part addresses constrain both vessel and role. A project role
                // names the declared standing convoy's unique agent holder.
                && vessel.is_none_or(|vessel| session.seats(vessel, role))
                && session.is_agent()
            })
            .collect::<Vec<_>>();
        // Each vessel launch has its own session, and an ended one stays listed: a
        // relaunched vessel's earlier session, Failed or Lost, sits beside its
        // successor's. A live launch holds the role; with none live, the newest
        // vessel launch's session does, as the vessel's single session did before
        // launches, so a refusal can still name why it ended.
        if holders.len() > 1 {
            let ended = |session: &CrewSession| session.launch().reading().ended();
            if holders.iter().any(|holder| !ended(holder)) {
                holders.retain(|holder| !ended(holder));
            } else {
                let launch = |session: &CrewSession| session.holder().map(|vessel| vessel.launch_number());
                if let Some(newest) = holders.iter().map(launch).max().flatten() {
                    holders.retain(|holder| launch(holder) == Some(newest));
                }
            }
        }
        // Local authority shadows a self-origin replica; the read resolver already
        // deduplicates that pair. Multiple independent holders are not a guess.
        match holders.len() {
            0 => Ok(None),
            1 => Ok(holders.pop()),
            _ => Err(ResourceError::invalid(format!("role address `{address}` has multiple current holders"))),
        }
    }
}

/// Single-address compatibility seam; batch callers load one snapshot instead.
pub fn resolve_message_receiver(reads: &dyn LifecycleReads, address: &str) -> Result<Option<CrewSession>, ResourceError> {
    validate_message_address(address)?;
    MessageReceiverSnapshot::load_for_addresses(reads, &[address.to_string()])?.resolve_validated(address)
}

/// The receiver spelling an inbox's holder records are read by: `P/R` for a project's role, and
/// `P/C/V/R` for a convoy's crew member, read on the convoy record by its name and the vessel its
/// workflow seats the role on. `None` for an inbox no crew or project role holds, or whose convoy
/// is not held. Goes when terminal sessions name their holders by inbox (#3108).
pub fn inbox_receiver(reads: &dyn LifecycleReads, inbox: &flotilla_address::Address) -> Result<Option<String>, ResourceError> {
    use flotilla_address::Kind;
    let (Some(project), Kind::Role) = (inbox.get(Kind::Project), inbox.kind()) else { return Ok(None) };
    let role = inbox.name();
    if inbox.get(Kind::Convoy).is_none() {
        return Ok(Some(format!("{project}/{role}")));
    }
    let Some(convoy) = inbox_convoy(reads, inbox)? else { return Ok(None) };
    Ok(seated_vessel(&convoy.launch, role).map(|vessel| crew_role_address(project, convoy.name(), vessel, role)))
}

/// The convoy a crew member's inbox is under, this home's or another's, read by its name; `None`
/// when no such convoy is held.
pub fn inbox_convoy(reads: &dyn LifecycleReads, inbox: &flotilla_address::Address) -> Result<Option<ConvoyRead>, ResourceError> {
    for name in flotilla_resources::convoy::engine::convoy_records(inbox) {
        if let Some(convoy) = convoy_reads::get(reads, &name).map_err(ResourceError::other)? {
            return Ok(Some(convoy));
        }
    }
    Ok(None)
}

/// The vessel `convoy`'s workflow seats `role` on.
pub fn seated_vessel<'a>(convoy: &'a ConvoyRecord, role: &str) -> Option<&'a str> {
    let vessels = &convoy.workflow().vessels;
    vessels.iter().find(|vessel| vessel.crew.iter().any(|member| member.role == role)).map(|vessel| vessel.name.as_str())
}
