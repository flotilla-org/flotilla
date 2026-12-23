//! A standing role keeps one convoy (#4957): a roll relaunches its crew in that convoy, and the
//! crew's harness thread carries over where the harness is unchanged. Its crew is a feeder of the
//! dummy harness on a host-direct vessel, so its threads are read off its AgentSessions.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{
    Convoy, ConvoyEnsure, ConvoyEnsureSpec, ConvoyPhase, Project, ProjectRepositorySpec, RepositoryKey, RepositorySpec, ResourceObject,
    WorkflowTemplate,
};

use crate::host_direct_kind;

const ENSURE: &str = "standing-coder";
pub(crate) const TERMINAL: &str = "coding=dummy";
pub(crate) const FEEDER: &str = "coding=dummy:feeder";

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// A standing role of the fleet project, its crew the coder mix's.
pub(crate) struct Standing {
    pub(crate) fleet: TestDaemon,
    /// The kind its crew's vessels are placed on when it is declared.
    pub(crate) kind: String,
    pub(crate) forge: flotilla_resources::ForgeSpec,
    pub(crate) repository: RepositorySpec,
}

impl Standing {
    async fn start() -> Self {
        Self::start_with("").await
    }

    /// The role over a fleet whose dummy agent is configured as `agent` (`[dummy_fleet.agent]`).
    async fn start_with(agent: &str) -> Self {
        let fleet = TestDaemon::builder().agent(agent).host_direct(true).fearnought(true).tender(true).start().await;
        let kind = host_direct_kind(&fleet).await;
        Self::over(fleet, kind).await
    }

    /// The role over `fleet`, its crew's vessels placed on `kind`.
    pub(crate) async fn over(fleet: TestDaemon, kind: String) -> Self {
        let mut standing = CrewMix::Coder.workflow(2);
        standing.exit = None;
        fleet.apply::<WorkflowTemplate>("standing-workflow", standing).await;
        let forge =
            catalog::forge(&fleet.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url);
        let repository = catalog::repository(&forge).expect("repository");
        Self { fleet, kind, forge, repository }
    }

    /// Declares the role on `repositories`, its coder chosen as `choice`, as project operations
    /// materialise it.
    pub(crate) async fn declare(&self, repositories: Vec<RepositoryKey>, choice: &str) {
        let mut project = self.fleet.get::<Project>("fleet").await.expect("project").spec;
        project.repositories = repositories.iter().map(|key| ProjectRepositorySpec::builder().repo(key.clone()).build()).collect();
        self.fleet.apply::<Project>("fleet", project).await;
        let ensure = ConvoyEnsureSpec::builder()
            .project_ref("fleet".into())
            .role("governor".into())
            .workflow_ref("standing-workflow".into())
            .placement_policy(self.kind.clone())
            .repositories(repositories)
            .agent_overrides(vec![choice.parse().expect("the dummy harness declares it")])
            .build();
        let source = self.repository.key().to_string();
        let annotations: serde_json::Map<_, _> = [
            (flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION, "fleet"),
            (flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
            (flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION, "fixture"),
        ]
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).into()))
        .collect();
        let paths = <ConvoyEnsure as flotilla_resources::Resource>::API_PATHS;
        let document = serde_json::json!({
            "apiVersion": format!("{}/{}", paths.group, paths.version),
            "kind": paths.kind,
            "metadata": { "name": ENSURE, "namespace": NAMESPACE, "annotations": annotations },
            "spec": ensure,
        });
        let applied = self.fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply the ensure: {applied:?}");
    }

    /// The role's convoys.
    async fn convoys(&self) -> Vec<ResourceObject<Convoy>> {
        let ensured = |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(ENSURE)
        };
        self.fleet.every::<Convoy>().await.into_iter().filter(ensured).collect()
    }

    /// The role's one convoy, once Active.
    pub(crate) async fn active_convoy(&self) -> String {
        let active = self
            .fleet
            .wait("the role's convoy Active", |convoy: &ResourceObject<Convoy>| {
                convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(ENSURE)
                    && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Active)
            })
            .await;
        active.metadata.name
    }

    /// Waits until the role's crew has kept its promises, its convoy `convoy` Landing.
    pub(crate) async fn finished(&self, convoy: &str) {
        self.fleet
            .wait("the role's convoy Landing", |landing: &ResourceObject<Convoy>| {
                landing.metadata.name == convoy && landing.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landing)
            })
            .await;
    }

    /// Declares the role on a second repository of the forge as well, its coder chosen as `choice`:
    /// a drift for a roll to apply. The repository's key.
    async fn declare_with_a_second_repository(&self, choice: &str) -> RepositoryKey {
        let added = RepositorySpec::remote(format!("{}/dummy/second.git", self.forge.https_url.trim_end_matches('/')))
            .and_then(|spec| spec.on_forge(&self.forge))
            .expect("the added repository");
        self.fleet.apply::<flotilla_resources::Repository>(&added.key().to_string(), added.clone()).await;
        self.declare(vec![self.repository.key(), added.key()], choice).await;
        added.key()
    }

    /// A launch of the crew other than `earlier`, once its AgentSession is identified with a
    /// thread: its name and its thread.
    pub(crate) async fn identified_launch(&self, earlier: &[String]) -> (String, String) {
        let running = self
            .fleet
            .wait_row("the coder's feeder running", "process", "", |row| {
                text(row, "state") == "Realised"
                    && !text(row, "resource.name").is_empty()
                    && !earlier.iter().any(|name| name == text(row, "resource.name"))
            })
            .await;
        let launch = text(&running, "resource.name").to_owned();
        let identified = self
            .fleet
            .wait_row("the launch's thread identified", "agent_session", "", |row| {
                text(row, "resource.name") == launch && !text(row, "thread_id").is_empty()
            })
            .await;
        (launch, text(&identified, "thread_id").to_owned())
    }

    pub(crate) async fn roll(&self) -> String {
        let rolled = self.fleet.execute(CommandAction::ConvoyEnsureRoll { namespace: NAMESPACE.into(), name: ENSURE.into() }).await;
        let CommandValue::ResourceReconciled { message, .. } = rolled else { panic!("a roll: {rolled:?}") };
        message
    }

    /// Asserts the role is still the one convoy `convoy`, open.
    async fn one_open_convoy(&self, convoy: &str) {
        let convoys = self.convoys().await;
        assert_eq!(convoys.iter().map(|convoy| convoy.metadata.name.as_str()).collect::<Vec<_>>(), [convoy], "the role keeps its convoy");
        let status = convoys[0].status.as_ref().expect("status");
        assert!(!status.phase.is_terminal(), "{:?}: {:?}", status.phase, status.message);
    }
}

// Behaviour (#4957): a repository added to a standing role's project and rolled onto it relaunches
// the role's crew in its one convoy, under the same name, and the relaunched crew continues the
// harness thread its first launch ran.
#[tokio::test(start_paused = true)]
async fn a_roll_onto_an_added_repository_keeps_the_convoy_and_resumes_the_crews_thread() {
    let standing = Standing::start().await;
    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let convoy = standing.active_convoy().await;
    let (first, thread) = standing.identified_launch(&[]).await;

    let added = standing.declare_with_a_second_repository(FEEDER).await;
    let rolled = standing.roll().await;
    assert!(rolled.starts_with(&format!("ConvoyEnsure/{ENSURE} relaunched convoy {convoy} in place as launch ")), "{rolled}");
    assert!(rolled.contains(&format!("repository added: {added}")), "the roll says what changed: {rolled}");

    let (relaunched, continued) = standing.identified_launch(&[first]).await;
    assert_eq!(continued, thread, "{relaunched} continues the crew's thread");
    standing.one_open_convoy(&convoy).await;
    let convoy = standing.fleet.get::<Convoy>(&convoy).await.expect("the rolled convoy");
    let repositories: Vec<_> = convoy.spec.repositories.iter().map(|repository| repository.repo_ref.clone()).collect();
    assert_eq!(repositories, [standing.repository.key(), added], "the convoy works on the added repository");
}

// Behaviour (#5283): a standing role keeps running, so rolling one whose crew has finished, its
// convoy Landing, launches the crew again in that convoy.
#[tokio::test(start_paused = true)]
async fn a_roll_of_a_finished_crew_launches_it_again_in_its_convoy() {
    // Its crew runs its script in a container: on a host-direct vessel it has none to submit from.
    let fleet = TestDaemon::builder().tender(true).start().await;
    let standing = Standing::over(fleet, catalog::DUMMY_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.finished(&convoy).await;
    let finished = standing.fleet.rows("agent_session", "").await;

    standing.declare_with_a_second_repository(TERMINAL).await;
    let rolled = standing.roll().await;
    assert!(rolled.contains(&format!("relaunched convoy {convoy} in place as launch coder#2")), "{rolled}");
    let relaunched = |row: &Row| {
        text(row, "convoy") == convoy
            && !text(row, "thread_id").is_empty()
            && !finished.iter().any(|earlier| text(earlier, "resource.name") == text(row, "resource.name"))
    };
    standing.fleet.wait_row("the crew launched again", "agent_session", "", relaunched).await;
    standing.one_open_convoy(&convoy).await;
}

// Behaviour (#4957): a roll that changes a standing role's harness choice relaunches its crew in
// the same convoy, on a thread of its own: the crew's earlier launch ran no thread of the harness
// it is relaunched on, so none is resumed.
#[tokio::test(start_paused = true)]
async fn a_roll_onto_another_harness_keeps_the_convoy_and_starts_a_new_thread() {
    let standing = Standing::start().await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    let ready = |vessel: &ResourceObject<flotilla_resources::Vessel>| {
        vessel.spec.convoy_ref == convoy
            && vessel.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::VesselPhase::Ready)
    };
    standing.fleet.wait("the crew's terminal launch ready", ready).await;

    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let rolled = standing.roll().await;
    assert!(rolled.starts_with(&format!("ConvoyEnsure/{ENSURE} relaunched convoy {convoy} in place as launch ")), "{rolled}");
    assert!(rolled.contains("agents: "), "the roll says what changed: {rolled}");

    let (relaunched, thread) = standing.identified_launch(&[]).await;
    let sessions = standing.fleet.rows("agent_session", "").await;
    let continued: Vec<&str> = sessions
        .iter()
        .filter(|row| text(row, "resource.name") != relaunched && text(row, "thread_id") == thread)
        .map(|row| text(row, "resource.name"))
        .collect();
    assert!(continued.is_empty(), "{relaunched} starts a thread of its own, {thread}, which no earlier launch ran: {continued:?}");
    standing.one_open_convoy(&convoy).await;
}

// Behaviour (#4957): a standing crew member its supervisor fails, while its vessel still runs, is
// relaunched in the role's one convoy at the cost of a strike, as a failed vessel is: the convoy
// reads the failed seat as a failed work, and so does the role.
#[tokio::test(start_paused = true)]
async fn a_standing_seat_its_supervisor_fails_relaunches_in_the_convoy_with_a_strike() {
    use flotilla_protocol::CrewSupervisionAction;

    // The crew stalls proposing its failure, which only its supervisor can decide.
    let standing = Standing::start_with("fail_rate = 1.0").await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    let stalled = |status: &flotilla_resources::ConvoyStatus| {
        status
            .crew_work
            .get("coder")
            .and_then(|crew| crew.get("coder"))
            .is_some_and(|work| work.phase == flotilla_resources::CrewWorkPhase::Stalled)
    };
    standing
        .fleet
        .wait("the coder stalled", |stalling: &ResourceObject<Convoy>| {
            stalling.metadata.name == convoy && stalling.status.as_ref().is_some_and(stalled)
        })
        .await;
    let ready = |vessel: &ResourceObject<flotilla_resources::Vessel>| {
        vessel.spec.convoy_ref == convoy
            && vessel.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::VesselPhase::Ready)
    };
    assert!(standing.fleet.every::<flotilla_resources::Vessel>().await.iter().any(ready), "its vessel still runs");

    let failed = standing
        .fleet
        .execute(CommandAction::CrewSupervise {
            namespace: Some(NAMESPACE.into()),
            convoy: convoy.clone(),
            vessel: "coder".into(),
            role: "coder".into(),
            operation: CrewSupervisionAction::Fail,
            message: "Supervisor decision.".into(),
            actor_crew_id: None,
        })
        .await;
    assert!(!matches!(failed, CommandValue::Error { .. }), "{failed:?}");

    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.clone() };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10 * 60);
    loop {
        let CommandValue::ConvoyExplanation(explained) = standing.fleet.execute(explain.clone()).await else { panic!("an explanation") };
        if let Some(relaunch) = explained.launches.iter().find(|launch| launch.why == "failure") {
            assert!(relaunch.launches.iter().any(|launch| launch == "coder#2"), "the crew's second launch: {:?}", explained.launches);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the failed seat was never relaunched: {:?}", explained.launches);
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    standing.one_open_convoy(&convoy).await;
    // Its relaunched crew may stall again; the first failure is struck either way.
    let struck = |set: &flotilla_protocol::ResultSet| {
        set.rows.as_standing_roles().into_iter().flatten().any(|row| row.resource.name == ENSURE && row.strikes >= 1)
    };
    standing.fleet.wait_query(flotilla_protocol::QueryId::StandingRoles { scope: None }, struck).await;
}
