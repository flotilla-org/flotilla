//! One kind's engine records as a reader outside the generic read surface takes them: keyed reads
//! and writes ([`KindKeyed`]), declared queries and watches ([`KindQueried`]) and, only where the
//! composition root hands it over, whole-kind listing ([`KindListed`]). A controller is given keyed
//! and queried ports alone, so it cannot list a kind.

use std::collections::BTreeMap;

use flotilla_resources::{
    engine_records::{Change, PatchStatus},
    unreadable::UnreadableRecord,
};
use futures::stream::BoxStream;

use flotilla_resources::{InputMeta, ObjectMeta, ReadResourceObject, ReadWatchEvent, Resource, ResourceError, ResourceObject};

use crate::StoreQuery;

/// Has a watch read every change committed so far; resolves once it has, or once the watch ends.
pub type CatchUp = std::sync::Arc<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

/// An engine port serving one or more kinds: the port of each, for the daemon's generic read
/// surface.
pub trait ServesKinds: Send + Sync {
    fn kind_ports(self: std::sync::Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort>;
}

/// One kind's records read and written by name.
#[async_trait::async_trait]
pub trait KindKeyed<R: Resource>: Send + Sync {
    /// Record `name` as a get reads it: a definition as the homes declaring it resolve it, any
    /// other kind's this home's own.
    async fn get(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError>;

    /// Record `name` as a read including other homes' finds it, with its provenance.
    async fn get_read(&self, namespace: &str, name: &str) -> Result<ReadResourceObject<R>, ResourceError>;

    /// Every visible copy of `name`: a definition's one resolved read, any other kind every home's.
    async fn get_all(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// The kind's records held here, at any home, that this build cannot decode. A listing or a
    /// query leaves them out (a convoy's shows it, as the view that says why), and a read by name
    /// is refused: one that decides on what a listing or
    /// a query does not hold reads this first ([`flotilla_resources::unreadable::none`]).
    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, ResourceError>;

    /// Writes `spec` under `meta` at this home: a record another home holds is that home's to
    /// write.
    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError>;

    /// Writes record `meta.name` at this home; a conflict when this home already holds one.
    async fn create(&self, namespace: &str, meta: &InputMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError>;

    /// Writes `spec` over this home's record `meta.name` while it is still at `resource_version`;
    /// a conflict when another write came first.
    async fn update(
        &self,
        namespace: &str,
        meta: &InputMeta,
        resource_version: &str,
        spec: R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError>;

    /// Replaces this home's record `name`'s status with `status`.
    async fn replace_status(&self, namespace: &str, name: &str, status: &R::Status) -> Result<ResourceObject<R>, ResourceError>;

    /// Writes `status` over this home's record `name` while it is still at `resource_version`;
    /// a conflict when another write came first.
    async fn set_status(
        &self,
        namespace: &str,
        name: &str,
        resource_version: &str,
        status: &R::Status,
    ) -> Result<ResourceObject<R>, ResourceError>;

    /// `patch` applied to this home's record `name`'s status by its port, in the port's own order
    /// of writes; whether it wrote. `None` when the port keeps no such order, and the status is
    /// read and written back instead.
    async fn port_patch_status(
        &self,
        namespace: &str,
        name: &str,
        patch: &PatchStatus<'_, R::Status>,
    ) -> Option<Result<bool, ResourceError>>;

    /// Deletes this home's record `name`, returning it as it read.
    async fn delete(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError>;

    /// One item each time the kind's records may have changed.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, ResourceError>;
}

/// One kind's records selected by a declared query or followed by a watch, as well as by name.
#[async_trait::async_trait]
pub trait KindQueried<R: Resource>: KindKeyed<R> {
    /// Each change to the records [`KindListed::listed`] reads, from now: the watch holds its place
    /// in the homes' logs and no record. [`ResourceError::WatchExpired`] says changes were missed: the
    /// watcher reads the present state, and the changes follow on from there.
    async fn watch(&self, namespace: &str) -> Result<BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, ResourceError>;

    /// [`Self::watch`], with a [`CatchUp`] that has it read every change committed before the call
    /// into its queued events. The catch-up resolves only while the watch is being read.
    async fn watch_caught(
        &self,
        namespace: &str,
    ) -> Result<(BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, CatchUp), ResourceError>;

    /// What happened to each record, from now, as its home's log says it: a watch for a reader that
    /// reads the records it cares about itself. No record is read for it.
    /// [`ResourceError::WatchExpired`] says changes were missed: any record may have changed.
    async fn record_changes(&self, namespace: &str) -> Result<BoxStream<'static, Result<Change, ResourceError>>, ResourceError>;

    /// The reads `query` selects, through the port's index where its keys cover the query.
    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// Where a reading of the kind's records now stands: it moves whenever a record does.
    async fn position(&self) -> Result<String, ResourceError>;

    /// The newest record at any home whose labels hold `labels`, a retired one included where the
    /// port holds one; none where the port reads no records so.
    async fn newest_labelled(
        &self,
        namespace: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<Option<ReadResourceObject<R>>, ResourceError>;
}

/// One kind's records read whole, as well as by name: for operator reads, never for a controller.
#[async_trait::async_trait]
pub trait KindListed<R: Resource>: KindQueried<R> {
    /// This home's own records: no built-in and no other home's.
    async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError>;

    /// The reads a listing including other homes' holds: a definition once per name, any other
    /// kind every home's copy.
    async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// One record of each name, as the port resolves the homes holding it, with the built-ins.
    async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// Every home's copy of every record, with the built-ins.
    async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// A definition kind's records, one per name as the homes declaring them resolve it, with the
    /// built-ins.
    async fn definitions(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError> {
        Ok(self.resolved(namespace).await?.into_iter().map(|read| read.object).collect())
    }
}

/// The metadata a write gives its record; labels and annotations left out keep the record's own.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ApplyMeta {
    pub name: String,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub annotations: Option<BTreeMap<String, String>>,
}

impl ApplyMeta {
    /// `name`, keeping a record's labels and annotations.
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into(), ..Self::default() }
    }

    /// `meta`'s name, labels and annotations.
    pub fn of(meta: &InputMeta) -> Self {
        Self { name: meta.name.clone(), namespace: None, labels: Some(meta.labels.clone()), annotations: Some(meta.annotations.clone()) }
    }

    pub fn for_create(&self) -> InputMeta {
        InputMeta::builder()
            .name(self.name.clone())
            .labels(self.labels.clone().unwrap_or_default())
            .annotations(self.annotations.clone().unwrap_or_default())
            .build()
    }

    pub fn for_update(&self, existing: &ObjectMeta) -> InputMeta {
        InputMeta::builder()
            .name(self.name.clone())
            .labels(self.labels.clone().unwrap_or_else(|| existing.labels.clone()))
            .annotations(self.annotations.clone().unwrap_or_else(|| existing.annotations.clone()))
            .build()
    }
}

impl From<&InputMeta> for ApplyMeta {
    fn from(meta: &InputMeta) -> Self {
        Self::of(meta)
    }
}
