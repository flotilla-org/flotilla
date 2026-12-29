//! Immutable request snapshot composed from watch views and reads, served through the same
//! keyed and listed ports as the engine's records, so a reader runs unchanged over either.
use crate::{
    kind_ports::{ApplyMeta, KindKeyed, KindListed, KindQueried},
    ResourceKind, SerializedResource, StoreQuery,
};
use flotilla_protocol::NodeId;
use flotilla_resources::{
    engine_records::{Change, PatchStatus},
    unreadable::UnreadableRecord,
    *,
};
use futures::stream::BoxStream;
use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    sync::Arc,
};

#[derive(Debug, Clone)]
pub(crate) struct SnapshotPartition {
    pub(crate) items: BTreeMap<String, Arc<ReadResourceObject<SerializedResource>>>,
    pub(crate) index: Arc<crate::QueryIndex>,
    pub(crate) local_names: BTreeSet<String>,
}
type SnapshotObjects = BTreeMap<(String, String), Arc<SnapshotPartition>>;

#[derive(Debug, Clone, Default)]
pub struct ViewSnapshot {
    objects: Arc<SnapshotObjects>,
    /// By kind, the records its maker found held but unreadable.
    unreadable: Arc<BTreeMap<String, Vec<UnreadableRecord>>>,
    root: Option<NodeId>,
}
impl ViewSnapshot {
    pub fn new(root: Option<NodeId>) -> Self {
        Self { root, ..Self::default() }
    }
    /// What the snapshot holds of `T`, read by name; every write is refused.
    pub fn keyed<T: Resource>(&self) -> Arc<dyn KindKeyed<T>> {
        Arc::new(SnapshotKind::<T> { snapshot: self.clone(), _kind: PhantomData })
    }
    /// What the snapshot holds of `T`, selected by a declared query.
    pub fn queried<T: Resource>(&self) -> Arc<dyn KindQueried<T>> {
        Arc::new(SnapshotKind::<T> { snapshot: self.clone(), _kind: PhantomData })
    }
    /// What the snapshot holds of `T`, read whole.
    pub fn listed<T: Resource>(&self) -> Arc<dyn KindListed<T>> {
        Arc::new(SnapshotKind::<T> { snapshot: self.clone(), _kind: PhantomData })
    }
    pub fn insert<T: Resource>(&mut self, namespace: &str, listed: ReadResourceList<T>) -> Result<(), ResourceError> {
        let mut index = crate::QueryIndex::default();
        let mut items = BTreeMap::new();
        let mut local_names = BTreeSet::new();
        for (identity, item) in listed.items.into_iter().enumerate() {
            // Cold request snapshots still own their selected evidence, but
            // serialize each typed body only once for both storage and indexing.
            let mut value = serde_json::to_value(item.object.to_k8s_object()).map_err(|error| ResourceError::decode(error.to_string()))?;
            let identity = identity.to_string();
            index.update(&identity, Some(&value));
            if matches!(item.provenance, ResourceProvenance::Local) {
                local_names.insert(item.object.metadata.name.clone());
            }
            let fields = value.as_object_mut().expect("resource object");
            let object = ResourceObject::<SerializedResource> {
                metadata: crate::transcode(item.object.metadata)?,
                spec: fields.remove("spec").expect("resource spec"),
                status: fields.remove("status").filter(|value| !value.is_null()),
            };
            items.insert(identity, Arc::new(ReadResourceObject { object, provenance: item.provenance }));
        }
        Arc::make_mut(&mut self.objects).insert(
            (T::API_PATHS.kind.into(), namespace.into()),
            Arc::new(SnapshotPartition { items, index: Arc::new(index), local_names }),
        );
        Ok(())
    }
    /// `records` of `T` are held where the snapshot was read, and do not read.
    pub fn insert_unreadable<T: Resource>(&mut self, records: Vec<UnreadableRecord>) {
        Arc::make_mut(&mut self.unreadable).insert(T::API_PATHS.kind.into(), records);
    }
    pub(crate) fn insert_partition<T: Resource>(&mut self, namespace: &str, partition: Arc<SnapshotPartition>) {
        Arc::make_mut(&mut self.objects).insert((T::API_PATHS.kind.into(), namespace.into()), partition);
    }
    fn partition(&self, kind: ResourceKind, namespace: &str) -> Result<&SnapshotPartition, ResourceError> {
        self.objects
            .get(&(kind.paths.kind.into(), namespace.into()))
            .map(Arc::as_ref)
            .ok_or_else(|| ResourceError::invalid(format!("kind {} missing from view snapshot", kind.paths.kind)))
    }
    /// A whole-kind list: visits every object in the partition.
    fn items(&self, kind: ResourceKind, namespace: &str) -> Result<Vec<ReadResourceObject<SerializedResource>>, ResourceError> {
        let partition = self.partition(kind, namespace)?;
        Ok(self.visible(partition))
    }
    fn visible(&self, partition: &SnapshotPartition) -> Vec<ReadResourceObject<SerializedResource>> {
        let mut items: Vec<_> =
            partition.items.values().filter(|item| !self.shadowed(item, partition)).map(|item| item.as_ref().clone()).collect();
        crate::sort_query_items(&mut items);
        items
    }
    /// Visible provenances of one name, without cloning the partition.
    fn named(
        &self,
        kind: ResourceKind,
        namespace: &str,
        name: &str,
        local_only: bool,
    ) -> Result<Option<ReadResourceObject<SerializedResource>>, ResourceError> {
        let partition = self.partition(kind, namespace)?;
        let found = partition
            .items
            .values()
            .filter(|item| {
                item.object.metadata.name == name
                    && !self.shadowed(item, partition)
                    && (!local_only || matches!(item.provenance, ResourceProvenance::Local))
            })
            // Preserve the old sorted-list lookup: local first, then replica
            // origin order. Partition identity keys do not encode that order.
            .min_by_key(|item| match &item.provenance {
                ResourceProvenance::Local => (0, None),
                ResourceProvenance::Replica { origin_root, .. } => (1, Some(origin_root)),
            })
            .map(|item| item.as_ref().clone());
        Ok(found)
    }
    fn shadowed(&self, item: &ReadResourceObject<SerializedResource>, partition: &SnapshotPartition) -> bool {
        matches!(&item.provenance, ResourceProvenance::Replica { origin_root, .. }
            if Some(origin_root) == self.root.as_ref() && partition.local_names.contains(&item.object.metadata.name))
    }

    /// The copies `query` selects, its relations to other kinds resolved within the snapshot.
    fn query(
        &self,
        kind: ResourceKind,
        namespace: &str,
        query: &StoreQuery,
    ) -> Result<Vec<ReadResourceObject<SerializedResource>>, ResourceError> {
        query.validate(kind)?;
        if query.message.is_some() {
            return Err(ResourceError::invalid("snapshot queries support labels, declared fields and owners"));
        }
        let query = &self.resolve_semijoins(kind, namespace, query)?;
        let partition = self.partition(kind, namespace)?;
        let mut items: Vec<_> = partition
            .index
            .names(query)
            .into_iter()
            .map(|identity| partition.items[&identity].as_ref().clone())
            .filter(|item| !query.suppress_self_origin || !self.shadowed(item, partition))
            .filter(|item| query.include_replicas || matches!(item.provenance, ResourceProvenance::Local))
            .collect();
        crate::sort_query_items(&mut items);
        Ok(items)
    }

    /// The values of declared `field` among the copies `query` selects.
    fn query_values(
        &self,
        kind: ResourceKind,
        namespace: &str,
        query: &StoreQuery,
        field: &str,
    ) -> Result<BTreeSet<String>, ResourceError> {
        query.validate(kind)?;
        if !kind.queryable_fields.contains(&field) {
            return Err(ResourceError::invalid("undeclared field projection"));
        }
        if query.message.is_some() {
            return Err(ResourceError::invalid("snapshot does not index Message history"));
        }
        let query = self.resolve_semijoins(kind, namespace, query)?;
        let partition = self.partition(kind, namespace)?;
        let names = partition
            .index
            .names(&query)
            .into_iter()
            .filter(|identity| {
                let item = &partition.items[identity];
                (!query.suppress_self_origin || !self.shadowed(item, partition))
                    && (query.include_replicas || matches!(item.provenance, ResourceProvenance::Local))
            })
            .collect();
        Ok(partition.index.values(field, &names))
    }

    fn resolve_semijoins(&self, kind: ResourceKind, namespace: &str, query: &StoreQuery) -> Result<StoreQuery, ResourceError> {
        let mut resolved = query.clone();
        resolved.field_matches_query.clear();
        for (field, selection) in &query.field_matches_query {
            let values = self.query_values(selection.kind(kind)?, namespace, &selection.query, &selection.field)?;
            let values = match resolved.field_values.remove(field) {
                Some(existing) => existing.into_iter().filter(|value| values.contains(value)).collect(),
                None => values.into_iter().collect(),
            };
            resolved.field_values.insert(field.clone(), values);
        }
        if let Some(alternatives) = &query.any_of {
            resolved.any_of = Some(
                alternatives.iter().map(|alternative| self.resolve_semijoins(kind, namespace, alternative)).collect::<Result<_, _>>()?,
            );
        }
        Ok(resolved)
    }
}

/// One kind of a snapshot, as a port.
struct SnapshotKind<T: Resource> {
    snapshot: ViewSnapshot,
    _kind: PhantomData<fn() -> T>,
}

fn read_only<T>(kind: &str) -> Result<T, ResourceError> {
    Err(ResourceError::invalid(format!("a request snapshot of {kind} is read-only")))
}

impl<T: Resource> SnapshotKind<T> {
    fn kind(&self) -> ResourceKind {
        ResourceKind::of::<T>()
    }

    /// The built-ins of a definition kind, those named `name` when given, that the snapshot does
    /// not hold under their names.
    fn builtins(&self, namespace: &str, held: &[ResourceObject<T>], name: Option<&str>) -> Result<Vec<ResourceObject<T>>, ResourceError> {
        if T::REPLICATION_CLASS != ReplicationClass::Definitions {
            return Ok(Vec::new());
        }
        Ok(crate::builtin_objects::<T>(T::API_PATHS.kind, namespace)?
            .into_iter()
            .filter(|builtin| name.is_none_or(|name| builtin.metadata.name == name))
            .filter(|builtin| !held.iter().any(|object| object.metadata.name == builtin.metadata.name))
            .collect())
    }

    fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<T>>, ResourceError> {
        self.snapshot
            .items(self.kind(), namespace)?
            .into_iter()
            .filter(|item| matches!(item.provenance, ResourceProvenance::Local))
            .map(|item| crate::typed_object(item.object))
            .collect()
    }

    fn reads(&self, items: Vec<ReadResourceObject<SerializedResource>>) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        items.into_iter().map(crate::typed_read).collect()
    }
}

#[async_trait::async_trait]
impl<T: Resource> KindKeyed<T> for SnapshotKind<T> {
    /// Those its maker put in it; none of a kind whose unreadable records its maker judged itself.
    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, ResourceError> {
        Ok(self.snapshot.unreadable.get(T::API_PATHS.kind).cloned().unwrap_or_default())
    }

    async fn get(&self, namespace: &str, name: &str) -> Result<ResourceObject<T>, ResourceError> {
        if let Some(builtin) = self.builtins(namespace, &[], Some(name))?.into_iter().next() {
            return Ok(builtin);
        }
        let found = self.snapshot.named(self.kind(), namespace, name, true)?;
        found.map(|item| crate::typed_object(item.object)).transpose()?.ok_or_else(|| ResourceError::not_found(name))
    }

    async fn get_read(&self, namespace: &str, name: &str) -> Result<ReadResourceObject<T>, ResourceError> {
        if T::RANKED_REPLICA_READS {
            let copies = self.get_all(namespace, name).await?;
            return flotilla_resources::pick_replica_read(copies, |item| {
                (&item.object, matches!(item.provenance, ResourceProvenance::Local))
            })
            .ok_or_else(|| ResourceError::not_found(name));
        }
        let found = self.snapshot.named(self.kind(), namespace, name, false)?;
        found.map(crate::typed_read).transpose()?.ok_or_else(|| ResourceError::not_found(name))
    }

    async fn get_all(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        self.reads(self.snapshot.query(self.kind(), namespace, &StoreQuery::names([name.to_owned()], true))?)
    }

    async fn apply(&self, _namespace: &str, _meta: ApplyMeta, _spec: T::Spec) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn create(&self, _namespace: &str, _meta: &InputMeta, _spec: T::Spec) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn update(
        &self,
        _namespace: &str,
        _meta: &InputMeta,
        _resource_version: &str,
        _spec: T::Spec,
    ) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn replace_status(&self, _namespace: &str, _name: &str, _status: &T::Status) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn set_status(
        &self,
        _namespace: &str,
        _name: &str,
        _resource_version: &str,
        _status: &T::Status,
    ) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn port_patch_status(
        &self,
        _namespace: &str,
        _name: &str,
        _patch: &PatchStatus<'_, T::Status>,
    ) -> Option<Result<bool, ResourceError>> {
        Some(read_only(T::API_PATHS.kind))
    }

    async fn delete(&self, _namespace: &str, _name: &str) -> Result<ResourceObject<T>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }
}

#[async_trait::async_trait]
impl<T: Resource> KindQueried<T> for SnapshotKind<T> {
    async fn watch(&self, _namespace: &str) -> Result<BoxStream<'static, Result<ReadWatchEvent<T>, ResourceError>>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn watch_caught(
        &self,
        _namespace: &str,
    ) -> Result<(BoxStream<'static, Result<ReadWatchEvent<T>, ResourceError>>, crate::kind_ports::CatchUp), ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn record_changes(&self, _namespace: &str) -> Result<BoxStream<'static, Result<Change, ResourceError>>, ResourceError> {
        read_only(T::API_PATHS.kind)
    }

    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        self.reads(self.snapshot.query(self.kind(), namespace, query)?)
    }

    async fn position(&self) -> Result<String, ResourceError> {
        Ok("0".to_owned())
    }

    async fn newest_labelled(
        &self,
        _namespace: &str,
        _labels: &BTreeMap<String, String>,
    ) -> Result<Option<ReadResourceObject<T>>, ResourceError> {
        Ok(None)
    }
}

#[async_trait::async_trait]
impl<T: Resource> KindListed<T> for SnapshotKind<T> {
    async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<T>>, ResourceError> {
        SnapshotKind::local(self, namespace)
    }

    async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        self.reads(self.snapshot.items(self.kind(), namespace)?)
    }

    async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        let mut held = SnapshotKind::local(self, namespace)?;
        let builtins = self.builtins(namespace, &held, None)?;
        held.extend(builtins);
        Ok(held.into_iter().map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local }).collect())
    }

    async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<T>>, ResourceError> {
        self.reads(self.snapshot.items(self.kind(), namespace)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Request snapshots must expose every visible copy for a named subject,
    // allowing ranked reads to choose evidence over a placeholder just as live stores do.
    #[hegel::test]
    fn snapshot_ranked_reads_preserve_all_copies(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let unrelated = tc.draw(gs::integers::<usize>().min_value(0).max_value(32));
        let reverse = tc.draw(gs::booleans());
        tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap().block_on(async {
            let local = ResourceObject::<Issue>::from_k8s_object(
                serde_json::from_value(serde_json::json!({
                    "apiVersion": "flotilla.work/v1", "kind": "Issue",
                    "metadata": {"namespace": "test", "name": "subject", "resourceVersion": "1",
                        "creationTimestamp": "2026-01-01T00:00:00Z"},
                    "spec": {"service": "github.com", "scope": "test/repo", "number": 1, "observing_authority": "observer"}
                }))
                .unwrap(),
            )
            .unwrap();
            let mut remote = local.clone();
            let now = flotilla_resources::clock::now();
            remote.status = Some(IssueStatus {
                title: Default::default(),
                assignees: Default::default(),
                state: Observation::known(ObservedIssueState::Closed, now),
                labels: Observation::known(vec![], now),
                updated_at: Observation::known(now, now),
            });
            let mut items = vec![
                ReadResourceObject { object: local.clone(), provenance: ResourceProvenance::Local },
                ReadResourceObject {
                    object: remote,
                    provenance: ResourceProvenance::Replica { origin_root: NodeId::new("observer"), last_synced_at: now },
                },
            ];
            for index in 0..unrelated {
                let mut object = local.clone();
                object.metadata.name = format!("unrelated-{index}");
                items.push(ReadResourceObject { object, provenance: ResourceProvenance::Local });
            }
            if reverse {
                items.reverse();
            }
            let mut snapshot = ViewSnapshot::new(Some(NodeId::new("home")));
            snapshot.insert("test", ReadResourceList { items }).unwrap();
            let reads = snapshot.keyed::<Issue>();
            let copies = reads.get_all("test", "subject").await.unwrap();
            assert_eq!(copies.len(), 2);
            assert!(copies.iter().all(|copy| copy.object.metadata.name == "subject"));
            assert_eq!(
                reads.get_read("test", "subject").await.unwrap().object.status.unwrap().state.value,
                Some(ObservedIssueState::Closed)
            );
            assert!(reads.get_all("test", "missing").await.unwrap().is_empty());
            assert!(matches!(reads.get_read("test", "missing").await, Err(ResourceError::NotFound { .. })));
        });
    }
}
