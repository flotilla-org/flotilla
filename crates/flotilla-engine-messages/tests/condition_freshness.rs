//! Gate conditions judge an observation's age by the observers' windows composition installs
//! (#3108), as the old store's gates judged it by the observers' cadence.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_messages_testkit::EngineMessagesHome;
use flotilla_provisioning::engine::observations::EngineObservations;
use flotilla_resources::{
    engine_records::{KindRecords, SourceObservers},
    Issue, IssueSpec, IssueStatus, Observation, ObservedIssueState, ThreeValue,
};
use flotilla_store::ResourceBackend;
use flotilla_store_memory::InMemoryBackend;

const NAMESPACE: &str = "flotilla";

/// A clock stopped at one moment.
#[derive(Debug)]
struct Stopped(chrono::DateTime<chrono::Utc>);

impl flotilla_resources::Clock for Stopped {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.0
    }
}

/// This home observes every source.
#[derive(Debug)]
struct ObservesAll;

#[async_trait::async_trait]
impl SourceObservers for ObservesAll {
    async fn observes(&self, _: &str, _: &str) -> Result<bool, String> {
        Ok(true)
    }
}

// Behaviour: an issue observed two minutes ago is fresh under the default five-minute window and
// unknown under an installed one-minute window.
#[tokio::test]
async fn an_observation_older_than_the_installed_window_is_unknown() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let now = chrono::DateTime::from_timestamp(1_000_000, 0).expect("a moment");
    let default = EngineMessagesHome::open_with_clock("home", NAMESPACE, &backend, Arc::new(Stopped(now)));
    let address = flotilla_resources::address::stored_issue_address("github.com", "team/repo", 1, &[]).expect("issue address");
    let name = flotilla_resources::address::record_name(&address).expect("record name");
    // The issue's observer wrote it at this home two minutes ago, as the engine's observation
    // records take it.
    let observed = now - chrono::Duration::minutes(2);
    let issues = EngineObservations::open(Arc::clone(default.service()), Arc::new(Stopped(observed))).expect("observation records");
    let issues = issues.observed_by(Arc::new(ObservesAll));
    let spec =
        IssueSpec::builder().service("github.com".into()).scope("team/repo".into()).number(1).observing_authority("home".into()).build();
    let issue = KindRecords::<Issue>::apply(&issues, &name, None, &BTreeMap::new(), &BTreeMap::new(), &spec).await.expect("issue");
    let status = IssueStatus {
        title: Default::default(),
        assignees: Default::default(),
        state: Observation::known(ObservedIssueState::Closed, observed),
        labels: Observation::known(Vec::new(), observed),
        updated_at: Observation::known(observed, observed),
    };
    KindRecords::<Issue>::set_status(&issues, &name, issue.version, &status).await.expect("observed");
    let condition = flotilla_address::Condition::resolve(&format!("{address} .state == \"closed\""), &flotilla_address::BuiltinForges)
        .expect("condition");

    assert_eq!(default.primitives().conditions().value(NAMESPACE, &condition).await.expect("value"), ThreeValue::True);
    let installed = EngineMessagesHome::over_with_clock(Arc::clone(default.service()), NAMESPACE, &backend, Arc::new(Stopped(now)));
    let minute = std::time::Duration::from_secs(60);
    installed.primitives().install_observation_staleness(minute, minute).expect("install the windows");
    assert_eq!(installed.primitives().conditions().value(NAMESPACE, &condition).await.expect("value"), ThreeValue::Unknown);
}
