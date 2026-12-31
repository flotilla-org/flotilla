use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use flotilla_protocol::{
    issue_query::READY_ISSUE_LABEL, DemandBackedMetadata, FleetHostRow, IssueRef, IssueRow, QueryChanges, QueryCursor, QueryId,
    ResultDelta, ResultSet, ResultSetCondition, ResultSetState, Rows,
};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

/// Subscriber ownership and live state for demand-backed query
/// materializations. Replacing one subscriber's set never disturbs another;
/// a demand-backed set exists exactly while its query has at least one owner.
#[derive(Clone, Debug)]
pub struct QueryRegistry {
    inner: Arc<Mutex<RegistryState>>,
    demand_tx: watch::Sender<HashMap<QueryId, u64>>,
    fetch_more_tx: broadcast::Sender<(QueryId, u64)>,
}

#[derive(Default, Debug)]
struct RegistryState {
    subscribers: HashMap<Uuid, HashSet<QueryId>>,
    fleet_awareness_scopes: HashSet<flotilla_protocol::QueryScope>,
    demand_backed: HashMap<QueryId, ResultSet>,
    generations: HashMap<QueryId, u64>,
    next_generation: u64,
}

impl Default for QueryRegistry {
    fn default() -> Self {
        let (demand_tx, _) = watch::channel(HashMap::new());
        let (fetch_more_tx, _) = broadcast::channel(32);
        Self { inner: Arc::new(Mutex::new(RegistryState::default())), demand_tx, fetch_more_tx }
    }
}

impl QueryRegistry {
    /// Replace one subscriber's complete query set and return demand-backed
    /// queries whose materialization lifetime began with this replacement.
    /// Callers must replay those sets even when a retained client cursor
    /// happens to equal the new lifetime's initial sequence number.
    pub fn replace(&self, subscriber: Uuid, cursors: &[QueryCursor]) -> HashSet<QueryId> {
        let queries = cursors.iter().map(|cursor| cursor.query.clone()).collect();
        let mut state = self.inner.lock().expect("query registry lock poisoned");
        state.subscribers.insert(subscriber, queries);
        let created = reconcile_demand(&mut state);
        self.publish_demand(&state);
        created
    }

    /// Replace the catalog scopes from which fleet-awareness issue demand is
    /// derived. Explicit subscriber queries remain independently owned.
    pub fn replace_fleet_awareness_scopes(&self, scopes: &[flotilla_protocol::QueryScope]) -> HashSet<QueryId> {
        let mut state = self.inner.lock().expect("query registry lock poisoned");
        state.fleet_awareness_scopes = scopes.iter().cloned().collect();
        let created = reconcile_demand(&mut state);
        self.publish_demand(&state);
        created
    }

    pub fn remove(&self, subscriber: Uuid) {
        let mut state = self.inner.lock().expect("query registry lock poisoned");
        state.subscribers.remove(&subscriber);
        let _ = reconcile_demand(&mut state);
        self.publish_demand(&state);
    }

    pub fn result_set(&self, query: &QueryId) -> Option<ResultSet> {
        self.inner.lock().expect("query registry lock poisoned").demand_backed.get(query).cloned()
    }

    pub fn subscribed_queries(&self) -> HashSet<QueryId> {
        self.inner.lock().expect("query registry lock poisoned").subscribers.values().flat_map(|queries| queries.iter().cloned()).collect()
    }

    /// Replace the current window of a live issue materialization. A fetch
    /// that completes after the last subscriber left is discarded.
    pub fn replace_issues(&self, query: &QueryId, generation: u64, rows: Vec<IssueRow>, result_state: ResultSetState) -> Option<ResultSet> {
        let QueryId::Issues { scope, search, label } = query else { return None };
        let mut state = self.inner.lock().expect("query registry lock poisoned");
        if state.generations.get(query) != Some(&generation) {
            return None;
        }
        let current = state.demand_backed.get_mut(query)?;
        *current = ResultSet {
            seq: current.seq.saturating_add(1),
            rows: Rows::Issues { scope: scope.clone(), search: search.clone(), label: label.clone(), rows },
            state: result_state,
        };
        Some(current.clone())
    }

    /// Replaces the live fleet hosts with `rows`, each whole. None when they are what subscribers
    /// hold, or when those the rows were read for have left.
    pub fn replace_fleet_hosts(&self, generation: u64, rows: Vec<FleetHostRow>) -> Option<ResultSet> {
        let mut state = self.inner.lock().expect("query registry lock poisoned");
        if state.generations.get(&QueryId::FleetHosts) != Some(&generation) {
            return None;
        }
        let current = state.demand_backed.get_mut(&QueryId::FleetHosts)?;
        let rows = Rows::FleetHosts { rows };
        if current.rows == rows {
            return None;
        }
        *current = ResultSet { seq: current.seq.saturating_add(1), rows, state: ResultSetState::default() };
        Some(current.clone())
    }

    /// Apply an ordinary typed issue delta to a live materialization and keep
    /// its replayable full window in sync.
    pub fn apply_issue_changes(
        &self,
        query: &QueryId,
        generation: u64,
        changed: Vec<IssueRow>,
        removed: Vec<IssueRef>,
        result_state: ResultSetState,
    ) -> Option<ResultDelta> {
        let QueryId::Issues { scope, search, label } = query else { return None };
        let mut registry = self.inner.lock().expect("query registry lock poisoned");
        if registry.generations.get(query) != Some(&generation) {
            return None;
        }
        let current = registry.demand_backed.get_mut(query)?;
        let Rows::Issues { rows, .. } = &mut current.rows else { return None };
        let mut by_reference = rows.drain(..).map(|row| (row.reference.clone(), row)).collect::<HashMap<_, _>>();
        for reference in &removed {
            by_reference.remove(reference);
        }
        for row in &changed {
            by_reference.insert(row.reference.clone(), row.clone());
        }
        *rows = by_reference.into_values().collect();
        rows.sort_by(|left, right| left.reference.cmp_id_desc(&right.reference));
        current.seq = current.seq.saturating_add(1);
        current.state = result_state.clone();
        Some(ResultDelta {
            seq: current.seq,
            changes: QueryChanges::Issues { scope: scope.clone(), search: search.clone(), label: label.clone(), changed, removed },
            state: Some(result_state),
        })
    }

    pub fn suppress_issues(&self, represented: &HashSet<IssueRef>) -> Vec<ResultDelta> {
        if represented.is_empty() {
            return Vec::new();
        }
        let mut registry = self.inner.lock().expect("query registry lock poisoned");
        let mut deltas = Vec::new();
        for (query, current) in &mut registry.demand_backed {
            let QueryId::Issues { scope, search, label } = query else { continue };
            let Rows::Issues { rows, .. } = &mut current.rows else { continue };
            let mut removed = Vec::new();
            rows.retain(|row| {
                let suppress = represented.contains(&row.reference);
                if suppress {
                    removed.push(row.reference.clone());
                }
                !suppress
            });
            if removed.is_empty() {
                continue;
            }
            removed.sort();
            current.seq = current.seq.saturating_add(1);
            let result_state = current.state.clone();
            deltas.push(ResultDelta {
                seq: current.seq,
                changes: QueryChanges::Issues {
                    scope: scope.clone(),
                    search: search.clone(),
                    label: label.clone(),
                    changed: Vec::new(),
                    removed,
                },
                state: Some(result_state.clone()),
            });
        }
        deltas
    }

    pub fn subscribe_demand(&self) -> watch::Receiver<HashMap<QueryId, u64>> {
        self.demand_tx.subscribe()
    }

    pub fn subscribe_fetch_more(&self) -> broadcast::Receiver<(QueryId, u64)> {
        self.fetch_more_tx.subscribe()
    }

    pub fn request_fetch_more(&self, query: &QueryId) -> Result<(), String> {
        let state = self.inner.lock().expect("query registry lock poisoned");
        let result = state.demand_backed.get(query).ok_or_else(|| format!("query is not materialized: {query}"))?;
        if !result.state.demand.as_ref().is_some_and(|metadata| metadata.has_more) {
            return Err(format!("query has no more rows: {query}"));
        }
        let generation = *state.generations.get(query).ok_or_else(|| format!("query has no materialization generation: {query}"))?;
        drop(state);
        self.fetch_more_tx.send((query.clone(), generation)).map(|_| ()).map_err(|_| "issue materializer is unavailable".to_string())
    }

    fn publish_demand(&self, state: &RegistryState) {
        let demanded = state.generations.clone();
        if *self.demand_tx.borrow() != demanded {
            self.demand_tx.send_replace(demanded);
        }
    }

    #[cfg(test)]
    fn subscriber_count(&self, query: &QueryId) -> usize {
        self.inner.lock().expect("query registry lock poisoned").subscribers.values().filter(|queries| queries.contains(query)).count()
    }

    #[cfg(test)]
    fn generation(&self, query: &QueryId) -> u64 {
        *self.inner.lock().expect("query registry lock poisoned").generations.get(query).expect("live query generation")
    }
}

fn reconcile_demand(state: &mut RegistryState) -> HashSet<QueryId> {
    let mut demanded: HashSet<QueryId> = state.subscribers.values().flat_map(|queries| queries.iter().filter_map(demanded_query)).collect();
    if state.subscribers.values().any(|queries| queries.iter().any(|query| matches!(query, QueryId::Awareness { scope: None, .. }))) {
        demanded.extend(state.fleet_awareness_scopes.iter().cloned().map(|scope| QueryId::Issues {
            scope,
            search: None,
            label: Some(READY_ISSUE_LABEL.into()),
        }));
    }
    state.demand_backed.retain(|query, _| demanded.contains(query));
    state.generations.retain(|query, _| demanded.contains(query));
    let mut created = HashSet::new();
    for query in demanded {
        if !state.demand_backed.contains_key(&query) {
            state.next_generation = state.next_generation.saturating_add(1);
            let generation = state.next_generation;
            state.generations.insert(query.clone(), generation);
            state.demand_backed.insert(query.clone(), pending_result_set(query.clone()));
            created.insert(query);
        }
    }
    created
}

/// The demand-backed query that must live while `query` is subscribed.
fn demanded_query(query: &QueryId) -> Option<QueryId> {
    match query {
        QueryId::Issues { .. } | QueryId::FleetHosts => Some(query.clone()),
        QueryId::Awareness { scope: Some(scope), .. } => {
            Some(QueryId::Issues { scope: scope.clone(), search: None, label: Some(READY_ISSUE_LABEL.into()) })
        }
        QueryId::Convoys { .. }
        | QueryId::Independents { .. }
        | QueryId::Checkouts { .. }
        | QueryId::ProjectRepositories { .. }
        | QueryId::Awareness { scope: None, .. } => None,
    }
}

/// What a demand-backed query answers before its first rows are read. No fleet is without a host,
/// so its empty rows say so themselves.
fn pending_result_set(query: QueryId) -> ResultSet {
    let (scope, search, label) = match query {
        QueryId::Issues { scope, search, label } => (scope, search, label),
        QueryId::FleetHosts => return ResultSet { seq: 1, rows: Rows::FleetHosts { rows: vec![] }, state: ResultSetState::default() },
        other => unreachable!("{other} is not demand-backed"),
    };
    ResultSet {
        seq: 1,
        rows: Rows::Issues { scope, search, label, rows: vec![] },
        state: ResultSetState {
            demand: Some(DemandBackedMetadata { as_of: flotilla_resources::clock::now(), has_more: false }),
            conditions: vec![ResultSetCondition::IssueSourceUnavailable {
                source: None,
                message: "issue source materialization is pending".to_string(),
            }],
            truncated: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{Issue, IssueSource, IssueState, QueryScope};

    use super::*;

    fn issues(name: &str) -> QueryId {
        QueryId::Issues { scope: QueryScope::new("flotilla", name), search: None, label: None }
    }

    fn awareness(name: &str) -> QueryId {
        QueryId::Awareness {
            scope: Some(QueryScope::new("flotilla", name)),
            grouping: flotilla_protocol::AwarenessGrouping::Project,
            limit: flotilla_protocol::AwarenessLimit::default(),
        }
    }

    fn cursor(query: QueryId) -> QueryCursor {
        QueryCursor { query, since: None }
    }

    fn issue_row(id: &str) -> IssueRow {
        let reference =
            IssueRef { source: IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() }, id: id.into() };
        IssueRow {
            reference: reference.clone(),
            issue: Issue {
                reference,
                title: format!("Issue {id}"),
                body: None,
                state: IssueState::Open,
                labels: Vec::new(),
                assignees: vec![],
                as_of: flotilla_store_testkit::fixed_now(),
                observed_at: None,
                provider_name: "github".into(),
                provider_display_name: "GitHub".into(),
            },
            web_url: None,
        }
    }

    #[test]
    fn replacement_is_owned_by_subscriber_and_last_disconnect_tears_down() {
        let registry = QueryRegistry::default();
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        let a = issues("a");
        let b = issues("b");

        registry.replace(alice, &[cursor(a.clone())]);
        registry.replace(bob, &[cursor(a.clone())]);
        assert_eq!(registry.subscriber_count(&a), 2);
        assert!(registry.result_set(&a).is_some());

        registry.replace(alice, &[cursor(b.clone())]);
        assert_eq!(registry.subscriber_count(&a), 1);
        assert_eq!(registry.subscriber_count(&b), 1);
        assert!(registry.result_set(&a).is_some());

        registry.remove(bob);
        assert!(registry.result_set(&a).is_none());
        assert!(registry.result_set(&b).is_some());
        registry.remove(alice);
        assert!(registry.result_set(&b).is_none());
    }

    // The fleet's hosts are read only while someone subscribes to them, and sent only as they change.
    #[test]
    fn fleet_hosts_live_with_their_subscribers_and_move_only_with_their_rows() {
        let registry = QueryRegistry::default();
        let (alice, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let demanded = || registry.subscribe_demand().borrow().contains_key(&QueryId::FleetHosts);
        let host = |crews| {
            FleetHostRow::builder()
                .host(flotilla_protocol::HostName::new("desk"))
                .is_local(true)
                .linked(true)
                .crew_count(crews)
                .convoy_count(crews)
                .staleness(flotilla_protocol::FleetHostStaleness::Current)
                .observation_agreement(flotilla_protocol::FleetObservationAgreement::Agree)
                .build()
        };

        registry.replace(bob, &[cursor(issues("a")), cursor(awareness("a"))]);
        assert!(!demanded(), "a project's queries read no fleet health");

        registry.replace(alice, &[cursor(QueryId::FleetHosts)]);
        assert!(demanded());
        let generation = registry.generation(&QueryId::FleetHosts);
        let sent = registry.replace_fleet_hosts(generation, vec![host(1)]).expect("the first rows");
        assert_eq!(registry.replace_fleet_hosts(generation, vec![host(1)]), None, "nothing changed");
        let changed = registry.replace_fleet_hosts(generation, vec![host(2)]).expect("a crew more");
        assert_eq!((changed.seq, registry.result_set(&QueryId::FleetHosts)), (sent.seq + 1, Some(changed.clone())));

        registry.remove(alice);
        assert!(!demanded());
        assert_eq!(registry.replace_fleet_hosts(generation, vec![host(3)]), None, "no one asks any more");
    }

    #[test]
    fn unavailable_is_distinct_from_a_valid_empty_window() {
        let registry = QueryRegistry::default();
        let query = issues("unserviceable");
        registry.replace(Uuid::new_v4(), &[cursor(query.clone())]);

        let result = registry.result_set(&query).expect("live materialization");
        assert!(result.rows.is_empty());
        assert!(matches!(result.state.conditions.as_slice(), [ResultSetCondition::IssueSourceUnavailable { source: None, .. }]));
        assert!(result.state.demand.is_some());
    }

    #[test]
    fn suppress_issues_removes_represented_rows_from_live_issue_sets() {
        let registry = QueryRegistry::default();
        let query = issues("represented");
        registry.replace(Uuid::new_v4(), &[cursor(query.clone())]);
        let generation = registry.generation(&query);
        let ready = ResultSetState {
            demand: Some(DemandBackedMetadata { as_of: flotilla_store_testkit::fixed_now(), has_more: true }),
            conditions: vec![],
            truncated: false,
        };
        registry.replace_issues(&query, generation, vec![issue_row("809"), issue_row("810")], ready).expect("issue window");

        let represented = HashSet::from([IssueRef {
            source: IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
            id: "810".into(),
        }]);
        let deltas = registry.suppress_issues(&represented);

        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].changes.removed_issues().expect("removed issue refs"), represented.iter().cloned().collect::<Vec<_>>());
        let result = registry.result_set(&query).expect("live issue window");
        let Rows::Issues { rows, .. } = result.rows else { panic!("expected issue rows") };
        assert_eq!(rows.iter().map(|row| row.reference.id.as_str()).collect::<Vec<_>>(), vec!["809"]);
        assert!(result.state.demand.as_ref().expect("demand metadata").has_more, "suppression should preserve demand metadata");
    }

    #[test]
    fn recreating_a_torn_down_query_reports_a_new_materialization_lifetime() {
        let registry = QueryRegistry::default();
        let subscriber = Uuid::new_v4();
        let query = issues("recreated");

        assert_eq!(registry.replace(subscriber, &[cursor(query.clone())]), HashSet::from([query.clone()]));
        let first_generation = registry.generation(&query);
        assert!(registry.replace(subscriber, &[cursor(query.clone())]).is_empty());
        registry.remove(subscriber);
        assert_eq!(registry.replace(subscriber, &[cursor(query.clone())]), HashSet::from([query.clone()]));
        let second_generation = registry.generation(&query);

        assert!(second_generation > first_generation);
        let ready = ResultSetState {
            demand: Some(DemandBackedMetadata { as_of: flotilla_store_testkit::fixed_now(), has_more: false }),
            conditions: vec![],
            truncated: false,
        };
        assert!(registry.replace_issues(&query, first_generation, vec![], ready.clone()).is_none());
        assert!(registry.replace_issues(&query, second_generation, vec![], ready).is_some());
    }

    #[test]
    fn demand_watch_tracks_materialization_start_and_teardown() {
        let registry = QueryRegistry::default();
        let mut demand = registry.subscribe_demand();
        let subscriber = Uuid::new_v4();
        let query = issues("watched");

        registry.replace(subscriber, &[cursor(query.clone())]);
        assert!(demand.has_changed().expect("demand sender remains live"));
        assert_eq!(demand.borrow_and_update().keys().cloned().collect::<HashSet<_>>(), HashSet::from([query]));

        registry.remove(subscriber);
        assert!(demand.has_changed().expect("demand sender remains live"));
        assert!(demand.borrow_and_update().is_empty());
    }

    #[test]
    fn demand_watch_exposes_demand_that_predates_the_receiver() {
        let registry = QueryRegistry::default();
        let query = issues("already-live");
        registry.replace(Uuid::new_v4(), &[cursor(query.clone())]);

        let mut demand = registry.subscribe_demand();
        assert_eq!(demand.borrow_and_update().keys().cloned().collect::<HashSet<_>>(), HashSet::from([query]));
    }

    #[test]
    fn project_awareness_subscription_demands_its_issue_window() {
        let registry = QueryRegistry::default();
        let issue_query =
            QueryId::Issues { scope: QueryScope::new("flotilla", "roadmap"), search: None, label: Some(READY_ISSUE_LABEL.into()) };
        registry.replace(Uuid::new_v4(), &[cursor(awareness("roadmap"))]);

        assert!(registry.result_set(&issue_query).is_some());
        assert_eq!(registry.subscribe_demand().borrow().keys().cloned().collect::<HashSet<_>>(), HashSet::from([issue_query]));
    }

    #[test]
    fn fetch_more_intent_is_available_only_for_a_live_window_with_more_rows() {
        let registry = QueryRegistry::default();
        let query = issues("paged");
        registry.replace(Uuid::new_v4(), &[cursor(query.clone())]);
        registry.replace_issues(
            &query,
            registry.generation(&query),
            vec![],
            ResultSetState {
                demand: Some(DemandBackedMetadata { as_of: flotilla_store_testkit::fixed_now(), has_more: true }),
                conditions: vec![],
                truncated: false,
            },
        );
        let mut intents = registry.subscribe_fetch_more();

        registry.request_fetch_more(&query).expect("live paged query accepts fetch-more");

        assert_eq!(intents.try_recv().expect("fetch-more intent"), (query.clone(), registry.generation(&query)));
    }

    #[test]
    fn queued_fetch_more_intent_retains_its_original_materialization_generation() {
        let registry = QueryRegistry::default();
        let subscriber = Uuid::new_v4();
        let query = issues("recreated-paged");
        let mut intents = registry.subscribe_fetch_more();
        registry.replace(subscriber, &[cursor(query.clone())]);
        let first_generation = registry.generation(&query);
        registry.replace_issues(
            &query,
            first_generation,
            vec![],
            ResultSetState {
                demand: Some(DemandBackedMetadata { as_of: flotilla_store_testkit::fixed_now(), has_more: true }),
                conditions: vec![],
                truncated: false,
            },
        );
        registry.request_fetch_more(&query).expect("first lifetime accepts fetch-more");

        registry.remove(subscriber);
        registry.replace(subscriber, &[cursor(query.clone())]);
        let second_generation = registry.generation(&query);

        assert!(second_generation > first_generation);
        assert_eq!(intents.try_recv().expect("queued fetch-more intent"), (query, first_generation));
    }
}
