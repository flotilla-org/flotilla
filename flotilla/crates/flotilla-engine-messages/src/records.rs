//! Message as the old store's typed paths see it (#3108): the generic resource verbs read the
//! engine's messages in their old shape, with each address as the engine stores it, at every home
//! that holds them. A message is admitted only from its sender's intent and its state moves only
//! through its machine, so an apply, a status write or a delete through those verbs is refused.

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};

use flotilla_engine_store::{
    store::StoreError,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_resources::{
    engine_records::{Change, KindRecords, LogPosition, Record, Since, WriteError},
    ownership::{OwnerRule, Ownership},
    unreadable::UnreadableRecord,
    Message as OldMessage, MessageSpec, MessageStatus, ReadResourceObject, ResourceProvenance,
};
use flotilla_schema::{reads::carry, Kind as _};
use flotilla_state_machines::{machines::message::Message, Resource};
use futures::stream::BoxStream;

use super::{view::record_name, MessagePrimitives};

/// A message is written only by its inbox at its home: admitted from its sender's intent, moved by
/// delivery and receipts, and kept until retention removes it.
const OWNERSHIP: Ownership = Ownership::written_by(
    "Message",
    OwnerRule::Home,
    "its inbox",
    "it admits one from its sender's intent, so apply a Message document whose spec is that intent; acknowledge one with `flotilla message acknowledge`",
);

/// The engine's messages served under the daemon's provisioning namespace, the one the old
/// shapes' role addresses are read in.
pub struct MessageRecords {
    primitives: Arc<MessagePrimitives>,
    namespace: Arc<RwLock<String>>,
}

impl MessageRecords {
    pub fn new(primitives: Arc<MessagePrimitives>, namespace: Arc<RwLock<String>>) -> Self {
        Self { primitives, namespace }
    }

    fn views(&self) -> Result<Views, String> {
        Views::of(&self.primitives.service().store()).map_err(|error| error.to_string())
    }

    /// The store's views as of now, this home's writes in them.
    fn viewed(&self) -> Result<ViewRead, String> {
        self.views()?.read().map_err(|error| error.to_string())
    }

    fn namespace(&self) -> String {
        self.namespace.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn object(&self, read: ReadResourceObject<OldMessage>) -> Result<Record<OldMessage>, String> {
        let home = match read.provenance {
            ResourceProvenance::Local => self.primitives.home().to_owned(),
            ResourceProvenance::Replica { origin_root, .. } => origin_root.to_string(),
        };
        let metadata = read.object.metadata;
        Ok(Record {
            name: metadata.name,
            home,
            version: metadata.resource_version.parse().map_err(|error| format!("message version: {error}"))?,
            created_at: metadata.creation_timestamp,
            labels: metadata.labels,
            annotations: metadata.annotations,
            spec: read.object.spec,
            status: read.object.status,
        })
    }
}

impl std::fmt::Debug for MessageRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageRecords").field("home", &self.primitives.home()).finish()
    }
}

impl flotilla_store::ServesKinds for MessageRecords {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<OldMessage>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<OldMessage> for MessageRecords {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        vec![Resource::<Message>::CODE]
    }

    /// From a watch that reads the log after each commit.
    fn ticks(&self) -> flotilla_resources::engine_records::Ticks {
        flotilla_resources::engine_records::Ticks::Followed
    }

    fn ownership(&self) -> Ownership {
        OWNERSHIP
    }

    fn home(&self) -> String {
        self.primitives.home().to_owned()
    }

    /// By its full engine address, a keyed read; by a bare record name, which names no inbox,
    /// through the listing.
    async fn get(&self, name: &str) -> Result<Option<Record<OldMessage>>, String> {
        let view = self.primitives.verb_get(&self.namespace(), name).map_err(|error| error.to_string())?;
        view.map(|read| self.object(read)).transpose()
    }

    async fn list(&self) -> Result<Vec<Record<OldMessage>>, String> {
        let views = self.primitives.verb_listing(&self.namespace()).map_err(|error| error.to_string())?;
        views.into_iter().map(|read| self.object(read)).collect()
    }

    async fn unreadable(&self) -> Result<Vec<flotilla_resources::unreadable::UnreadableRecord>, String> {
        let views = Views::of(&self.primitives.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        let held = views.every_unreadable(Resource::<Message>::CODE).map(|held| UnreadableRecord {
            kind: held.kind.clone(),
            code: held.identity.kind,
            name: held.identity.name.clone(),
            home: held.identity.home.clone(),
            column: held.reason.column().map(str::to_owned),
            value: held.reason.value(),
            reason: held.reason.to_string(),
            created_at: Some(held.created_at.to_datetime()),
            texts: held.texts.clone(),
            sets: held.sets.clone(),
        });
        Ok(held.collect())
    }

    /// Each message has one home, its receiver's, so every source is its only record.
    async fn sources(&self) -> Result<Vec<Record<OldMessage>>, String> {
        self.list().await
    }

    /// Positioned before the messages are read, so a change among them is named again, never missed.
    async fn positioned(&self) -> Result<(Vec<Record<OldMessage>>, LogPosition), String> {
        let position = self.position().await?;
        Ok((self.list().await?, position))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let (views, homes) = (self.views()?, position.homes.clone());
        let work = carry(move || {
            let read = views.read()?;
            let mut changes = Vec::new();
            let reached = views.written_since(&read, &[Resource::<Message>::CODE], &homes, |home, entry| {
                let what = entry.what.into();
                changes.extend(record_name(&entry.name).map(|name| Change { name, home: home.to_owned(), what, stored: Some(entry.name) }));
            })?;
            Ok::<_, StoreError>(match reached {
                Ok(()) => Since::Changed { changes, through: LogPosition::logged(read.watermarks()) },
                Err(reason) => Since::Expired(reason),
            })
        });
        let since = tokio::task::spawn_blocking(work).await.map_err(|error| format!("read what was written: {error}"))?;
        since.map_err(|error| error.to_string())
    }

    /// The one record `name` names, its receiver's home's.
    async fn copies(&self, name: &str) -> Result<Vec<Record<OldMessage>>, String> {
        Ok(self.get(name).await?.into_iter().collect())
    }

    /// Read by its whole address: a bare record name is looked for among every message.
    async fn sources_changed(&self, change: &Change) -> Result<Vec<Record<OldMessage>>, String> {
        let view = self.primitives.verb_get_at(&self.namespace(), change.stored(), &change.home).map_err(|error| error.to_string())?;
        view.map(|read| self.object(read)).transpose().map(|record| record.into_iter().collect())
    }

    /// Pending, then Awaiting, in the receiver's inbox: read down its index.
    async fn open_to(&self, receiver: &str) -> Option<Result<Vec<Record<OldMessage>>, String>> {
        let views = self.primitives.verb_open_to(&self.namespace(), receiver).map_err(|error| error.to_string());
        Some(views.and_then(|views| views.into_iter().map(|read| self.object(read)).collect()))
    }

    async fn apply(
        &self,
        name: &str,
        _version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        _spec: &MessageSpec,
    ) -> Result<Record<OldMessage>, WriteError> {
        Err(OWNERSHIP.refusal(name, &[]).into())
    }

    async fn set_status(
        &self,
        name: &str,
        _version: u64,
        _status: &MessageStatus,
    ) -> Result<Record<OldMessage>, flotilla_resources::engine_records::WriteError> {
        Err(OWNERSHIP.refusal(name, &[]).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        Err(OWNERSHIP.refusal(name, &[]))
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let watch =
            EngineWatch::start(Arc::clone(self.primitives.service()), [Resource::<Message>::CODE]).map_err(|error| error.to_string())?;
        let stream = futures::stream::unfold(watch, |mut watch| async move {
            watch.woken().await;
            watch.take();
            Some(((), watch))
        });
        Ok(Box::pin(stream))
    }
}
