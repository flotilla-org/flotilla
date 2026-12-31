//! The daemon's generic resource read surface (#4412 E): list, get and watch of every registered
//! kind over the engine's per-kind ports, and each kind's write path, for the resource API, the
//! CLI's resource verbs, the tables and the Aggregator. Whole-kind reads belong here alone: a
//! controller takes only its kinds' typed ports, never this surface.
//!
//! The composition root installs each kind's engine port ([`ResourceReads::install`]); a kind
//! with no port is refused by name.

mod kind;
mod value;
mod watch;

use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, RwLock, Weak},
};

pub use flotilla_store::kind_ports::ApplyMeta;
pub use kind::{KindReads, BUILTIN_VERSION};
pub use value::{
    object_value, read_object_value, DynamicResourceDelete, DynamicResourceList, DynamicResourceObject, DynamicResourceWatch,
    DynamicWatchRequest,
};
pub use watch::{Fed, FedStream};

use flotilla_resources::{
    engine_records::{Change, KindPort, KindRecords, LogPosition, Since, Stamps},
    unreadable::UnreadableRecord,
    ReadResourceObject, Resource, ResourceError, ResourceObject, WatchStart,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed, KindQueried},
    RegisteredKindVisitor, StoreQuery, REGISTERED_RESOURCE_KINDS,
};
use serde_json::Value;

/// What the surface serves: the one namespace the engine's records are in, and each kind's port.
pub(crate) struct Serving {
    namespace: RwLock<Option<String>>,
    /// Held while a write that the project hierarchy turns on is admitted.
    pub(crate) hierarchy: tokio::sync::Mutex<()>,
    kinds: RwLock<BTreeMap<&'static str, Installed>>,
    /// How far the views the installed ports answer from have reached.
    reached: std::sync::OnceLock<Arc<dyn flotilla_resources::reached::Reached>>,
}

struct Installed {
    typed: Arc<dyn Any + Send + Sync>,
    dynamic: Arc<dyn DynamicKind>,
}

impl Serving {
    pub(crate) fn namespace(&self) -> Option<String> {
        self.namespace.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub(crate) fn kind<R: Resource>(&self) -> Option<KindReads<R>> {
        let kinds = self.kinds.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        kinds.get(R::API_PATHS.kind).and_then(|installed| installed.typed.downcast_ref::<KindReads<R>>()).cloned()
    }

    fn dynamic(&self, requested: &str) -> Result<Arc<dyn DynamicKind>, ResourceError> {
        let kind = flotilla_store::canonical_resource_kind(requested)?;
        let kinds = self.kinds.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        kinds
            .get(kind)
            .map(|installed| Arc::clone(&installed.dynamic))
            .ok_or_else(|| ResourceError::other(format!("the engine's {kind} records are not composed on this daemon")))
    }
}

/// The surface: cloned freely, every clone the same.
#[derive(Clone)]
pub struct ResourceReads {
    serving: Arc<Serving>,
}

impl Default for ResourceReads {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ResourceReads {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ResourceReads").field("namespace", &self.serving.namespace()).finish_non_exhaustive()
    }
}

impl ResourceReads {
    pub fn new() -> Self {
        Self {
            serving: Arc::new(Serving {
                namespace: RwLock::new(None),
                hierarchy: tokio::sync::Mutex::new(()),
                kinds: RwLock::new(BTreeMap::new()),
                reached: std::sync::OnceLock::new(),
            }),
        }
    }

    /// `requested`, or the namespace the surface serves when none is requested: the engine's
    /// records are all in it. A surface serving none stamps no namespace.
    pub fn in_namespace(&self, requested: Option<&str>) -> String {
        requested.map(str::to_owned).or_else(|| self.serving.namespace()).unwrap_or_default()
    }

    /// Serves the engine's records in `namespace` alone: every other holds only the built-ins.
    pub fn serve_in(&self, namespace: &str) {
        *self.serving.namespace.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(namespace.to_owned());
    }

    /// Installs `R`'s engine port, replacing one installed before.
    pub fn install<R: Resource>(&self, records: Arc<dyn KindRecords<R>>) {
        let reads = KindReads::<R> { records, serving: Arc::downgrade(&self.serving) };
        let installed = Installed { typed: Arc::new(reads.clone()), dynamic: Arc::new(reads) };
        self.serving.kinds.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(R::API_PATHS.kind, installed);
    }

    /// Installs the port `port` carries as its own kind's; refused for a kind the surface does
    /// not register.
    pub fn install_port(&self, port: &KindPort) -> Result<(), ResourceError> {
        struct Install<'a> {
            reads: &'a ResourceReads,
            port: &'a KindPort,
            installed: bool,
        }
        impl RegisteredKindVisitor for Install<'_> {
            fn visit<R: Resource>(&mut self) {
                if self.installed || self.port.kind() != R::API_PATHS.kind {
                    return;
                }
                if let Some(typed) = self.port.typed::<R>() {
                    self.reads.install::<R>(typed);
                    self.installed = true;
                }
            }
        }
        let mut install = Install { reads: self, port, installed: false };
        flotilla_store::visit_registered_kinds(&mut install);
        match install.installed {
            true => Ok(()),
            false => Err(ResourceError::invalid(format!("{} is not a kind the resource surface serves", port.kind()))),
        }
    }

    /// Installs how far the views the ports answer from have reached; a surface takes one.
    pub fn install_reached(&self, reached: Arc<dyn flotilla_resources::reached::Reached>) -> Result<(), ResourceError> {
        self.serving.reached.set(reached).map_err(|_| ResourceError::other("the surface's views are already installed"))
    }

    /// How far the views this surface's reads are answered from have reached, resolved at each
    /// call as [`Self::keyed`]'s ports are.
    pub fn reached(&self) -> Arc<dyn flotilla_resources::reached::Reached> {
        Arc::new(LateReached(Arc::downgrade(&self.serving)))
    }

    /// `R`'s reads, once its port is installed.
    pub fn kind<R: Resource>(&self) -> Option<KindReads<R>> {
        self.serving.kind::<R>()
    }

    /// `R`'s reads, or a refusal naming the kind.
    pub fn of<R: Resource>(&self) -> Result<KindReads<R>, ResourceError> {
        self.kind::<R>()
            .ok_or_else(|| ResourceError::other(format!("the engine's {} records are not composed on this daemon", R::API_PATHS.kind)))
    }

    /// `R`'s keyed reads and writes, resolved at each call: a port installed after the handle is
    /// taken serves it, and a kind with no port is refused by name. The handle holds the surface
    /// weakly, as its kinds' reads do, so a port holding one keeps no surface alive.
    pub fn keyed<R: Resource>(&self) -> Arc<dyn KindKeyed<R>> {
        Arc::new(Late::<R> { serving: Arc::downgrade(&self.serving), _kind: std::marker::PhantomData })
    }

    /// `R`'s declared queries and watches, resolved at each call as [`Self::keyed`]'s are: what a
    /// controller selects or follows beyond a name, without listing the kind.
    pub fn queried<R: Resource>(&self) -> Arc<dyn KindQueried<R>> {
        Arc::new(Late::<R> { serving: Arc::downgrade(&self.serving), _kind: std::marker::PhantomData })
    }

    /// `R`'s whole-kind reads, resolved at each call as [`Self::keyed`]'s are: for the operator
    /// reads the composition root hands them to, never a controller.
    pub fn listed<R: Resource>(&self) -> Arc<dyn KindListed<R>> {
        Arc::new(Late::<R> { serving: Arc::downgrade(&self.serving), _kind: std::marker::PhantomData })
    }

    /// The namespace holding any record of each kind, by its plural; a kind with none, or whose
    /// port holds no resources, is in no namespace.
    pub async fn namespaces(&self) -> Result<BTreeMap<String, Vec<String>>, ResourceError> {
        let mut inventory = BTreeMap::new();
        let Some(namespace) = self.serving.namespace() else { return Ok(inventory) };
        for registered in REGISTERED_RESOURCE_KINDS {
            let Ok(kind) = self.serving.dynamic(registered.kind) else { continue };
            let held = kind
                .holds_any(&namespace)
                .await
                .map_err(|error| ResourceError::other(format!("namespaces of {}: {error}", registered.kind)))?;
            inventory.insert(registered.plural.to_owned(), if held { vec![namespace.clone()] } else { Vec::new() });
        }
        Ok(inventory)
    }

    /// The stored kinds whose log entries can change `kind`'s records; `None` for a kind with no port.
    pub fn codes(&self, kind: &str) -> Option<Vec<flotilla_resources::engine_records::KindCode>> {
        self.serving.dynamic(kind).ok().map(|kind| kind.codes())
    }

    /// How many times `kind`'s records changed outside the log since this home started; `None`
    /// where every change is in the log.
    pub fn unlogged_changes(&self, kind: &str) -> Option<u64> {
        self.serving.dynamic(kind).ok().and_then(|kind| kind.unlogged_changes())
    }

    pub async fn position(&self, kind: &str) -> Result<String, ResourceError> {
        self.serving.dynamic(kind)?.position().await
    }

    /// This home's own records of `kind` in `namespace`.
    pub async fn list(&self, namespace: &str, kind: &str) -> Result<DynamicResourceList, ResourceError> {
        self.serving.dynamic(kind)?.list(namespace).await
    }

    /// The records of `kind` every home holds: a definition once per name, any other every copy.
    pub async fn list_including_replicas(&self, namespace: &str, kind: &str) -> Result<DynamicResourceList, ResourceError> {
        self.serving.dynamic(kind)?.list_including_replicas(namespace).await
    }

    /// Every home's copy of every record of `kind`.
    pub async fn list_replica_sources(&self, namespace: &str, kind: &str) -> Result<DynamicResourceList, ResourceError> {
        self.serving.dynamic(kind)?.list_sources(namespace).await
    }

    pub async fn get(&self, namespace: &str, kind: &str, name: &str) -> Result<DynamicResourceObject, ResourceError> {
        self.serving.dynamic(kind)?.get(namespace, name).await
    }

    pub async fn get_including_replicas(&self, namespace: &str, kind: &str, name: &str) -> Result<DynamicResourceObject, ResourceError> {
        // A kind the resource API no longer serves (#5086) holds no record on it: a command's
        // lookup of the record's home finds none, and the verb itself refuses the kind, naming
        // its table, as its list and its cursor do.
        if flotilla_store::retired_resource_kind(kind).is_some() {
            return Err(ResourceError::NotFound { name: format!("{kind}/{namespace}/{name}") });
        }
        self.serving.dynamic(kind)?.get_read(namespace, name).await
    }

    /// Every visible copy of record `name`.
    pub async fn get_all_provenances(&self, namespace: &str, kind: &str, name: &str) -> Result<DynamicResourceList, ResourceError> {
        self.serving.dynamic(kind)?.get_all(namespace, name).await
    }

    /// The records of `kind` `query` selects, as a list document.
    pub async fn query(&self, namespace: &str, kind: &str, query: &StoreQuery) -> Result<Value, ResourceError> {
        self.serving.dynamic(kind)?.query(namespace, query).await
    }

    pub async fn watch(&self, namespace: &str, kind: &str, request: DynamicWatchRequest) -> Result<DynamicResourceWatch, ResourceError> {
        self.serving.dynamic(kind)?.watch(namespace, request).await
    }

    /// Where a reading of `kind`'s records now stands in each home's log, for
    /// [`ResourceReads::changed_since`].
    pub async fn log_position(&self, kind: &str) -> Result<LogPosition, ResourceError> {
        self.serving.dynamic(kind)?.log_position().await
    }

    /// What happened to each record of `kind` since `position`.
    pub async fn changed_since(&self, kind: &str, position: &LogPosition) -> Result<Since, ResourceError> {
        self.serving.dynamic(kind)?.changed_since(position).await
    }

    /// Whether `kind`'s records read back the stamps their appliers give them.
    pub fn stamps(&self, kind: &str) -> Result<Stamps, ResourceError> {
        Ok(self.serving.dynamic(kind)?.stamps())
    }

    /// Ticks once a record of `kind` may have changed.
    pub async fn ticks(&self, kind: &str) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        self.serving.dynamic(kind)?.ticks().await
    }

    /// Writes `document` through its kind's write path.
    pub async fn apply(&self, default_namespace: &str, document: Value) -> Result<DynamicResourceObject, ResourceError> {
        #[derive(serde::Deserialize)]
        struct Document {
            kind: String,
            metadata: ApplyMeta,
            spec: Value,
        }
        let document: Document =
            serde_json::from_value(document).map_err(|error| ResourceError::decode(format!("decode resource document: {error}")))?;
        let namespace = document.metadata.namespace.clone().unwrap_or_else(|| default_namespace.to_owned());
        self.serving.dynamic(&document.kind)?.apply(&namespace, document.metadata, document.spec).await
    }

    pub async fn patch_status(
        &self,
        namespace: &str,
        kind: &str,
        name: &str,
        status: Value,
    ) -> Result<DynamicResourceObject, ResourceError> {
        self.serving.dynamic(kind)?.patch_status(namespace, name, status).await
    }

    /// Refuses collecting another home's copy of record `name`: the engine holds one record at
    /// its home and follows it everywhere else, so it is deleted at its home; not found where
    /// that home holds none.
    pub async fn collect_replica(
        &self,
        namespace: &str,
        kind: &str,
        name: &str,
        origin_root: &flotilla_protocol::NodeId,
    ) -> Result<DynamicResourceObject, ResourceError> {
        self.serving.dynamic(kind)?.collect_replica(namespace, name, origin_root).await
    }

    pub async fn delete(&self, namespace: &str, kind: &str, name: &str) -> Result<DynamicResourceDelete, ResourceError> {
        self.serving.dynamic(kind)?.delete(namespace, name).await
    }
}

/// `R`'s port as the surface serves it at each call.
struct Late<R: Resource> {
    serving: Weak<Serving>,
    _kind: std::marker::PhantomData<fn() -> R>,
}

impl<R: Resource> Late<R> {
    fn kind(&self) -> Result<KindReads<R>, ResourceError> {
        self.serving
            .upgrade()
            .ok_or_else(|| ResourceError::other("the read surface is gone"))?
            .kind::<R>()
            .ok_or_else(|| ResourceError::other(format!("the engine's {} records are not composed on this daemon", R::API_PATHS.kind)))
    }
}

#[async_trait::async_trait]
impl<R: Resource> KindKeyed<R> for Late<R> {
    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, ResourceError> {
        self.kind()?.unreadable().await
    }

    async fn get(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.get(namespace, name).await
    }

    async fn get_read(&self, namespace: &str, name: &str) -> Result<ReadResourceObject<R>, ResourceError> {
        self.kind()?.get_read(namespace, name).await
    }

    async fn get_all(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.get_all(namespace, name).await
    }

    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.apply(namespace, meta, spec).await
    }

    async fn create(
        &self,
        namespace: &str,
        meta: &flotilla_resources::InputMeta,
        spec: R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.create(namespace, meta, spec).await
    }

    async fn update(
        &self,
        namespace: &str,
        meta: &flotilla_resources::InputMeta,
        resource_version: &str,
        spec: R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.update(namespace, meta, resource_version, spec).await
    }

    async fn replace_status(&self, namespace: &str, name: &str, status: &R::Status) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.replace_status(namespace, name, status).await
    }

    async fn set_status(
        &self,
        namespace: &str,
        name: &str,
        resource_version: &str,
        status: &R::Status,
    ) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.set_status(namespace, name, resource_version, status).await
    }

    async fn port_patch_status(
        &self,
        namespace: &str,
        name: &str,
        patch: &flotilla_resources::engine_records::PatchStatus<'_, R::Status>,
    ) -> Option<Result<bool, ResourceError>> {
        match self.kind() {
            Ok(kind) => KindKeyed::port_patch_status(&kind, namespace, name, patch).await,
            Err(error) => Some(Err(error)),
        }
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        self.kind()?.delete(namespace, name).await
    }

    async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        KindKeyed::changes(&self.kind()?).await
    }
}

#[async_trait::async_trait]
impl<R: Resource> KindQueried<R> for Late<R> {
    async fn watch(
        &self,
        namespace: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<flotilla_resources::ReadWatchEvent<R>, ResourceError>>, ResourceError> {
        self.kind()?.watch(namespace).await
    }

    async fn watch_caught(
        &self,
        namespace: &str,
    ) -> Result<
        (
            futures::stream::BoxStream<'static, Result<flotilla_resources::ReadWatchEvent<R>, ResourceError>>,
            flotilla_store::kind_ports::CatchUp,
        ),
        ResourceError,
    > {
        self.kind()?.watch_caught(namespace).await
    }

    async fn record_changes(
        &self,
        namespace: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<Change, ResourceError>>, ResourceError> {
        self.kind()?.record_changes(namespace).await
    }

    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.query(namespace, query).await
    }

    async fn position(&self) -> Result<String, ResourceError> {
        self.kind()?.position().await
    }

    async fn newest_labelled(
        &self,
        namespace: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<Option<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.newest_labelled(namespace, labels).await
    }
}

#[async_trait::async_trait]
impl<R: Resource> KindListed<R> for Late<R> {
    async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError> {
        self.kind()?.local(namespace).await
    }

    async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.listed(namespace).await
    }

    async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.resolved(namespace).await
    }

    async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        self.kind()?.sources(namespace).await
    }
}

/// One kind's reads and writes with its type erased.
#[async_trait::async_trait]
trait DynamicKind: Send + Sync {
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode>;
    fn unlogged_changes(&self) -> Option<u64>;
    fn stamps(&self) -> Stamps;
    async fn holds_any(&self, namespace: &str) -> Result<bool, ResourceError>;
    async fn position(&self) -> Result<String, ResourceError>;
    async fn list(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError>;
    async fn list_including_replicas(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError>;
    async fn list_sources(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError>;
    async fn get(&self, namespace: &str, name: &str) -> Result<DynamicResourceObject, ResourceError>;
    async fn get_read(&self, namespace: &str, name: &str) -> Result<DynamicResourceObject, ResourceError>;
    async fn get_all(&self, namespace: &str, name: &str) -> Result<DynamicResourceList, ResourceError>;
    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Value, ResourceError>;
    async fn watch(&self, namespace: &str, request: DynamicWatchRequest) -> Result<DynamicResourceWatch, ResourceError>;
    async fn log_position(&self) -> Result<LogPosition, ResourceError>;
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, ResourceError>;
    async fn ticks(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError>;
    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: Value) -> Result<DynamicResourceObject, ResourceError>;
    async fn patch_status(&self, namespace: &str, name: &str, status: Value) -> Result<DynamicResourceObject, ResourceError>;
    async fn delete(&self, namespace: &str, name: &str) -> Result<DynamicResourceDelete, ResourceError>;
    async fn collect_replica(
        &self,
        namespace: &str,
        name: &str,
        origin_root: &flotilla_protocol::NodeId,
    ) -> Result<DynamicResourceObject, ResourceError>;
}

#[async_trait::async_trait]
impl<R: Resource> DynamicKind for KindReads<R> {
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        self.records.codes()
    }

    fn unlogged_changes(&self) -> Option<u64> {
        self.records.unlogged_changes()
    }

    fn stamps(&self) -> Stamps {
        self.records.stamps()
    }

    async fn holds_any(&self, namespace: &str) -> Result<bool, ResourceError> {
        self.holds_any(namespace, false).await
    }

    async fn position(&self) -> Result<String, ResourceError> {
        KindReads::position(self).await
    }

    async fn list(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError> {
        let position = KindReads::position(self).await?;
        let local = self.local(namespace).await?;
        value::object_list::<R>(namespace, &local, position)
    }

    async fn list_including_replicas(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError> {
        // Positioned before the read: a resume from it names again any change the read holds.
        let position = KindReads::position(self).await?;
        value::read_list::<R>(namespace, &self.listed(namespace).await?, position)
    }

    async fn list_sources(&self, namespace: &str) -> Result<DynamicResourceList, ResourceError> {
        let position = KindReads::position(self).await?;
        value::read_list::<R>(namespace, &self.sources(namespace).await?, position)
    }

    async fn get(&self, namespace: &str, name: &str) -> Result<DynamicResourceObject, ResourceError> {
        value::object::<R>(namespace, value::object_value(&KindReads::get(self, namespace, name).await?)?)
    }

    async fn get_read(&self, namespace: &str, name: &str) -> Result<DynamicResourceObject, ResourceError> {
        value::object::<R>(namespace, value::read_object_value(&self.get_read(namespace, name).await?)?)
    }

    async fn get_all(&self, namespace: &str, name: &str) -> Result<DynamicResourceList, ResourceError> {
        let position = KindReads::position(self).await?;
        value::read_list::<R>(namespace, &KindReads::get_all(self, namespace, name).await?, position)
    }

    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Value, ResourceError> {
        let position = KindReads::position(self).await?;
        let reads = KindReads::query(self, namespace, query).await?;
        value::query_document::<R>(&reads, position, &self.records.home())
    }

    async fn watch(&self, namespace: &str, request: DynamicWatchRequest) -> Result<DynamicResourceWatch, ResourceError> {
        let DynamicWatchRequest { start, include_replicas, bookmarks } = request;
        let resumed = match &start {
            Some(WatchStart::FromVersion(version) | WatchStart::FromVersionInGeneration { resource_version: version, .. }) => {
                Some(version.clone())
            }
            _ => None,
        };
        let event_value: fn(&flotilla_resources::ReadWatchEvent<R>) -> Result<Value, ResourceError> =
            if include_replicas { value::read_event_value::<R> } else { value::object_event_value::<R> };
        if let Some(version) = resumed {
            let stream = self.follow_from(namespace, &version).await?;
            return Ok(value::watch::<R>(namespace, version, Vec::new(), value::fed_values(stream, bookmarks, event_value)));
        }
        // Followed before the members are read: a change between the two is in the read, the
        // stream or both, and a resume from the position names it again.
        let (position, stream) = self.follow(namespace).await?;
        let initial = match (start, include_replicas) {
            (Some(_), _) => Vec::new(),
            (None, false) => {
                self.local(namespace).await?.iter().map(|object| value::added(value::object_value(object)?)).collect::<Result<_, _>>()?
            }
            (None, true) => {
                self.listed(namespace).await?.iter().map(|read| value::added(value::read_object_value(read)?)).collect::<Result<_, _>>()?
            }
        };
        Ok(value::watch::<R>(namespace, position, initial, value::fed_values(stream, bookmarks, event_value)))
    }

    async fn log_position(&self) -> Result<LogPosition, ResourceError> {
        self.records.position().await.map_err(ResourceError::other)
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, ResourceError> {
        self.records.changed_since(position).await.map_err(ResourceError::other)
    }

    async fn ticks(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        self.records.changes().await.map_err(ResourceError::other)
    }

    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: Value) -> Result<DynamicResourceObject, ResourceError> {
        let spec = serde_json::from_value::<R::Spec>(spec)
            .map_err(|error| ResourceError::decode(format!("decode {} spec: {error}", R::API_PATHS.kind)))?;
        value::object::<R>(namespace, value::object_value(&KindReads::apply(self, namespace, meta, spec).await?)?)
    }

    async fn patch_status(&self, namespace: &str, name: &str, status: Value) -> Result<DynamicResourceObject, ResourceError> {
        value::validate_observation_decisions::<R>(&status)?;
        let status = serde_json::from_value::<R::Status>(status)
            .map_err(|error| ResourceError::decode(format!("decode {} status: {error}", R::API_PATHS.kind)))?;
        value::object::<R>(namespace, value::object_value(&self.replace_status(namespace, name, &status).await?)?)
    }

    async fn collect_replica(
        &self,
        namespace: &str,
        name: &str,
        origin_root: &flotilla_protocol::NodeId,
    ) -> Result<DynamicResourceObject, ResourceError> {
        let held = self.copies(namespace, name).await?.into_iter().any(|copy| {
            matches!(&copy.provenance, flotilla_resources::ResourceProvenance::Replica { origin_root: home, .. } if home == origin_root)
        });
        if !held {
            return Err(ResourceError::not_found(name));
        }
        Err(ResourceError::invalid(format!(
            "{} {name} is held by home {origin_root}; it is deleted at its home, not as a replica here, or, once that \
             home's front door is gone, with every other record of it by `flotilla fleet forget-home {origin_root}`",
            R::API_PATHS.kind
        )))
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<DynamicResourceDelete, ResourceError> {
        let object = KindReads::delete(self, namespace, name).await?;
        Ok(DynamicResourceDelete { object: value::object::<R>(namespace, value::object_value(&object)?)?, already_deleted: false })
    }
}

/// One kind's records in one namespace, as a resident view reads them: every home's copies, then
/// each change to them.
pub struct KindView<R: Resource> {
    kind: KindReads<R>,
    namespace: String,
}

impl<R: Resource> KindReads<R> {
    /// This kind's records in `namespace` as a view source.
    pub fn view(&self, namespace: &str) -> KindView<R> {
        KindView { kind: self.clone(), namespace: namespace.to_owned() }
    }
}

#[async_trait::async_trait]
impl<R: Resource> flotilla_store::ViewSource<R> for KindView<R> {
    async fn list_and_watch(
        &self,
    ) -> Result<
        (
            flotilla_resources::ReadResourceList<R>,
            futures::stream::BoxStream<'static, Result<flotilla_resources::ReadWatchEvent<R>, ResourceError>>,
        ),
        ResourceError,
    > {
        // Followed before the members are read: a change between the two is in both.
        let events = self.kind.watch(&self.namespace).await?;
        let items = self.kind.listed(&self.namespace).await?;
        Ok((flotilla_resources::ReadResourceList { items }, events))
    }
}

/// [`ResourceReads::reached`]'s handle.
struct LateReached(std::sync::Weak<Serving>);

#[async_trait::async_trait]
impl flotilla_resources::reached::Reached for LateReached {
    async fn at_least(&self, tokens: &flotilla_schema::Tokens) {
        // A surface with no views installed answers no read, so it has nothing to wait for.
        let Some(reached) = self.0.upgrade().and_then(|serving| serving.reached.get().cloned()) else { return };
        reached.at_least(tokens).await
    }

    fn holds(&self, home: &str) -> bool {
        self.0.upgrade().and_then(|serving| serving.reached.get().cloned()).is_some_and(|reached| reached.holds(home))
    }
}
