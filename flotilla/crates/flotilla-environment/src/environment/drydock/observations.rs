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
pub(super) struct Hub {
    states: States,
    told: Told,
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
    _hub: Arc<Hub>,
}
impl Hub {
    /// Each watched environment whose state the stream reports anew.
    pub fn changes(&self) -> crate::environment::EnvironmentChanges {
        self.told.subscribe()
    }
    pub fn watch(self: &Arc<Self>, backing: String, environment: EnvironmentId) -> Watch {
        let mut states = self.states.write().expect("observation states");
        states.retain(|_, watched| watched.state.strong_count() > 0);
        let state = states.get(&backing).and_then(|watched| watched.state.upgrade()).unwrap_or_else(|| Arc::new(RwLock::new(None)));
        states.insert(backing, Watched { environment, state: Arc::downgrade(&state) });
        Watch { state, _hub: self.clone() }
    }
    pub fn start(api: Arc<dyn ProviderApi>, provider: String) -> Arc<Self> {
        let states = States::default();
        let updated = states.clone();
        let told = Told::new(TOLD_CAPACITY);
        let telling = told.clone();
        let task = tokio::spawn(async move {
            let mut cursor = None;
            loop {
                if let Ok(mut records) = api.observe(cursor.as_deref()).await {
                    while let Some(Ok(record)) = records.next().await {
                        let states = updated.read().expect("observation states");
                        match record {
                            wire::ObserveRecord::Event { event } => {
                                cursor = Some(event.cursor);
                                if event.provider == provider {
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
        Arc::new(Self { states, told, task })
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
        wire::EventKind::Exposure { .. } | wire::EventKind::Other => return None,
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
