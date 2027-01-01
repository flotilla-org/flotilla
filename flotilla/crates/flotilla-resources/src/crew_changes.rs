//! What changes a vessel's or a crew session's reading: each change to a record that
//! [`crate::vessel_reads`] or [`crate::crew_sessions`] joins, as the vessel, session or convoy it
//! changes the reading of. A reader told of one reads it again; nothing is kept here.

use std::{collections::BTreeSet, sync::Arc};

use futures::{stream::BoxStream, StreamExt};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    checkout_records::{CheckoutHolder, Launches},
    crew_sessions,
    lifecycle_reads::{LifecycleReads, RecordChange, TerminalsOnly},
    terminal_records::launched,
};

/// A vessel or session that may read differently.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CrewChange {
    /// Any vessel of this convoy may: its own record changed, or a checkout held for it.
    Convoy(String),
    /// This vessel launch may, of this convoy, where the launch is still held.
    Vessel { vessel: String, convoy: Option<String> },
    /// This session may, and the vessel launch it is held for, of this convoy.
    Session { session: String, vessel: Option<String>, convoy: Option<String> },
    /// What this home observes of this session in memory may: its terminal's screen, or the turns
    /// offered it. No record changed, so its vessel and its convoy read as they did.
    Observed { session: String, vessel: Option<String>, convoy: Option<String> },
    /// Any may.
    Every,
}

impl CrewChange {
    /// The convoy it is about, where it names one.
    pub fn convoy(&self) -> Option<&str> {
        match self {
            Self::Convoy(convoy) => Some(convoy),
            Self::Vessel { convoy, .. } | Self::Session { convoy, .. } | Self::Observed { convoy, .. } => convoy.as_deref(),
            Self::Every => None,
        }
    }

    /// The vessel launch it is about, where it names one.
    pub fn vessel(&self) -> Option<&str> {
        match self {
            Self::Vessel { vessel, .. } => Some(vessel),
            Self::Session { vessel, .. } | Self::Observed { vessel, .. } => vessel.as_deref(),
            Self::Convoy(_) | Self::Every => None,
        }
    }
}

/// The changes from now on. A record set `reads` does not serve tells none.
pub fn changes(reads: Arc<dyn LifecycleReads>) -> BoxStream<'static, CrewChange> {
    let mut sources = vec![recorded_changes(Arc::clone(&reads))];
    // What is observed of a session, in memory: its terminal's screen, and the turns offered it.
    if let Ok(terminals) = reads.terminals(TerminalsOnly::CREW_SESSIONS) {
        sources.push(names(terminals.observations().subscribe(), Arc::clone(&reads), observed));
    }
    if let Ok(deliveries) = reads.deliveries() {
        sources.push(names(deliveries.subscribe(), Arc::clone(&reads), observed));
    }
    futures::stream::select_all(sources).boxed()
}

/// Those of [`changes`] a record's change makes, for a reader of nothing that is only observed: no
/// terminal's screen wakes it.
pub fn recorded_changes(reads: Arc<dyn LifecycleReads>) -> BoxStream<'static, CrewChange> {
    let mut sources: Vec<BoxStream<'static, CrewChange>> = Vec::new();
    if let Ok(vessels) = reads.vessels() {
        sources.push(records(vessels.changes(), Arc::clone(&reads), |reads, name| Ok(vec![vessel(reads, name)?])));
    }
    if let Ok(sessions) = crew_sessions::changes(reads.as_ref()) {
        let reads = Arc::clone(&reads);
        sources.push(sessions.flat_map(move |change| futures::stream::iter(recorded(reads.as_ref(), change, session))).boxed());
    }
    if let Ok(environments) = reads.environments() {
        sources.push(records(environments.changes(), Arc::clone(&reads), environment));
    }
    if let Ok(checkouts) = reads.checkouts() {
        sources.push(records(checkouts.changes(), Arc::clone(&reads), |reads, name| {
            let holder = reads.checkouts()?.launches(Launches::Named { name, home: None })?.pop().and_then(|launch| launch.holder);
            Ok(match holder {
                Some(CheckoutHolder::Convoy { name, .. }) => vec![CrewChange::Convoy(name)],
                _ => Vec::new(),
            })
        }));
    }
    if let Ok(convoys) = reads.convoys() {
        let convoy = |_: &dyn LifecycleReads, name: &str| Ok(vec![CrewChange::Convoy(name.to_owned())]);
        sources.push(records(convoys.changes(), Arc::clone(&reads), convoy));
        sources.push(names(convoys.memory().subscribe(), Arc::clone(&reads), convoy));
    }
    futures::stream::select_all(sources).boxed()
}

fn vessel(reads: &dyn LifecycleReads, name: &str) -> Result<CrewChange, String> {
    let convoy = reads.vessels()?.convoy_of(name)?;
    Ok(CrewChange::Vessel { vessel: name.to_owned(), convoy })
}

fn session(reads: &dyn LifecycleReads, launch: &str) -> Result<Vec<CrewChange>, String> {
    let session = launched(launch).to_owned();
    // A session's name is of one vessel launch at every home holding it.
    let vessels = crew_sessions::vessels_of(reads, launch)?;
    if vessels.is_empty() {
        return Ok(vec![CrewChange::Session { session, vessel: None, convoy: None }]);
    }
    vessels
        .into_iter()
        .map(|vessel| {
            let convoy = reads.vessels()?.convoy_of(&vessel)?;
            Ok(CrewChange::Session { session: session.clone(), vessel: Some(vessel), convoy })
        })
        .collect()
}

fn observed(reads: &dyn LifecycleReads, launch: &str) -> Result<Vec<CrewChange>, String> {
    let of = |change| match change {
        CrewChange::Session { session, vessel, convoy } => CrewChange::Observed { session, vessel, convoy },
        other => other,
    };
    Ok(session(reads, launch)?.into_iter().map(of).collect())
}

/// An environment's change: of the vessel it is held for, and of every session in it.
fn environment(reads: &dyn LifecycleReads, name: &str) -> Result<Vec<CrewChange>, String> {
    let held_for = reads.environments()?.vessel_of(name)?;
    let mut changed: BTreeSet<CrewChange> = held_for.map(|name| vessel(reads, &name)).transpose()?.into_iter().collect();
    for launch in crew_sessions::launches_in(reads, name)? {
        changed.extend(session(reads, launch.name())?);
    }
    Ok(changed.into_iter().collect())
}

type Told = fn(&dyn LifecycleReads, &str) -> Result<Vec<CrewChange>, String>;

fn records(changes: broadcast::Receiver<RecordChange>, reads: Arc<dyn LifecycleReads>, told: Told) -> BoxStream<'static, CrewChange> {
    followed(changes, move |change| recorded(reads.as_ref(), change, told))
}

fn recorded(reads: &dyn LifecycleReads, change: RecordChange, told: Told) -> Vec<CrewChange> {
    match change {
        RecordChange::Changed { name, .. } => read(reads, &name, told),
        RecordChange::Rescanned => vec![CrewChange::Every],
    }
}

fn names(changes: broadcast::Receiver<String>, reads: Arc<dyn LifecycleReads>, told: Told) -> BoxStream<'static, CrewChange> {
    followed(changes, move |name| read(reads.as_ref(), &name, told))
}

/// What `name`'s change changes; anything, where that cannot be read.
fn read(reads: &dyn LifecycleReads, name: &str, told: Told) -> Vec<CrewChange> {
    told(reads, name).unwrap_or_else(|error| {
        tracing::debug!(record = name, %error, "whose reading a record changed is unknown");
        vec![CrewChange::Every]
    })
}

/// Each of `changes` as `told` tells it, and everything after any were missed.
fn followed<T: Clone + Send + 'static>(
    changes: broadcast::Receiver<T>,
    told: impl Fn(T) -> Vec<CrewChange> + Send + 'static,
) -> BoxStream<'static, CrewChange> {
    futures::stream::unfold((changes, told), |(mut changes, told)| async move {
        let changed = match changes.recv().await {
            Ok(change) => told(change),
            Err(RecvError::Lagged(_)) => vec![CrewChange::Every],
            Err(RecvError::Closed) => return None,
        };
        Some((futures::stream::iter(changed), (changes, told)))
    })
    .flatten()
    .boxed()
}
