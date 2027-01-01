//! A standing role keeps one convoy (#4957): a roll relaunches its crew in that convoy, and the
//! crew's harness thread carries over where the harness is unchanged. Its crew is a feeder of the
//! dummy harness on a host-direct vessel, so its threads are read off its AgentSessions.

use crate::text;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix};
use flotilla_environment::environment::dummy::AGENT_HELLO;
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::{
    ConvoyPhase, DeclaredRole, FulfilmentKind, Project, ProjectRepositorySpec, Repository, RepositoryKey, RepositorySpec,
    StandingConfiguration, WorkflowTemplate, CONVOY_LABEL,
};
use flotilla_store::PreparedSnapshots;

use crate::{
    host_direct_kind,
    inbox_view::{invoke, offered, verbs},
    standing_roles::{self, holds, role_row},
    vessel_providers::{ended as ended_by_hand, told, LOST_ITS_CHECKOUT, MINUTE},
};

/// The role, as an operator addresses its convoy.
const ROLE: &str = "governor@fleet";
pub(crate) const TERMINAL: &str = "coding=dummy";
pub(crate) const FEEDER: &str = "coding=dummy:feeder";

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

    /// Declares the role on `repositories`, its coder chosen as `choice`, as its git
    /// does.
    pub(crate) async fn declare(&self, repositories: Vec<RepositoryKey>, choice: &str) {
        self.declare_as(repositories, choice, None).await;
    }

    /// [`Self::declare`], placed for `reason`: a change to it drifts from what was started.
    async fn declare_as(&self, repositories: Vec<RepositoryKey>, choice: &str, reason: Option<&str>) {
        let mut project = self.fleet.get::<Project>("fleet").await.expect("project").spec;
        project.repositories = repositories.iter().map(|key| ProjectRepositorySpec::builder().repo(key.clone()).build()).collect();
        self.fleet.apply::<Project>("fleet", project).await;
        let configuration = StandingConfiguration::builder()
            .workflow_ref("standing-workflow".into())
            .placement_policy(self.kind.clone())
            .repositories(repositories)
            .agent_overrides(vec![choice.parse().expect("the dummy harness declares it")])
            .maybe_escalation_reason(reason.map(str::to_owned))
            .build();
        standing_roles::declare_roles(&self.fleet, "fleet", vec![DeclaredRole { role: "governor".into(), title: None, configuration }])
            .await;
    }

    /// The role's convoys.
    async fn convoys(&self) -> Vec<ConvoyRead> {
        self.fleet.every_convoy().await.into_iter().filter(|convoy| holds(convoy, "fleet", "governor")).collect()
    }

    /// The role's one convoy, once Active.
    pub(crate) async fn active_convoy(&self) -> String {
        let active = self
            .fleet
            .wait_convoy("the role's convoy Active", |convoy: &ConvoyRead| {
                holds(convoy, "fleet", "governor") && convoy.phase == ConvoyPhase::Active
            })
            .await;
        active.launch.name
    }

    /// Waits until the role's crew has kept its promises, its convoy `convoy` Landing.
    pub(crate) async fn finished(&self, convoy: &str) {
        self.fleet
            .wait_convoy_named(convoy, "the role's convoy Landing", |landing: &ConvoyRead| landing.phase == ConvoyPhase::Landing)
            .await;
    }

    /// Declares the role on a second repository of the forge as well, its coder chosen as `choice`:
    /// a drift for a roll to apply. The repository's key.
    async fn declare_with_a_second_repository(&self, choice: &str) -> RepositoryKey {
        let added = self.second_repository().await;
        self.declare(vec![self.repository.key(), added.key()], choice).await;
        added.key()
    }

    /// A second repository of the forge, just added: a roll onto it waits for its default branch.
    pub(crate) async fn second_repository(&self) -> RepositorySpec {
        let added = RepositorySpec::remote(format!("{}/dummy/second.git", self.forge.https_url.trim_end_matches('/')))
            .and_then(|spec| spec.on_forge(&self.forge))
            .expect("the added repository");
        self.fleet.apply::<Repository>(&added.key().to_string(), added.clone()).await;
        added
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

    /// The command that rolls the role.
    pub(crate) fn rolling(&self) -> CommandAction {
        CommandAction::ConvoyRoll { namespace: Some(NAMESPACE.into()), name: ROLE.into() }
    }

    pub(crate) async fn roll(&self) -> String {
        standing_roles::rolled(&self.fleet, ROLE).await
    }

    /// The crew's session in `convoy`, once it is identified with a thread.
    async fn crew_started(&self, convoy: &str) -> Row {
        let started = |row: &Row| text(row, "convoy") == convoy && !text(row, "thread_id").is_empty();
        self.fleet.wait_row("the crew started", "agent_session", "", started).await
    }

    /// Where a crew with no repository starts on the role's host.
    fn checkout_root(&self) -> std::path::PathBuf {
        self.fleet.config_dir().parent().expect("the host's home").join("dev/flotilla-repos")
    }

    /// Puts a file where the crew's working directory is, keeping the directory aside.
    fn block_checkout_root(&self) {
        let root = self.checkout_root();
        std::fs::rename(&root, root.with_extension("aside")).expect("set the directory aside");
        std::fs::write(&root, "").expect("a file in its place");
    }

    fn restore_checkout_root(&self) {
        let root = self.checkout_root();
        std::fs::remove_file(&root).expect("remove the file");
        std::fs::rename(root.with_extension("aside"), &root).expect("put the directory back");
    }

    /// The role's row, held for a person, who is told.
    async fn held(&self) -> Row {
        let told = |row: &Row| text(row, "body").contains("3 consecutive launches failed");
        self.fleet.wait_row("the hold waits for a person", "inbox", "", told).await;
        role_row(&self.fleet, "governor", |row| row["standing.held"] == true).await
    }

    /// The crew launches started in `convoy`, one entry for each start.
    async fn launches(&self, convoy: &str) -> Vec<Vec<String>> {
        let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.into() };
        let CommandValue::ConvoyExplanation(explained) = self.fleet.execute(explain).await else { panic!("an explanation") };
        explained.launches.into_iter().map(|launch| launch.launches).collect()
    }

    /// What the role's hold tells its person, if one waits.
    async fn told(&self) -> Option<String> {
        let CommandValue::PersonInbox(inbox) = self.fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await
        else {
            panic!("a person inbox")
        };
        inbox.items.into_iter().map(|item| item.body).find(|body| body.contains("3 consecutive launches failed"))
    }

    /// Rolls the role, whose crew chosen as `choice` runs in `convoy`, while its working directory
    /// cannot be entered, until its failed launches stop it; then the directory is put back.
    async fn stopped_by_failed_launches(&self, convoy: &str, choice: &str) {
        self.block_checkout_root();
        self.declare_as(Vec::new(), choice, Some("project")).await;
        self.roll().await;
        let stopped = self.held().await;
        assert_eq!((stopped["standing.failures"].as_u64(), text(&stopped, "metadata.name")), (Some(3), convoy));
        self.restore_checkout_root();
    }

    /// Asserts the role runs in `convoy` with no failed launch counted and nothing waiting.
    async fn started_again(&self, convoy: &str) {
        let running = role_row(&self.fleet, "governor", |row| row["standing.failures"] == 0).await;
        assert!(running["standing.next_start"].is_null() && running["standing.held"] == false, "{running:?}");
        assert_eq!(self.told().await, None, "the hold no longer waits for a person");
        self.one_open_convoy(convoy).await;
    }

    /// The prepared snapshots held that are `convoy`'s own.
    async fn snapshots_of(&self, convoy: &str) -> PreparedSnapshots {
        let own = |labels: &std::collections::BTreeMap<String, String>| labels.get(CONVOY_LABEL).is_some_and(|owner| owner == convoy);
        let workflows = self.fleet.list::<WorkflowTemplate>().await.into_iter().map(|held| held.metadata);
        let placements = self.fleet.list::<FulfilmentKind>().await.into_iter().map(|held| held.metadata);
        PreparedSnapshots {
            workflows: workflows.filter(|held| own(&held.labels)).map(|held| held.name).collect(),
            placements: placements.filter(|held| own(&held.labels)).map(|held| held.name).collect(),
        }
    }

    /// Asserts the role is still the one convoy `convoy`, open.
    async fn one_open_convoy(&self, convoy: &str) {
        let convoys = self.convoys().await;
        assert_eq!(convoys.iter().map(|convoy| convoy.launch.name.as_str()).collect::<Vec<_>>(), [convoy], "the role keeps its convoy");
        let status = &convoys[0];
        assert!(!status.phase.is_terminal(), "{:?}: {:?}", status.phase, status.message());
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
    assert!(rolled.starts_with(&format!("{ROLE} relaunched convoy {convoy} in place as launch ")), "{rolled}");
    assert!(rolled.contains(&format!("repository added: {added}")), "the roll says what changed: {rolled}");

    let (relaunched, continued) = standing.identified_launch(&[first]).await;
    assert_eq!(continued, thread, "{relaunched} continues the crew's thread");
    standing.one_open_convoy(&convoy).await;
    let convoy = standing.fleet.convoy(&convoy).expect("the rolled convoy");
    let repositories: Vec<_> = convoy.launch.repositories().iter().map(|repository| repository.repo_ref.clone()).collect();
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

/// A standing role whose crew was rolled at work, its dummy clones configured as `vcs`: the role, its convoy,
/// and the earlier vessel's environment, kept for the clone in it.
async fn rolled(vcs: &str) -> (Standing, String, String) {
    let fleet = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").tender(true).start().await;
    let standing = Standing::over(fleet, catalog::DUMMY_CLOUD_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.crew_started(&convoy).await;
    let vessel = |row: &Row| text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-");
    let earlier = text(&standing.fleet.wait_row("its vessel", "environment", "", vessel).await, "resource.name").to_owned();
    standing.declare(vec![standing.repository.key()], "coding=dummy:tui").await;
    standing.roll().await;
    let next = |row: &Row| vessel(row) && text(row, "resource.name") != earlier;
    standing.fleet.wait_row("its next vessel", "environment", "", next).await;
    tokio::time::sleep(MINUTE).await;
    assert_eq!(standing.fleet.counts().live_environments, 2, "the earlier vessel is kept for its clone");
    (standing, convoy, earlier)
}

const UNPUSHED: &str = "unpushed_rate = 1.0";

// Behaviour: a rolled crew's earlier vessel, kept for the clone in it, is lost behind flotilla's back
// after its own launch ended: it is gone, or stopped with nothing unpushed in it. It is removed while the
// convoy goes on, with nobody told, and when the convoy ends nothing holds up the vessel the crew runs in.
#[tokio::test(start_paused = true)]
async fn a_rolled_crews_earlier_vessel_that_is_lost_holds_up_nothing_when_its_convoy_ends() {
    for stopped in [false, true] {
        let (standing, convoy, earlier) = rolled("").await;
        let fleet = &standing.fleet;
        assert!(if stopped { fleet.vendor().stop(&earlier) } else { fleet.vendor().vanish(&earlier) });
        let ended = |row: &Row| text(row, "resource.name") == earlier && text(row, "state") == "Gone";
        fleet.wait_row("the earlier vessel's end", "environment", "", ended).await;
        // Past the grace a stopped vessel with a checkout of its own is left for.
        tokio::time::sleep(15 * MINUTE).await;
        assert_eq!(fleet.counts().live_environments, 1, "stopped {stopped}");
        assert_eq!(told(fleet, LOST_ITS_CHECKOUT).await, [""; 0], "stopped {stopped}: nothing was lost");
        ended_by_hand(fleet, &convoy).await;
        tokio::time::sleep(15 * MINUTE).await;
        assert_eq!(fleet.counts().live_environments, 0, "stopped {stopped}");
    }
}

// Behaviour: a rolled crew's earlier vessel that stops with unpushed work in its clone is kept past every
// sweep while the convoy goes on, across a daemon restart too. Once the convoy ends, a person is asked
// about it.
#[tokio::test(start_paused = true)]
async fn a_rolled_crews_earlier_vessel_that_stops_keeps_its_unpushed_work() {
    for restarted in [false, true] {
        let (mut standing, convoy, earlier) = rolled(UNPUSHED).await;
        assert!(standing.fleet.vendor().stop(&earlier));
        for _ in 0..2 {
            tokio::time::sleep(30 * MINUTE).await;
            let counts = standing.fleet.counts();
            assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 2), "restarted {restarted}: {counts:?}");
            assert_eq!(told(&standing.fleet, LOST_ITS_CHECKOUT).await, [""; 0], "restarted {restarted}: nothing is lost");
            if restarted {
                standing.fleet = standing.fleet.restart().await;
            }
        }
        ended_by_hand(&standing.fleet, &convoy).await;
        tokio::time::sleep(30 * MINUTE).await;
        let asked = told(&standing.fleet, "could not be removed").await;
        assert_eq!(asked.iter().filter(|one| one.contains(&earlier)).count(), 1, "restarted {restarted}: {asked:?}");
        assert_eq!(standing.fleet.counts().environments_destroyed, 0, "restarted {restarted}");
    }
}

// Behaviour: a rolled crew's earlier vessel that is gone took the unpushed work in its clone along. A person
// is told once, while the convoy goes on, whether its vendor removed it running or stopped, and by a
// restarted daemon too.
#[tokio::test(start_paused = true)]
async fn a_rolled_crews_work_that_went_with_its_earlier_vessel_is_told_to_a_person_once() {
    for stopped in [false, true] {
        let (standing, convoy, earlier) = rolled(UNPUSHED).await;
        if stopped {
            assert!(standing.fleet.vendor().stop(&earlier));
            tokio::time::sleep(5 * MINUTE).await;
        }
        assert!(standing.fleet.vendor().vanish(&earlier));
        tokio::time::sleep(30 * MINUTE).await;
        let lost = told(&standing.fleet, LOST_ITS_CHECKOUT).await;
        let says = |one: &String| one.contains(&earlier) && one.contains("It held work that was not pushed");
        assert!(matches!(lost.as_slice(), [one] if says(one)), "stopped {stopped}: {lost:?}");
        standing.one_open_convoy(&convoy).await;
        let fleet = standing.fleet.restart().await;
        tokio::time::sleep(30 * MINUTE).await;
        assert_eq!(told(&fleet, LOST_ITS_CHECKOUT).await, lost, "stopped {stopped}: told once");
    }
}

// Behaviour: a roll releases the snapshots it replaces and keeps those the convoy now runs by, which
// the convoy's end releases.
#[tokio::test(start_paused = true)]
async fn a_convoy_keeps_only_the_snapshots_it_runs_by() {
    let fleet = TestDaemon::builder().tender(true).start().await;
    let standing = Standing::over(fleet, catalog::DUMMY_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    let runs_by = || {
        let convoy = standing.fleet.convoy(&convoy).expect("the convoy");
        PreparedSnapshots::of(convoy.launch.admission.as_ref().expect("admitted"))
    };
    let first = runs_by();
    assert_eq!(standing.snapshots_of(&convoy).await, first);
    assert!(!first.workflows.is_empty() && !first.placements.is_empty(), "{first:?}");

    // Its crew's harness choice is frozen in its workflow snapshot.
    standing.declare(vec![standing.repository.key()], "coding=dummy:tui").await;
    standing.roll().await;
    let second = runs_by();
    assert_ne!(second.workflows, first.workflows, "the roll froze another workflow");
    assert_eq!(standing.snapshots_of(&convoy).await, second);

    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.clone(), reason: "done".into() };
    let abandoned = standing.fleet.execute(abandon).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    for name in &second.workflows {
        standing.fleet.wait_gone::<WorkflowTemplate>(name).await;
    }
    for name in &second.placements {
        standing.fleet.wait_gone::<FulfilmentKind>(name).await;
    }
}

// Behaviour: a crew with no repository starts on a host that never held a checkout.
#[tokio::test(start_paused = true)]
async fn a_crew_with_no_repository_starts_on_a_host_that_never_held_a_checkout() {
    let standing = Standing::start().await;
    standing.declare(Vec::new(), FEEDER).await;
    standing.active_convoy().await;
    standing.identified_launch(&[]).await;
}

// Behaviour: a crew with no repository starts in a vessel whose image holds no workspace,
// in a directory of its own, whether it is a terminal or a feeder and whatever provides the vessel.
#[tokio::test(start_paused = true)]
async fn a_crew_with_no_repository_starts_on_an_image_with_no_workspace() {
    let docker = (catalog::DUMMY_FULFILMENT_KIND, TERMINAL);
    let docker_feeder = (catalog::DUMMY_FEEDER_FULFILMENT_KIND, FEEDER);
    let drydock = (catalog::DUMMY_CLOUD_FULFILMENT_KIND, TERMINAL);
    for (kind, choice) in [docker, docker_feeder, drydock] {
        let fleet = TestDaemon::builder().agent("turn_delay_ms = 86400000").tender(true).start().await;
        let standing = Standing::over(fleet, kind.to_owned()).await;
        standing.declare(Vec::new(), choice).await;
        let convoy = standing.active_convoy().await;
        let session = standing.crew_started(&convoy).await;
        // Only a terminal's session is read with the directory it started in.
        if choice == TERMINAL {
            assert!(!["", "/"].contains(&text(&session, "cwd")), "{kind}: the crew started in a directory of its own");
        }
        let role = role_row(&standing.fleet, "governor", |row| text(row, "metadata.name") == convoy).await;
        assert_eq!(role["standing.failures"], 0, "{kind} {choice}: it started at the first launch");
    }
}

// Behaviour (#5638): a vessel that stops answering while its crew is launched in it leaves the launch
// waiting, terminal or feeder. Once its vendor says it was killed for memory, the crew starts in a new
// vessel; if it answers again, the crew starts in the one it had. Neither is a failure of the role.
#[tokio::test(start_paused = true)]
async fn a_vessel_that_stops_answering_as_its_crew_launches_is_waited_for() {
    let ways =
        [(catalog::DUMMY_CLOUD_FULFILMENT_KIND, TERMINAL, "terminal_session"), (catalog::DUMMY_FEEDER_FULFILMENT_KIND, FEEDER, "process")];
    for ((kind, choice, table), killed) in ways.into_iter().flat_map(|way| [(way, true), (way, false)]) {
        let case = format!("{choice}, killed: {killed}");
        let fleet = TestDaemon::builder().agent("turn_delay_ms = 86400000").tender(true).start().await;
        let standing = Standing::over(fleet, kind.to_owned()).await;
        standing.fleet.vendor().hold_directories(true);
        standing.declare(Vec::new(), choice).await;
        let vessel = |row: &Row| text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-");
        let vessel = standing.fleet.wait_row("the crew's vessel", "environment", "", vessel).await;
        let vessel = text(&vessel, "resource.name").to_owned();
        standing.fleet.wait_row("the crew's launch", table, "", |row| text(row, "state") == "Requested").await;
        // Under way, making the crew's directory, as the link drops.
        tokio::time::sleep(AGENT_HELLO / 10).await;
        assert!(standing.fleet.vendor().drop_link(&vessel, true));
        standing.fleet.vendor().hold_directories(false);
        tokio::time::sleep(AGENT_HELLO * 4).await;
        let waiting = standing.fleet.rows(table, "").await;
        let states: Vec<_> = waiting.iter().map(|row| text(row, "state")).collect();
        assert_eq!(states, ["Requested"], "{case}: {waiting:?}");

        if killed {
            assert!(standing.fleet.vendor().kill_for_memory(&vessel));
        } else {
            assert!(standing.fleet.vendor().drop_link(&vessel, false));
        }
        standing.fleet.wait_row("the launch started", table, "", |row| text(row, "state") == "Realised").await;
        assert_eq!(standing.fleet.counts().environments_provisioned, if killed { 2 } else { 1 }, "{case}");
        let convoy = standing.active_convoy().await;
        let role = role_row(&standing.fleet, "governor", |row| text(row, "metadata.name") == convoy).await;
        assert_eq!(role["standing.failures"], 0, "{case}");
    }
}

// Behaviour (#5474): a daemon that restarts beside a vessel whose agent answers nothing, set up for
// a crew that is not in it yet, waits to make the crew's directory there. Terminal or feeder, the
// launch stays requested, the vessel is kept, and the crew starts in it, once, when the agent answers.
#[tokio::test(start_paused = true)]
async fn a_crew_with_no_repository_waits_for_its_vessels_silent_agent() {
    for (kind, choice, table) in
        [(catalog::DUMMY_FULFILMENT_KIND, TERMINAL, "terminal_session"), (catalog::DUMMY_FEEDER_FULFILMENT_KIND, FEEDER, "process")]
    {
        let fleet = TestDaemon::builder().agent("turn_delay_ms = 86400000").tender(true).start().await;
        let mut standing = Standing::over(fleet, kind.to_owned()).await;
        // The first daemon stops before the crew's directory is made, so before the crew starts.
        standing.fleet.vendor().hold_directories(true);
        standing.declare(Vec::new(), choice).await;
        let vessel = |row: &Row| text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-");
        let vessel = standing.fleet.wait_row("the crew's vessel", "environment", "", vessel).await;
        let vessel = text(&vessel, "resource.name").to_owned();
        let stopped = standing.fleet.stop().await;
        assert!(stopped.vendor().silence_agent(&vessel, true));
        stopped.vendor().hold_directories(false);
        standing.fleet = stopped.start().await;
        tokio::time::sleep(AGENT_HELLO * 20).await;
        let waiting = standing.fleet.rows(table, "").await;
        let states: Vec<_> = waiting.iter().map(|row| text(row, "state")).collect();
        assert_eq!(states, ["Requested"], "{choice}: {waiting:?}");

        assert!(standing.fleet.vendor().silence_agent(&vessel, false));
        standing.fleet.wait_row("the launch started", table, "", |row| text(row, "state") == "Realised").await;
        let launches = standing.fleet.rows(table, "").await;
        let counts = standing.fleet.counts();
        assert_eq!((launches.len(), counts.environments_provisioned, counts.environments_destroyed), (1, 1, 0), "{choice}: {counts:?}");
        assert_eq!(text(&launches[0], "environment"), vessel, "{choice}: in the vessel it had");
    }
}

// Behaviour: only a crew with no repository is given its directory. A crew whose checkout is
// gone does not start in an empty directory in its place: its launch fails, naming the checkout.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_checkout_is_gone_does_not_start_in_an_empty_one() {
    let standing = Standing::start().await;
    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let convoy = standing.active_convoy().await;
    standing.identified_launch(&[]).await;
    let realised = standing.fleet.wait_row("its checkout", "checkout", "", |row| text(row, "state") == "Realised").await;
    let checkout = std::path::PathBuf::from(text(&realised, "path"));
    std::fs::remove_dir_all(&checkout).expect("lose the checkout");

    standing.declare_as(vec![standing.repository.key()], FEEDER, Some("project")).await;
    standing.roll().await;
    standing.held().await;
    let told = standing.told().await.expect("the hold waits for a person");
    assert!(told.contains(&checkout.display().to_string()), "{told}");
    assert!(!checkout.exists(), "nothing stands in for the checkout");
    standing.one_open_convoy(&convoy).await;
}

// Behaviour: a role whose launches failed three times stays stopped, whatever time passes. The
// person is told what failed, by the directory that could not be entered, and the command that
// starts it again, which a refused resume names too. That roll, with no change to apply, starts
// the crew in the same convoy on its own thread, with no failure counted.
#[tokio::test(start_paused = true)]
async fn a_roll_starts_a_role_stopped_by_failed_launches_again_on_its_thread() {
    let standing = Standing::start().await;
    standing.declare(Vec::new(), FEEDER).await;
    let convoy = standing.active_convoy().await;
    let (first, thread) = standing.identified_launch(&[]).await;
    standing.stopped_by_failed_launches(&convoy, FEEDER).await;

    let command = format!("flotilla convoy roll {ROLE}");
    let told = standing.told().await.expect("the hold waits for a person");
    let root = standing.checkout_root().display().to_string();
    assert!(told.contains(&root) && told.contains(&command), "{told}");
    let resume = CommandAction::ConvoyResume {
        invocation: None,
        namespace: Some(NAMESPACE.into()),
        name: convoy.clone(),
        prompt: "Carry on.".into(),
        vessel: None,
        role: None,
        reopen: false,
    };
    let resumed = standing.fleet.execute(resume).await;
    let CommandValue::Error { message: refused } = resumed else { panic!("a stopped crew takes no message: {resumed:?}") };
    assert!(refused.contains(&command), "{refused}");

    let launches = standing.launches(&convoy).await;
    tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
    assert_eq!(standing.launches(&convoy).await, launches, "nothing starts it but a person");

    let rolled = standing.roll().await;
    assert!(rolled.contains(&format!("relaunched convoy {convoy} in place as launch coder#5")), "{rolled}");
    let (_, continued) = standing.identified_launch(&[first]).await;
    assert_eq!(continued, thread, "the crew continues its thread");
    standing.started_again(&convoy).await;
}

// Behaviour: a roll that also applies a changed declaration starts a stopped role again likewise.
// Its crew runs in a terminal, whose failed launch names the directory as a feeder's does.
#[tokio::test(start_paused = true)]
async fn a_roll_onto_a_change_starts_a_role_stopped_by_failed_launches_again() {
    let standing = Standing::start().await;
    standing.declare(Vec::new(), TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.crew_started(&convoy).await;
    standing.stopped_by_failed_launches(&convoy, TERMINAL).await;
    let told = standing.told().await.expect("the hold waits for a person");
    assert!(told.contains(&standing.checkout_root().display().to_string()), "{told}");

    standing.declare_as(Vec::new(), TERMINAL, Some("role")).await;
    let rolled = standing.roll().await;
    assert!(rolled.contains("reason for its placement: ") && rolled.contains("coder#5"), "{rolled}");
    standing.fleet.wait_row("the crew started again", "vessels", "", crate::ready_vessel_of(&convoy)).await;
    standing.started_again(&convoy).await;
}

// Behaviour (#4957): a roll that changes a standing role's harness choice relaunches its crew in
// the same convoy, on a thread of its own: the crew's earlier launch ran no thread of the harness
// it is relaunched on, so none is resumed.
#[tokio::test(start_paused = true)]
async fn a_roll_onto_another_harness_keeps_the_convoy_and_starts_a_new_thread() {
    let standing = Standing::start().await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.fleet.wait_row("the crew's vessel ready", "vessels", "", crate::ready_vessel_of(&convoy)).await;

    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let rolled = standing.roll().await;
    assert!(rolled.starts_with(&format!("{ROLE} relaunched convoy {convoy} in place as launch ")), "{rolled}");
    assert!(rolled.contains("agent for coding: was dummy, now dummy with shape feeder"), "the roll says what changed: {rolled}");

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
// relaunched in the role's one convoy at the cost of a counted failure, as a failed vessel
// is: the convoy reads the failed seat as a failed work, and so does the role.
#[tokio::test(start_paused = true)]
async fn a_standing_seat_its_supervisor_fails_relaunches_in_the_convoy_and_is_counted() {
    use flotilla_protocol::CrewSupervisionAction;

    // The crew stalls proposing its failure, which only its supervisor can decide.
    let standing = Standing::start_with("fail_rate = 1.0").await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    let stalled = |status: &ConvoyRead| {
        status
            .crew
            .get("coder")
            .and_then(|crew| crew.get("coder"))
            .is_some_and(|work| work.phase == flotilla_resources::CrewWorkPhase::Stalled)
    };
    standing.fleet.wait_convoy_named(&convoy, "the coder stalled", |stalling: &ConvoyRead| stalled(stalling)).await;
    assert!(standing.fleet.rows("vessels", "").await.iter().any(crate::ready_vessel_of(&convoy)), "its vessel still runs");

    let failed = standing
        .fleet
        .execute(CommandAction::ConvoyResolveStall {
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
    // Its relaunched crew may stall again; the first failure is counted either way.
    let counted = |row: &Row| row["standing.failures"].as_u64() >= Some(1);
    role_row(&standing.fleet, "governor", counted).await;
    // While that crew runs, the role waits for no start.
    let running = role_row(&standing.fleet, "governor", |row| counted(row) && row["status.phase"] == "Active").await;
    assert!(running["standing.next_start"].is_null(), "{running:?}");
}

/// What waits on the person.
const WAITING: &str = r#"to == "operator" && state == "waiting""#;

// Behaviour: a standing role whose settings changed while it runs is told to a person in words: which
// role of which project, and each setting before and after. They relaunch it from the message, which
// asks first, naming it, and the message goes once the role runs with its new settings. Nothing is
// offered to type.
#[tokio::test(start_paused = true)]
async fn a_person_relaunches_a_role_with_old_settings_from_its_message() {
    let standing = Standing::start().await;
    let fleet = &standing.fleet;
    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let convoy = standing.active_convoy().await;
    let (first, _) = standing.identified_launch(&[]).await;

    standing.declare_as(vec![standing.repository.key()], TERMINAL, Some("project")).await;
    let drifted = fleet.wait_row("the drift told", "inbox", WAITING, |row| text(row, "kind") == "fault").await;
    assert_eq!(text(&drifted, "title"), "The fleet governor is running with old settings");
    assert_eq!(
        text(&drifted, "body"),
        "The fleet governor is running with old settings\n\n\
         What changed since it started:\n\n\
         - Agent for coding: was dummy with shape feeder, now dummy\n\
         - Reason for its placement: was not set, now project\n\n\
         Relaunch it to use the new settings, or acknowledge this to leave it as it is. \
         `flotilla convoy roll governor@fleet` relaunches it from a terminal."
    );
    assert_eq!(offered(fleet, &drifted).await, ["message.acknowledge", "message.relaunch"]);
    let verb = verbs(fleet).await.into_iter().find(|verb| text(verb, "name") == "message.relaunch").expect("the verb");
    assert!(verb["broken"].is_null(), "{verb:?}");
    let asks = text(&verb, "confirm").replace("{relaunches}", text(&drifted, "relaunches"));
    assert_eq!(asks, "Relaunch the fleet governor with the new settings? Its agent stops where it is and starts again.");

    let address = text(&drifted, "address");
    let relaunched = invoke(fleet, "message.relaunch", address, serde_json::json!({})).await;
    assert_eq!(relaunched["status"], serde_json::json!("done"), "{relaunched}");
    let its = format!("address == {}", drifted["address"]);
    let over = fleet.wait_row("the message gone", "inbox", &its, |row| text(row, "state") == "over").await;
    assert_eq!(offered(fleet, &over).await, ["message.acknowledge"], "there is nothing left to relaunch");
    assert!(fleet.rows("inbox", WAITING).await.is_empty(), "nothing waits");
    fleet
        .wait_row("the crew launched again", "agent_session", "", |row| {
            text(row, "convoy") == convoy && text(row, "resource.name") != first && !text(row, "thread_id").is_empty()
        })
        .await;
    standing.one_open_convoy(&convoy).await;
}

// Behaviour: a repository added to the role is told by its address, not by its key.
#[tokio::test(start_paused = true)]
async fn a_drift_names_a_repository_by_its_address() {
    let standing = Standing::start().await;
    standing.declare(vec![standing.repository.key()], FEEDER).await;
    standing.active_convoy().await;
    let added = standing.second_repository().await;
    standing.declare(vec![standing.repository.key(), added.key()], FEEDER).await;
    let drifted = standing.fleet.wait_row("the drift told", "inbox", WAITING, |row| text(row, "kind") == "fault").await;
    let told = format!("\n- Repository added: {}\n", added.live_remote().expect("its address"));
    assert!(text(&drifted, "body").contains(&told), "{drifted:?}");
}

// Behaviour: acknowledging the message leaves the role as it runs: it is not told again.
#[tokio::test(start_paused = true)]
async fn an_acknowledged_drift_leaves_the_role_as_it_is() {
    let standing = Standing::start().await;
    let fleet = &standing.fleet;
    standing.declare(vec![standing.repository.key()], FEEDER).await;
    let convoy = standing.active_convoy().await;
    standing.declare_as(vec![standing.repository.key()], FEEDER, Some("project")).await;
    let drifted = fleet.wait_row("the drift told", "inbox", WAITING, |row| text(row, "kind") == "fault").await;
    let launches = standing.launches(&convoy).await;
    let taken = invoke(fleet, "message.acknowledge", text(&drifted, "address"), serde_json::json!({})).await;
    assert_eq!(taken["status"], serde_json::json!("done"), "{taken}");
    tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
    assert!(fleet.rows("inbox", WAITING).await.is_empty(), "it is not told again");
    assert_eq!(standing.launches(&convoy).await, launches, "its crew runs on");
    // A message that tells of no such role relaunches nothing.
    let other = invoke(fleet, "message.relaunch", "fleet:lab/role:operator/message:none", serde_json::json!({})).await;
    assert_ne!(other["status"], serde_json::json!("done"), "{other}");
}
