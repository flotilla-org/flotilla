//! Gate conditions judge an observation's age by the observers' windows composition installs
//! (#3108), as the old store's gates judged it by the observers' cadence.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::EngineMessagesHome;
use flotilla_provisioning::engine::observations::EngineObservations;
use flotilla_resources::{
    engine_records::KindRecords,
    ownership::{Owners, Ownership, Subject},
    Issue, IssueSpec, IssueStatus, Observation, ObservedIssueState, ThreeValue,
};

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
struct ObservedHere;

#[async_trait::async_trait]
impl Owners for ObservedHere {
    async fn owner(&self, _: &Ownership, _: Subject<'_>) -> Result<Option<String>, String> {
        Ok(Some("home".to_owned()))
    }
}

// Behaviour: an issue observed two minutes ago is fresh under the default five-minute window and
// unknown under an installed one-minute window.
#[tokio::test]
async fn an_observation_older_than_the_installed_window_is_unknown() {
    let now = chrono::DateTime::from_timestamp(1_000_000, 0).expect("a moment");
    let home = EngineHome::open_with("home", NAMESPACE, Arc::new(Stopped(now)));
    let default = &home.messages;
    let address = flotilla_resources::address::stored_issue_address("github.com", "team/repo", 1, &[]).expect("issue address");
    let name = flotilla_resources::address::record_name(&address).expect("record name");
    // The issue's observer wrote it at this home two minutes ago, as the engine's observation
    // records take it.
    let observed = now - chrono::Duration::minutes(2);
    let issues = EngineObservations::open(Arc::clone(default.service()), Arc::new(Stopped(observed))).expect("observation records");
    let issues = issues.owned_by(Arc::new(ObservedHere));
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
    let installed = EngineMessagesHome::over_with_clock(Arc::clone(home.service()), NAMESPACE, home.reads(), Arc::new(Stopped(now)));
    let minute = std::time::Duration::from_secs(60);
    installed.primitives().install_observation_staleness(minute, minute).expect("install the windows");
    assert_eq!(installed.primitives().conditions().value(NAMESPACE, &condition).await.expect("value"), ThreeValue::Unknown);
}
