use crate::{
    kind_ports::{KindKeyed, KindListed},
    StoreQuery, ViewSnapshot,
};
use flotilla_protocol::NodeId;
use flotilla_resources::{ReadResourceList, ReadResourceObject, Resource, ResourceObject, ResourceProvenance};
/// Request-local evidence builder. Definition catalogs preserve their merged
/// semantics while ordinary inventories retain each source's provenance.
pub struct RequestSnapshot<'a> {
    namespace: &'a str,
    snapshot: ViewSnapshot,
}
impl<'a> RequestSnapshot<'a> {
    /// A snapshot read at `home`, in `namespace`.
    pub fn new(home: NodeId, namespace: &'a str) -> Self {
        Self { namespace, snapshot: ViewSnapshot::new(Some(home)) }
    }
    pub fn insert<T: Resource>(&mut self, inventory: ReadResourceList<T>) -> Result<(), String> {
        self.snapshot.insert(self.namespace, inventory).map_err(|error| error.to_string())
    }
    pub fn insert_definitions<T: Resource>(&mut self, objects: Vec<ResourceObject<T>>) -> Result<(), String> {
        self.insert(ReadResourceList {
            items: objects.into_iter().map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local }).collect(),
        })
    }
    /// Every home's copy of `T` that `records` holds.
    pub async fn copy<T: Resource>(&mut self, records: &dyn KindListed<T>) -> Result<(), String> {
        let items = records
            .query(self.namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        self.insert(ReadResourceList { items })?;
        self.copy_unreadable(records).await
    }
    /// The records of `T` that `records` holds but cannot read, for a reader that finds one absent
    /// from the snapshot to name.
    pub async fn copy_unreadable<T: Resource>(&mut self, records: &(impl KindKeyed<T> + ?Sized)) -> Result<(), String> {
        self.snapshot.insert_unreadable::<T>(records.unreadable().await.map_err(|error| error.to_string())?);
        Ok(())
    }
    pub fn finish(self) -> ViewSnapshot {
        self.snapshot
    }
}

/// A definition kind's records, one per name as the homes declaring them resolve it, with the
/// built-ins.
pub async fn read_definition_catalog<T: Resource>(records: &dyn KindListed<T>, namespace: &str) -> Result<Vec<ResourceObject<T>>, String> {
    records
        .query(
            namespace,
            &StoreQuery { include_replicas: true, suppress_self_origin: false, merged_definitions: true, ..Default::default() },
        )
        .await
        .map(|listed| listed.into_iter().map(|item| item.object).collect())
        .map_err(|error| error.to_string())
}
