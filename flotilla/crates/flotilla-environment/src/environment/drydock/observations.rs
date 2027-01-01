//! One resumable stream per provider; incomplete snapshots never assert absence.
use super::*;
use futures::StreamExt;
type State = Arc<RwLock<Option<ObservationState>>>;
type States = Arc<RwLock<HashMap<String, Watched>>>;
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
pub(super) struct Hub {
    states: States,
    told: Told,
    /// Ticks as what the instance declares may have changed.
    declared: tokio::sync::watch::Sender<()>,
    /// How many streams drydockd has answered with. Each may be another drydockd's, which knows
    /// other questions than the last.
    connections: tokio::sync::watch::Sender<u64>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Clone)]
pub(super) struct Watch {
    pub state: State,
    hub: Arc<Hub>,
}
impl Watch {
    /// Which connection to drydockd this is: what one refused to answer, the next may.
    pub fn connection(&self) -> u64 {
        *self.hub.connections.borrow()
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
    /// Each watched environment whose state the stream reports anew.
    pub fn changes(&self) -> crate::environment::EnvironmentChanges {
        self.told.subscribe()
    }
    /// Ticks as drydock tells of a change in what the instance declares, and as the stream that
    /// tells begins, having told of none before, or ends, when drydock may answer no longer.
    pub fn declarations(&self) -> tokio::sync::watch::Receiver<()> {
        self.declared.subscribe()
    }
    /// Changes as each connection to drydockd is made.
    pub fn connections(&self) -> tokio::sync::watch::Receiver<u64> {
        self.connections.subscribe()
    }
    pub fn watch(self: &Arc<Self>, backing: String, environment: EnvironmentId) -> Watch {
        let mut states = self.states.write().expect("observation states");
        states.retain(|_, watched| watched.state.strong_count() > 0);
        let state = states.get(&backing).and_then(|watched| watched.state.upgrade()).unwrap_or_else(|| Arc::new(RwLock::new(None)));
        states.insert(backing, Watched { environment, state: Arc::downgrade(&state) });
        Watch { state, hub: self.clone() }
    }
    pub fn start(api: Arc<dyn ProviderApi>, provider: String) -> Arc<Self> {
        let states = States::default();
        let updated = states.clone();
        let told = Told::new(TOLD_CAPACITY);
        let telling = told.clone();
        let declared = tokio::sync::watch::Sender::new(());
        let declaring = declared.clone();
        let connections = tokio::sync::watch::Sender::new(0);
        let connected = connections.clone();
        let task = tokio::spawn(async move {
            let mut cursor = None;
            loop {
                if let Ok(mut records) = api.observe(cursor.as_deref()).await {
                    connected.send_modify(|connections| *connections += 1);
                    declaring.send_replace(());
                    let tells = api.hello().await.is_ok_and(|hello| hello.tells_declarations);
                    // One for the whole stream: no record it yields puts the next asking off.
                    let mut again = tokio::time::interval_at(tokio::time::Instant::now() + UNTOLD_DECLARATION, UNTOLD_DECLARATION);
                    loop {
                        let record = tokio::select! {
                            record = records.next() => record,
                            _ = again.tick(), if !tells => {
                                declaring.send_replace(());
                                continue;
                            }
                        };
                        let Some(Ok(record)) = record else { break };
                        let states = updated.read().expect("observation states");
                        match record {
                            wire::ObserveRecord::Event { event } => {
                                cursor = Some(event.cursor);
                                if event.provider == provider {
                                    if event.event == wire::EventKind::Declared {
                                        declaring.send_replace(());
                                    }
                                    if let (Some(watched), Some(observed)) = (states.get(&event.id), event_observation(event.event)) {
                                        watched.observed(observed, &telling);
                                    }
                                }
                            }
                            wire::ObserveRecord::Snapshot { cursor: next, environments, unavailable_providers } => {
                                cursor = Some(next);
                                for (backing, watched) in states.iter() {
                                    let next = snapshot_state(&provider, backing, &environments, &unavailable_providers);
                                    if let Some(next) = next {
                                        watched.observed(next, &telling);
                                    }
                                }
                            }
                        }
                    }
                    declaring.send_replace(());
                }
                for state in updated.read().expect("observation states").values().filter_map(|watched| watched.state.upgrade()) {
                    let mut current = state.write().expect("observation lock");
                    // A definitive terminal event remains useful across an API
                    // outage. Other states fall back to inspect while resuming.
                    if !matches!(*current, Some(ObservationState::Gone { .. })) {
                        *current = None;
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        Arc::new(Self { states, told, declared, connections, task })
    }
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
        let hub = Hub::start(api, "p".into());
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
    // A provider owns one stream across inventory handles, resumes its opaque
    // cursor after disconnect, and never turns unavailable inventory into Gone.
    #[tokio::test(start_paused = true)]
    async fn shared_stream_resumes_and_preserves_terminal_evidence() {
        let (api, tx) = super::super::memory::MemoryApi::new("p", PathBuf::new());
        let hub = Hub::start(api.clone(), "p".into());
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
