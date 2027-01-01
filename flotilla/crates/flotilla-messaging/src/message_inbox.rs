use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::RoleAddress;
use flotilla_resources::convoy::engine::{convoy_records, role_inbox};
use flotilla_resources::held_convoys::SharedConvoys;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    convoy_records::ConvoyRecord,
    crew_sessions::{self, CrewSession, CrewState},
    lifecycle_reads::LifecycleReads,
    *,
};

use crate::ResourceError;

/// Each standing role's open convoy among `convoys`, by project and role.
fn standing_holders<'a>(convoys: impl IntoIterator<Item = &'a ConvoyRead>) -> BTreeMap<(String, String), String> {
    crate::open_standing_convoys(convoys).into_iter().map(|(role, convoy)| (role, convoy.name().to_owned())).collect()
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

/// Whether the agent of a crew seat can take a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// It runs; or nothing starts it unasked, as one latent or ended: a turn is what it waits for.
    Ready,
    /// Its convoy is open and its launch has neither come up nor failed.
    Starting,
    /// Its launch failed, or its vessel is gone.
    Absent,
}

impl Readiness {
    /// That of seat `role` of `work` in the open convoy `convoy`, whose agent's session is `session`.
    fn of(convoy: &ConvoyRead, work: &str, role: &str, session: Option<&CrewSession>) -> Self {
        if session.is_some_and(CrewSession::is_running) {
            return Self::Ready;
        }
        let Some(seat) = convoy.seat(work, role) else { return Self::Absent };
        let work_phase = convoy.work.get(work).map(|work| work.phase);
        if matches!(seat.phase, CrewWorkPhase::Failed | CrewWorkPhase::HandedBack | CrewWorkPhase::Ended)
            || matches!(work_phase, Some(WorkPhase::Failed | WorkPhase::Cancelled | WorkPhase::Abandoned))
        {
            return Self::Absent;
        }
        // While its work is launched again, an ended session is an earlier launch's.
        let launching = matches!(work_phase, Some(WorkPhase::Pending | WorkPhase::Ready | WorkPhase::Launching));
        let current = session.filter(|session| !(launching && session.launch().reading().ended()));
        match current.map(CrewSession::state) {
            Some(CrewState::Running | CrewState::Stopped | CrewState::Lost) => Self::Ready,
            Some(CrewState::Starting) => Self::Starting,
            Some(CrewState::Failed) => Self::Absent,
            // A vessel that was lost has no launch under way until its work is launched again.
            None if work_phase == Some(WorkPhase::Interrupted) => Self::Absent,
            None if convoy.launch.wanted_running(work, role, Some(&convoy.notes)) => Self::Starting,
            None => Self::Ready,
        }
    }
}

/// The crew seat an address names in an open convoy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressedSeat {
    pub convoy: String,
    pub work: String,
    pub role: String,
    pub readiness: Readiness,
}

/// Receiver evidence for one batch. Shared view generations avoid
/// retaining a fresh inventory copy for each batch.
#[derive(Debug)]
pub struct MessageReceiverSnapshot {
    convoys: SharedConvoys,
    sessions: Sessions,
    /// Each standing role's open convoy in this batch, by project and role.
    standing: BTreeMap<(String, String), String>,
}

impl MessageReceiverSnapshot {
    /// Load exactly the receivers named by a request, reading each holder kind once. An address of no
    /// crew, or that does not read, has no receiver: resolving it says which.
    pub fn load_for_addresses(reads: &dyn LifecycleReads, addresses: &[String]) -> Result<Self, ResourceError> {
        let mut convoy_names = BTreeSet::new();
        let mut standing_roles = BTreeSet::new();
        // What a canonical address names its convoy by: one of these records, or the role it holds.
        let mut maybe_named = BTreeSet::new();
        let mut convoy_roles = BTreeSet::new();
        // The convoys whose crews hold the roles addressed.
        let mut holders = BTreeSet::new();
        for address in addresses {
            let Ok(named) = address.parse::<RoleAddress>() else { continue };
            match named.convoy {
                Some(convoy) if named.vessel.is_some() => {
                    holders.insert(convoy.clone());
                    convoy_names.insert(convoy);
                }
                Some(convoy) => {
                    maybe_named.extend(records_named(address));
                    convoy_roles.insert((named.project, convoy));
                }
                None => {
                    standing_roles.insert((named.project, named.role));
                }
            }
        }
        // The named convoys and the standing roles' live generations.
        let mut convoys = Vec::new();
        for name in &convoy_names {
            convoys.extend(convoy_reads::named(reads, name, None).map_err(ResourceError::other)?.convoys);
        }
        // Only a convoy found holds sessions: looking for another's reads every vessel.
        for name in &maybe_named {
            let found = convoy_reads::named(reads, name, None).map_err(ResourceError::other)?.convoys;
            holders.extend(found.iter().map(|convoy| convoy.name().to_owned()));
            convoys.extend(found);
        }
        for (project, role) in &standing_roles {
            let live = convoy_reads::live_of_role(reads, project, role).map_err(ResourceError::other)?.convoys;
            convoys.extend(live.into_iter().filter(|convoy| convoy.launch.standing()));
        }
        for (project, role) in &convoy_roles {
            let live = convoy_reads::live_of_role(reads, project, role).map_err(ResourceError::other)?.convoys;
            holders.extend(live.iter().map(|convoy| convoy.name().to_owned()));
            convoys.extend(live);
        }
        let convoys = convoy_reads::one_of_each(convoys);
        // Only the requested roles' generations: a named convoy may itself be one, but a
        // four-part address needs no standing-role holders.
        holders.extend(standing_holders(&convoys).into_iter().filter(|(key, _)| standing_roles.contains(key)).map(|(_, name)| name));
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
        let standing = standing_holders(convoys.iter().map(Arc::as_ref));
        Self { convoys, sessions, standing }
    }

    /// Cheap candidate filter before resolving message addresses. Two-part roles
    /// remain candidates because their standing holder can belong here.
    pub fn may_address_convoy(&self, address: &str, project: &str, convoy: &str) -> bool {
        address.parse::<RoleAddress>().is_ok_and(|named| named.project == project)
            && (names_convoy(address, convoy) || self.convoy_addressed(address).as_deref() == Some(convoy))
    }

    pub(crate) fn convoys(&self) -> &[Arc<ConvoyRead>] {
        &self.convoys
    }

    /// The sessions of this batch in convoy `convoy`, at every home.
    fn sessions_of(&self, convoy: &str) -> Result<Vec<CrewSession>, ResourceError> {
        match &self.sessions {
            Sessions::Given(sessions) => Ok(sessions.iter().filter(|session| session.convoy() == Some(convoy)).cloned().collect()),
            Sessions::Read(reads) => crew_sessions::of_convoy(reads.as_ref(), convoy).map_err(ResourceError::other),
        }
    }

    /// The convoy whose crew `address` names: a convoy's own by its name, a project role's by the
    /// convoy that holds the role. A convoy is also named by the role it holds in its project. None for
    /// a role nobody holds, or an address of no crew.
    pub fn convoy_addressed(&self, address: &str) -> Option<String> {
        let named: RoleAddress = address.parse().ok()?;
        let Some(convoy) = &named.convoy else { return self.standing.get(&(named.project, named.role)).cloned() };
        if named.vessel.is_some() {
            return Some(convoy.clone());
        }
        let records = records_named(address);
        let of_project = || self.convoys.iter().filter(|held| held.launch.project == named.project);
        if let Some(held) = of_project().find(|held| records.iter().any(|record| record == held.name())) {
            return Some(held.name().to_owned());
        }
        let live = of_project().filter(|held| held.role() == convoy && !held.is_over());
        live.max_by_key(|held| (held.launch.standing(), held.launch.launch)).map(|held| held.name().to_owned())
    }

    /// The seat `address` names and whether its agent can take a turn, whether or not it has a session
    /// yet. None where the convoy it names is not open, or has no such seat.
    pub fn seat_addressed(&self, address: &str) -> Result<Option<AddressedSeat>, ResourceError> {
        validate_message_address(address)?;
        let Some(convoy) = self.open_convoy(address)? else { return Ok(None) };
        let session = self.resolve_validated(address)?;
        let Ok(named) = address.parse::<RoleAddress>() else { return Ok(None) };
        let seat = match (&named.convoy, &session) {
            (Some(_), _) => {
                let work = named.vessel.as_deref().or_else(|| seated_vessel(&convoy.launch, &named.role));
                work.map(|work| (work, named.role.as_str()))
            }
            (None, Some(session)) => session.work().map(|work| (work, session.role())),
            // A project role names its convoy's one agent.
            (None, None) => {
                let vessels = &convoy.workflow().vessels;
                let agents = vessels.iter().flat_map(|vessel| vessel.crew.iter().map(move |member| (vessel, member)));
                let mut agents = agents.filter(|(_, member)| matches!(member.source, CrewSource::Agent { .. }));
                agents.next().filter(|_| agents.next().is_none()).map(|(vessel, member)| (vessel.name.as_str(), member.role.as_str()))
            }
        };
        Ok(seat.filter(|(work, role)| convoy.seat(work, role).is_some()).map(|(work, role)| AddressedSeat {
            convoy: convoy.name().to_owned(),
            work: work.to_owned(),
            role: role.to_owned(),
            readiness: Readiness::of(convoy, work, role, session.as_ref()),
        }))
    }

    pub fn resolve(&self, address: &str) -> Result<Option<CrewSession>, ResourceError> {
        validate_message_address(address)?;
        self.resolve_validated(address)
    }

    /// The open convoy whose crew `address` names.
    fn open_convoy(&self, address: &str) -> Result<Option<&ConvoyRead>, ResourceError> {
        // A role with no open convoy has no holder.
        let Some(convoy) = self.convoy_addressed(address) else { return Ok(None) };
        let Ok(RoleAddress { project, .. }) = address.parse() else { return Ok(None) };
        let held = self.convoys.iter().map(Arc::as_ref);
        let mut candidates: Vec<_> =
            held.filter(|held| held.launch.project == project && !held.is_over() && held.name() == convoy).collect();
        candidates.sort_by_key(|source| std::cmp::Reverse(source.launch.launch));
        let Some(convoy) = candidates.first() else {
            return Ok(None);
        };
        if candidates.get(1).is_some_and(|other| other.launch.launch == convoy.launch.launch) {
            return Err(ResourceError::invalid("role address has multiple current convoy holders"));
        }
        Ok(Some(convoy))
    }

    fn resolve_validated(&self, address: &str) -> Result<Option<CrewSession>, ResourceError> {
        // Person and system addresses never guess an agent session.
        let Ok(named) = address.parse::<RoleAddress>() else { return Ok(None) };
        let Some(convoy) = self.open_convoy(address)? else { return Ok(None) };
        let mut holders = self
            .sessions_of(convoy.name())?
            .into_iter()
            .filter(|session| {
                session.convoy() == Some(convoy.name())
                // A convoy's role is the seat's own, in the vessel where one is named. A project
                // role names the declared standing convoy's unique agent holder.
                && (named.convoy.is_none() || session.role() == named.role)
                && named.vessel.as_deref().is_none_or(|vessel| session.work() == Some(vessel))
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

/// The names of the convoy records `address` may name its convoy by, where it names one.
fn records_named(address: &str) -> Vec<String> {
    role_inbox(address).map(|inbox| convoy_records(&inbox)).unwrap_or_default()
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
