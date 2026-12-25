//! The rules only this home decides for its convoys, decided inside each launch's create.
//!
//! A project's convoys are all admitted at the project's home, so what a launch must not share
//! with an open convoy (its role, its branches, the change requests it continues) is read through
//! the convoys' indexes in the create's transaction: no other write can open a convoy in between,
//! and an ended convoy frees what it held. Every home's open convoys are read, as far as this home
//! holds them: one admitted elsewhere, before convoys met at their project's home, or before the
//! project's home moved, still holds what it held.

use std::{
    ops::ControlFlow,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_address::Address;
use flotilla_engine_store::store::{ChangeId, StoreError, Write};
use flotilla_engine_store::{
    deciding::{self, walk_every, Decide, DecidingLog},
    unreadable::{Kept, Unreadable},
    StoreLog,
};
use flotilla_provisioning::engine::account::{HeldBinding, LaunchBindings};
use flotilla_resources::convoy::admission::AdmissionDocument;
use flotilla_schema::{IndexQuery, Text, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{Convoy, ConvoyLabel, ConvoySpec, HeldBranch},
    EdgeEventOf, InputRead, Log, LogError, Machine, Resource, StoredState, Version,
};

/// What a launch must hold alone among the open convoys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uniqueness {
    pub project: Address,
    /// The role it is a convoy of; a convoy of no role holds no role's key.
    pub role: Option<Text>,
    /// The convoy's address, as a refusal names it.
    pub address: String,
    /// The change requests it continues.
    pub continues: Vec<Address>,
    /// The branches it works on, each held by one open convoy at a time.
    pub branches: Vec<HeldBranch>,
    /// Whether it continues work, which a refusal of a held branch says.
    pub continuation: bool,
}

impl Uniqueness {
    /// The rule of `request`'s project, role and branches, continuing nothing, named by its launch
    /// name.
    pub fn of(request: &flotilla_state_machines::machines::convoy::ConvoyRequest) -> Uniqueness {
        Uniqueness {
            project: request.project.clone(),
            role: (!request.role.is_empty()).then(|| request.role.as_str().into()),
            address: request.launch_of.clone(),
            continues: Vec::new(),
            branches: request.branches.clone(),
            continuation: false,
        }
    }
}

/// A launch refused because an open convoy holds what it needs alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held(pub String);

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Held {}

/// What a reserved launch's create decides and writes beside it: what it must hold alone, and the
/// account bindings admission chose for its requesters, which open in the create's own write
/// (#5052).
#[derive(Clone, Debug)]
pub struct Admitting {
    pub uniqueness: Uniqueness,
    pub bindings: LaunchBindings,
}

/// The store's log, with each reserved launch's [`Admitting`] decided and written in its create.
pub type AdmittingLog = DecidingLog<Convoy, Admitting>;

/// Arms a launch number's rule for its create; one never created leaves nothing armed.
pub type Rules = deciding::Rules<Convoy, Admitting>;

impl Decide<Convoy> for Admitting {
    type Key = u64;

    fn key(_: &Resource<Convoy>, n: Option<u64>) -> Option<u64> {
        n
    }

    fn decide(&self, write: &mut Write<'_>, _: &str, _: &Resource<Convoy>) -> Result<(), LogError> {
        decide(write, &self.uniqueness)
    }

    /// A new launch's requesters hold no binding yet: one found open refuses the launch.
    fn also(&self, write: &mut Write<'_>, change: ChangeId) -> Result<(), LogError> {
        self.bindings.open_in(write, change, HeldBinding::Refused)
    }
}

/// Refuses a launch `rule` names when an open convoy at any home holds what it needs alone. A
/// convoy admitted elsewhere before every convoy met at its project's home is read here too.
fn decide(write: &mut Write<'_>, rule: &Uniqueness) -> Result<(), LogError> {
    let unread = |error: StoreError| LogError::new(error);
    if let Some(role) = &rule.role {
        if let Some(open) = open(write, &ConvoySpec::open_by_role(&rule.project, role), |_| true).map_err(unread)? {
            return Err(role_held(rule, open.spec()));
        }
    }
    for branch in &rule.branches {
        let query = ConvoySpec::holding_branch(&branch.repository, &branch.branch);
        let holds = |convoy: &Resource<Convoy>| convoy.spec().branches.iter().any(|held| held.record == *branch);
        if let Some(open) = open(write, &query, holds).map_err(unread)? {
            return Err(branch_held(rule, branch, open.spec()));
        }
    }
    for subject in &rule.continues {
        let linked = |convoy: &Resource<Convoy>| convoy.spec().linked().contains(&subject);
        if let Some(open) = open(write, &ConvoySpec::linked_to(subject), linked).map_err(unread)? {
            return Err(LogError::new(Held(format!(
                "continuation is held by live convoy {}; release it before continuing",
                flotilla_state_machines::launch_name(&open.spec().launch_of, open.spec().launch)
            ))));
        }
    }
    unstored(write, rule)
}

/// Refuses a launch `rule` names when one of its project's open convoys, at any home, was admitted
/// before its role or branches were stored and its admission names what the launch needs alone.
/// Shims `convoy-unstored-role` and `convoy-unstored-branches`.
fn unstored(write: &mut Write<'_>, rule: &Uniqueness) -> Result<(), LogError> {
    let mut refusal = None;
    walk_every(write, &ConvoySpec::open_by_project(&rule.project), |kept: Kept<Resource<Convoy>>| {
        let convoy = match kept {
            Kept::Read(convoy) => convoy.value,
            Kept::Unreadable(held) if may_hold_unstored(&held, rule) => {
                refusal = Some(LogError::new(held.error()));
                return ControlFlow::Break(());
            }
            Kept::Unreadable(_) => return ControlFlow::Continue(()),
        };
        let spec = convoy.spec();
        let unstored_role = spec.role.as_deref().is_none_or(|role| role.is_empty());
        if convoy.label() != ConvoyLabel::Open || (!unstored_role && !spec.branches.is_empty()) {
            return ControlFlow::Continue(());
        }
        let Ok(admission) = spec.admission.decoded(|bytes| AdmissionDocument::decode(convoy.name(), bytes)) else {
            return ControlFlow::Continue(());
        };
        if unstored_role && rule.role.as_deref().is_some_and(|role| !role.is_empty() && *role == *admission.role) {
            refusal = Some(role_held(rule, spec));
        } else if spec.branches.is_empty() {
            let held = admitted_branches(&admission);
            refusal = rule.branches.iter().find(|branch| held.contains(branch)).map(|branch| branch_held(rule, branch, spec));
        }
        if refusal.is_some() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .map_err(LogError::new)?;
    refusal.map_or(Ok(()), Err)
}

/// Whether an open convoy this build cannot decode may hold what `rule` needs alone without storing
/// it: its rows say which of the two it stores, and its admission names the rest.
fn may_hold_unstored(held: &Unreadable, rule: &Uniqueness) -> bool {
    let stored_role = held.text::<Resource<Convoy>>("role").is_some_and(|role| !role.is_empty());
    let stored_branches = !held.children::<Resource<Convoy>>("branches").is_empty();
    if stored_role && stored_branches {
        return false;
    }
    let admission = held.frozen::<Resource<Convoy>>("admission");
    let Some(admission) = admission.and_then(|bytes| AdmissionDocument::decode(&held.identity.name, bytes).ok()) else { return true };
    let role = !stored_role && rule.role.as_deref().is_some_and(|role| !role.is_empty() && *role == *admission.role);
    role || (!stored_branches && admitted_branches(&admission).iter().any(|branch| rule.branches.contains(branch)))
}

/// The branches `admission` worked on, in each of its repositories, as admission now stores them.
fn admitted_branches(admission: &AdmissionDocument) -> Vec<HeldBranch> {
    let Some(branch) = &admission.r#ref else { return Vec::new() };
    admission
        .repositories
        .iter()
        .map(|repository| HeldBranch { repository: repository.repo_ref.to_string().into(), branch: branch.as_str().into() })
        .collect()
}

fn role_held(rule: &Uniqueness, open: &ConvoySpec) -> LogError {
    LogError::new(Held(format!("live convoy {} generation {} already exists", rule.address, open.launch)))
}

fn branch_held(rule: &Uniqueness, branch: &HeldBranch, open: &ConvoySpec) -> LogError {
    LogError::new(Held(if rule.continuation {
        format!(
            "continuation is held by live convoy {}; release it before continuing",
            flotilla_state_machines::launch_name(&open.launch_of, open.launch)
        )
    } else {
        let role = open.role.as_deref().unwrap_or_default();
        let project = open.project.get(flotilla_address::Kind::Project).unwrap_or_default();
        format!("branch `{}` is already held by live convoy {role}@{project}; choose another branch", branch.branch)
    }))
}

/// The first open convoy, at any home, in `query`'s rows that `holds`. The rows are open convoys
/// stored under what `query` names, so one among them that this build cannot decode holds it too,
/// and refuses by name.
fn open(
    write: &mut Write<'_>,
    query: &IndexQuery<ConvoySpec>,
    holds: impl Fn(&Resource<Convoy>) -> bool,
) -> Result<Option<Resource<Convoy>>, StoreError> {
    let (mut found, mut refused) = (None, None);
    walk_every(write, query, |kept: Kept<Resource<Convoy>>| {
        let convoy = match kept {
            Kept::Read(convoy) => convoy.value,
            Kept::Unreadable(held) => {
                refused = Some(held.error());
                return ControlFlow::Break(());
            }
        };
        if convoy.label() == ConvoyLabel::Open && holds(&convoy) {
            found = Some(convoy);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })?;
    refused.map_or(Ok(found), Err)
}

/// The log a roll's edit writes through (#5052): the store's, with the account bindings admission
/// chose opened in the first edge's own transaction and change. Each roll writes through a home of
/// its own over one.
pub struct OpeningLog {
    log: StoreLog,
    bindings: LaunchBindings,
    /// Whether an edge committed with the bindings.
    opened: Mutex<bool>,
}

impl OpeningLog {
    pub(crate) fn new(log: StoreLog, bindings: LaunchBindings) -> Self {
        Self { log, bindings, opened: Mutex::new(false) }
    }

    /// Whether an edge committed with the bindings.
    pub(crate) fn opened(&self) -> bool {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Log<Convoy> for OpeningLog {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::get(&self.log, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::newest_launch(&self.log, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::resources(&self.log)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<Convoy>, reads: &[InputRead]) -> Result<Version, LogError> {
        Log::<Convoy>::create(&self.log, writer, at, resource, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<Convoy>,
        next: &Resource<Convoy>,
        event: &EdgeEventOf<Convoy>,
    ) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<Convoy>,
        next: &Resource<Convoy>,
        event: &EdgeEventOf<Convoy>,
        writes: &[<Convoy as Machine>::Write],
    ) -> Result<Version, LogError> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if *opened {
            return Log::<Convoy>::edge_with_writes(&self.log, writer, previous, next, event, writes);
        }
        let version = self
            .log
            .edge_and(writer, previous, next, event, writes, |write, change| self.bindings.open_in(write, change, HeldBinding::Kept))?;
        *opened = true;
        Ok(version)
    }
}
