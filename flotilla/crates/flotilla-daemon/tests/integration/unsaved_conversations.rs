//! A person is told when crews' conversations are not being saved (#5632): in one message a
//! host, a line a cause naming its crews, in the inbox, where `flotilla session-log list` says why for a convoy too. It
//! is withdrawn when they are saved again.

use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use bytes::Bytes;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE, SESSION_LOG_STORE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{
    commands::CommandValue, table::Row, AgentHookTerminalRef, CommandAction, PersonInboxItem, SessionLogListing, SessionLogUnsaved,
};
use futures::stream::BoxStream;
use object_store::{
    memory::InMemory, path::Path, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload, PutResult, Result,
};

use crate::{lines, message_delivery::operator_message, person_push::person_inbox, text};

/// The command that asks the dummy crew's harness its version.
const ASKED: &str = "flotilla-dummy-crew --version";
const MINUTE: Duration = Duration::from_secs(60);

/// What waits for a person about conversations that are not saved.
async fn told(daemon: &TestDaemon) -> Vec<PersonInboxItem> {
    person_inbox(daemon).await.into_iter().filter(|item| item.body.starts_with("Conversations aren't being saved on")).collect()
}

/// What a person is told once `settled` accepts it, waited for in virtual time.
async fn told_once(daemon: &TestDaemon, what: &str, settled: impl Fn(&[PersonInboxItem]) -> bool) -> Vec<PersonInboxItem> {
    for _ in 0..3600 {
        let told = told(daemon).await;
        if settled(&told) {
            return told;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{what}: a person is told {:?}", told(daemon).await);
}

/// What `flotilla session-log list --convoy` answers for `convoy`.
async fn listed(daemon: &TestDaemon, convoy: &str) -> (Vec<SessionLogListing>, Vec<SessionLogUnsaved>) {
    match daemon.execute(CommandAction::QuerySessionLogs { convoy: Some(convoy.to_owned()) }).await {
        CommandValue::SessionLogs { streams, unsaved } => (streams, unsaved),
        other => panic!("a listing: {other:?}"),
    }
}

async fn environments(daemon: &TestDaemon) -> Vec<String> {
    daemon.rows("environment", "").await.iter().map(|row| text(row, "resource.name").to_owned()).collect()
}

/// A coder on a cloud vessel, whose kind says nothing of its harness: its convoy and its vessel's
/// environment, where the harness does not say its version either.
async fn crew_of_no_known_version(daemon: &TestDaemon) -> (String, String) {
    let before = environments(daemon).await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let made = |row: &Row| text(row, "state") == "Realised" && !before.contains(&text(row, "resource.name").to_owned());
    let vessel = daemon.wait_row("the crew's vessel", "environment", "", made).await;
    let vessel = text(&vessel, "resource.name").to_owned();
    assert!(daemon.vendor().fail_commands(&vessel, ASKED, u64::MAX));
    (convoy, vessel)
}

/// The thread `convoy`'s coder's hooks named.
async fn thread_of(daemon: &TestDaemon, convoy: &str) -> String {
    let identified = |row: &Row| text(row, "convoy") == convoy && !text(row, "thread_id").is_empty();
    text(&daemon.wait_row("the crew's hooks name its thread", "agent_session", "", identified).await, "thread_id").to_owned()
}

/// Each crew stalls at once and its change request is never merged, so it stays aboard.
const STALLS: &str = "stall_rate = 1.0";
const NEVER_MERGED: &str = "merge_after_ms = 86400000";

// The case nobody was told of for a week (#5141): crews of a kind the shipper does not handle, as
// one whose launch records no harness version and whose vessel does not say it. The first such
// crew with a conversation reaches a person once, in words that name the host, the cause and the
// crew, and `session-log list --convoy` names the reason where it listed nothing. A second crew
// hit by the same cause adds no message. Once their vessels say the version and the logs ship,
// the message is gone and the listing has the logs.
#[tokio::test(start_paused = true)]
async fn crews_of_no_known_harness_version_reach_a_person_once_until_their_logs_ship() {
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let (first, first_vessel) = crew_of_no_known_version(&daemon).await;
    let thread = thread_of(&daemon, &first).await;

    let once = told_once(&daemon, "the first crew's conversation is not saved", |told| !told.is_empty()).await;
    let [message] = once.as_slice() else { panic!("told once: {once:?}") };
    let host = daemon.home_named(&daemon.home()).await;
    let crew = format!("{first}/coder");
    assert!(message.body.starts_with(&format!("Conversations aren't being saved on {host}:\n")), "{}", message.body);
    assert!(message.body.contains(&format!("- no harness version recorded (1 crew): {crew}\n")), "{}", message.body);
    assert!(message.sender.ends_with("/role:vessels"), "{message:?}");

    let (streams, unsaved) = listed(&daemon, &first).await;
    assert_eq!(streams, [], "nothing of it is in the store");
    let reason = "no harness version recorded".to_owned();
    let not_saved = SessionLogUnsaved { convoy: first.clone(), role: "coder".into(), harness: "claude-code".into(), thread, reason };
    assert_eq!(unsaved, [not_saved]);

    let (second, second_vessel) = crew_of_no_known_version(&daemon).await;
    thread_of(&daemon, &second).await;
    for _ in 0..600 {
        if !listed(&daemon, &second).await.1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(listed(&daemon, &second).await.1.len(), 1, "the second crew is not saved either");
    tokio::time::sleep(10 * MINUTE).await;
    let both = told(&daemon).await;
    let [message] = both.as_slice() else { panic!("one message for both crews: {both:?}") };
    let mut named = [format!("{first}/coder"), format!("{second}/coder")];
    named.sort();
    let crews = format!("- no harness version recorded (2 crews): {}", named.join(", "));
    assert_eq!(message.body.lines().nth(1), Some(crews.as_str()), "the one message counts and names both crews");

    for vessel in [&first_vessel, &second_vessel] {
        assert!(daemon.vendor().fail_commands(vessel, "", 0));
    }
    // Another crew's launch is another look at the running crews.
    let third = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    told_once(&daemon, "their logs ship", |told| told.is_empty()).await;
    for convoy in [&first, &second, &third] {
        // The store has a log once its first lines are flushed.
        for _ in 0..600 {
            if !listed(&daemon, convoy).await.0.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let (streams, unsaved) = listed(&daemon, convoy).await;
        assert_eq!(unsaved, [], "{convoy}");
        assert!(matches!(streams.as_slice(), [stream] if stream.convoy.as_deref() == Some(convoy.as_str())), "{convoy}: {streams:?}");
    }
}

// A crew that has had no conversation says nothing, whatever would refuse its log: here its harness
// takes twenty minutes to start its session, on a vessel that does not say its version. A person hears
// of it once its hooks name a thread, and still does from a daemon restarted since.
#[tokio::test(start_paused = true)]
async fn a_crew_with_no_conversation_yet_reaches_no_one() {
    let slow = TestDaemon::builder().agent("stall_rate = 1.0\nsession_start_delay_ms = 1_200_000").change_request(NEVER_MERGED);
    let mut daemon = slow.session_log_store(true).start().await;
    let (convoy, _) = crew_of_no_known_version(&daemon).await;
    tokio::time::sleep(15 * MINUTE).await;
    assert_eq!(told(&daemon).await, [], "its session has named no thread");
    assert_eq!(listed(&daemon, &convoy).await, (Vec::new(), Vec::new()));

    thread_of(&daemon, &convoy).await;
    let once = told_once(&daemon, "its conversation is not saved", |told| !told.is_empty()).await;
    assert!(matches!(once.as_slice(), [one] if one.body.contains(&format!("{convoy}/coder"))), "{once:?}");

    daemon = daemon.restart().await;
    tokio::time::sleep(10 * MINUTE).await;
    assert_eq!(told(&daemon).await, once, "still told, and not again");
}

/// Everything waiting for a person that is about their crews' conversations.
async fn told_of_conversations(daemon: &TestDaemon) -> Vec<PersonInboxItem> {
    person_inbox(daemon).await.into_iter().filter(|item| item.body.to_lowercase().contains("conversation")).collect()
}

/// `convoy`'s coder's vessel's environment.
pub(crate) async fn environment_of(daemon: &TestDaemon, convoy: &str) -> String {
    let session = daemon.wait_row("the coder's session", "agent_session", "", |row| text(row, "convoy") == convoy).await;
    flotilla_resources::checkout_path::environment_name(text(&session, "vessel"), &daemon.home())
}

/// Waits until the store has some of `convoy`'s coder's log.
async fn shipped(daemon: &TestDaemon, convoy: &str) {
    for _ in 0..600 {
        if !listed(daemon, convoy).await.0.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{convoy}'s log is not in the store");
}

/// Watches what a person is told of conversations for `long`, at every second of it: each message
/// seen, once.
async fn told_during(daemon: &TestDaemon, long: Duration) -> Vec<PersonInboxItem> {
    let mut seen: Vec<PersonInboxItem> = Vec::new();
    for _ in 0..long.as_secs() {
        for item in told_of_conversations(daemon).await {
            if !seen.contains(&item) {
                seen.push(item);
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    seen
}

// Behaviour (#5668): a vessel that vanishes under a crew at work, while the store takes every log, is
// no storage fault. A person is told once, for that crew, that the end of its conversation was lost;
// nothing says that this host's conversations are not being saved, then or for a moment before.
#[tokio::test(start_paused = true)]
async fn a_vessel_lost_mid_conversation_is_told_as_that_crews_lost_end() {
    // A turn long enough to be lost in.
    let agent = "turn_delay_ms = 600_000\n";
    let daemon = TestDaemon::builder().agent(agent).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let environment = environment_of(&daemon, &convoy).await;
    assert_eq!(told_of_conversations(&daemon).await, [], "its log ships");

    assert!(daemon.vendor().vanish(&environment), "{environment} is the vendor's");
    let seen = told_during(&daemon, 10 * MINUTE).await;
    let [lost] = seen.as_slice() else { panic!("told once: {seen:?}") };
    let told = format!("{} lost the end of its conversation\n\n", daemon.convoy(&convoy).expect("the convoy").launch.called());
    assert!(lost.body.starts_with(&told) && lost.body.contains("was lost with its vessel"), "{}", lost.body);
    assert!(!lost.body.contains(SESSION_LOG_STORE) && !lost.body.contains("shipped to"), "no store is named: {}", lost.body);
    assert!(lost.sender.ends_with("/role:vessels"), "{lost:?}");
}

// Behaviour: a crew whose vessel stops as it ends, and is kept, has the rest of its conversation in
// there still, so no one is told that it is lost until the vessel is gone, and then once. Its link drops
// first, so that its session does not end, and its log is not saved whole, before the stop.
#[tokio::test(start_paused = true)]
async fn a_conversation_in_a_stopped_vessel_is_lost_only_once_the_vessel_is_gone() {
    let agent = "turn_delay_ms = 3_600_000\n";
    let daemon = TestDaemon::builder().agent(agent).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let environment = environment_of(&daemon, &convoy).await;
    assert!(daemon.vendor().drop_link(&environment, true));
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.clone(), reason: "done".into() };
    assert!(matches!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { .. }));
    assert!(daemon.vendor().stop(&environment));
    assert_eq!(told_during(&daemon, 10 * MINUTE).await, [], "its files are still there");
    assert!(daemon.vendor().vanish(&environment));
    let seen = told_during(&daemon, 10 * MINUTE).await;
    let [lost] = seen.as_slice() else { panic!("told once: {seen:?}") };
    assert!(lost.body.contains("was lost with its vessel"), "{}", lost.body);
}

// Behaviour: the lost end of a conversation an earlier daemon had been shipping says that its start is
// saved, though this daemon shipped none of it.
#[tokio::test(start_paused = true)]
async fn a_lost_end_says_that_what_an_earlier_daemon_shipped_is_saved() {
    let agent = "turn_delay_ms = 3_600_000\n";
    let daemon = TestDaemon::builder().agent(agent).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let environment = environment_of(&daemon, &convoy).await;
    let daemon = daemon.restart().await;
    // The restarted daemon follows the log again.
    let follows = |row: &Row| row.get("bytes").and_then(serde_json::Value::as_u64).is_some_and(|bytes| bytes > 0);
    daemon.wait_row("the log followed again", "session_logs", "", follows).await;

    assert!(daemon.vendor().vanish(&environment));
    let seen = told_during(&daemon, 10 * MINUTE).await;
    let [lost] = seen.as_slice() else { panic!("told once: {seen:?}") };
    assert!(lost.body.contains("is saved") && !lost.body.contains("None of it"), "{}", lost.body);
}

// Behaviour: a person told of a store that refuses a crew's log is told no more and no less while the
// link to that crew's vessel drops and returns: the store refuses it all along.
#[tokio::test(start_paused = true)]
async fn a_link_that_drops_leaves_what_is_told_of_a_store_as_it_is() {
    let store = Arc::new(Store { held: InMemory::new(), refusing: AtomicBool::new(false) });
    let logs = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_logs_in(logs).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    store.refusing.store(true, Ordering::SeqCst);
    send(&daemon, &convoy, "refused").await;
    let once = told_once(&daemon, "the store refuses the log", |told| !told.is_empty()).await;

    let environment = environment_of(&daemon, &convoy).await;
    assert!(daemon.vendor().drop_link(&environment, true));
    assert_eq!(told_during(&daemon, MINUTE).await, once, "while the link is down");
    assert!(daemon.vendor().drop_link(&environment, false));
    assert_eq!(told_during(&daemon, 5 * MINUTE).await, once, "once it is back");
    assert_eq!(told(&daemon).await, once, "it is still told");
}

// Behaviour: a stopped vessel whose replacement runs is removed at once where a store has its crew's
// conversation, and is left for its grace where it alone may hold some of it: no store took it, or
// its crew was stopped in the middle of a turn.
#[tokio::test(start_paused = true)]
async fn a_stopped_vessel_that_alone_holds_its_crews_conversation_is_left_for_its_grace() {
    for (agent, refusing, activity, removed) in
        [(STALLS, false, "Idle", 1), (STALLS, true, "Idle", 0), ("turn_delay_ms = 86400000", false, "Working", 0)]
    {
        let store = Arc::new(Store { held: InMemory::new(), refusing: AtomicBool::new(refusing) });
        let logs = Arc::clone(&store) as Arc<dyn ObjectStore>;
        let daemon = TestDaemon::builder().agent(agent).change_request(NEVER_MERGED).session_logs_in(logs).start().await;
        let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        let at = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == activity && !text(row, "thread_id").is_empty();
        daemon.wait_row("the crew so", "agent_session", "", at).await;
        if !refusing {
            shipped(&daemon, &convoy).await;
        }
        let left = environment_of(&daemon, &convoy).await;
        // Nothing in it answers once it has stopped.
        assert!(daemon.vendor().drop_link(&left, true) && daemon.vendor().stop(&left));
        let next = |row: &Row| {
            let name = text(row, "resource.name");
            text(row, "state") == "Realised" && name != left && !name.starts_with("host-direct-")
        };
        daemon.wait_row("its replacement", "environment", "", next).await;
        tokio::time::sleep(3 * MINUTE).await;
        assert_eq!(daemon.counts().environments_destroyed, removed, "refusing {refusing}, {activity}");
        tokio::time::sleep(12 * MINUTE).await;
        assert_eq!(daemon.counts().environments_destroyed, 1, "refusing {refusing}, {activity}");
    }
}

// Behaviour (#5668): a vessel lost while its crew rests, its conversation saved to the end, lost
// nothing of it: no one is told anything of conversations.
#[tokio::test(start_paused = true)]
async fn a_vessel_lost_after_its_conversation_is_saved_tells_no_one_of_it() {
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let rests = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty();
    daemon.wait_row("the crew at rest", "agent_session", "", rests).await;
    shipped(&daemon, &convoy).await;
    tokio::time::sleep(MINUTE).await;
    assert!(daemon.vendor().vanish(&environment_of(&daemon, &convoy).await));
    assert_eq!(told_during(&daemon, 10 * MINUTE).await, []);
}

// Behaviour (#5667): the daemon's link to its vessels drops and comes back, as when their drydockd
// restarts. Nobody is told that conversations are not saved, at any moment of it, and the log goes on
// shipping afterwards.
#[tokio::test(start_paused = true)]
async fn a_link_that_drops_and_returns_tells_no_one_of_conversations() {
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let environment = environment_of(&daemon, &convoy).await;
    for down in [Duration::from_secs(5), 3 * MINUTE] {
        assert!(daemon.vendor().drop_link(&environment, true));
        assert_eq!(told_during(&daemon, down).await, [], "while the link is down for {down:?}");
        assert!(daemon.vendor().drop_link(&environment, false));
        assert_eq!(told_during(&daemon, 5 * MINUTE).await, [], "once it is back after {down:?}");
    }
    let bytes = |rows: &[Row]| rows.iter().map(|row| row.get("bytes").cloned()).collect::<Vec<_>>();
    let before = bytes(&daemon.rows("session_logs", "").await);
    send(&daemon, &convoy, "after-the-drop").await;
    for _ in 0..600 {
        if bytes(&daemon.rows("session_logs", "").await) != before {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the log ships no more: {:?}", daemon.rows("session_logs", "").await);
}

// Behaviour (#5668): a transcript that cannot be read, on a vessel that answers, while the store takes
// every log. A person is told what failed, and no store is named; it is withdrawn once the transcript
// is read again.
#[tokio::test(start_paused = true)]
async fn a_transcript_that_cannot_be_read_is_told_as_that_until_it_is_read() {
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let thread = thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let (environment, transcript) = daemon.vendor().find(&format!("{thread}.jsonl")).expect("the crew's transcript");
    // `<home>/projects/<directory>/<thread>.jsonl`, as Claude Code lays it out.
    let home = transcript.ancestors().nth(3).expect("the harness home").to_string_lossy().into_owned();
    let away = format!("{home}-away");
    let vessel = daemon.vendor().runner(&environment).expect("the crew's vessel");
    let moved = async |from: &str, to: &str| {
        let label = flotilla_provider_runtime::ChannelLabel::Default;
        vessel.run("mv", &[from, to], std::path::Path::new("/"), &label).await.expect("the home is moved")
    };

    moved(&home, &away).await;
    let once = told_once(&daemon, "the transcript cannot be read", |told| !told.is_empty()).await;
    let [message] = once.as_slice() else { panic!("told once: {once:?}") };
    let cause = format!("- the transcript could not be read from the crew's vessel (1 crew): {convoy}/coder. It said: ");
    assert!(message.body.contains(&cause) && message.body.contains(&home), "{}", message.body);
    assert!(!message.body.contains(SESSION_LOG_STORE), "no store is named: {}", message.body);

    moved(&away, &home).await;
    told_once(&daemon, "the transcript is read again", |told| told.is_empty()).await;
}

/// The fleet's session-log store, which refuses every request while `refusing`.
#[derive(Debug)]
struct Store {
    held: InMemory,
    refusing: AtomicBool,
}

impl Store {
    fn refused(&self) -> Result<()> {
        match self.refusing.load(Ordering::SeqCst) {
            true => Err(object_store::Error::PermissionDenied { path: "sessions".into(), source: "the token expired".into() }),
            false => Ok(()),
        }
    }
}

impl std::fmt::Display for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the fleet's session-log store")
    }
}

#[async_trait::async_trait]
impl ObjectStore for Store {
    async fn put_opts(&self, at: &Path, payload: PutPayload, options: PutOptions) -> Result<PutResult> {
        self.refused()?;
        self.held.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Path, options: PutMultipartOptions) -> Result<Box<dyn MultipartUpload>> {
        self.refused()?;
        self.held.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Path, options: GetOptions) -> Result<GetResult> {
        self.refused()?;
        self.held.get_opts(at, options).await
    }

    async fn get_ranges(&self, at: &Path, ranges: &[Range<u64>]) -> Result<Vec<Bytes>> {
        self.refused()?;
        self.held.get_ranges(at, ranges).await
    }

    async fn delete(&self, at: &Path) -> Result<()> {
        self.refused()?;
        self.held.delete(at).await
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
        match self.refused() {
            Ok(()) => self.held.list(prefix),
            Err(refused) => Box::pin(futures::stream::iter([Err(refused)])),
        }
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult> {
        self.refused()?;
        self.held.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.refused()?;
        self.held.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Path, to: &Path) -> Result<()> {
        self.refused()?;
        self.held.copy_if_not_exists(from, to).await
    }
}

/// Sends `convoy`'s coder a message saying `name`, which its next turn takes up and its transcript records.
async fn send(daemon: &TestDaemon, convoy: &str, name: &str) {
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, convoy, "coder").expect("the coder's seat");
    let mut document = operator_message(name, &inbox.to_string());
    document["spec"]["body"] = name.into();
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
}

// A store that refuses the crews' logs reaches a person once for all of them: two crews whose logs
// it will not open are one message, naming the store and what it said. Crews whose logs ship say
// nothing. When the store takes logs again the message is withdrawn, and when it later refuses a
// log already open, at the crew's next lines, a person is told again, until it takes those too.
#[tokio::test(start_paused = true)]
async fn a_store_that_refuses_logs_reaches_a_person_once_for_all_its_crews_until_it_takes_them() {
    let store = Arc::new(Store { held: InMemory::new(), refusing: AtomicBool::new(true) });
    let logs = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_logs_in(logs).start().await;
    let first = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let once = told_once(&daemon, "the store refuses the first crew's log", |told| !told.is_empty()).await;
    let [message] = once.as_slice() else { panic!("told once: {once:?}") };
    let cause = format!("- the log could not be shipped to {SESSION_LOG_STORE} (1 crew): {first}/coder. It said: ");
    assert!(message.body.contains(&cause) && message.body.contains("the token expired"), "{}", message.body);
    // The listing cannot read the store either, and still says why.
    let (streams, unsaved) = listed(&daemon, &first).await;
    assert!(streams.is_empty() && matches!(unsaved.as_slice(), [crew] if crew.reason.contains("the token expired")), "{unsaved:?}");

    let second = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &second).await;
    tokio::time::sleep(10 * MINUTE).await;
    assert_eq!(listed(&daemon, &second).await.1.len(), 1, "the second crew is not saved either");
    let both = told(&daemon).await;
    let [message] = both.as_slice() else { panic!("one message for both crews: {both:?}") };
    assert!(message.body.contains("(2 crews)"), "the one message counts both crews: {}", message.body);
    assert!([&first, &second].iter().all(|convoy| message.body.contains(&format!("{convoy}/coder"))), "{}", message.body);

    store.refusing.store(false, Ordering::SeqCst);
    // Another crew's launch is another look at the running crews.
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    told_once(&daemon, "the store takes their logs", |told| told.is_empty()).await;
    assert_eq!(listed(&daemon, &first).await.1, [], "{first} is saved");
    tokio::time::sleep(10 * MINUTE).await;
    assert_eq!(told(&daemon).await, [], "crews whose logs ship say nothing");

    store.refusing.store(true, Ordering::SeqCst);
    send(&daemon, &first, "meanwhile").await;
    let again = told_once(&daemon, "the store refuses the first crew's next lines", |told| !told.is_empty()).await;
    assert!(matches!(again.as_slice(), [one] if one.body.contains(&format!("(1 crew): {first}/coder"))), "{again:?}");
    assert_ne!(again, once, "a new episode is told anew");
    store.refusing.store(false, Ordering::SeqCst);
    told_once(&daemon, "the store takes its lines", |told| told.is_empty()).await;
}

// Behaviour: a person told of a store that refuses one crew's log is told no more once the store takes
// it, though another crew's vessel does not answer.
#[tokio::test(start_paused = true)]
async fn a_store_that_works_again_is_told_no_more_while_another_crews_vessel_is_silent() {
    let store = Arc::new(Store { held: InMemory::new(), refusing: AtomicBool::new(false) });
    let logs = Arc::clone(&store) as Arc<dyn ObjectStore>;
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_logs_in(logs).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let silent = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    for convoy in [&convoy, &silent] {
        thread_of(&daemon, convoy).await;
        shipped(&daemon, convoy).await;
    }
    store.refusing.store(true, Ordering::SeqCst);
    send(&daemon, &convoy, "refused").await;
    told_once(&daemon, "the store refuses the log", |told| !told.is_empty()).await;

    let environment = environment_of(&daemon, &silent).await;
    assert!(daemon.vendor().drop_link(&environment, true));
    tokio::time::sleep(MINUTE).await;
    store.refusing.store(false, Ordering::SeqCst);
    told_once(&daemon, "the store takes the log", |told| told.is_empty()).await;
}

/// Waits up to `long` for `convoy`'s coder's log in the store to have `text`: how long it took.
async fn saved_within(daemon: &TestDaemon, convoy: &str, text: &str, long: Duration) -> Duration {
    let (thread, asked) = (thread_of(daemon, convoy).await, tokio::time::Instant::now());
    loop {
        let log = daemon.session_log("claude-code", &thread).await.unwrap_or_default();
        if log.iter().any(|generation| String::from_utf8_lossy(&generation.bytes).contains(text)) {
            return asked.elapsed();
        }
        assert!(asked.elapsed() < long, "{convoy}'s log has no {text:?} after {long:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Another turn of `convoy`'s coder begins and ends, as its harness's hooks report it, whether or not
/// its vessel answers.
async fn end_turn(daemon: &TestDaemon, convoy: &str) {
    let thread = thread_of(daemon, convoy).await;
    let terminal = crate::crew_terminal(daemon, convoy, "coder").await;
    for hook in ["user-prompt-submit", "stop"] {
        let payload = serde_json::json!({ "session_id": thread, "prompt": "Carry on." }).to_string();
        let terminal = AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: text(&terminal, "launch_of").to_owned() };
        daemon.agent_hook(flotilla_agent::hook_event("claude-code", hook, payload.as_bytes(), Some(terminal), None).expect("a hook")).await;
    }
}

// Behaviour (#6147): a vessel that never answers delays its own crew's saving and no other's. While it
// has turn ends waiting, the other crews' turns are saved as they end, a crew that begins then is saved
// from its start, and another's vessel is torn down with its log whole. Once it answers again, what its
// own crew wrote is saved.
#[tokio::test(start_paused = true)]
async fn a_vessel_that_never_answers_holds_up_no_other_crews_saving() {
    // Less than a stream waits for its timer, which would save a turn whose end did not.
    const SOON: Duration = Duration::from_secs(15);
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let silent = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let others =
        [daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await, daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await];
    for convoy in others.iter().chain([&silent]) {
        thread_of(&daemon, convoy).await;
        shipped(&daemon, convoy).await;
    }
    let environment = environment_of(&daemon, &silent).await;
    assert!(daemon.vendor().silence_agent(&environment, true));
    for _ in 0..4 {
        end_turn(&daemon, &silent).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    for (convoy, turn) in others.iter().zip(["other-one", "other-two"]) {
        send(&daemon, convoy, turn).await;
        saved_within(&daemon, convoy, turn, SOON).await;
    }
    let begun = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    saved_within(&daemon, &begun, "", SOON).await;
    let [ended, _] = &others;
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: ended.clone(), reason: "done".into() };
    assert!(matches!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { .. }));
    let asked = tokio::time::Instant::now();
    while !matches!(listed(&daemon, ended).await.0.as_slice(), [stream] if stream.closed) {
        assert!(asked.elapsed() < SOON, "{ended}'s log is not closed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(daemon.vendor().silence_agent(&environment, false));
    send(&daemon, &silent, "silent-no-more").await;
    saved_within(&daemon, &silent, "silent-no-more", 2 * MINUTE).await;
}

// Behaviour (#6147): once a vessel that does not answer is known to be gone, what waited on it ends at
// once, all of its turn ends together and its log's close with them, not each when its agent's time is up.
#[tokio::test(start_paused = true)]
async fn a_silent_vessel_found_gone_is_waited_for_no_longer() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent(STALLS).change_request(NEVER_MERGED).session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    thread_of(&daemon, &convoy).await;
    shipped(&daemon, &convoy).await;
    let environment = environment_of(&daemon, &convoy).await;
    assert!(daemon.vendor().silence_agent(&environment, true));
    for _ in 0..4 {
        end_turn(&daemon, &convoy).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let unshipped = || lines(&logs, &["a turn's end was not shipped"]);
    assert_eq!(unshipped(), 0, "its agent may answer yet");
    assert!(daemon.vendor().vanish(&environment));
    let gone = |row: &Row| text(row, "resource.name") == environment && text(row, "state") != "Realised";
    daemon.wait_row("the vessel found gone", "environment", "", gone).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(unshipped(), 4, "its turn ends are settled: {}", logs.text());
    assert_eq!(lines(&logs, &["the generation was not closed"]), 1, "and its log's close");
}
