//! The rules only this home decides for its convoys, decided inside each launch's create.
//!
//! A project's convoys are all admitted at the project's home, so what a launch must not share
//! with an open convoy (its role, its branches, the change requests it continues) is read through
//! the convoys' indexes in the create's transaction: no other write can open a convoy in between,
//! and an ended convoy frees what it held. Every home's open convoys are read, as far as this home
//! holds them: one admitted elsewhere, before convoys met at their project's home, or before the
//! project's home moved, still holds what it held.

use std::ops::ControlFlow;

use flotilla_address::Address;
use flotilla_engine_store::deciding::{self, walk_every, Decide, DecidingLog};
use flotilla_resources::convoy::admission::AdmissionDocument;
use flotilla_schema::{IndexQuery, Text};
use flotilla_schema_sqlite::{StoreError, Write};
use flotilla_state_machines::{
    machines::convoy::{Convoy, ConvoyLabel, ConvoySpec, HeldBranch},
    LogError, Resource,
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

/// The store's log, with each reserved launch's [`Uniqueness`] decided in its create.
pub type AdmittingLog = DecidingLog<Convoy, Uniqueness>;

/// Arms a launch number's rule for its create; one never created leaves nothing armed.
pub type Rules = deciding::Rules<Convoy, Uniqueness>;

impl Decide<Convoy> for Uniqueness {
    type Key = u64;

    fn key(_: &Resource<Convoy>, n: Option<u64>) -> Option<u64> {
        n
    }

    fn decide(&self, write: &mut Write<'_>, _: &str, _: &Resource<Convoy>) -> Result<(), LogError> {
        decide(write, self)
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
    walk_every(write, &ConvoySpec::open_by_project(&rule.project), |_, convoy: Resource<Convoy>| {
        let spec = convoy.spec();
        let unstored_role = spec.role.as_deref().is_none_or(|role| role.is_empty());
        if convoy.label() != ConvoyLabel::Open || (!unstored_role && !spec.branches.is_empty()) {
            return ControlFlow::Continue(());
        }
        let Ok(admission) = AdmissionDocument::decode(convoy.name(), spec.admission.value().bytes()) else {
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
        format!("branch `{}` is already held by live convoy {role}@{project}; pass --branch to choose another", branch.branch)
    }))
}

/// The first open convoy, at any home, in `query`'s rows that `holds`.
fn open(
    write: &mut Write<'_>,
    query: &IndexQuery<ConvoySpec>,
    holds: impl Fn(&Resource<Convoy>) -> bool,
) -> Result<Option<Resource<Convoy>>, StoreError> {
    let mut found = None;
    walk_every(write, query, |_, convoy: Resource<Convoy>| {
        if convoy.label() == ConvoyLabel::Open && holds(&convoy) {
            found = Some(convoy);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })?;
    Ok(found)
}
