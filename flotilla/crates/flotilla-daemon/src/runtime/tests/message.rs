use super::*;
use crate::runtime::primitives::{turn_key, type_turn, typed_together, Typed, Waited};
use flotilla_terminal::{
    drafts::ComposerDrafts,
    feed::{AgentSight, SessionSight},
};

/// A pool with a crew's session `agent`, which shows `sight`.
async fn shows(sight: AgentSight) -> Arc<FakeTerminalPool> {
    let pool = Arc::new(FakeTerminalPool::new());
    pool.add_sessions(vec![ProviderTerminalSession::builder().session_name("agent".into()).status(TerminalStatus::Running).build()]).await;
    pool.shown.show("agent", SessionSight::of(sight));
    pool
}

/// Submits a turn to `pool`'s session, whose agent then shows each of `after`, as long as it says.
async fn submitted(pool: &Arc<FakeTerminalPool>, after: &[(AgentSight, u64)]) -> TerminalDeliveryOutcome {
    let submitting = Arc::clone(pool);
    let submit = tokio::spawn(async move {
        let feed = Some(submitting.shown.follow());
        submit_and_confirm(&*submitting, &ComposerDrafts::default(), feed, "agent", "review wake", "turn:k").await
    });
    tokio::task::yield_now().await;
    for (sight, for_ms) in after {
        pool.shown.show("agent", SessionSight::of(*sight));
        tokio::time::sleep(Duration::from_millis(*for_ms)).await;
    }
    let outcome = submit.await.expect("task").expect("delivery");
    assert_eq!(pool.delivered.lock().await.len(), 1, "typed once, whatever follows");
    outcome
}

// A turn is confirmed by its agent working, or asking a person, for a whole second within the grace,
// however long it stays idle first. A redraw's moment of either does not confirm it (#2705), nor does
// an agent that stays idle or cannot be seen: none of these is typed again.
#[tokio::test(start_paused = true)]
async fn a_submission_is_confirmed_by_a_whole_second_of_work() {
    use AgentSight::{Idle, NeedsInput, Unknown, Working};
    let unconfirmed = TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::SubmissionUnconfirmed);
    let flicker = |ms: u64| [(Working, ms), (Idle, 200)].repeat(8);
    for (after, outcome) in [
        (vec![(NeedsInput, 1000)], TerminalDeliveryOutcome::Confirmed),
        (vec![(Idle, 1900), (Working, 1100)], TerminalDeliveryOutcome::Confirmed),
        (vec![(Working, 500), (NeedsInput, 600)], TerminalDeliveryOutcome::Confirmed),
        (flicker(200), unconfirmed.clone()),
        (flicker(800), unconfirmed.clone()),
        (vec![], unconfirmed.clone()),
        (vec![(Unknown, 0)], unconfirmed),
    ] {
        let pool = shows(Idle).await;
        assert_eq!(submitted(&pool, &after).await, outcome, "{after:?}");
    }
}

// A session no longer seen after a turn was typed to it does not confirm the turn.
#[tokio::test(start_paused = true)]
async fn a_submission_to_a_session_lost_from_sight_is_unconfirmed() {
    let pool = shows(AgentSight::Idle).await;
    let hidden = Arc::clone(&pool);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        hidden.shown.hide("the daemon went");
    });
    let unconfirmed = TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::SubmissionUnconfirmed);
    assert_eq!(submitted(&pool, &[(AgentSight::Working, 0)]).await, unconfirmed);
}

// A write the pool failed may have been typed or not: it is held, not typed again.
#[tokio::test(start_paused = true)]
async fn a_failed_write_is_held_as_unanswered() {
    let mut pool = DeliveryProbePool::new();
    pool.submission_error = true;
    let outcome = submit_and_confirm(&pool, &ComposerDrafts::default(), None, "agent", "wake", "turn:k").await.expect("an outcome");
    assert_eq!(outcome, TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::WriteUnanswered));
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
    assert_eq!(pool.retries.load(Ordering::SeqCst), 0);
}

// Behaviour (cleat#411): a turn the pool already accepted under its key is not typed again, but
// held from when it was accepted; one accepted so long ago that its hold ran out was judged lost
// and is retyped once, under a key naming when it was first accepted. Run 4 R4-5: either repeat is
// logged at info, naming the turn's message and its session, though the pool writes nothing for it.
// One whose agent's hooks tell what it takes up may still wait, however old (#5496): it is not retyped.
// Nor is one judged lost that carries a message replaced since, which would be given again (#5921).
#[tokio::test(start_paused = true)]
async fn a_keyed_turn_is_typed_once_unless_it_was_judged_lost() {
    let now = flotilla_resources::clock::now();
    let ms = |at: chrono::DateTime<chrono::Utc>| u64::try_from(at.timestamp_millis()).expect("after the epoch");
    let recent = ms(now - chrono::Duration::minutes(1));
    let lapsed = ms(now - flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR - chrono::Duration::minutes(1));
    let messages = vec!["message-review".to_string()];
    let key = turn_key(&messages);
    let turns = [(recent, false, true, false), (lapsed, false, true, true), (lapsed, true, true, false), (lapsed, false, false, false)];
    for (accepted_at, hooked, all_wait, retyped) in turns {
        let (logging, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
        let _logging = tracing::dispatcher::set_default(&logging);
        let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new([(key.clone(), accepted_at)].into()) };
        pool.inner
            .add_sessions(vec![ProviderTerminalSession::builder().session_name("agent".into()).status(TerminalStatus::Running).build()])
            .await;
        let turn = Typed { text: "review", messages: &messages, prompt: None, hold_over: false, hooked, all_wait };
        let outcome = type_turn(&pool, &ComposerDrafts::default(), None, "agent", turn, now).await.expect("an outcome");
        let written = pool.inner.delivered.lock().await.len();
        let logged = logs.text();
        if !all_wait {
            assert_eq!((written, outcome), (0, TerminalDeliveryOutcome::Lost), "{logged}");
            continue;
        }
        let repeat =
            logged.lines().find(|line| line.contains("a keyed turn repeat")).unwrap_or_else(|| panic!("no repeat logged: {logged}"));
        assert!(repeat.contains("INFO") && repeat.contains("session=agent") && repeat.contains("message-review"), "{repeat}");
        if retyped {
            assert_eq!(written, 1, "a lapsed turn is retyped once");
            assert!(pool.accepted.lock().unwrap().contains_key(&format!("{key}@{lapsed}")), "under its first acceptance");
            assert_ne!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: lapsed });
            assert!(repeat.contains("judged lost"), "{repeat}");
        } else {
            assert_eq!(written, 0, "a turn typed before is not typed again");
            assert_eq!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: accepted_at });
            assert!(repeat.contains("wrote nothing now"), "{repeat}");
        }
    }
}

// Behaviour (#5921): one judged lost that was typed again since is known by that, though it carries a
// message replaced since: it is held, and what waits of it is not typed beside it.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_again_before_one_of_its_messages_ended_is_held() {
    let now = flotilla_resources::clock::now();
    let ms = |at: chrono::DateTime<chrono::Utc>| u64::try_from(at.timestamp_millis()).expect("after the epoch");
    let recent = ms(now - chrono::Duration::minutes(1));
    let lapsed = ms(now - flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR - chrono::Duration::minutes(1));
    let messages = vec!["kept".to_string(), "replaced".to_string()];
    let key = turn_key(&messages);
    let accepted = [(format!("{key}@{lapsed}"), recent), (key, lapsed)];
    let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new(accepted.into()) };
    let turn = Typed { text: "both", messages: &messages, prompt: None, hold_over: false, hooked: false, all_wait: false };
    let outcome = type_turn(&pool, &ComposerDrafts::default(), None, "agent", turn, now).await.expect("an outcome");
    assert_eq!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: recent });
    assert_eq!(pool.inner.delivered.lock().await.len(), 0);
}

// Behaviour (#5921): the pool is asked for the turns that may have been typed of the messages that waited
// together. Of `first`, `second`, `third` and `fourth`, sent a second apart, each case names those
// that wait still, those that ended and when, and those withheld; the turns typed and when; and which
// turn is found.
#[tokio::test]
async fn a_turn_is_found_by_all_it_carried() {
    let names = ["first", "second", "third", "fourth"].map(str::to_owned);
    let sent = |index: usize| chrono::DateTime::<chrono::Utc>::from_timestamp(100 + index as i64, 0).expect("a time");
    let (waits, withheld) = ((None, true), (None, false));
    let ended = |at: usize| (Some(sent(at)), false);
    let cases = [
        ("one was replaced", vec![waits, ended(9), waits], vec![(vec![0, 1, 2], 1)], false, Some(vec![0, 1, 2])),
        ("one ended before the turn was typed", vec![waits, ended(1), waits], vec![(vec![0, 2], 1)], false, Some(vec![0, 2])),
        ("one is withheld", vec![waits, withheld, waits, waits], vec![(vec![0, 2], 1)], false, Some(vec![0, 2])),
        ("one is withheld now that was typed", vec![waits, withheld, waits], vec![(vec![0, 1, 2], 1)], false, Some(vec![0, 1, 2])),
        ("typed again without the one that ended", vec![waits, ended(9)], vec![(vec![0, 1], 1), (vec![0], 2)], false, Some(vec![0])),
        ("typed alone before", vec![waits, ended(9)], vec![(vec![0, 1], 2), (vec![0], 1)], false, Some(vec![0, 1])),
        ("all wait, and no transcript shows it", vec![waits, waits], vec![(vec![0, 1], 1)], true, None),
        ("one ended, and no transcript shows it", vec![waits, ended(9)], vec![(vec![0, 1], 1)], true, Some(vec![0, 1])),
        ("none was typed", vec![waits, ended(9), waits], vec![], false, None),
    ];
    for (case, messages, typed, ended, found) in cases {
        let key = |turn: &[usize]| turn_key(&turn.iter().map(|index| names[*index].clone()).collect::<Vec<_>>());
        let accepted = typed.iter().map(|(turn, at)| (key(turn), *at)).collect();
        let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new(accepted) };
        let waited = |(index, (until, waits)): (usize, (Option<_>, bool))| Waited { sent: sent(index), until, waits };
        let messages: Vec<_> = messages.into_iter().enumerate().map(waited).collect();
        assert_eq!(typed_together(&pool, "agent", &names, &messages, None, ended).await, Ok(found), "{case}");
    }
}
