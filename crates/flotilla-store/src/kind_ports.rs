//! One kind's engine records as a reader outside the generic read surface takes them: keyed reads
//! and writes ([`KindKeyed`]) and, only where the composition root hands it over, whole-kind
//! listing ([`KindListed`]). A controller is given keyed ports alone, so it cannot list a kind.

use std::collections::BTreeMap;

use futures::stream::BoxStream;

use flotilla_resources::{InputMeta, ObjectMeta, ReadResourceObject, ReadWatchEvent, Resource, ResourceError, ResourceObject};

use crate::StoreQuery;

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

    /// Writes `spec` under `meta` at this home: a record another home holds is that home's to
    /// write.
    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError>;

    /// Replaces this home's record `name`'s status with `status`.
    async fn replace_status(&self, namespace: &str, name: &str, status: &R::Status) -> Result<ResourceObject<R>, ResourceError>;

    /// Deletes this home's record `name`, returning it as it read.
    async fn delete(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError>;

    /// One item each time the kind's records may have changed.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, ResourceError>;
}

/// One kind's records read whole: for operator reads, never for a controller.
#[async_trait::async_trait]
pub trait KindListed<R: Resource>: Send + Sync {
    /// This home's own records: no built-in and no other home's.
    async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError>;

    /// The reads a listing including other homes' holds: a definition once per name, any other
    /// kind every home's copy.
    async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// One record of each name, as the port resolves the homes holding it, with the built-ins.
    async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// Every home's copy of every record, with the built-ins.
    async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;

    /// Each change to the records [`Self::listed`] reads, from now.
    async fn watch(&self, namespace: &str) -> Result<BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, ResourceError>;

    /// The reads `query` selects, through the port's index where its keys cover the query.
    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError>;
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
        Self {
            name: meta.name.clone(),
            namespace: None,
            labels: Some(meta.labels.clone()),
            annotations: Some(meta.annotations.clone()),
        }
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
