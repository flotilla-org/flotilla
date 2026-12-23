//! Event history, cursors, replay and aggregate snapshots.
use super::*;
use crate::{api::ObservationStream, client::Error};

pub const EVENT_HISTORY_CAPACITY: usize = 1024;

#[derive(Clone)]
pub(super) struct EventLog {
    pub(super) log: Arc<Mutex<Log>>,
    pub(super) changed: watch::Sender<u64>,
}
#[derive(Clone)]
pub(super) struct EventSink {
    pub(super) shared: EventLog,
    pub(super) provider: String,
}
pub(super) struct Log {
    pub(super) serial: u64,
    pub(super) records: VecDeque<Event>,
    pub(super) epoch: String,
    pub(super) inventories: BTreeMap<String, Vec<Environment>>,
}
/// An event waiting for its commit: the environment, its label and caller, the vendor's
/// timestamp and own state, and the transition.
pub(super) struct Pending {
    pub(super) id: String,
    pub(super) label: Option<String>,
    pub(super) caller: Option<Caller>,
    pub(super) timestamp: Option<Timestamp>,
    pub(super) vendor: Option<VendorState>,
    pub(super) kind: EventKind,
}
impl EventLog {
    /// Environments that went with their instance, which no observation will record.
    pub(super) fn gone(&self, provider: &str, rows: &[Environment], cause: &GoneCause) {
        let mut log = self.log.recover();
        for row in rows {
            let kind = EventKind::Gone { cause: Some(cause.clone()) };
            let gone =
                Pending { id: row.id.clone(), label: row.label.clone(), caller: row.caller.clone(), timestamp: None, vendor: None, kind };
            EventSink::append(&mut log, provider, None, gone);
        }
        self.changed.send_replace(log.serial);
    }
}
impl EventSink {
    fn append(log: &mut Log, provider: &str, observed: Option<&ObservedBy>, p: Pending) {
        tracing::debug!(provider, environment_id = %p.id, route = "observe", "environment observation");
        log.serial += 1;
        let cursor = format!("{}:{}", log.epoch, log.serial);
        let timestamp = p.timestamp.as_ref().map(Timestamp::instant);
        log.records.push_back(Event {
            cursor,
            id: p.id,
            provider: provider.to_owned(),
            label: p.label,
            caller: p.caller,
            timestamp: timestamp.unwrap_or_else(chrono::Utc::now).into(),
            timestamp_source: if timestamp.is_some() { TimestampSource::Provider } else { TimestampSource::Adaptor },
            event: p.kind,
            // An event carries the vendor's state and reason, not its tags.
            vendor: p.vendor.map(|v| VendorState { tags: None, ..v }),
            observed: observed.cloned(),
        });
        if log.records.len() > EVENT_HISTORY_CAPACITY {
            log.records.pop_front();
        }
    }
    /// A complete list: the whole inventory and its transitions.
    pub(super) fn commit(&self, rows: Vec<Environment>, events: Vec<Pending>, observed: &ObservedBy) {
        let mut log = self.shared.log.recover();
        log.inventories.insert(self.provider.clone(), rows);
        for event in events {
            Self::append(&mut log, &self.provider, Some(observed), event);
        }
        self.shared.changed.send_replace(log.serial);
    }
    /// One environment's transitions, and its row when there is one. Before
    /// the first list there is no inventory to complete, so only the events are kept.
    pub(super) fn update(&self, row: Option<Environment>, events: Vec<Pending>, observed: &ObservedBy) {
        let mut log = self.shared.log.recover();
        if let (Some(row), Some(rows)) = (row, log.inventories.get_mut(&self.provider)) {
            rows.retain(|old| old.id != row.id);
            rows.push(row);
        }
        for event in events {
            Self::append(&mut log, &self.provider, Some(observed), event);
        }
        self.shared.changed.send_replace(log.serial);
    }
}

impl Runtime {
    /// Replay from a retained cursor, otherwise start from a snapshot; then follow new events.
    pub(super) async fn observation(&self, since: Option<&str>) -> Result<ObservationStream> {
        let host = self.clone();
        let mut changed = self.events.changed.subscribe();
        let mut stopping = self.stopping.subscribe();
        let mut cursor = since.map(str::to_owned);
        let initial = self.records(cursor.as_deref()).await?;
        Ok(Box::pin(async_stream::stream! {
            let mut initial = Some(initial);
            loop {
                let records = match initial.take() {
                    Some(records) => records,
                    None => match host.records(cursor.as_deref()).await {
                        Ok(records) => records,
                        Err(error) => { if !*stopping.borrow() { yield Err(Error::Protocol(error)); } break; }
                    },
                };
                for record in records {
                    cursor = Some(record_cursor(&record).into());
                    yield Ok(record);
                }
                if *stopping.borrow() { break; }
                tokio::select! { result = changed.changed() => if result.is_err() { break; }, _ = stopping.changed() => break, }
            }
        }))
    }
    async fn records(&self, cursor: Option<&str>) -> Result<Vec<ObserveRecord>> {
        let replay = {
            let log = self.events.log.recover();
            cursor.and_then(|c| {
                let serial = c.strip_prefix(&format!("{}:", log.epoch))?.parse::<u64>().ok()?;
                let oldest = log.serial - log.records.len() as u64;
                if serial < oldest || serial > log.serial {
                    return None;
                }
                Some(
                    log.records
                        .iter()
                        .skip((serial - oldest) as usize)
                        .cloned()
                        .map(|event| ObserveRecord::Event { event })
                        .collect::<Vec<_>>(),
                )
            })
        };
        match replay {
            Some(records) => Ok(records),
            None => Ok(vec![self.snapshot().await?]),
        }
    }
    async fn snapshot(&self) -> Result<ObserveRecord> {
        let mut changed = self.events.changed.subscribe();
        let mut stopping = self.stopping.subscribe();
        let instances: Vec<_> = self.config.read().await.providers.values().cloned().collect();
        loop {
            if *stopping.borrow() {
                return Err(ProtocolError::unavailable("host stopping", None));
            }
            let mut unavailable_providers = BTreeMap::new();
            for instance in &instances {
                if let Err(error) = instance.ready() {
                    unavailable_providers.insert(instance.name.clone(), error);
                }
            }
            {
                // A poll's inventory and its events are committed under this same lock.
                let log = self.events.log.recover();
                let mut pending = false;
                for i in &instances {
                    if unavailable_providers.contains_key(&i.name) || log.inventories.contains_key(&i.name) {
                        continue;
                    }
                    if let Some(error) = i.poll_error.recover().clone() {
                        unavailable_providers.insert(i.name.clone(), error);
                        continue;
                    }
                    pending = true;
                }
                if !pending {
                    let environments = log
                        .inventories
                        .iter()
                        .filter(|(name, _)| !unavailable_providers.contains_key(*name) && instances.iter().any(|i| &i.name == *name))
                        .flat_map(|(_, rows)| rows.iter().cloned())
                        .collect();
                    return Ok(ObserveRecord::Snapshot {
                        cursor: format!("{}:{}", log.epoch, log.serial),
                        environments,
                        unavailable_providers,
                    });
                }
            }
            tokio::select! {
                _ = changed.changed() => {},
                _ = stopping.changed() => return Err(ProtocolError::unavailable("host stopping", None)),
            }
        }
    }
}
fn record_cursor(record: &ObserveRecord) -> &str {
    match record {
        ObserveRecord::Event { event } => &event.cursor,
        ObserveRecord::Snapshot { cursor, .. } => cursor,
    }
}
