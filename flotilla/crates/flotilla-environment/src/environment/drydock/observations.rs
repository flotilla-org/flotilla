//! One resumable stream per drydockd, which its instances share; incomplete snapshots never assert absence.
use super::*;
use futures::StreamExt;
type State = Arc<RwLock<Option<ObservationState>>>;
/// A backing some handle watches, and the environment it backs.
struct Watched {
    environment: EnvironmentId,
    state: std::sync::Weak<RwLock<Option<ObservationState>>>,
}
impl Watched {
    /// Takes `observed`, telling of it where it is new.
    fn observed(&self, observed: ObservationState, told: &Told) {
        let Some(state) = self.state.upgrade() else { return };
        let before = state.write().expect("observation lock").replace(observed.clone());
        if before != Some(observed) {
            // No receiver is no one to tell.
            let _ = told.send(Some(self.environment.clone()));
        }
    }
}
type Told = tokio::sync::broadcast::Sender<Option<EnvironmentId>>;
/// A receiver this many behind looks at every environment instead.
const TOLD_CAPACITY: usize = 64;
/// Shim `drydock-declaration-untold`: how often what an instance declares is asked again of a
/// drydockd that does not tell of its changes.
const UNTOLD_DECLARATION: Duration = Duration::from_secs(5);
/// What a drydockd answered when last asked which instances it serves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Listing {
    /// It has not answered, nor failed to, yet.
    #[default]
    Unasked,
    Listed(Vec<wire::Instance>),
    /// It does not answer: why.
    Away(String),
}

/// The connection to one drydockd, followed for as long as this lives and made again whenever it is
/// lost. Each instance served by that drydockd hears of its vessels on it.
pub struct Connection {
    instances: Arc<Instances>,
    /// How many streams drydockd has answered with. Each may be another drydockd's, which knows
    /// other questions than the last.
    connections: tokio::sync::watch::Sender<u64>,
    listing: tokio::sync::watch::Sender<Listing>,
    task: tokio::task::JoinHandle<()>,
}
type Instances = RwLock<HashMap<String, Arc<Heard>>>;
/// What is heard of one instance.
struct Heard {
    states: RwLock<HashMap<String, Watched>>,
    told: Told,
    /// Ticks as what the instance declares may have changed.
    declared: tokio::sync::watch::Sender<()>,
}
impl Heard {
    /// Forgets each state the lost connection reported, but for an ending.
    fn resuming(&self) {
        for state in self.states.read().expect("observation states").values().filter_map(|watched| watched.state.upgrade()) {
            let mut current = state.write().expect("observation lock");
            // A definitive terminal event remains useful across an API
            // outage. Other states fall back to inspect while resuming.
            if !matches!(*current, Some(ObservationState::Gone { .. })) {
                *current = None;
            }
        }
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}
/// One instance's part of its drydockd's [`Connection`].
#[derive(Clone)]
pub(super) struct Hub {
    connection: Arc<Connection>,
    heard: Arc<Heard>,
}
#[derive(Clone)]
pub(super) struct Watch {
    pub state: State,
    hub: Hub,
}
impl Watch {
    /// Which connection to drydockd this is: what one refused to answer, the next may.
    pub fn connection(&self) -> u64 {
        *self.hub.connection.connections.borrow()
    }
    /// See [`Hub::changes`].
    pub fn changes(&self) -> crate::environment::EnvironmentChanges {
        self.hub.changes()
    }
    /// The state last reported, where it can be relied on.
    pub fn reported(&self) -> Option<ObservationState> {
        let reported = self.state.read().expect("observation lock").clone();
        // A snapshot may have been collected before this handle was created: absence from it is
        // confirmed directly before work is declared lost.
        reported.filter(|state| !matches!(state, ObservationState::Gone { cause: Some(GoneCause::MissingOnList) }))
    }
}
impl Hub {
    pub fn of(connection: Arc<Connection>, provider: &str) -> Self {
        let mut instances = connection.instances.write().expect("heard instances");
        let heard = Arc::clone(instances.entry(provider.to_owned()).or_insert_with(|| {
            Arc::new(Heard { states: Default::default(), told: Told::new(TOLD_CAPACITY), declared: tokio::sync::watch::Sender::new(()) })
        }));
        drop(instances);
        Self { connection, heard }
    }
    /// Each watched environment whose state the stream reports anew.
    pub fn changes(&self) -> crate::environment::EnvironmentChanges {
        self.heard.told.subscribe()
    }
    /// Ticks as drydock tells of a change in what the instance declares, and as the stream that
    /// tells begins, having told of none before, or ends, when drydock may answer no longer.
    pub fn declarations(&self) -> tokio::sync::watch::Receiver<()> {
        self.heard.declared.subscribe()
    }
    /// Changes as each connection to drydockd is made.
    pub fn connections(&self) -> tokio::sync::watch::Receiver<u64> {
        self.connection.connections.subscribe()
    }
    pub fn watch(&self, backing: String, environment: EnvironmentId) -> Watch {
        let mut states = self.heard.states.write().expect("observation states");
        states.retain(|_, watched| watched.state.strong_count() > 0);
        let state = states.get(&backing).and_then(|watched| watched.state.upgrade()).unwrap_or_else(|| Arc::new(RwLock::new(None)));
        states.insert(backing, Watched { environment, state: Arc::downgrade(&state) });
        Watch { state, hub: self.clone() }
    }
}
impl Connection {
    /// Which instances the drydockd serves, asked of it as each connection to it is made.
    pub fn listing(&self) -> tokio::sync::watch::Receiver<Listing> {
        self.listing.subscribe()
    }
    pub fn start(api: Arc<dyn ProviderApi>) -> Arc<Self> {
        let instances = Arc::<Instances>::default();
        let heard = instances.clone();
        let every =
            move || heard.read().expect("heard instances").iter().map(|(name, heard)| (name.clone(), heard.clone())).collect::<Vec<_>>();
        let declaring = every.clone();
        let declared = move || declaring().iter().for_each(|(_, heard)| _ = heard.declared.send_replace(()));
        let connections = tokio::sync::watch::Sender::new(0);
        let connected = connections.clone();
        let listing = tokio::sync::watch::Sender::new(Listing::Unasked);
        let listed = listing.clone();
        let task = tokio::spawn(async move {
            let mut cursor = None;
            loop {
                let connection = connect(&*api, cursor.as_deref()).await;
                let (now, records) = match connection {
                    Ok((records, instances)) => (Listing::Listed(instances), Some(records)),
                    Err(error) => (Listing::Away(error.to_string()), None),
                };
                listed.send_if_modified(|last| {
                    let new = *last != now;
                    *last = now;
                    new
                });
                if let Some(mut records) = records {
                    connected.send_modify(|connections| *connections += 1);
                    declared();
                    let tells = api.hello().await.is_ok_and(|hello| hello.tells_declarations);
                    // One for the whole stream: no record it yields puts the next asking off.
                    let mut again = tokio::time::interval_at(tokio::time::Instant::now() + UNTOLD_DECLARATION, UNTOLD_DECLARATION);
                    loop {
                        let record = tokio::select! {
                            record = records.next() => record,
                            _ = again.tick(), if !tells => {
                                declared();
                                continue;
                            }
                        };
                        let Some(Ok(record)) = record else { break };
                        match record {
                            wire::ObserveRecord::Event { event } => {
                                cursor = Some(event.cursor);
                                let Some((_, heard)) = every().into_iter().find(|(provider, _)| *provider == event.provider) else {
                                    continue;
                                };
                                if event.event == wire::EventKind::Declared {
                                    heard.declared.send_replace(());
                                }
                                let states = heard.states.read().expect("observation states");
                                if let (Some(watched), Some(observed)) = (states.get(&event.id), event_observation(event.event)) {
                                    watched.observed(observed, &heard.told);
                                }
                            }
                            wire::ObserveRecord::Snapshot { cursor: next, environments, unavailable_providers } => {
                                cursor = Some(next);
                                for (provider, heard) in every() {
                                    for (backing, watched) in heard.states.read().expect("observation states").iter() {
                                        let next = snapshot_state(&provider, backing, &environments, &unavailable_providers);
                                        if let Some(next) = next {
                                            watched.observed(next, &heard.told);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    declared();
                }
                every().iter().for_each(|(_, heard)| heard.resuming());
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        Arc::new(Self { instances, connections, listing, task })
    }
}
/// A stream of the drydockd's events after `since`, and the instances it serves. One that gives the
/// stream and not the instances has not answered.
async fn connect(api: &dyn ProviderApi, since: Option<&str>) -> wire::ApiResult<(wire::ObservationStream, Vec<wire::Instance>)> {
    let records = api.observe(since).await?;
    Ok((records, api.providers().await?))
}
fn snapshot_state(
    provider: &str,
    backing: &str,
    environments: &[wire::Environment],
    unavailable: &BTreeMap<String, serde_json::Value>,
) -> Option<ObservationState> {
    if unavailable.contains_key(provider) {
        return None;
    }
    Some(
        environments
            .iter()
            .find(|e| e.provider == provider && e.id == backing)
            .map(|e| observation(e.state.clone()))
            .unwrap_or(ObservationState::Gone { cause: Some(GoneCause::MissingOnList) }),
    )
}
/// The vessel's state an event reports; an exposure's event reports none.
fn event_observation(event: wire::EventKind) -> Option<ObservationState> {
    Some(match event {
        wire::EventKind::Running { .. } | wire::EventKind::Resumed => ObservationState::Running,
        wire::EventKind::Stopped { cause } => observation(wire::Observation::Stopped { cause }),
        wire::EventKind::Paused { cause } => observation(wire::Observation::Stopped { cause: Some(cause) }),
        wire::EventKind::Gone { cause } => observation(wire::Observation::Gone { cause }),
        wire::EventKind::Created => ObservationState::Unknown {
            reason: UnknownReason::ProviderApiError { message: "environment created; awaiting running".into() },
        },
        wire::EventKind::Exposure { .. } | wire::EventKind::Declared | wire::EventKind::Other => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn until(predicate: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }
    fn event(cursor: &str, id: &str, event: wire::EventKind) -> wire::ObserveRecord {
        wire::ObserveRecord::Event { event: wire::Event { cursor: cursor.into(), id: id.into(), provider: "p".into(), event } }
    }
    // An event that states no cause for an ending reports one with none.
    #[test]
    fn an_event_with_no_stated_cause_reports_none() {
        let read = |kind: &str| event_observation(serde_json::from_value(serde_json::json!({ "kind": kind })).expect("an event"));
        assert_eq!(read("stopped"), Some(ObservationState::Stopped { cause: None }));
        assert_eq!(read("gone"), Some(ObservationState::Gone { cause: None }));
    }
    // An event this client does not read is no observation, and no error,
    // which would end the stream it came on.
    #[test]
    fn an_event_of_another_kind_is_passed_over() {
        let event = serde_json::json!({"kind": "disk_space", "filesystem": {"path": "/", "low": true}});
        assert_eq!(event_observation(serde_json::from_value(event).expect("an event")), None);
    }
    // What the instance declares may have changed as the stream begins, as drydock says so on it,
    // and as it ends; another instance's change, or a vessel's event, is not one.
    #[tokio::test(start_paused = true)]
    async fn a_changed_declaration_is_told_as_the_stream_begins_says_so_or_ends() {
        let (api, streams) = super::super::memory::MemoryApi::new("p", PathBuf::new());
        let hub = Hub::of(Connection::start(api), "p");
        let mut declared = hub.declarations();
        let mut told = async || tokio::time::timeout(Duration::from_secs(3600), declared.changed()).await.is_ok();
        let (events, received) = tokio::sync::mpsc::unbounded_channel();
        let stream = futures::stream::unfold(received, |mut received| async move { received.recv().await.map(|event| (event, received)) });
        streams.send(Box::pin(stream) as wire::ObservationStream).await.unwrap();
        assert!(told().await, "the stream began");
        assert!(!told().await, "nothing was said");
        events.send(Ok(event("1", "one", wire::EventKind::Resumed))).unwrap();
        let mut other = event("2", "", wire::EventKind::Declared);
        if let wire::ObserveRecord::Event { event } = &mut other {
            event.provider = "q".into();
        }
        events.send(Ok(other)).unwrap();
        assert!(!told().await, "another's change");
        events.send(Ok(event("3", "", wire::EventKind::Declared))).unwrap();
        assert!(told().await, "its own change");
        drop(events);
        assert!(told().await, "the stream ended");
    }
    // #6195: which instances a drydockd serves is asked as each connection is made. One that gives the
    // stream and not that answer has not answered, and is asked again; what it said stands while its
    // stream is made anew.
    #[tokio::test(start_paused = true)]
    async fn the_instances_are_listed_as_the_connection_is_made() {
        let (api, streams) = super::super::memory::MemoryApi::new("p", PathBuf::new());
        let connection = Connection::start(api.clone());
        let mut listing = connection.listing();
        let mut told = async || match tokio::time::timeout(Duration::from_secs(3600), listing.changed()).await {
            Ok(changed) => changed.map(|()| Some(listing.borrow_and_update().clone())).expect("the connection"),
            Err(_) => None,
        };
        assert_eq!(told().await, None, "no stream is given");
        *api.unlisted.lock().unwrap() = Some("starting".into());
        let pending = || Box::pin(futures::stream::pending()) as wire::ObservationStream;
        streams.send(pending()).await.unwrap();
        assert!(matches!(told().await, Some(Listing::Away(reason)) if reason.contains("starting")));
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        let stream = futures::stream::pending().take_until(ended);
        streams.send(Box::pin(stream) as wire::ObservationStream).await.unwrap();
        let p = wire::Instance { name: "p".into(), module: "p".into() };
        assert_eq!(told().await, Some(Listing::Listed(vec![p])));
        end.send(()).unwrap();
        streams.send(pending()).await.unwrap();
        assert_eq!(told().await, None, "the same again");
    }
    // A provider owns one stream across inventory handles, resumes its opaque
    // cursor after disconnect, and never turns unavailable inventory into Gone.
    #[tokio::test(start_paused = true)]
    async fn shared_stream_resumes_and_preserves_terminal_evidence() {
        let (api, tx) = super::super::memory::MemoryApi::new("p", PathBuf::new());
        let hub = Hub::of(Connection::start(api.clone()), "p");
        let mut changes = hub.changes();
        let watch = |backing: &str| hub.watch(backing.into(), EnvironmentId::new(format!("env-{backing}")));
        let (first, second, again) = (watch("one"), watch("two"), watch("one"));
        assert!(Arc::ptr_eq(&first.state, &again.state));
        let record = event("terminal-cursor", "one", wire::EventKind::Gone { cause: Some(wire::GoneCause::LifetimeCapReached) });
        tx.send(Box::pin(futures::stream::iter([Ok(record), Err(ApiError::Other("disconnected".into()))])) as wire::ObservationStream)
            .await
            .unwrap();
        until(|| matches!(*first.state.read().unwrap(), Some(ObservationState::Gone { cause: Some(GoneCause::LifetimeCapReached) }))).await;
        until(|| api.cursors.lock().unwrap().len() == 2).await;
        assert_eq!(*api.cursors.lock().unwrap(), vec![None, Some("terminal-cursor".into())]);
        assert!(second.state.read().unwrap().is_none());
        assert!(snapshot_state("p", "one", &[], &BTreeMap::new()).is_some());
        let unavailable = BTreeMap::from([("p".into(), serde_json::json!({"kind": "not_found", "reason": "offline"}))]);
        assert!(snapshot_state("p", "one", &[], &unavailable).is_none());
        let snapshot = wire::ObserveRecord::Snapshot { cursor: "gap".into(), environments: vec![], unavailable_providers: unavailable };
        let resumed = event("running", "two", wire::EventKind::Resumed);
        tx.send(Box::pin(futures::stream::iter([Ok(snapshot), Ok(resumed)]).chain(futures::stream::pending())) as wire::ObservationStream)
            .await
            .unwrap();
        until(|| matches!(*second.state.read().unwrap(), Some(ObservationState::Running))).await;

        assert!(matches!(*first.state.read().unwrap(), Some(ObservationState::Gone { .. })));
        let told = std::iter::from_fn(|| changes.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(told, [Some(EnvironmentId::new("env-one")), Some(EnvironmentId::new("env-two"))], "each change is told once");
    }
}
