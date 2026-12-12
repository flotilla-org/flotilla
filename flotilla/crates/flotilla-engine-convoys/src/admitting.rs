//! The rules only this home decides for its convoys, decided inside each launch's create.
//!
//! A project's convoys are all admitted at the project's home, so what a launch must not share
//! with an open convoy (its role, its branches, the change requests it continues) is read from this home's own convoys through their indexes, in the create's
//! transaction: no other write can open a convoy in between, and an ended convoy frees what it held.

use std::ops::ControlFlow;

use flotilla_address::Address;
use flotilla_engine_store::deciding::{self, walk, Decide, DecidingLog};
use flotilla_schema::{IndexQuery, Text};
use flotilla_schema_sqlite::{StoreError, Write};
use flotilla_state_machines::{
    machines::convoy::{Convoy, ConvoyLabel, ConvoySpec, HeldBranch},
    LogError, Resource,
};

/// What a launch must hold alone among this home's open convoys.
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

/// A launch refused because an open convoy here holds what it needs alone.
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

    fn decide(&self, write: &mut Write<'_>, home: &str, _: &Resource<Convoy>) -> Result<(), LogError> {
        decide(write, home, self)
    }
}

/// Refuses a launch `rule` names when one of `home`'s open convoys holds what it needs alone.
fn decide(write: &mut Write<'_>, home: &str, rule: &Uniqueness) -> Result<(), LogError> {
    let unread = |error: StoreError| LogError::new(error);
    if let Some(role) = &rule.role {
        if let Some(open) = open_at(write, home, &ConvoySpec::open_by_role(&rule.project, role), |_| true).map_err(unread)? {
            return Err(LogError::new(Held(format!("live convoy {} generation {} already exists", rule.address, open.spec().launch))));
        }
    }
    for branch in &rule.branches {
        let query = ConvoySpec::holding_branch(&branch.repository, &branch.branch);
        let holds = |convoy: &Resource<Convoy>| convoy.spec().branches.iter().any(|held| held.record == *branch);
        if let Some(open) = open_at(write, home, &query, holds).map_err(unread)? {
            let spec = open.spec();
            return Err(LogError::new(Held(if rule.continuation {
                format!(
                    "continuation is held by live convoy {}; release it before continuing",
                    flotilla_state_machines::launch_name(&spec.launch_of, spec.launch)
                )
            } else {
                let role = spec.role.as_deref().unwrap_or_default();
                let project = spec.project.get(flotilla_address::Kind::Project).unwrap_or_default();
                format!("branch `{}` is already held by live convoy {role}@{project}; pass --branch to choose another", branch.branch)
            })));
        }
    }
    for subject in &rule.continues {
        let linked = |convoy: &Resource<Convoy>| convoy.spec().linked().contains(&subject);
        if let Some(open) = open_at(write, home, &ConvoySpec::linked_to(subject), linked).map_err(unread)? {
            return Err(LogError::new(Held(format!(
                "continuation is held by live convoy {}; release it before continuing",
                flotilla_state_machines::launch_name(&open.spec().launch_of, open.spec().launch)
            ))));
        }
    }
    Ok(())
}

/// The first open convoy at `home` in `query`'s rows that `holds`.
fn open_at(
    write: &mut Write<'_>,
    home: &str,
    query: &IndexQuery<ConvoySpec>,
    holds: impl Fn(&Resource<Convoy>) -> bool,
) -> Result<Option<Resource<Convoy>>, StoreError> {
    let mut found = None;
    walk(write, home, query, |convoy: Resource<Convoy>| {
        if convoy.label() == ConvoyLabel::Open && holds(&convoy) {
            found = Some(convoy);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })?;
    Ok(found)
}
