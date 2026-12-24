//! A rule this home decides inside a create's write, armed for that one create.
//!
//! A caller arms a rule under the key its create will carry, then creates through the
//! [`DecidingLog`]; the create runs the rule in its own transaction, so no other write lands
//! between the rule's reads and the record it admits. A create with no rule armed is plain.

use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_schema::{Cbor, IndexQuery, Kind, KindSpec, Labelled, StateData, Timestamp};
use flotilla_schema_sqlite::{ChangeId, StoreError, Write};
use flotilla_state_machines::{
    EdgeEventOf, EdgePayload, InputRead, Label, Log, LogError, Machine, Resource, StoredState, StoredWrite, Version,
};

use crate::{
    unreadable::{kept, Kept},
    StoreLog,
};

/// A rule a create of `M` is armed with, decided in that create's write.
pub trait Decide<M: Machine>: Clone + Send + Sync {
    /// What a create is armed under.
    type Key: Ord + Clone + Send;

    /// The key of a create of `resource`, at reserved launch number `n` when it was reserved.
    fn key(resource: &Resource<M>, n: Option<u64>) -> Option<Self::Key>;

    /// Refuses `resource`'s create at `home`, reading through `write`.
    fn decide(&self, write: &mut Write<'_>, home: &str, resource: &Resource<M>) -> Result<(), LogError>;

    /// Writes what commits with a reserved launch's create, in its transaction and `change`, once
    /// it is inserted: a refusal commits neither. Nothing, unless the rule carries such writes.
    fn also(&self, write: &mut Write<'_>, change: ChangeId) -> Result<(), LogError> {
        let _ = (write, change);
        Ok(())
    }
}

type Armory<M, R> = Arc<Mutex<BTreeMap<<R as Decide<M>>::Key, R>>>;

/// The store's log of `M`, each armed create decided by its rule `R`.
pub struct DecidingLog<M: Machine, R: Decide<M>> {
    log: StoreLog,
    rules: Armory<M, R>,
}

/// Arms a rule for one create.
pub struct Rules<M: Machine, R: Decide<M>>(Armory<M, R>);

impl<M: Machine, R: Decide<M>> Clone for Rules<M, R> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<M: Machine, R: Decide<M>> Rules<M, R> {
    pub fn arm(&self, key: R::Key, rule: R) -> Armed<'_, M, R> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(key.clone(), rule);
        Armed { rules: self, key }
    }
}

/// A rule armed for one create, disarmed once that create returns.
pub struct Armed<'a, M: Machine, R: Decide<M>> {
    rules: &'a Rules<M, R>,
    key: R::Key,
}

impl<M: Machine, R: Decide<M>> Drop for Armed<'_, M, R> {
    fn drop(&mut self) {
        self.rules.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
    }
}

impl<M: Machine, R: Decide<M>> DecidingLog<M, R> {
    pub fn new(log: StoreLog) -> (Self, Rules<M, R>) {
        let rules = Arc::default();
        (Self { log, rules: Arc::clone(&rules) }, Rules(rules))
    }

    /// The log this one decides over.
    pub fn log(&self) -> &StoreLog {
        &self.log
    }

    fn rule(&self, resource: &Resource<M>, n: Option<u64>) -> Option<R> {
        let key = R::key(resource, n)?;
        self.rules.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned()
    }
}

impl<M, R> Log<M> for DecidingLog<M, R>
where
    M: Machine,
    M::Spec: KindSpec<State = M::State>,
    M::State: StateData + Labelled<Label = Label<M>>,
    M::Write: StoredWrite<Resource<M>>,
    EdgePayload<M::Edge>: Cbor,
    M::Edge: Cbor,
    Resource<M>: Send + Sync,
    R: Decide<M>,
{
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError> {
        Log::<M>::get(&self.log, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError> {
        Log::<M>::newest_launch(&self.log, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<M>>>, LogError> {
        Log::<M>::resources(&self.log)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<M>, reads: &[InputRead]) -> Result<Version, LogError> {
        Log::<M>::create(&self.log, writer, at, resource, reads)
    }

    fn create_resource(&self, writer: &str, at: Timestamp, resource: Resource<M>, reads: &[InputRead]) -> Result<Resource<M>, LogError> {
        let Some(rule) = self.rule(&resource, None) else {
            return Log::<M>::create_resource(&self.log, writer, at, resource, reads);
        };
        let (home, armed) = (self.log.home().to_owned(), resource.clone());
        self.log.create_resource_and(writer, at, resource, reads, |write| rule.decide(write, &home, &armed))
    }

    fn reserve(&self, writer: &str, at: Timestamp) -> Result<u64, LogError> {
        Log::<M>::reserve(&self.log, writer, at)
    }

    fn create_reserved(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<M>,
        n: u64,
        reads: &[InputRead],
    ) -> Result<Resource<M>, LogError> {
        let Some(rule) = self.rule(&resource, Some(n)) else {
            return Log::<M>::create_reserved(&self.log, writer, at, resource, n, reads);
        };
        let (home, armed) = (self.log.home().to_owned(), resource.clone());
        self.log.create_reserved_and(
            writer,
            at,
            resource,
            n,
            reads,
            |write| rule.decide(write, &home, &armed),
            |write, change| rule.also(write, change),
        )
    }

    fn edge(&self, writer: &str, previous: &StoredState<M>, next: &Resource<M>, event: &EdgeEventOf<M>) -> Result<Version, LogError> {
        Log::<M>::edge(&self.log, writer, previous, next, event)
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<M>,
        next: &Resource<M>,
        event: &EdgeEventOf<M>,
        writes: &[M::Write],
    ) -> Result<Version, LogError> {
        Log::<M>::edge_with_writes(&self.log, writer, previous, next, event, writes)
    }
}

/// Visits `home`'s records in `query`'s rows, in index order, until `visit` breaks. One this build
/// cannot decode refuses the walk.
pub fn walk<S, M>(
    write: &mut Write<'_>,
    home: &str,
    query: &IndexQuery<S>,
    mut visit: impl FnMut(Resource<M>) -> ControlFlow<()>,
) -> Result<(), StoreError>
where
    M: Machine,
    Resource<M>: Kind,
{
    let mut refused = None;
    walk_every(write, query, |kept| match kept {
        Kept::Read(loaded) if loaded.home == home => visit(loaded.value),
        Kept::Unreadable(held) if held.identity.home == home => {
            refused = Some(held.error());
            ControlFlow::Break(())
        }
        _ => ControlFlow::Continue(()),
    })?;
    refused.map_or(Ok(()), Err)
}

/// Visits every home's records in `query`'s rows, in index order, until `visit` breaks; one this
/// build cannot decode is visited as its rows.
pub fn walk_every<S, M>(
    write: &mut Write<'_>,
    query: &IndexQuery<S>,
    mut visit: impl FnMut(Kept<Resource<M>>) -> ControlFlow<()>,
) -> Result<(), StoreError>
where
    M: Machine,
    Resource<M>: Kind,
{
    let mut after = None;
    loop {
        let page = write.page(query, after.as_ref(), 64)?;
        for id in page.ids {
            let Some(kept) = kept::<Resource<M>>(write, id)? else { continue };
            if visit(kept).is_break() {
                return Ok(());
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(()),
        }
    }
}
