//! What a vessel gets from its host, whichever provider makes it: flotilla's own Docker provider,
//! or a drydockd (#5159). Each behaviour is written once and run over both.

use crate::{message_delivery::operator_message, moved_crews::down_for_a_week, text};
use flotilla_resources::convoy_reads::ConvoyRead;
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_environment::environment::dummy::{AGENT_HELLO, DUMMY_MEMORY_BYTES, DUMMY_MEMORY_LIMIT_BYTES};
use flotilla_protocol::{environment::EnvironmentRuntimeObservation, table::Row, CommandAction, CommandValue};
use flotilla_provider_runtime::probe::PROBE_TIMEOUT;
use flotilla_resources::ConvoyPhase;

/// Runs each behaviour, given the fulfilment kind its vessels are placed by, over both providers.
macro_rules! over_both_providers {
    ($($behaviour:ident),+ $(,)?) => {
        mod docker {
            $(#[tokio::test(start_paused = true)]
            async fn $behaviour() {
                super::$behaviour(flotilla_dummy_fleet::catalog::DUMMY_FULFILMENT_KIND).await;
            })+
        }
        mod drydock {
            $(#[tokio::test(start_paused = true)]
            async fn $behaviour() {
                super::$behaviour(flotilla_dummy_fleet::catalog::DUMMY_CLOUD_FULFILMENT_KIND).await;
            })+
        }
    };
}

pub(crate) use over_both_providers;

over_both_providers!(
    a_crew_whose_vessel_was_replaced_leaves_none_when_it_ends,
    a_restarted_daemon_adopts_its_running_vessels,
    a_restarted_daemon_leaves_the_checkouts_in_its_vessels_to_them,
    a_command_that_fails_once_as_the_daemon_restarts_costs_a_crew_nothing,
    a_crew_whose_vessel_cannot_be_looked_at_keeps_its_session_until_it_can,
    a_silent_agent_holds_up_no_other_crew_at_a_daemon_start,
    a_tool_that_hangs_as_the_daemon_restarts_costs_a_crew_nothing,
    a_crew_still_being_seated_as_the_daemon_restarts_waits_for_its_silent_vessel,
    a_vessels_memory_and_its_kill_for_it_are_explained,
    a_crews_unpushed_work_is_kept_when_its_vessel_goes,
    a_vessel_whose_agent_stays_silent_is_told_to_a_person_until_it_answers,
    a_vessel_is_looked_at_only_as_it_changes,
    a_vessel_that_ends_as_it_is_looked_at_is_lost_at_once
);

pub(crate) async fn realised(daemon: &TestDaemon) -> String {
    let row = daemon.wait_row("a Realised environment", "environment", "", |row| {
        text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-")
    });
    text(&row.await, "resource.name").to_owned()
}

/// Abandons `convoy`, and waits until its teardown is done.
async fn abandoned(daemon: &TestDaemon, convoy: &str) {
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.to_owned(), reason: "the work is not needed".into() };
    assert_eq!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { name: convoy.to_owned() });
    daemon.wait_logged("convoy", convoy, "Retired").await;
}

/// The vessel that replaces `left`, once it is set up.
pub(crate) async fn replaced(daemon: &TestDaemon, left: &str) -> String {
    let next = daemon.wait_row("its replacement", "environment", "", |row| {
        let name = text(row, "resource.name");
        text(row, "state") == "Realised" && name != left && !name.starts_with("host-direct-")
    });
    text(&next.await, "resource.name").to_owned()
}

// A crew whose vessel its vendor removed or stopped goes on in a new one. However that crew
// then ends, across a daemon restart too, nothing of either vessel is left.
async fn a_crew_whose_vessel_was_replaced_leaves_none_when_it_ends(kind: &str) {
    for (stopped, lands) in [(false, false), (true, false), (false, true), (true, true)] {
        let turn = if lands { "turn_delay_ms = 180000" } else { "turn_delay_ms = 86400000" };
        let daemon = TestDaemon::builder().agent(turn).start().await;
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        let left = realised(&daemon).await;
        daemon.wait_convoy("its crew at work", |_| daemon.counts().sessions_launched == 1).await;
        assert!(if stopped { daemon.vendor().stop(&left) } else { daemon.vendor().vanish(&left) });
        replaced(&daemon, &left).await;
        let daemon = daemon.restart().await;
        if lands {
            landed(&daemon, &convoy).await;
            daemon.wait_logged("convoy", &convoy, "Retired").await;
        } else {
            abandoned(&daemon, &convoy).await;
        }
        // Past the grace a stopped vessel with a checkout of its own is left for.
        tokio::time::sleep(Duration::from_secs(15 * 60)).await;
        let counts = daemon.counts();
        assert_eq!(counts.live_environments, 0, "stopped {stopped}, lands {lands}: {counts:?}");
        let checkouts = daemon.rows("checkout", "").await;
        assert!(checkouts.iter().all(|row| text(row, "state") == "Gone"), "stopped {stopped}, lands {lands}: {checkouts:?}");
    }
}

// A stopped vessel whose crew works in its host's checkouts holds nothing more of the crew's:
// it is removed once its replacement runs.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_is_removed_once_its_replacement_runs() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let left = realised(&daemon).await;
    assert!(daemon.vendor().stop(&left));
    let next = replaced(&daemon, &left).await;
    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (1, 1), "{counts:?}");
    assert_eq!(realised(&daemon).await, next, "the replacement runs on");
}

// A stopped vessel no replacement runs for is not taken for replaced: it is left for its grace.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_waits_for_its_replacement_to_run() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let left = realised(&daemon).await;
    daemon.vendor().refuse_provisioning(true);
    assert!(daemon.vendor().stop(&left));
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 1), "{counts:?}");
}

// A vessel that only does not answer is not gone. Its ended crew's checkout waits for it, and
// is released, its unpushed work saved, once it answers.
#[tokio::test(start_paused = true)]
async fn a_checkout_in_a_vessel_that_does_not_answer_is_waited_for() {
    let daemon = TestDaemon::builder().vcs("unpushed_rate = 1.0").agent("turn_delay_ms = 86400000").start().await;
    // The host holds the repository's clone, where the work is saved, from an earlier vessel's worktree.
    let earlier = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_row("its checkout realised", "checkout", "", |row| text(row, "state") == "Realised").await;
    abandoned(&daemon, &earlier).await;

    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let environment = realised(&daemon).await;
    daemon.wait_row("its checkout realised", "checkout", "", |row| text(row, "state") == "Realised").await;
    assert!(daemon.vendor().drop_link(&environment, true));
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.clone(), reason: "the work is not needed".into() };
    assert_eq!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { name: convoy.clone() });
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.checkouts_saved, counts.live_environments), (1, 1), "it is waited for: {counts:?}");

    assert!(daemon.vendor().drop_link(&environment, false));
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    let counts = daemon.counts();
    assert_eq!((counts.checkouts_saved, counts.live_environments), (2, 0), "{counts:?}");
}

// Its record ended Lost, yet the vendor still holds the backing, and in it the crew's own clone, whose
// work nothing can save while it is stopped: the host's sweep removes it only ten minutes later, and
// leaves the vessel's next environment running.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_that_holds_its_crews_clone_is_reclaimed_after_a_grace() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let left = realised(&daemon).await;
    assert!(daemon.vendor().stop(&left));
    daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 2), "within the grace: {counts:?}");
    tokio::time::sleep(Duration::from_secs(4 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (1, 1), "past the grace: {counts:?}");
    assert_ne!(realised(&daemon).await, left);
}

// #5628: an environment whose record has been archived is still this home's to reclaim, and one the
// drydockd made for another of its clients never is.
#[tokio::test(start_paused = true)]
async fn a_leftover_environment_is_reclaimed_after_its_record_is_archived() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000000").archive_store(true).start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let left = realised(&daemon).await;
    daemon.vendor().make_untold("somebody-elses");
    assert!(daemon.vendor().stop(&left));
    daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
    let next = realised(&daemon).await;

    let daemon = down_for_a_week(daemon).await;
    let recorded = daemon.rows("environment", "").await;
    assert!(recorded.iter().all(|row| text(row, "resource.name") != left), "its record is archived: {recorded:?}");
    let held = [&left, &next, "somebody-elses"].map(|name| daemon.vendor().vanish(name));
    assert_eq!(held, [false, true, true], "only the leftover is reclaimed");
}

// #5628: a drydockd lists an environment before it answers the provision that makes it. However
// long that takes, the sweep leaves it alone.
#[tokio::test(start_paused = true)]
async fn an_environment_still_being_provisioned_is_not_reclaimed() {
    let provisioning = format!("realise_delay_ms = {}", 60 * 60 * 1000);
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").environment(&provisioning).start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let requested = |row: &Row| text(row, "state") == "Requested" && !text(row, "resource.name").starts_with("host-direct-");
    let row = daemon.wait_row("a requested environment", "environment", "", requested).await;
    let name = text(&row, "resource.name");
    tokio::time::sleep(Duration::from_secs(55 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 1), "the vendor holds it: {counts:?}");
    let waiting = daemon.rows("environment", "").await;
    assert!(waiting.iter().any(|row| requested(row) && text(row, "resource.name") == name), "still in flight: {waiting:?}");
    assert_eq!(realised(&daemon).await, name);
}

// #5956: a vessel killed for memory while it is still set up drops its connections before its
// drydock says it stopped, and the drydock then takes it up no more. It is Lost for that reason, and
// its convoy goes on in the next one, as after a kill once it runs. When in the pass over running
// environments its set-up ends does not matter: right after one, just before one, or between.
#[tokio::test(start_paused = true)]
async fn a_vessel_killed_for_memory_as_it_is_set_up_is_lost_and_replaced() {
    let pass = Duration::from_secs(60);
    for after in (0..6).map(|part| pass * part / 6) {
        let provisioning = format!("realise_delay_ms = {}", (pass + after).as_millis());
        let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").environment(&provisioning).resync(pass).start().await;
        let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
        let requested = |row: &Row| text(row, "state") == "Requested" && !text(row, "resource.name").starts_with("host-direct-");
        let row = daemon.wait_row("a requested environment", "environment", "", requested).await;
        let name = text(&row, "resource.name").to_owned();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(daemon.vendor().kill_for_memory(&name));

        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        let read = daemon.every_convoy().await.into_iter().find(|read| read.launch.name == convoy).expect("the convoy");
        assert_eq!(read.phase, ConvoyPhase::Active, "{after:?}: {:?}", read.message());
        // It was never up, so what is lost is the vessel: its environment is released with it.
        let environments = daemon.rows("environment", "").await;
        let held = environments.iter().find(|row| text(row, "resource.name") == name).expect("its environment");
        let vessels = daemon.rows("vessel", "").await;
        let lost = |row: &Row| format!("vessel:{}", text(row, "resource.name")) == text(held, "holder") && text(row, "ending") == "Lost";
        assert!(text(held, "state") == "Gone" && vessels.iter().any(lost), "{after:?}: {held:?} {vessels:?}");
        let counts = daemon.counts();
        assert_eq!((counts.environments_provisioned, counts.sessions_launched), (2, 1), "{after:?}: {counts:?}");
        let query = CommandAction::QueryExplainConvoy { namespace: None, name: convoy.clone() };
        let CommandValue::ConvoyExplanation(explanation) = daemon.execute(query).await else { panic!("no explanation of {convoy}") };
        let [loss] = explanation.vessel_losses.as_slice() else { panic!("one loss: {:?}", explanation.vessel_losses) };
        let reason = loss.reason.as_deref().unwrap_or_default();
        assert!(reason.contains(&name) && reason.contains("memory") && reason.contains("exit code 137"), "{after:?}: {reason}");
        assert!(loss.relaunched_at.is_some_and(|at| at > loss.lost_at), "{after:?}: {loss:?}");
    }
}

// #5956: a vessel whose agent exits as it starts has stopped too, but its provider said why its
// set-up failed: its convoy fails with those words, and no other vessel is made to fail alike.
#[tokio::test(start_paused = true)]
async fn a_vessel_whose_agent_does_not_start_fails_its_convoy_with_its_providers_words() {
    let daemon = TestDaemon::builder().start().await;
    daemon.vendor().exit_agents(Some("agent refused by test"));
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let read = daemon.every_convoy().await.into_iter().find(|read| read.launch.name == convoy).expect("the convoy");
    let message = read.message().unwrap_or_default();
    assert_eq!(read.phase, ConvoyPhase::Failed, "{message}");
    assert!(message.contains("agent exited during startup") && message.contains("agent refused by test"), "{message}");
    let counts = daemon.counts();
    assert_eq!((counts.environments_provisioned, counts.sessions_launched), (1, 0), "{counts:?}");
}

async fn landed(daemon: &TestDaemon, convoy: &str) {
    let in_phase = |found: &ConvoyRead| found.phase == ConvoyPhase::Landed;
    daemon.wait_convoy_named(convoy, "Landed", in_phase).await;
}

// A restarted daemon finds its running vessels again: the vendor's backings and
// the crew's process survive, and the convoy lands with nothing provisioned or
// launched twice.
async fn a_restarted_daemon_adopts_its_running_vessels(kind: &str) {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 5000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let name = realised(&daemon).await;
    // Its first hook has been answered, so none is under way when the daemon restarts.
    let working = |row: &crate::Row| text(row, "convoy") == convoy && text(row, "activity") == "Working";
    daemon.wait_row("a working coder", "agent_session", "", working).await;
    let daemon = daemon.restart().await;
    landed(&daemon, &convoy).await;
    let counts = daemon.counts();
    assert_eq!(
        (counts.sessions_launched, counts.environments_provisioned, counts.command_errors, counts.hook_failures),
        (1, 1, 0, 0),
        "{counts:?}"
    );
    // The adopted backing is the one torn down once the convoy lands.
    daemon
        .wait_row("its environment Gone", "environment", "", |row| text(row, "resource.name") == name && text(row, "state") == "Gone")
        .await;
    assert_eq!(daemon.counts().environments_destroyed, 1);
}

// A crew's checkout is in its vessel, where its host cannot look: a restarted daemon keeps the
// checkout as it is recorded, and reports no failure to look at it (#4735).
async fn a_restarted_daemon_leaves_the_checkouts_in_its_vessels_to_them(kind: &str) {
    let crew = WaitingCrew::aboard(kind).await;
    let made = crew.daemon.wait_row("its checkout", "checkout", "", |row| text(row, "state") == "Realised").await;
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let daemon = crew.daemon.restart().await;
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    let rows = daemon.rows("checkout", "").await;
    let kept = rows.iter().find(|row| text(row, "resource.name") == text(&made, "resource.name")).expect("its checkout");
    assert_eq!(text(kept, "state"), "Realised", "{kept:?}");
    let failed: Vec<_> = logs.lines().into_iter().filter(|line| line.contains("kind=\"Checkout\"")).collect();
    assert!(failed.is_empty(), "{failed:?}");
}

/// The command that reads a running vessel's variables.
const VARIABLES: &str = "printf HOME";
/// A command of each part of a look at a running vessel: reading its variables, and detecting its
/// tools.
const LOOKS: [&str; 2] = [VARIABLES, "git --version"];

/// A crew aboard a vessel placed by `kind`, its first turn over and its session waiting.
struct WaitingCrew {
    daemon: TestDaemon,
    convoy: String,
    environment: String,
    turns: u64,
}

impl WaitingCrew {
    async fn aboard(kind: &str) -> Self {
        // Its change request is not merged while the test runs, so it stays aboard.
        let builder = TestDaemon::builder().agent("stall_rate = 1.0").change_request("merge_after_ms = 86400000");
        let daemon = builder.session_log_store(true).start().await;
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        daemon.wait_convoy("a stalled crew", |found: &ConvoyRead| found.stalls().next().is_some()).await;
        // Its turn ends with its Stop hook, after the stall: a restart before then would cut that hook off.
        let idle = |row: &Row| (text(row, "activity"), text(row, "activity_cause")) == ("Idle", "Stop");
        daemon.wait_row("the crew's hooks report it idle", "agent_session", "", idle).await;
        let environment = realised(&daemon).await;
        let turns = daemon.counts().turns_received;
        Self { daemon, convoy, environment, turns }
    }

    /// The daemon restarts, and `times` of its commands containing `naming` in the vessel fail.
    async fn restart_failing(self, naming: &str, times: u64) -> Self {
        assert!(self.daemon.vendor().fail_commands(&self.environment, naming, times));
        Self { daemon: self.daemon.restart().await, ..self }
    }

    async fn send_a_message(&self) {
        self.send("meanwhile").await;
    }

    async fn send(&self, name: &str) {
        let project = flotilla_address::Address::project("fleet").expect("the fleet project");
        let inbox = flotilla_resources::convoy::engine::seat_address(&project, &self.convoy, "coder").expect("the coder's seat");
        let document = operator_message(name, &inbox.to_string());
        let applied = self.daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    }

    async fn received(&self) {
        self.received_as("meanwhile").await;
    }

    async fn received_as(&self, name: &str) {
        let received = |row: &Row| {
            text(row, "resource.name").ends_with(&format!("/message:{name}"))
                && text(row, "state") == "Settled"
                && !text(row, "receiver_id").is_empty()
        };
        self.daemon.wait_row("the message received", "message", "", received).await;
    }

    /// The crew's one session takes the message, its hooks report the turn through the vessel's
    /// forward, its transcript ships with the turn in it, and its terminal can be attached.
    async fn assert_takes_the_message_once(&self, case: &str) {
        self.received().await;
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        let counts = self.daemon.counts();
        assert_eq!(counts.turns_received, self.turns + 1, "{case}: typed once: {counts:?}");
        assert_eq!(
            (counts.sessions_launched, counts.live_sessions, counts.environments_provisioned, counts.environments_destroyed),
            (1, 1, 1, 0),
            "{case}: its one session in its one vessel: {counts:?}"
        );
        assert_eq!(counts.hook_failures, 0, "{case}: {counts:?} {:?}", self.daemon.command_error_samples());
        let sessions = self.daemon.rows("agent_session", "").await;
        let session = sessions.iter().find(|row| text(row, "convoy") == self.convoy).expect("the crew's session");
        assert!(session.get("attachable").is_some_and(|attach| !attach.is_null()), "{case}: {session:?}");
        let log = self.daemon.session_log("claude-code", text(session, "thread_id")).await.expect("a shipped transcript");
        let shipped = String::from_utf8(log.last().expect("a generation").bytes.clone()).expect("a transcript is text");
        assert!(shipped.contains("Carry on."), "{case}: {shipped}");
    }
}

// One command that fails while a restarted daemon looks at a running vessel says nothing about the
// vessel, whether it reads the vessel's variables or looks for a tool in it: the crew keeps its
// session, and works as before once the next pass has looked again.
async fn a_command_that_fails_once_as_the_daemon_restarts_costs_a_crew_nothing(kind: &str) {
    for naming in LOOKS {
        let crew = WaitingCrew::aboard(kind).await.restart_failing(naming, 1).await;
        crew.send_a_message().await;
        crew.assert_takes_the_message_once(naming).await;
    }
}

// A daemon that starts beside a vessel whose agent never answers takes a healthy crew back and types
// what waits for it as soon as that crew's own agent answers, not after the silent one is given up
// on. The silent vessel keeps its crew, and is taken up once its agent answers.
async fn a_silent_agent_holds_up_no_other_crew_at_a_daemon_start(kind: &str) {
    let crew = WaitingCrew::aboard(kind).await;
    let silent = crew.daemon.dispatch(CrewMix::Coder, kind).await;
    let other = |row: &Row| {
        text(row, "state") == "Realised"
            && !text(row, "resource.name").starts_with("host-direct-")
            && text(row, "resource.name") != crew.environment
    };
    let beside = crew.daemon.wait_row("a second vessel", "environment", "", other).await;
    let beside = text(&beside, "resource.name").to_owned();
    let settled = |found: &ConvoyRead| found.name() == silent && found.stalls().next().is_some();
    crew.daemon.wait_convoy("the second crew stalled", settled).await;
    crew.daemon.wait_row("both idle", "agent_session", "", |row| text(row, "convoy") == silent && text(row, "activity") == "Idle").await;
    assert!(crew.daemon.vendor().silence_agent(&beside, true));
    let turns = crew.daemon.counts().turns_received;

    let started = tokio::time::Instant::now();
    let crew = WaitingCrew { daemon: crew.daemon.restart().await, ..crew };
    crew.send_a_message().await;
    crew.received().await;
    assert!(started.elapsed() < AGENT_HELLO / 2, "typed {:?} after the start", started.elapsed());
    assert_eq!(crew.daemon.counts().turns_received, turns + 1);

    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert!(crew.daemon.vendor().silence_agent(&beside, false));
    let late = WaitingCrew { convoy: silent, environment: beside, ..crew };
    late.send("later").await;
    late.received_as("later").await;
    let counts = late.daemon.counts();
    assert_eq!((counts.turns_received, counts.sessions_launched, counts.environments_destroyed), (turns + 2, 2, 0), "{counts:?}");
}

// A tool whose own command never ends says nothing about the vessel or its crew: a restarted daemon
// takes the crew back and types what waits for it within the one time it gives the tool to answer.
async fn a_tool_that_hangs_as_the_daemon_restarts_costs_a_crew_nothing(kind: &str) {
    let crew = WaitingCrew::aboard(kind).await;
    assert!(crew.daemon.vendor().hang_commands(&crew.environment, "git --version"));
    let started = tokio::time::Instant::now();
    let crew = WaitingCrew { daemon: crew.daemon.restart().await, ..crew };
    crew.send_a_message().await;
    crew.received().await;
    assert!(started.elapsed() < PROBE_TIMEOUT * 2, "typed {:?} after the start", started.elapsed());
    crew.assert_takes_the_message_once("a tool that hangs").await;
}

// A daemon that restarts while a crew's vessel is up and its crew is not in it yet, and finds the
// vessel's agent silent, waits for as long as that takes, over another restart too (#5474): the
// launch stays requested, the vessel is kept, and the crew starts there, once, when the agent answers.
async fn a_crew_still_being_seated_as_the_daemon_restarts_waits_for_its_silent_vessel(kind: &str) {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    // A daemon goes on seating a crew while it stops, so the crew is kept out until it has (#5787).
    daemon.vendor().hold_launches(true);
    daemon.dispatch(CrewMix::Coder, kind).await;
    let environment = realised(&daemon).await;
    daemon.wait_row("its crew's launch", "terminal_session", "", |row| text(row, "state") == "Requested").await;
    let stopped = daemon.stop().await;
    assert!(stopped.vendor().silence_agent(&environment, true));
    stopped.vendor().hold_launches(false);
    let mut daemon = stopped.start().await;
    for (restarts, silent_for) in [AGENT_HELLO / 2, AGENT_HELLO * 20, AGENT_HELLO * 4, AGENT_HELLO * 4].into_iter().enumerate() {
        if restarts > 0 {
            daemon = daemon.restart().await;
        }
        tokio::time::sleep(silent_for).await;
        let counts = daemon.counts();
        assert_eq!((counts.sessions_launched, counts.environments_destroyed), (0, 0), "silent for {silent_for:?}: {counts:?}");
        for launch in daemon.rows("terminal_session", "").await {
            assert_eq!(text(&launch, "state"), "Requested", "silent for {silent_for:?}: {launch:?}");
        }
    }
    assert!(daemon.vendor().silence_agent(&environment, false));
    daemon.wait_row("its crew started", "agent_session", "", |row| text(row, "activity") == "Idle").await;
    let counts = daemon.counts();
    assert_eq!((counts.sessions_launched, counts.environments_provisioned), (1, 1), "in the vessel it had: {counts:?}");
}

// A vessel whose variables cannot be read while it runs is never counted as ended: after an hour of
// failed passes the environment stands, its session lives, and a message sent meanwhile waits, to
// be typed once when the vessel answers. The log names the command that failed.
async fn a_crew_whose_vessel_cannot_be_looked_at_keeps_its_session_until_it_can(kind: &str) {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let crew = WaitingCrew::aboard(kind).await.restart_failing(VARIABLES, u64::MAX).await;
    crew.send_a_message().await;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    let counts = crew.daemon.counts();
    assert_eq!((counts.turns_received, counts.live_sessions, counts.environments_destroyed), (crew.turns, 1, 0), "{counts:?}");
    assert_eq!(realised(&crew.daemon).await, crew.environment);
    let error = format!("`{VARIABLES}` exited with code 128: DeadlineExceeded");
    assert!(logs.text().contains(&error), "the failed command is logged: {}", logs.text());
    assert!(crew.daemon.vendor().fail_commands(&crew.environment, "", 0));
    crew.assert_takes_the_message_once(VARIABLES).await;
}

/// What `flotilla convoy explain` shows of the environment of `convoy`'s coder.
async fn explained(daemon: &TestDaemon, convoy: &str) -> Option<EnvironmentRuntimeObservation> {
    let query = CommandAction::QueryExplainConvoy { namespace: None, name: convoy.into() };
    let CommandValue::ConvoyExplanation(explanation) = daemon.execute(query).await else { panic!("no explanation of {convoy}") };
    explanation.environment_observations.get("coder").cloned()
}

// The host's regular pass reports each running vessel's memory use and limit; one killed for memory
// is lost with that as its reason. Each provider states what its engine does: the drydock one states
// no swap limit, and none is shown.
async fn a_vessels_memory_and_its_kill_for_it_are_explained(kind: &str) {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let name = realised(&daemon).await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let running = explained(&daemon, &convoy).await.expect("a running vessel's observation");
    assert_eq!(running.memory_usage_bytes, Some(DUMMY_MEMORY_BYTES), "{running:?}");
    let limit = running.memory_limits.as_ref().map(|limits| limits.memory_bytes).or(running.memory_limit_bytes);
    assert_eq!(limit, Some(DUMMY_MEMORY_LIMIT_BYTES), "{running:?}");
    assert_eq!(running.memory_limits.is_some(), kind == DUMMY_FULFILMENT_KIND, "a swap limit only where one is stated: {running:?}");
    assert_eq!(running.ending(), None, "{running:?}");

    assert!(daemon.vendor().kill_for_memory(&name));
    daemon.wait_row("its vessel Lost", "vessel", "", |row| text(row, "ending") == "Lost").await;
    // #5638: until its next launch, the convoy itself says why, not only that its crew is gone.
    let read = daemon.every_convoy().await.into_iter().find(|read| read.launch.name == convoy).expect("the convoy");
    let message = read.work["coder"].message.as_deref().unwrap_or_default();
    assert_eq!(read.phase, ConvoyPhase::Interrupted);
    assert!(message.contains("memory") && message.contains("exit code 137"), "{message}");
    // A drydock's engine says a process was killed for memory, not that the vessel ended for it.
    assert_eq!(message.contains("did not say whether that stopped it"), kind == DUMMY_CLOUD_FULFILMENT_KIND, "{message}");
    let ended = explained(&daemon, &convoy).await.and_then(|observed| observed.ending()).unwrap_or_default();
    assert!(ended.contains("memory") && ended.contains("exit code 137"), "{ended}");

    // #5669: its crew comes back in a new launch, and the convoy says when and why it stopped, from
    // the record, so a restarted daemon says it too.
    daemon.wait_convoy("its crew relaunched", |_| daemon.counts().sessions_launched == 2).await;
    let daemon = daemon.restart().await;
    let query = CommandAction::QueryExplainConvoy { namespace: None, name: convoy.clone() };
    let CommandValue::ConvoyExplanation(explanation) = daemon.execute(query).await else { panic!("no explanation of {convoy}") };
    let [loss] = explanation.vessel_losses.as_slice() else { panic!("one loss: {:?}", explanation.vessel_losses) };
    let reason = loss.reason.as_deref().unwrap_or_default();
    assert_eq!(loss.vessel, "coder");
    assert!(reason.starts_with(&format!("environment {name} ")) || reason.starts_with("Docker container "), "{reason}");
    assert!(reason.contains("memory") && reason.contains("exit code 137") && !reason.contains("cloud sandbox"), "{reason}");
    assert!(loss.relaunched_at.is_some_and(|at| at > loss.lost_at), "{loss:?}");
}

// Abandoning a convoy loses no work and pushes nothing (#5106): commits its crew never pushed are
// saved in the host's clone of the repository before its vessel goes: a removal with nowhere to
// save them would keep the checkout, and the environment with it.
async fn a_crews_unpushed_work_is_kept_when_its_vessel_goes(kind: &str) {
    let daemon = TestDaemon::builder().vcs("unpushed_rate = 1.0").agent("turn_delay_ms = 86400000").start().await;
    // The host holds the repository's clone from an earlier vessel's worktree of it.
    for (kind, saved) in [(DUMMY_FULFILMENT_KIND, 1), (kind, 2)] {
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        daemon.wait_row("its checkout realised", "checkout", "", |row| text(row, "state") == "Realised").await;
        abandoned(&daemon, &convoy).await;
        let counts = daemon.counts();
        assert_eq!((counts.checkouts_saved, counts.live_environments), (saved, 0), "{counts:?}");
    }
}

/// What waits for a person about a vessel's agent that does not answer.
async fn told_of_silence(daemon: &TestDaemon) -> Vec<String> {
    let waiting = crate::person_push::person_inbox(daemon).await.into_iter().map(|item| item.body);
    waiting.filter(|body| body.contains("agent has not answered")).collect()
}

// A vessel whose agent link stays down reaches a person while its crew runs on (#5522): not for a
// link that is soon back, once for one that is not, with why, and withdrawn when the agent answers,
// by a daemon that restarted since it told it too. An agent silent as the daemon starts counts as well.
async fn a_vessel_whose_agent_stays_silent_is_told_to_a_person_until_it_answers(kind: &str) {
    let crew = WaitingCrew::aboard(kind).await;
    let mut daemon = crew.daemon;
    let silence = |daemon: &TestDaemon, silent| assert!(daemon.vendor().silence_agent(&crew.environment, silent));
    silence(&daemon, true);
    tokio::time::sleep(8 * MINUTE).await;
    silence(&daemon, false);
    tokio::time::sleep(15 * MINUTE).await;
    assert_eq!(told_of_silence(&daemon).await, [""; 0], "a link that is soon back is no person's business");

    for restarted in [false, true] {
        silence(&daemon, true);
        if restarted {
            daemon = daemon.restart().await;
        }
        tokio::time::sleep(30 * MINUTE).await;
        let told = told_of_silence(&daemon).await;
        assert!(matches!(told.as_slice(), [one] if one.contains("no hello")), "restarted {restarted}: told once, with why: {told:?}");
        assert_eq!(daemon.counts().environments_destroyed, 0, "its crew keeps its vessel");
        daemon = daemon.restart().await;
        tokio::time::sleep(5 * MINUTE).await;
        assert_eq!(told_of_silence(&daemon).await, told, "restarted {restarted}: still told");
        silence(&daemon, false);
        tokio::time::sleep(5 * MINUTE).await;
        assert_eq!(told_of_silence(&daemon).await, [""; 0], "restarted {restarted}: withdrawn once it answers");
    }
}

// Nothing asks after a vessel that nothing happened to, and one its provider stops is known to be
// lost at once.
async fn a_vessel_is_looked_at_only_as_it_changes(kind: &str) {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    daemon.dispatch(CrewMix::Coder, kind).await;
    let vessel = realised(&daemon).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let observed = daemon.counts().environments_observed;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert_eq!(daemon.counts().environments_observed, observed, "it did not change");

    let stopped = tokio::time::Instant::now();
    assert!(daemon.vendor().stop(&vessel));
    daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == vessel && text(row, "ending") == "Lost").await;
    assert!(stopped.elapsed() < Duration::from_secs(1), "known after {:?}", stopped.elapsed());
}

// An agent goes silent before its provider has removed the vessel, so the look that follows finds it
// running and waits for the agent. That it ended is known as its provider tells of it all the same.
async fn a_vessel_that_ends_as_it_is_looked_at_is_lost_at_once(kind: &str) {
    for removed in [true, false] {
        let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
        daemon.dispatch(CrewMix::Coder, kind).await;
        let vessel = realised(&daemon).await;
        tokio::time::sleep(MINUTE).await;
        assert!(daemon.vendor().silence_agent(&vessel, true));
        tokio::time::sleep(Duration::from_secs(5)).await;
        let ended = tokio::time::Instant::now();
        assert!(if removed { daemon.vendor().vanish(&vessel) } else { daemon.vendor().stop(&vessel) });
        daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == vessel && text(row, "ending") == "Lost").await;
        assert!(ended.elapsed() < Duration::from_secs(1), "removed {removed}: known after {:?}", ended.elapsed());
    }
}

pub(crate) const MINUTE: Duration = Duration::from_secs(60);
pub(crate) const LOST_ITS_CHECKOUT: &str = "lost a checkout with its vessel";

/// What waits for a person, each that says `text`.
pub(crate) async fn told(daemon: &TestDaemon, text: &str) -> Vec<String> {
    let waiting = crate::person_push::person_inbox(daemon).await.into_iter().map(|item| item.body);
    waiting.filter(|body| body.contains(text)).collect()
}

/// Ends `convoy`, which waits for what its vessel holds.
pub(crate) async fn ended(daemon: &TestDaemon, convoy: &str) {
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.to_owned(), reason: "the work is not needed".into() };
    assert_eq!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { name: convoy.to_owned() });
}

/// A crew at work in a vessel holding its own clone: its convoy, and the vessel's environment.
async fn aboard_its_own_clone(daemon: &TestDaemon) -> (String, String) {
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let environment = realised(daemon).await;
    let made = |row: &Row| text(row, "state") == "Realised" && text(row, "holder").contains(&convoy);
    daemon.wait_row("its checkout", "checkout", "", made).await;
    let working = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == "Working";
    daemon.wait_row("its crew at work", "agent_session", "", working).await;
    (convoy, environment)
}

/// A crew that ended with work only its vessel holds, which a person was asked about.
async fn ended_with_unpushed_work() -> (TestDaemon, String) {
    let daemon = TestDaemon::builder().vcs("unpushed_rate = 1.0").agent("turn_delay_ms = 86400000").start().await;
    let (convoy, environment) = aboard_its_own_clone(&daemon).await;
    ended(&daemon, &convoy).await;
    tokio::time::sleep(5 * MINUTE).await;
    assert_eq!(told(&daemon, "holds work that exists nowhere else").await.len(), 1);
    (daemon, environment)
}

// A stopped vessel still has its files: one that holds an ended crew's unpushed work is kept past every
// sweep, across a daemon restart too, and a person is still asked about it and told of no loss.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_keeps_an_ended_crews_unpushed_work() {
    for restarted in [false, true] {
        let (mut daemon, environment) = ended_with_unpushed_work().await;
        assert!(daemon.vendor().stop(&environment));
        for _ in 0..2 {
            tokio::time::sleep(30 * MINUTE).await;
            let counts = daemon.counts();
            assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 1), "restarted {restarted}: {counts:?}");
            assert_eq!(told(&daemon, "could not be removed").await.len(), 1, "restarted {restarted}: still asked");
            assert_eq!(told(&daemon, LOST_ITS_CHECKOUT).await, [""; 0], "restarted {restarted}: nothing is lost");
            if restarted {
                daemon = daemon.restart().await;
            }
        }
    }
}

// One that runs again before the sweep is as it was before it stopped.
#[tokio::test(start_paused = true)]
async fn a_vessel_that_runs_again_keeps_an_ended_crews_unpushed_work() {
    for restarted in [false, true] {
        let (mut daemon, environment) = ended_with_unpushed_work().await;
        assert!(daemon.vendor().stop(&environment));
        tokio::time::sleep(5 * MINUTE).await;
        if restarted {
            daemon = daemon.restart().await;
        }
        assert!(daemon.vendor().start(&environment));
        tokio::time::sleep(30 * MINUTE).await;
        let counts = daemon.counts();
        assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 1), "restarted {restarted}: {counts:?}");
        assert_eq!(told(&daemon, "could not be removed").await.len(), 1, "restarted {restarted}: still asked");
    }
}

/// What a crew of `convoy` was told of its vessel `left`.
pub(crate) async fn crew_told(daemon: &TestDaemon, convoy: &str, left: &str) -> Vec<String> {
    let messages = daemon.rows("message", "").await;
    let ours = messages.iter().filter(|row| text(row, "inbox").contains(&convoy.replace('#', "%23")));
    ours.filter_map(|row| row.get("body")?["tx"].as_str()).filter(|body| body.contains(left)).map(str::to_owned).collect()
}

/// A crew whose vessel `left` stopped with its clone in it, and which went on in another: its convoy, and `left`,
/// which nothing asked of it from then on gets an answer from unless it `answers`.
async fn went_on_from_its_own_clone(daemon: &TestDaemon, answers: bool) -> (String, String) {
    let (convoy, left) = aboard_its_own_clone(daemon).await;
    assert!(answers || daemon.vendor().hang_commands(&left, ""));
    assert!(daemon.vendor().stop(&left));
    replaced(daemon, &left).await;
    (convoy, left)
}

/// That a crew was told once that `left` is kept, and how, and no person was told of it.
async fn kept_and_crew_told_once(daemon: &TestDaemon, convoy: &str, left: &str, says: &str, case: &str) {
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 2), "{case}: kept: {counts:?}");
    let to_crew = crew_told(daemon, convoy, left).await;
    assert!(matches!(to_crew.as_slice(), [one] if one.contains(says)), "{case}: {to_crew:?}");
    assert_eq!(told(daemon, left).await, [""; 0], "{case}: the crew has it");
}

// #6193: what a crew left unpushed in a stopped vessel is kept though the crew went on in another, and
// that crew is told once where it is, whenever the daemon restarts. Once its convoy ended, too.
#[tokio::test(start_paused = true)]
async fn work_left_in_a_stopped_vessel_is_kept_and_told_to_the_crew_that_went_on() {
    for restarted_after in [None, Some(Duration::ZERO), Some(5 * MINUTE), Some(20 * MINUTE)] {
        let case = format!("restarted after {restarted_after:?}");
        let mut daemon = TestDaemon::builder().vcs("unpushed_rate = 1.0").agent("turn_delay_ms = 86400000").start().await;
        let (convoy, left) = went_on_from_its_own_clone(&daemon, true).await;
        if let Some(after) = restarted_after {
            tokio::time::sleep(after).await;
            daemon = daemon.restart().await;
        }
        for _ in 0..2 {
            tokio::time::sleep(30 * MINUTE).await;
            kept_and_crew_told_once(&daemon, &convoy, &left, "holds work that exists nowhere else", &case).await;
        }
        assert!(daemon.vendor().start(&left), "{case}: it is stopped, as it was found");
    }
}

// One that holds nothing goes without a word, whenever the daemon restarts.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_that_holds_nothing_goes_without_a_word_once_its_crew_went_on() {
    for restarted_after in [None, Some(Duration::ZERO), Some(5 * MINUTE)] {
        let case = format!("restarted after {restarted_after:?}");
        let mut daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
        let (convoy, left) = went_on_from_its_own_clone(&daemon, true).await;
        if let Some(after) = restarted_after {
            tokio::time::sleep(after).await;
            daemon = daemon.restart().await;
        }
        tokio::time::sleep(15 * MINUTE).await;
        let counts = daemon.counts();
        assert_eq!((counts.environments_destroyed, counts.live_environments), (1, 1), "{case}: {counts:?}");
        assert_eq!(crew_told(&daemon, &convoy, &left).await, [""; 0], "{case}");
        assert_eq!(told(&daemon, &left).await, [""; 0], "{case}");
    }
}

// One that nobody can look at is kept and told of once, over restarts. Started by hand, it is looked at:
// it goes if it holds nothing, and otherwise is stopped and told of for what it holds. Started again
// then, it is for what it holds, and is left to run.
#[tokio::test(start_paused = true)]
async fn a_replaced_vessel_nobody_can_look_at_is_kept_until_it_wakes() {
    for unpushed in [false, true] {
        let case = format!("unpushed {unpushed}");
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").start().await;
        let (convoy, left) = went_on_from_its_own_clone(&daemon, false).await;
        tokio::time::sleep(30 * MINUTE).await;
        kept_and_crew_told_once(&daemon, &convoy, &left, "not known", &case).await;
        let daemon = daemon.restart().await;
        assert!(daemon.vendor().hang_commands(&left, ""));
        tokio::time::sleep(30 * MINUTE).await;
        kept_and_crew_told_once(&daemon, &convoy, &left, "not known", &case).await;
        let to_crew = crew_told(&daemon, &convoy, &left).await;

        assert!(daemon.vendor().fail_commands(&left, "", 0));
        assert!(daemon.vendor().start(&left));
        tokio::time::sleep(15 * MINUTE).await;
        let counts = daemon.counts();
        assert_eq!(counts.live_environments, 1 + u64::from(unpushed), "{case}: looked at as it wakes: {counts:?}");
        let now_told = crew_told(&daemon, &convoy, &left).await;
        assert_eq!(now_told.len(), to_crew.len() + usize::from(unpushed), "{case}: {now_told:?}");
        if unpushed {
            assert!(daemon.vendor().start(&left), "{case}: it was stopped");
            tokio::time::sleep(30 * MINUTE).await;
            assert!(daemon.vendor().stop(&left), "{case}: left to run for what it holds");
            assert_eq!(crew_told(&daemon, &convoy, &left).await, now_told, "{case}: told once");
        }
    }
}

// One that someone was told to start for what it holds is left to run though a look at it fails.
#[tokio::test(start_paused = true)]
async fn a_vessel_started_for_what_it_holds_is_not_stopped_by_a_look_that_fails() {
    let mut daemon = TestDaemon::builder().vcs("unpushed_rate = 1.0").agent("turn_delay_ms = 86400000").start().await;
    let (convoy, left) = went_on_from_its_own_clone(&daemon, true).await;
    tokio::time::sleep(15 * MINUTE).await;
    let says = "holds work that exists nowhere else";
    kept_and_crew_told_once(&daemon, &convoy, &left, says, "stopped").await;
    assert!(daemon.vendor().hang_commands(&left, ""));
    assert!(daemon.vendor().start(&left));
    for case in ["started", "restarted"] {
        tokio::time::sleep(30 * MINUTE).await;
        kept_and_crew_told_once(&daemon, &convoy, &left, says, case).await;
        assert!(!daemon.vendor().start(&left), "{case}: it still runs");
        daemon = daemon.restart().await;
        assert!(daemon.vendor().hang_commands(&left, ""));
    }
}

// A replaced vessel that wakes before anyone looked into it is stopped, and told of as any other is.
#[tokio::test(start_paused = true)]
async fn a_replaced_vessel_that_wakes_is_stopped() {
    for unpushed in [false, true] {
        let case = format!("unpushed {unpushed}");
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").start().await;
        let (convoy, left) = aboard_its_own_clone(&daemon).await;
        assert!(daemon.vendor().stop(&left));
        daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
        assert!(daemon.vendor().start(&left));
        replaced(&daemon, &left).await;
        tokio::time::sleep(30 * MINUTE).await;
        if unpushed {
            kept_and_crew_told_once(&daemon, &convoy, &left, "holds work that exists nowhere else", &case).await;
            assert!(daemon.vendor().start(&left), "{case}: it was stopped");
        } else {
            let counts = daemon.counts();
            assert_eq!((counts.environments_destroyed, counts.live_environments), (1, 1), "{case}: {counts:?}");
            assert_eq!(crew_told(&daemon, &convoy, &left).await, [""; 0], "{case}");
        }
    }
}

// Where the convoy ended before anyone could look, no crew is left to tell: a person is, once.
#[tokio::test(start_paused = true)]
async fn work_left_in_a_replaced_vessel_is_told_to_a_person_once_its_convoy_ended() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    let (convoy, left) = went_on_from_its_own_clone(&daemon, false).await;
    ended(&daemon, &convoy).await;
    tokio::time::sleep(30 * MINUTE).await;
    assert_eq!(daemon.counts().live_environments, 1, "the one that was left is kept");
    let asked = told(&daemon, &left).await;
    assert!(matches!(asked.as_slice(), [one] if one.contains("not known")), "{asked:?}");
    assert_eq!(crew_told(&daemon, &convoy, &left).await, [""; 0]);
    let daemon = daemon.restart().await;
    assert!(daemon.vendor().hang_commands(&left, ""));
    tokio::time::sleep(30 * MINUTE).await;
    assert_eq!(told(&daemon, &left).await, asked, "told once");
}

// A crew whose vessel stops as it ends, before its link lets anyone look, leaves work nobody has looked at: it is said to be not known, and is looked at once the vessel runs again. Nothing unsaved there, or a clone on the host to
// save it in, and the vessel goes as any other does.
#[tokio::test(start_paused = true)]
async fn a_crew_that_ends_in_a_stopped_vessel_is_settled_once_it_runs_again() {
    for (unpushed, keeper) in [(false, false), (true, false), (true, true)] {
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").start().await;
        if keeper {
            let earlier = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
            daemon.wait_row("its checkout realised", "checkout", "", |row| text(row, "state") == "Realised").await;
            abandoned(&daemon, &earlier).await;
        }
        let (convoy, environment) = aboard_its_own_clone(&daemon).await;
        let before = daemon.counts();
        assert!(daemon.vendor().drop_link(&environment, true));
        ended(&daemon, &convoy).await;
        assert!(daemon.vendor().stop(&environment));
        tokio::time::sleep(30 * MINUTE).await;
        let counts = daemon.counts();
        let case = format!("unpushed {unpushed}, keeper {keeper}: {counts:?}");
        assert_eq!((counts.environments_destroyed, counts.live_environments), (before.environments_destroyed, 1), "{case}");
        let asked = told(&daemon, "could not be removed").await;
        assert!(matches!(asked.as_slice(), [one] if one.contains("stopped") && one.contains("not known")), "{case}: {asked:?}");

        assert!(daemon.vendor().start(&environment));
        tokio::time::sleep(30 * MINUTE).await;
        let counts = daemon.counts();
        let kept = unpushed && !keeper;
        assert_eq!(counts.live_environments, u64::from(kept), "{case}, now {counts:?}");
        assert_eq!(counts.checkouts_saved - before.checkouts_saved, u64::from(keeper), "{case}, now {counts:?}");
        let asked = told(&daemon, "could not be removed").await;
        assert_eq!(asked.len(), usize::from(kept), "{case}: {asked:?}");
        assert!(asked.iter().all(|one| one.contains("holds work that exists nowhere else")), "{case}: {asked:?}");
    }
}

// A vessel stops within a second of its crew's end, in either order, with its crew's removal waiting on
// an answer from inside it. A person is told once that it is stopped, with no restart; once they start
// it, what waited is settled at once: a clean vessel goes, and one with unpushed work is asked about.
#[tokio::test(start_paused = true)]
async fn a_removal_that_waits_on_a_vessel_is_settled_by_its_end_and_by_its_start() {
    for (unpushed, stopped_first) in [(false, false), (false, true), (true, false), (true, true)] {
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").start().await;
        let (convoy, environment) = aboard_its_own_clone(&daemon).await;
        // Everything asked of the vessel from here on goes unanswered.
        assert!(daemon.vendor().hang_commands(&environment, ""));
        if stopped_first {
            assert!(daemon.vendor().stop(&environment));
        }
        ended(&daemon, &convoy).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        if !stopped_first {
            assert!(daemon.vendor().stop(&environment));
        }
        let case = format!("unpushed {unpushed}, stopped first {stopped_first}");
        tokio::time::sleep(10 * MINUTE).await;
        let asked = told(&daemon, "could not be removed").await;
        assert!(matches!(asked.as_slice(), [one] if one.contains("stopped") && one.contains("not known")), "{case}: {asked:?}");
        tokio::time::sleep(60 * MINUTE).await;
        assert_eq!(told(&daemon, "could not be removed").await, asked, "{case}: told once");
        assert_eq!(daemon.counts().live_environments, 1, "{case}: kept");

        assert!(daemon.vendor().fail_commands(&environment, "", 0));
        assert!(daemon.vendor().start(&environment));
        tokio::time::sleep(MINUTE).await;
        assert_eq!(daemon.counts().live_environments, u64::from(unpushed), "{case}: settled as it runs again");
        let asked = told(&daemon, "could not be removed").await;
        assert_eq!(asked.len(), usize::from(unpushed), "{case}: {asked:?}");
        assert!(asked.iter().all(|one| one.contains("holds work that exists nowhere else")), "{case}: {asked:?}");
    }
}

// #6141: a vessel lost under its crew is kept where its convoy ends before the crew goes on in another,
// as it fails or as it is abandoned while the next waits for room. A person is told once, though the
// daemon restarts, where nobody can look into it, and told what it holds once they start it and it
// answers. While the convoy goes on nobody is asked.
#[tokio::test(start_paused = true)]
async fn a_vessel_lost_under_a_crew_that_never_went_on_is_kept_and_told_once() {
    for (fails, unpushed) in [(true, true), (false, true), (false, false)] {
        let case = format!("fails {fails}, unpushed {unpushed}");
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().vcs(vcs).agent("turn_delay_ms = 86400000").start().await;
        let (convoy, left) = aboard_its_own_clone(&daemon).await;
        assert!(daemon.vendor().hang_commands(&left, ""));
        daemon.vendor().refuse_provisioning(fails);
        daemon.vendor().limit_room(Some(1));
        assert!(daemon.vendor().stop(&left));
        daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
        if fails {
            daemon.vendor().limit_room(None);
            daemon.wait_logged("convoy", &convoy, "Retired").await;
        } else {
            tokio::time::sleep(25 * MINUTE).await;
            assert_eq!(told(&daemon, "could not be removed").await, [""; 0], "{case}: its crew may go on yet");
            assert_eq!(daemon.counts().live_environments, 1, "{case}: kept for it");
            ended(&daemon, &convoy).await;
        }
        tokio::time::sleep(15 * MINUTE).await;
        let asked = told(&daemon, "could not be removed").await;
        let says = |one: &String| one.contains(&left) && one.contains("not known");
        assert!(matches!(asked.as_slice(), [one] if says(one)), "{case}: {asked:?}");
        let daemon = daemon.restart().await;
        assert!(daemon.vendor().hang_commands(&left, ""));
        tokio::time::sleep(60 * MINUTE).await;
        assert_eq!(told(&daemon, "could not be removed").await, asked, "{case}: told once");
        assert_eq!(daemon.counts().environments_destroyed, 0, "{case}: kept");

        assert!(daemon.vendor().fail_commands(&left, "", 0));
        assert!(daemon.vendor().start(&left));
        tokio::time::sleep(5 * MINUTE).await;
        assert_eq!(daemon.counts().live_environments, u64::from(unpushed), "{case}: settled as it runs again");
        let asked = told(&daemon, "could not be removed").await;
        assert_eq!(asked.len(), usize::from(unpushed), "{case}: {asked:?}");
        assert!(asked.iter().all(|one| one.contains("holds work that exists nowhere else")), "{case}: {asked:?}");
    }
}

// A vessel that is gone took the work in it along: its crew ends, and a person is told once what was
// lost, whether its vendor removed it running or stopped, and by a restarted daemon too.
#[tokio::test(start_paused = true)]
async fn an_ended_crews_work_that_went_with_its_vessel_is_told_to_a_person_once() {
    for stopped in [false, true] {
        let (daemon, environment) = ended_with_unpushed_work().await;
        if stopped {
            assert!(daemon.vendor().stop(&environment));
            tokio::time::sleep(5 * MINUTE).await;
        }
        assert!(daemon.vendor().vanish(&environment));
        tokio::time::sleep(30 * MINUTE).await;
        let lost = told(&daemon, LOST_ITS_CHECKOUT).await;
        let says = |one: &String| one.contains(&environment) && one.contains("holds work that exists nowhere else");
        assert!(matches!(lost.as_slice(), [one] if says(one)), "stopped {stopped}: {lost:?}");
        assert_eq!(told(&daemon, "could not be removed").await, [""; 0], "stopped {stopped}: nothing is left to remove");
        let daemon = daemon.restart().await;
        tokio::time::sleep(30 * MINUTE).await;
        assert_eq!(told(&daemon, LOST_ITS_CHECKOUT).await, lost, "stopped {stopped}: told once");
        assert_eq!(daemon.counts().live_environments, 0);
    }
}
