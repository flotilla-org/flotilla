//! A crew whose turn ended with runs of its own going on in the background (#6114) waits for them: it is
//! listed so, and not as stopped, until they have told nothing for too long. Every test drives a real
//! daemon as an operator, on virtual time, with the hooks of a recorded Claude Code session.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_resources::{StallNudgePolicy, WorkflowTemplate};

use crate::{
    needs_a_person::{stalled, Crew},
    person_push::person_inbox,
    stalls_to_people::{fleet, LADDERED},
    text,
};

/// Claude Code 2.1.354's sessions around background runs, as `record-permission-hooks.py` recorded them.
mod recorded {
    pub const SHELLS_END: &str = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/background-shells-end.jsonl");
    pub const SHELL_KILLED: &str = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/background-shell-killed.jsonl");
    pub const WATCHER: &str = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/background-watcher.jsonl");
    pub const HELPER: &str = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/background-helper.jsonl");
}

const MINUTE: Duration = Duration::from_secs(60);

/// The hooks of `recording`, a list for each turn: what came up to its `Stop`. A helper's own, which come
/// after it, begin the next list.
fn turns(recording: &'static str) -> Vec<Vec<&'static str>> {
    let hooks: Vec<_> = recording.lines().filter(|line| line.starts_with("{\"hook\"")).collect();
    hooks.split_inclusive(|line| line.starts_with("{\"hook\": \"Stop\"")).map(<[_]>::to_vec).collect()
}

/// The nudges sent to the crews, by their text.
async fn nudges(fleet: &TestDaemon) -> Vec<String> {
    let messages = fleet.rows("message", "").await;
    let bodies = messages.iter().filter_map(|row| row.get("body")?["tx"].as_str());
    bodies.filter(|body| body.contains("You owe deliverables")).map(str::to_owned).collect()
}

/// What the crew waits for, by `flotilla crew list`, without since when.
async fn waits_for(fleet: &TestDaemon, crew: &Crew) -> Option<String> {
    let waiting = crew.member(fleet).await.waiting_for?;
    Some(waiting.split_once(" since ").map_or(waiting.clone(), |(what, _)| what.to_owned()))
}

/// Nothing was made of the crew's wait: it is not stalled, not nudged, and no person was told.
async fn undisturbed(fleet: &TestDaemon, what: &str) {
    assert_eq!((stalled(fleet).await.len(), person_inbox(fleet).await.len(), nudges(fleet).await), (0, 0, vec![]), "{what}");
}

/// Fires the crew's recorded `turn`, and gives the daemon a moment.
async fn take(fleet: &TestDaemon, crew: &Crew, turn: &[&str]) {
    crew.fire(fleet, turn.iter().copied()).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
}

/// Has the laddered workflow nudge no crew, so that its ladder begins with a person.
async fn nudge_nobody(fleet: &TestDaemon) {
    let mut workflow = fleet.get::<WorkflowTemplate>(LADDERED).await.expect("the laddered workflow").spec;
    workflow.stall_nudges.insert("work/worker".into(), StallNudgePolicy::builder().max_per_episode(0).idle_grace_seconds(60).build());
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
}

// Behaviour: the crew is shown waiting for its runs, how many and since when, well past the grace an idle
// crew has; each that ends, or is killed, starts a turn that says what is left. Once none is, it is idle as
// any other.
#[tokio::test(start_paused = true)]
async fn a_crew_waits_for_its_own_runs_and_is_idle_once_none_is_left() {
    for (scenario, recording, waits) in [
        ("shells", recorded::SHELLS_END, &["its own 2 shells", "its own 1 shell"][..]),
        ("killed", recorded::SHELL_KILLED, &["its own 1 shell"]),
        ("watcher", recorded::WATCHER, &["its own 1 watcher", "its own 1 watcher", "its own 1 watcher"]),
        ("helper", recorded::HELPER, &["its own 1 helper agent"]),
    ] {
        let fleet = fleet().await;
        let crew = Crew::start(&fleet, scenario).await;
        let turns = turns(recording);
        assert_eq!(turns.len(), waits.len() + 1, "{scenario}");
        for (turn, waits) in turns.iter().zip(waits) {
            let ended = flotilla_resources::clock::now().format(" since %Y-%m-%d %H:%M UTC").to_string();
            take(&fleet, &crew, turn).await;
            assert_eq!(crew.member(&fleet).await.waiting_for, Some(format!("{waits}{ended}")), "{scenario}");
            tokio::time::sleep(14 * MINUTE).await;
            assert_eq!(waits_for(&fleet, &crew).await.as_deref(), Some(*waits), "{scenario}");
            undisturbed(&fleet, scenario).await;
        }
        take(&fleet, &crew, turns.last().expect("the last turn")).await;
        assert_eq!(waits_for(&fleet, &crew).await, None, "{scenario}");
        tokio::time::sleep(2 * MINUTE).await;
        let nudged = nudges(&fleet).await;
        assert!(matches!(nudged.as_slice(), [one] if !one.contains("its own")), "{scenario}: {nudged:#?}");
    }
}

// Behaviour: a harness that does not list what runs is not taken to say that nothing does, nor that
// something does: its crew is idle as before.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_harness_lists_nothing_is_idle_as_before() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "unlisted").await;
    let unlisted =
        turns(recorded::SHELLS_END)[0].iter().map(|line| line.replace("\"background_tasks\"", "\"unlisted\"")).collect::<Vec<_>>();
    take(&fleet, &crew, &unlisted.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert_eq!(waits_for(&fleet, &crew).await, None);
    tokio::time::sleep(2 * MINUTE).await;
    assert_eq!(nudges(&fleet).await.len(), 1);
}

// Behaviour: runs that have told nothing for as long as a turn may be silent are the crew's own to look at
// first: it is asked to, in words that say what it waits for and since when. If its turn ends with them
// again, that is what it waits for from then on.
#[tokio::test(start_paused = true)]
async fn a_crew_is_asked_to_look_at_runs_that_tell_nothing() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "silent").await;
    let turns = turns(recorded::WATCHER);
    take(&fleet, &crew, &turns[0]).await;
    let waits = crew.member(&fleet).await.waiting_for.expect("what it waits for");
    tokio::time::sleep(15 * MINUTE).await;
    let asked = nudges(&fleet).await;
    assert!(
        matches!(asked.as_slice(), [one] if one.contains(&format!("Your last turn ended waiting for {}, and nothing", waits.replacen("its", "your", 1)))),
        "{asked:#?}"
    );
    assert!(person_inbox(&fleet).await.is_empty(), "no person is asked first");

    // It answers, for the minute its turns take, and its turn ends with the watcher listed again.
    tokio::time::sleep(2 * MINUTE).await;
    take(&fleet, &crew, &turns[1]).await;
    tokio::time::sleep(10 * MINUTE).await;
    assert_eq!(waits_for(&fleet, &crew).await.as_deref(), Some("its own 1 watcher"));
    assert_eq!((stalled(&fleet).await.len(), person_inbox(&fleet).await.len()), (0, 0));
}

// Behaviour: a person is told of runs that tell nothing when nobody below them is left to ask, once, and
// of what was seen: not that the crew stopped. The next turn ends that.
#[tokio::test(start_paused = true)]
async fn a_person_is_told_of_silent_runs_as_what_they_are() {
    let fleet = fleet().await;
    nudge_nobody(&fleet).await;
    let crew = Crew::start(&fleet, "hung").await;
    let turns = turns(recorded::SHELLS_END);
    take(&fleet, &crew, &turns[0]).await;
    let waits = crew.member(&fleet).await.waiting_for.expect("what it waits for");
    tokio::time::sleep(14 * MINUTE).await;
    undisturbed(&fleet, "nobody is asked before the bound").await;
    tokio::time::sleep(6 * MINUTE).await;
    let said = format!("Waiting for {waits}; whether they still get anywhere is not known");
    let inbox = person_inbox(&fleet).await;
    assert!(matches!(inbox.as_slice(), [one] if one.body.contains(&said)), "{inbox:#?}");
    let titles: Vec<_> =
        fleet.rows("inbox", r#"to == "operator" && state == "waiting""#).await.iter().map(|row| text(row, "title").to_owned()).collect();
    assert_eq!(titles, [said]);
    assert_eq!(crew.member(&fleet).await.waiting_for.as_deref(), Some(waits.as_str()), "it is still shown waiting");

    take(&fleet, &crew, &turns[1]).await;
    assert_eq!(waits_for(&fleet, &crew).await.as_deref(), Some("its own 1 shell"));
    undisturbed(&fleet, "one of them ended").await;
}

// Behaviour: nothing tells of the runs of an agent that has gone: its crew is relaunched as any other is,
// and is not shown waiting for them.
#[tokio::test(start_paused = true)]
async fn an_agent_that_has_gone_waits_for_nothing() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "gone").await;
    take(&fleet, &crew, &turns(recorded::SHELL_KILLED)[0]).await;
    assert_eq!(waits_for(&fleet, &crew).await.as_deref(), Some("its own 1 shell"));
    let launched = fleet.counts().sessions_launched;
    assert!(fleet.end_crew(&crew.convoy, "worker"));
    tokio::time::sleep(2 * MINUTE).await;
    assert_eq!(fleet.counts().sessions_launched, launched + 1);
    assert_eq!(waits_for(&fleet, &crew).await, None);
}

// Behaviour: a daemon that restarts has not heard what the last turn ended with. It claims neither that
// runs go on nor that there are none: the crew is asked, and its answer's end lists them anew.
#[tokio::test(start_paused = true)]
async fn a_restart_forgets_the_runs_until_the_next_turn_ends() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "restarted").await;
    let turns = turns(recorded::WATCHER);
    take(&fleet, &crew, &turns[0]).await;
    let fleet = fleet.restart().await;
    tokio::time::sleep(2 * MINUTE).await;
    assert_eq!(nudges(&fleet).await.len(), 1);
    take(&fleet, &crew, &turns[1]).await;
    tokio::time::sleep(10 * MINUTE).await;
    assert_eq!(waits_for(&fleet, &crew).await.as_deref(), Some("its own 1 watcher"));
    assert_eq!((stalled(&fleet).await.len(), person_inbox(&fleet).await.len()), (0, 0));
}
