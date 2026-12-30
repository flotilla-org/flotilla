//! A message reaches its crew on the events its delivery follows, never on a timer.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};

/// Longer than the wait the scenario allows: a resync firing would be seen as a delivery slower
/// than any event-driven one.
const RESYNC: Duration = Duration::from_secs(3600);
/// The terminal transport's confirmation of a typed turn, and one poll of its screen.
const CONFIRMED_WITHIN: Duration = Duration::from_millis(1200);

// Behaviour: a message admitted to a crew's inbox is typed into its session, the agent's taking
// it up confirms the turn, and its receipt settles it, each step woken by the one before it: no
// resync and no deadline passes between the admission and the receipt. The turn calls no tool, so
// only its prompt says it was taken up, in the instant it was typed (#5356).
#[tokio::test(start_paused = true)]
async fn a_message_to_a_crew_is_typed_confirmed_and_received_without_a_timer() {
    let agent = "stall_rate = 1.0\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";
    let fleet = TestDaemon::builder().agent(agent).resync(RESYNC).start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "a stalled crew", |convoy: &ConvoyRead| convoy.stalled().is_some()).await;
    let turns = fleet.counts().turns_received;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &name, "coder").expect("the coder's seat");
    let document = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "a-note", "namespace": NAMESPACE },
        "spec": {
            "sender": "project:fleet/role:operator",
            "inbox": inbox.to_string(),
            "relation": "supervisor",
            "body": "Carry on.",
            "principal": "alice",
        },
    });
    let admitted = tokio::time::Instant::now();
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    let state = |row: &flotilla_protocol::table::Row, field: &str| {
        row.get(field).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    };
    let received = fleet
        .wait_row("the message received by the crew", "message", "", |row| {
            state(row, "resource.name").ends_with("/message:a-note")
                && state(row, "state") == "Settled"
                && !state(row, "receiver_id").is_empty()
        })
        .await;
    let took = admitted.elapsed();
    assert_eq!(fleet.counts().turns_received, turns + 1, "the turn was typed once: {received:?}");
    // Typing confirms a turn once the agent's busy signal has held for a second (the transport's
    // own edge): a delivery waiting on a resync, a poll or a deadline as well takes longer.
    assert!(took < CONFIRMED_WITHIN, "no timer fired between the admission and the receipt: it took {took:?}");
}

/// The longest a refused session waits before it is offered its turn again.
const REFUSED_BACKOFF_CAP: Duration = Duration::from_secs(30);

/// A message from the operator to `inbox`, named `name`.
pub(crate) fn operator_message(name: &str, inbox: &str) -> serde_json::Value {
    serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": name, "namespace": NAMESPACE },
        "spec": {
            "sender": "project:fleet/role:operator",
            "inbox": inbox,
            "relation": "supervisor",
            "body": "Carry on.",
            "principal": "alice",
        },
    })
}

/// Dispatches a coder that stalls at once, and waits for the stall: its convoy's name.
async fn stalled_coder(fleet: &TestDaemon) -> String {
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "a stalled crew", |convoy: &ConvoyRead| convoy.stalled().is_some()).await;
    name
}

// Behaviour (#4869): a session whose terminal refuses every submission, as cleat refuses a turn
// while the composer's role is absent, is offered its turn again at a backoff, never in a loop:
// over ten virtual minutes it is attempted a bounded number of times, and still attempted.
#[tokio::test(start_paused = true)]
async fn a_session_that_keeps_refusing_its_turn_is_offered_it_at_a_backoff() {
    let fleet =
        std::sync::Arc::new(TestDaemon::builder().agent("stall_rate = 1.0").terminal("refusal_rate = 1.0").resync(RESYNC).start().await);
    let name = stalled_coder(&fleet).await;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &name, "coder").expect("the coder's seat");
    let before = fleet.counts().submissions_refused;
    let applied = fleet
        .execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: operator_message("refused", &inbox.to_string()) })
        .await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");

    let window = Duration::from_secs(10 * 60);
    // Doubling from a second to the cap, then once per cap: a handful more than the window holds
    // caps, whatever else the crew is sent meanwhile.
    let bound = window.as_secs() / REFUSED_BACKOFF_CAP.as_secs() + 8;
    // A delivery that spins keeps the runtime busy, so virtual time would stand still and the
    // window never close. The attempts are watched off the runtime, where watching keeps nothing
    // runnable, and passing the bound ends the window at once.
    let watching = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (spun, past) = tokio::sync::oneshot::channel();
    let watcher = {
        let (fleet, watching) = (std::sync::Arc::clone(&fleet), std::sync::Arc::clone(&watching));
        std::thread::spawn(move || {
            while watching.load(std::sync::atomic::Ordering::SeqCst) {
                if fleet.counts().submissions_refused - before > bound {
                    let _ = spun.send(());
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let spun = tokio::select! {
        () = tokio::time::sleep(window) => false,
        Ok(()) = past => true,
    };
    watching.store(false, std::sync::atomic::Ordering::SeqCst);
    watcher.join().expect("the watcher");
    assert!(!spun, "past {bound} attempts before {window:?} passed: {:?}", fleet.counts());
    let counts = fleet.counts();
    let attempts = counts.submissions_refused - before;
    assert!(attempts >= 2, "a refused turn is offered again: {counts:?}");
    assert!(attempts <= bound, "{attempts} attempts in {window:?}, past {bound}: {counts:?}");
    assert_eq!(counts.turns_received, 0, "nothing was typed: {counts:?}");
}

/// A dispatcher to start a daemon under, and how many delivery passes have closed since: its tasks
/// keep the dispatcher they were spawned under.
pub(crate) fn delivery_passes() -> (tracing::Dispatch, impl Fn() -> usize + Clone) {
    let logs = flotilla_log_testkit::Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new("flotilla_daemon::runtime::primitives=info"))
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
        .with_writer(move || writer.clone())
        .finish();
    let passes = move || logs.lines().iter().filter(|line| line.contains("message_delivery.pass") && line.contains("close")).count();
    (flotilla_log_testkit::dispatch(subscriber), passes)
}

// Behaviour (#4875 review): a session refused its turn and waiting out its backoff, when the
// FleetDesignation then goes missing, leaves delivery waiting on the designation: a retry that
// comes due meanwhile wakes no pass loop, and delivery passes a bounded number of times. The
// designation's return offers the retry.
#[tokio::test(start_paused = true)]
async fn a_retry_due_while_delivery_waits_on_the_fleet_designation_does_not_spin() {
    let (dispatch, passes) = delivery_passes();
    let _logs = tracing::dispatcher::set_default(&dispatch);

    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").terminal("refusal_rate = 1.0").resync(RESYNC).start().await;
    let name = stalled_coder(&fleet).await;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &name, "coder").expect("the coder's seat");
    let before = fleet.counts().submissions_refused;
    let applied = fleet
        .execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: operator_message("refused", &inbox.to_string()) })
        .await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    tokio::time::timeout(Duration::from_secs(60), async {
        while fleet.counts().submissions_refused == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the turn is refused");
    // Within the first backoff, so the retry comes due while delivery waits.
    let removed = fleet
        .execute(CommandAction::ResourceDelete {
            namespace: NAMESPACE.into(),
            kind: "FleetDesignation".into(),
            name: flotilla_resources::FLEET_DESIGNATION_NAME.into(),
            replica_origin: None,
        })
        .await;
    assert!(!matches!(removed, CommandValue::Error { .. }), "{removed:?}");

    let window = Duration::from_secs(5 * 60);
    let start = passes();
    // Event-driven passes over five quiet minutes: far fewer than a loop makes in moments.
    let bound = start + 100;
    // A loop keeps the runtime busy, so virtual time would stand still and the window never
    // close: the passes are watched off the runtime, and passing the bound ends the window.
    let watching = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (spun, past) = tokio::sync::oneshot::channel();
    let watcher = {
        let (passes, watching) = (passes.clone(), std::sync::Arc::clone(&watching));
        std::thread::spawn(move || {
            while watching.load(std::sync::atomic::Ordering::SeqCst) {
                if passes() > bound {
                    let _ = spun.send(());
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let spun = tokio::select! {
        () = tokio::time::sleep(window) => false,
        Ok(()) = past => true,
    };
    watching.store(false, std::sync::atomic::Ordering::SeqCst);
    watcher.join().expect("the watcher");
    assert!(!spun, "past {} delivery passes before {window:?} passed", bound - start);
    assert_eq!(fleet.counts().submissions_refused, before + 1, "no turn is offered while delivery waits: {:?}", fleet.counts());

    // The designation's return ends the wait, and the due retry is offered.
    let designation = flotilla_resources::FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        image_cache: None,
        homes: vec!["0".repeat(64)],
        people: Vec::new(),
    };
    fleet.apply::<flotilla_resources::FleetDesignation>(flotilla_resources::FLEET_DESIGNATION_NAME, designation).await;
    tokio::time::timeout(REFUSED_BACKOFF_CAP, async {
        while fleet.counts().submissions_refused == before + 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the retry is offered once the designation returns");
}

/// Sends the coder of convoy `name` message `message`.
async fn send_to_coder(fleet: &TestDaemon, name: &str, message: &str) {
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, name, "coder").expect("the coder's seat");
    let document = operator_message(message, &inbox.to_string());
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
}

/// Whether message `message` has been received.
async fn received(fleet: &TestDaemon, message: &str) -> bool {
    let ours = |row: &flotilla_protocol::table::Row| crate::text(row, "resource.name").ends_with(&format!("/message:{message}"));
    let row = fleet.rows("message", "").await.into_iter().find(ours).expect("the message");
    !crate::text(&row, "receiver_id").is_empty()
}

fn hold() -> Duration {
    flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("a hold")
}

/// The waiting person-inbox items that say a typed turn was not seen taken up.
async fn told_of_held_turns(fleet: &TestDaemon) -> usize {
    let waiting = crate::person_push::person_inbox(fleet).await;
    waiting.iter().filter(|item| item.body.contains("not seen taken up")).count()
}

// Behaviour (#5490): a turn the pool accepts a moment after it is submitted, and the agent drops, is
// typed once more as its hold ends, and received.
#[tokio::test(start_paused = true)]
async fn a_turn_its_agent_drops_is_typed_once_more_as_its_hold_ends() {
    let fleet =
        TestDaemon::builder().agent("stall_rate = 1.0\ndropped_turns = 1").terminal("answer_delay_ms = 50").resync(RESYNC).start().await;
    let name = stalled_coder(&fleet).await;
    let before = fleet.counts().turns_received;
    send_to_coder(&fleet, &name, "dropped").await;
    tokio::time::sleep(hold() - Duration::from_secs(5)).await;
    assert_eq!(fleet.counts().turns_received, before + 1, "it is held first");
    assert!(!received(&fleet, "dropped").await);
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert_eq!(fleet.counts().turns_received, before + 2, "it is typed again as its hold ends");
    assert!(received(&fleet, "dropped").await);
    tokio::time::sleep(3 * hold()).await;
    assert_eq!(fleet.counts().turns_received, before + 2, "once");
    assert_eq!(told_of_held_turns(&fleet).await, 0);
}

// Behaviour (#5489, #5490): a launch whose hooks never reach the daemon shows neither that it takes
// input nor what it took up. A message to it says what it waits for, is typed once, and a person is told
// that it was not seen taken up, once, until its launch ends.
#[tokio::test(start_paused = true)]
async fn a_message_to_a_crew_whose_hooks_are_never_heard_is_typed_once_and_told_to_a_person() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0\ndropped_turns = 1\nhooks_unheard = true").resync(RESYNC).start().await;
    let name = stalled_coder(&fleet).await;
    send_to_coder(&fleet, &name, "unheard").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let messages = fleet.list::<flotilla_resources::Message>().await;
    let reasons: Vec<_> = messages.iter().filter_map(|message| message.status.as_ref()?.reason.as_deref()).collect();
    assert!(reasons.iter().any(|reason| reason.contains("begin its brief")), "what the message waits for: {reasons:?}");
    assert_eq!(fleet.counts().turns_received, 0);
    tokio::time::sleep(hold() + Duration::from_secs(5)).await;
    assert_eq!(fleet.counts().turns_received, 1, "it is typed all the same");
    assert_eq!(told_of_held_turns(&fleet).await, 0, "its hold is not over");
    tokio::time::sleep(3 * hold()).await;
    assert_eq!(fleet.counts().turns_received, 1, "and never again");
    assert!(!received(&fleet, "unheard").await);
    assert_eq!(told_of_held_turns(&fleet).await, 1);
    assert!(fleet.end_crew(&name, "coder"), "its launch ends");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(told_of_held_turns(&fleet).await, 0, "nothing is held any more");
}

/// A Codex coder on a turn of ten minutes, with message `waiting` typed behind it, whose daemon is then
/// restarted gracefully. It has no rollout, so its prompt hooks alone say what it takes up. Its change
/// request stays open: the crew finishes its work in the turn that takes `waiting` up, and a convoy that
/// landed then would withdraw a message still behind that turn (#5878). With its convoy, and its launch.
async fn restarted_with_a_turn_waiting() -> (TestDaemon, String, String) {
    let agent = "stall_rate = 1.0\nturn_delay_ms = 600_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";
    let fleet = TestDaemon::builder().agent(agent).change_request("merge_after_ms = 86400000").resync(RESYNC).start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let session = fleet.wait_row("the crew at work", "agent_session", "", |row| crate::text(row, "activity") == "Working").await;
    let launch = crate::text(&session, "resource.name").to_owned();
    let (dir, stopped) = (fleet.config_dir(), fleet.stop().await);
    crate::unreadable_records::ran_codex(&dir, &launch);
    let fleet = stopped.start().await;
    send_to_coder(&fleet, &name, "waiting").await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(fleet.counts().turns_received, 1, "it is typed behind the turn under way");
    let fleet = fleet.restart().await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!received(&fleet, "waiting").await, "nothing shows it taken up");
    (fleet, name, launch)
}

/// The launch that receives message `message`, however long its turn takes to come.
async fn receiver(fleet: &TestDaemon, message: &str) -> String {
    let ours = |row: &flotilla_protocol::table::Row| crate::text(row, "resource.name").ends_with(&format!("/message:{message}"));
    for _ in 0..60 {
        let row = fleet.rows("message", "").await.into_iter().find(ours).expect("the message");
        if !crate::text(&row, "receiver_id").is_empty() {
            return crate::text(&row, "receiver_id").to_owned();
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    panic!("{message} is not received")
}

// Behaviour (#5496): a message waiting behind a turn as the daemon stops gracefully is not received by
// that. Where its launch ends before taking it up, the next launch takes it up, once.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_at_a_graceful_stop_goes_to_the_next_launch_where_its_own_ends_without_it() {
    let (fleet, name, launch) = restarted_with_a_turn_waiting().await;
    assert!(fleet.end_crew(&name, "coder"), "its launch ends");
    assert_ne!(receiver(&fleet, "waiting").await, launch);
    assert_eq!(fleet.counts().turns_received, 2, "it is typed once to each launch");
}

// Behaviour (#5496): where its launch takes it up after the restart, it is typed once and received once,
// and so is a message sent in between. Neither is typed again though it waits longer than a hold.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_at_a_graceful_stop_is_typed_once_and_received_as_it_is_taken_up() {
    let (fleet, name, launch) = restarted_with_a_turn_waiting().await;
    send_to_coder(&fleet, &name, "newer").await;
    tokio::time::sleep(hold() + Duration::from_secs(60)).await;
    assert!(!received(&fleet, "waiting").await && !received(&fleet, "newer").await);
    assert_eq!(receiver(&fleet, "waiting").await, launch);
    assert!(!received(&fleet, "newer").await, "each is received as it is taken up itself");
    assert_eq!(receiver(&fleet, "newer").await, launch);
    assert_eq!(fleet.counts().turns_received, 2, "each is typed once");
}

// Behaviour (#5496): the turn under way as the daemon starts again may be that of an earlier message, so
// it does not confirm the one that waits behind it.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_behind_anothers_turn_at_a_graceful_stop_is_received_by_its_own_alone() {
    let (fleet, name, launch) = restarted_with_a_turn_waiting().await;
    send_to_coder(&fleet, &name, "newer").await;
    assert_eq!(receiver(&fleet, "waiting").await, launch);
    let fleet = fleet.restart().await;
    tokio::time::sleep(hold() + Duration::from_secs(60)).await;
    assert!(!received(&fleet, "newer").await, "nothing shows it taken up");
    assert_eq!(receiver(&fleet, "newer").await, launch);
    assert_eq!(fleet.counts().turns_received, 2, "each is typed once");
}

// Behaviour (#5496): the daemon that starts again cannot tell a turn its idle agent dropped from one that
// waits, so it does not type it again there, however long it is held, and it is not received as that launch ends.
#[tokio::test(start_paused = true)]
async fn a_message_dropped_before_a_graceful_stop_is_not_typed_again_in_its_launch() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0\ndropped_turns = 1").resync(RESYNC).start().await;
    let name = stalled_coder(&fleet).await;
    let session = fleet.wait_row("the crew idle", "agent_session", "", |row| crate::text(row, "activity") == "Idle").await;
    let (dir, stopped) = (fleet.config_dir(), fleet.stop().await);
    crate::unreadable_records::ran_codex(&dir, crate::text(&session, "resource.name"));
    let fleet = stopped.start().await;
    let before = fleet.counts().turns_received;
    send_to_coder(&fleet, &name, "dropped").await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    let fleet = fleet.restart().await;
    tokio::time::sleep(3 * hold()).await;
    assert!(!received(&fleet, "dropped").await);
    assert_eq!(fleet.counts().turns_received, before + 1, "it is not typed again");
    assert!(fleet.end_crew(&name, "coder"), "its launch ends");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!received(&fleet, "dropped").await, "its launch never took it up");
}

/// Sends the coder of convoy `name` message `message`, whose text is its name, in place of `replaced`.
pub(crate) async fn say(fleet: &TestDaemon, name: &str, message: &str, replaced: Option<&str>) {
    let mut command = crate::moved_crews::message_to(name, message, &format!("<{message}>"));
    let CommandAction::ResourceApply { document, .. } = &mut command else { unreachable!("a message is applied") };
    if let Some(replaced) = replaced {
        document["spec"]["supersedes"] = replaced.into();
    }
    let applied = fleet.execute(command).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{message} is admitted: {applied:?}");
}

// Behaviour (#5921): messages sent together are typed as one turn, and flotillad is killed before it
// confirms it. One of them is replaced before or after that. The next daemon knows the turn for what it was
// typed as: the crew is given each message once, and the one that replaces as a turn of its own.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_before_a_restart_is_known_though_one_of_its_messages_was_replaced() {
    for (turn_length, replaced, apart) in [(600_000, "two", 0), (600_000, "four", 0), (600_000, "two", 40), (1_500, "three", 40)] {
        let case = format!("turns of {turn_length} ms, messages {apart} ms apart, {replaced} replaced");
        let agent = format!("stall_rate = 1.0\nturn_delay_ms = {turn_length}\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0");
        let fleet = TestDaemon::builder()
            .agent(&agent)
            .terminal("answer_delay_ms = 200")
            .change_request("merge_after_ms = 86400000")
            .session_log_store(true)
            .resync(RESYNC)
            .start()
            .await;
        let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        let session = fleet.wait_row("the crew at work", "agent_session", "", |row| crate::text(row, "activity") == "Working").await;
        let thread = crate::text(&session, "thread_id").to_owned();
        tokio::time::sleep(Duration::from_secs(10)).await;
        for message in ["one", "two", "three", "four"] {
            say(&fleet, &name, message, None).await;
            tokio::time::sleep(Duration::from_millis(apart)).await;
        }
        while fleet.counts().turns_received < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        say(&fleet, &name, "five", Some(replaced)).await;
        let fleet = fleet.crash().await.start().await;
        tokio::time::sleep(Duration::from_secs(2 * 60 * 60)).await;

        let log = fleet.session_log("claude-code", &thread).await.expect("the crew's transcript");
        let log: String = log.iter().map(|generation| String::from_utf8_lossy(&generation.bytes).into_owned()).collect();
        let lines = log.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
        let prompts: Vec<_> = lines.filter_map(|line| line["message"]["content"].as_str().map(str::to_owned)).collect();
        let given = |message: &str| prompts.iter().filter(|prompt| prompt.contains(&format!("<{message}>"))).count();
        for message in ["one", "two", "three", "four", "five"] {
            assert_eq!(given(message), 1, "{case}: {message} in {prompts:#?}");
            assert_eq!(received(&fleet, message).await, message != replaced, "{case}: {message}");
        }
        assert_eq!(fleet.counts().turns_received, 3, "{case}: {prompts:#?}");
    }
}
