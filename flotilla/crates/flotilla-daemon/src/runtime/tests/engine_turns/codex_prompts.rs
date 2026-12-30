//! Turns typed into Codex and taken up while no daemon ran to hear its hooks, against what the real
//! harness recorded: its rollout alone says it has them.

use super::{
    claude_code_prompts::{Playback, HOLD},
    *,
};

/// Longer than a turn's screen is watched after it is typed, before which no other is.
const SEEN_TYPED: Duration = Duration::from_secs(30);

async fn codex(scenario: &str) -> Playback {
    codex_showing(scenario, ScreenActivity::Stable).await
}

/// [`codex`], over a screen that looks `screen` throughout: a busy one has each turn seen typed.
async fn codex_showing(scenario: &str, screen: ScreenActivity) -> Playback {
    let recording = include_str!("../../../../../flotilla-connector-codex/tests/fixtures/prompts-0.179.0.json");
    let recording = serde_json::from_str(recording).expect("a recording");
    // The version flotilla-org/flotilla#5671 was seen with, whose log is not declared.
    let mut crew = Playback::of_recording(&recording, scenario, Some("0.177.3"), screen).await;
    crew.play_through("task_complete").await;
    crew
}

/// The daemon stops gracefully, and what its hooks told is forgotten.
async fn stop_daemon(crew: &mut Playback) {
    crew.stop_daemon().await;
    crew.crew.daemon.crew_progress().forget(&crew.crew.launch);
}

async fn received<const N: usize>(crew: &Playback, names: [&str; N]) -> [bool; N] {
    let mut received = [false; N];
    for (name, received) in names.iter().zip(&mut received) {
        *received = crew.crew.delivered(name).await;
    }
    received
}

// Whether the next daemon starts within the hold of the turn or long after it.
#[tokio::test(start_paused = true)]
async fn a_message_read_while_no_daemon_ran_is_received_by_the_next() {
    for down in [Duration::from_secs(1), 2 * HOLD] {
        let mut crew = codex("idle").await;
        crew.send("read", "Idle message 1.").await;
        crew.kill_daemon().await;
        crew.play_through("task_complete").await;
        assert_eq!(received(&crew, ["read"]).await, [false]);
        tokio::time::sleep(down).await;
        crew.start_daemon().await;
        assert_eq!(received(&crew, ["read"]).await, [true], "down for {down:?}");
        tokio::time::sleep(2 * HOLD).await;
        assert_eq!(crew.typed().await.len(), 1, "down for {down:?}: typed once");
    }
}

// Each was typed as a turn of its own, and an interrupt has Codex take both as one prompt.
#[tokio::test(start_paused = true)]
async fn messages_that_waited_behind_a_turn_are_each_received_by_the_next_daemon() {
    for (scenario, bodies) in [
        ("absorbed_mid_turn", ["Waiting message 1.", "Waiting message 2."]),
        ("joined_by_an_interrupt", ["Waiting message 3.", "Waiting message 4."]),
    ] {
        let mut crew = codex(scenario).await;
        crew.play_through("PreToolUse").await;
        crew.send("first", bodies[0]).await;
        tokio::time::sleep(SEEN_TYPED).await;
        crew.send("second", bodies[1]).await;
        crew.kill_daemon().await;
        crew.play_through("AgentMessage").await;
        crew.start_daemon().await;
        assert_eq!(received(&crew, ["first", "second"]).await, [true, true], "{scenario}");
        tokio::time::sleep(2 * HOLD).await;
        assert_eq!(crew.typed().await.len(), 2, "{scenario}: each is typed once");
    }
}

// The rollout says nothing of a prompt that waits: the turn its agent is still on does. It is
// followed from there, so a hook lost after the start costs nothing either.
#[tokio::test(start_paused = true)]
async fn a_message_still_waiting_as_the_next_daemon_starts_is_typed_once() {
    let mut crew = codex("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("waiting", "Waiting message 1.").await;
    crew.kill_daemon().await;
    tokio::time::sleep(2 * HOLD).await;
    crew.start_daemon().await;
    tokio::time::sleep(2 * HOLD).await;
    assert_eq!(received(&crew, ["waiting"]).await, [false]);
    assert_eq!(crew.typed().await.len(), 1);
    crew.play_through("UserMessage").await;
    assert_eq!(received(&crew, ["waiting"]).await, [true]);
    assert_eq!(crew.typed().await.len(), 1);
}

// Two typed as turns of their own both wait, with one that no daemon has typed yet: the pool says which
// is which, so the third is typed at once with what comes next.
#[tokio::test(start_paused = true)]
async fn messages_still_waiting_as_the_next_daemon_starts_are_each_typed_once() {
    for down in [Duration::from_secs(1), 2 * HOLD] {
        let mut crew = codex("absorbed_mid_turn").await;
        crew.play_through("PreToolUse").await;
        crew.send("first", "Waiting message 1.").await;
        tokio::time::sleep(SEEN_TYPED).await;
        crew.send("second", "Waiting message 2.").await;
        crew.kill_daemon().await;
        crew.crew.send("untyped", "principal:operator", MessageRelation::Supervisor, "Untyped.").await;
        tokio::time::sleep(down).await;
        crew.start_daemon().await;
        tokio::time::sleep(SEEN_TYPED).await;
        let typed = crew.typed().await;
        assert_eq!(typed.len(), 3, "{typed:?}");
        assert!(typed[2].contains("Untyped.") && !typed[2].contains("Waiting"), "{typed:?}");
        crew.play_through("AgentMessage").await;
        assert_eq!(received(&crew, ["first", "second", "untyped"]).await, [true, true, false]);
        crew.play_through("task_complete").await;
        assert_eq!(crew.typed().await.len(), 3);
    }
}

// Codex writes that an interrupted turn is over, and a moment later that the next one began with what
// waited. The daemon starts, and reads the rollout, between the two.
#[tokio::test(start_paused = true)]
async fn messages_that_wait_between_two_turns_as_the_next_daemon_starts_are_each_typed_once() {
    for down in [Duration::from_secs(1), 2 * HOLD] {
        let mut crew = codex("joined_by_an_interrupt").await;
        crew.play_through("PreToolUse").await;
        crew.send("first", "Waiting message 3.").await;
        tokio::time::sleep(SEEN_TYPED).await;
        crew.send("second", "Waiting message 4.").await;
        crew.kill_daemon().await;
        crew.play_through("turn_aborted").await;
        tokio::time::sleep(down).await;
        crew.start_daemon().await;
        tokio::time::sleep(HOLD / 2).await;
        assert_eq!(received(&crew, ["first", "second"]).await, [false, false], "down for {down:?}");
        assert_eq!(crew.typed().await.len(), 2, "down for {down:?}: neither is typed again");
        crew.play_through("AgentMessage").await;
        assert_eq!(received(&crew, ["first", "second"]).await, [true, true], "down for {down:?}");
        tokio::time::sleep(2 * HOLD).await;
        assert_eq!(crew.typed().await.len(), 2, "down for {down:?}");
    }
}

// The same, where two of them were typed as one turn.
#[tokio::test(start_paused = true)]
async fn messages_typed_together_that_wait_between_two_turns_are_typed_once() {
    let mut crew = codex("joined_by_an_interrupt").await;
    crew.play_through("PreToolUse").await;
    crew.send("alone", "Alone.").await;
    for name in ["one", "other"] {
        crew.crew.send(name, "principal:operator", MessageRelation::Supervisor, name).await;
    }
    tokio::time::sleep(SEEN_TYPED).await;
    let typed = crew.typed().await;
    assert!(typed.len() == 2 && typed[1].contains("one") && typed[1].contains("other"), "{typed:?}");
    crew.kill_daemon().await;
    crew.play_through("turn_aborted").await;
    crew.crew.send("untyped", "principal:operator", MessageRelation::Supervisor, "Untyped.").await;
    crew.start_daemon().await;
    tokio::time::sleep(HOLD / 2).await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 3, "{typed:?}");
    assert_eq!(typed[2].matches("[end]").count(), 1, "only the new one: {typed:?}");
}

// One was typed and waits, and one of the same text was sent while no daemon ran: the prompt is the
// first's alone.
#[tokio::test(start_paused = true)]
async fn a_message_not_typed_yet_is_not_received_by_an_equal_ones_prompt() {
    let mut crew = codex("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("typed", "Waiting message 1.").await;
    crew.kill_daemon().await;
    crew.crew.send("untyped", "principal:operator", MessageRelation::Supervisor, "Waiting message 1.").await;
    crew.start_daemon().await;
    tokio::time::sleep(SEEN_TYPED).await;
    assert_eq!(crew.typed().await.len(), 2, "the pool knows the first alone");
    crew.play_through("UserMessage").await;
    assert_eq!(received(&crew, ["typed", "untyped"]).await, [true, false]);
}

// Both of the same text were typed, and wait: each prompt is one's alone.
#[tokio::test(start_paused = true)]
async fn equal_messages_that_wait_are_each_received_by_their_own_prompt() {
    let mut crew = codex("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("first", "Waiting message 1.").await;
    tokio::time::sleep(SEEN_TYPED).await;
    crew.send("second", "Waiting message 1.").await;
    crew.kill_daemon().await;
    crew.start_daemon().await;
    tokio::time::sleep(SEEN_TYPED).await;
    crew.play_through("UserMessage").await;
    assert_eq!(received(&crew, ["first", "second"]).await, [true, false]);
    assert_eq!(crew.typed().await.len(), 2);
}

// Codex was killed in the middle of a turn, whose end it never wrote; its next launch resumed the
// thread, and idles.
#[tokio::test(start_paused = true)]
async fn a_turn_an_earlier_launch_never_ended_holds_nothing_back() {
    let mut crew = codex("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    let first = crew.crew.launch.clone();
    crew.end(&first).await;
    tokio::time::sleep(HOLD).await;
    crew.relaunch();
    crew.settle().await;
    crew.kill_daemon().await;
    crew.crew.send("untyped", "principal:operator", MessageRelation::Supervisor, "Untyped.").await;
    crew.start_daemon().await;
    tokio::time::sleep(SEEN_TYPED).await;
    assert_eq!(crew.typed().await.len(), 1);
}

/// `crew` never took up its one message, typed once, and idles: it is held unconfirmed however long it is
/// left, and typed to the next launch.
async fn assert_held_until_the_launch_ends(crew: &Playback, name: &str, case: &str) {
    tokio::time::sleep(3 * HOLD).await;
    assert_eq!((received(crew, [name]).await, crew.typed().await.len()), ([false], 1), "{case}: not typed again");
    assert!(crew.crew.session().delivery().unconfirmed_since.is_some(), "{case}: it shows as unconfirmed");
    let launch = crew.crew.launch.clone();
    crew.end(&launch).await;
    crew.relaunch();
    tokio::time::sleep(SEEN_TYPED).await;
    assert_eq!(crew.typed().await.len(), 2, "{case}: typed to the next launch");
}

// Behaviour (#5496): Codex may have put a turn it dropped back in its composer, for a person to send. The
// hook that said the turn before it was over was lost, so the crew's record has it working still.
#[tokio::test(start_paused = true)]
async fn a_message_dropped_behind_a_turn_that_ended_unheard_is_held_until_its_launch_ends() {
    for graceful in [false, true] {
        let mut crew = codex_showing("absorbed_mid_turn", ScreenActivity::Active).await;
        crew.play_through("PreToolUse").await;
        crew.send("dropped", "Dropped.").await;
        tokio::time::sleep(SEEN_TYPED).await;
        if graceful {
            stop_daemon(&mut crew).await;
            crew.unheard = true;
        } else {
            crew.kill_daemon().await;
        }
        crew.play_through("task_complete").await;
        crew.start_daemon().await;
        assert_held_until_the_launch_ends(&crew, "dropped", &format!("graceful: {graceful}")).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_a_launch_read_before_it_ended_unseen_is_not_typed_to_the_next() {
    let mut crew = codex("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("read", "Waiting message 1.").await;
    tokio::time::sleep(SEEN_TYPED).await;
    crew.send("waiting", "Waiting message 2.").await;
    crew.kill_daemon().await;
    crew.play_through("UserMessage").await;
    let first = crew.crew.launch.clone();
    engine(&crew.crew.daemon).terminals.exited(&first, "rolled");
    tokio::time::sleep(Duration::from_secs(1)).await;
    crew.start_daemon().await;
    assert_eq!(crew.received_by("read").await, Some(first));
    crew.relaunch();
    crew.settle().await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 3, "{typed:?}");
    assert!(typed[2].contains("Waiting message 2.") && !typed[2].contains("Waiting message 1."), "{typed:?}");
}

// A turn the idle agent never got is in no line.
#[tokio::test(start_paused = true)]
async fn a_message_codex_never_took_up_is_held_until_its_launch_ends() {
    let mut crew = codex("idle").await;
    crew.send("dropped", "Dropped.").await;
    crew.kill_daemon().await;
    crew.start_daemon().await;
    assert_held_until_the_launch_ends(&crew, "dropped", "idle").await;
}

// Behaviour (#5496): a message typed behind a turn as the daemon stops gracefully is not received by the
// stop. Its launch ends without it, and it is typed to the next launch, once.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_at_a_graceful_stop_is_typed_to_the_next_launch_where_its_own_ends_without_it() {
    let mut crew = codex_showing("absorbed_mid_turn", ScreenActivity::Active).await;
    crew.play_through("PreToolUse").await;
    crew.send("waiting", "Waiting message 1.").await;
    tokio::time::sleep(SEEN_TYPED).await;
    stop_daemon(&mut crew).await;
    assert_eq!(received(&crew, ["waiting"]).await, [false], "nothing shows it taken up");
    crew.start_daemon().await;
    let first = crew.crew.launch.clone();
    crew.end(&first).await;
    crew.relaunch();
    tokio::time::sleep(SEEN_TYPED).await;
    assert_eq!(crew.typed().await.len(), 2, "typed once to each launch");
}

// Behaviour (#5496): the same, but its launch takes it up after the restart, with a message sent since:
// each is typed once and received by its own prompt.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_at_a_graceful_stop_is_received_once_its_launch_takes_it_up() {
    let mut crew = codex_showing("absorbed_mid_turn", ScreenActivity::Active).await;
    crew.play_through("PreToolUse").await;
    crew.send("waiting", "Waiting message 1.").await;
    tokio::time::sleep(SEEN_TYPED).await;
    stop_daemon(&mut crew).await;
    crew.start_daemon().await;
    tokio::time::sleep(SEEN_TYPED).await;
    crew.send("newer", "Waiting message 2.").await;
    tokio::time::sleep(SEEN_TYPED).await;
    crew.play_through("UserMessage").await;
    assert_eq!(received(&crew, ["waiting", "newer"]).await, [true, false]);
    crew.play_through("task_complete").await;
    assert_eq!(received(&crew, ["waiting", "newer"]).await, [true, true]);
    tokio::time::sleep(2 * HOLD).await;
    assert_eq!(crew.typed().await.len(), 2, "each is typed once");
}
