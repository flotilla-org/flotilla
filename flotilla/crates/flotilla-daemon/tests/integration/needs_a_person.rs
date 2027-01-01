//! A crew only a person can move (#6005): its agent waits at a permission prompt, or its terminal
//! refuses every message. Each is listed with the stalled crews and waits in a person's inbox, once
//! and with its reason, and ends by itself. Every test drives a real daemon as an operator, on
//! virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::FLEET_PROJECT;
use flotilla_protocol::{
    query::{CrewListMember, CrewStallRow},
    table::Row,
    AgentHookTerminalRef, CommandAction, CommandValue, CrewAttention, CrewCommandContext,
};
use flotilla_resources::{StallRung, WorkflowTemplate};

use crate::{
    message_delivery::operator_message,
    person_push::person_inbox,
    stalls_to_people::{fleet, start, LADDERED},
    text,
};

/// Claude Code 2.1.354's hooks around a permission prompt, as `record-permission-hooks.py` recorded them.
mod recorded {
    pub const HELPER_APPROVED: &str =
        include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-helper-approved.jsonl");
    pub const HELPER_REFUSED: &str =
        include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-helper-refused.jsonl");
    pub const HELPER_STOPPED: &str =
        include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-helper-stopped.jsonl");
    pub const HELPERS_HELPER_APPROVED: &str =
        include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-helpers-helper-approved.jsonl");
    pub const MAIN_APPROVED: &str =
        include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-main-approved.jsonl");
    pub const MAIN_REFUSED: &str = include_str!("../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/permission-main-refused.jsonl");
}

/// A crew at work that owes a turn, idle at its prompt.
pub(crate) struct Crew {
    pub(crate) convoy: String,
    session: Row,
}

impl Crew {
    pub(crate) async fn start(fleet: &TestDaemon, name: &str) -> Self {
        let convoy = start(fleet, name, "supervisor").await;
        let idle = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty();
        let session = fleet.wait_row("the crew idle", "agent_session", "", idle).await;
        Self { convoy, session }
    }

    /// Sends it message `name`, as its operator.
    async fn tell(&self, fleet: &TestDaemon, name: &str) {
        let project = flotilla_address::Address::project(FLEET_PROJECT).expect("the fleet project");
        let inbox = flotilla_resources::convoy::engine::seat_address(&project, &self.convoy, "worker").expect("the worker's seat");
        let document = operator_message(name, &inbox.to_string());
        let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "{name} is admitted: {applied:?}");
    }

    /// Whether `row` is message `name`, received by its session.
    fn took(&self, name: &str, row: &Row) -> bool {
        text(row, "resource.name").ends_with(&format!("/message:{name}"))
            && text(row, "receiver_id") == text(&self.session, "resource.name")
    }

    /// Waits until its session has message `name`.
    async fn takes(&self, fleet: &TestDaemon, name: &str) {
        fleet.wait_row("the waiting message delivered", "message", "", |row| self.took(name, row)).await;
    }

    fn context(&self) -> CrewCommandContext {
        CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(self.convoy.clone()),
            vessel_ref: Some(text(&self.session, "vessel").to_owned()),
            role: Some("worker".into()),
            ..Default::default()
        }
    }

    /// Itself, as `flotilla crew list` shows it.
    pub(crate) async fn member(&self, fleet: &TestDaemon) -> CrewListMember {
        let CommandValue::CrewList(list) = fleet.execute(CommandAction::QueryCrewList { context: self.context() }).await else {
            panic!("a crew list")
        };
        list.members.into_iter().find(|member| member.role == "worker").expect("the worker")
    }

    /// Fires `hooks`, lines of a recording, from its terminal, as of its own session: that the
    /// recorded one ended is no part of what the crew does.
    pub(crate) async fn fire<'a>(&self, fleet: &TestDaemon, hooks: impl Iterator<Item = &'a str>) {
        let terminal = crate::crew_terminal(fleet, &self.convoy, "worker").await;
        let terminal = AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: text(&terminal, "launch_of").to_owned() };
        for line in hooks {
            let mut line: serde_json::Value = serde_json::from_str(line).expect("a recorded line");
            let hook = line["hook"].as_str().expect("a hook").to_owned();
            if hook == "SessionEnd" {
                continue;
            }
            line["payload"]["session_id"] = text(&self.session, "thread_id").into();
            let kebab = hook.char_indices().map(|(at, c)| if at > 0 && c.is_uppercase() { format!("-{c}") } else { c.into() });
            let event = kebab.collect::<String>().to_lowercase();
            let payload = line["payload"].to_string();
            let event = flotilla_agent::hook_event("claude-code", &event, payload.as_bytes(), Some(terminal.clone()), None);
            fleet.agent_hook(event.expect("a hook Flotilla reads")).await;
        }
    }
}

/// The stalled crews `flotilla crew stalls` lists.
pub(crate) async fn stalled(fleet: &TestDaemon) -> Vec<CrewStallRow> {
    let CommandValue::CrewStalls(listed) = fleet.execute(CommandAction::QueryCrewStalls { full: true }).await else {
        panic!("the stalled crews")
    };
    listed.rows
}

/// Waits until nothing is listed as stalled and nothing waits in the inbox.
async fn nobody_is_needed(fleet: &TestDaemon, what: &str) {
    for _ in 0..60 {
        if stalled(fleet).await.is_empty() && person_inbox(fleet).await.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{what}: {:#?}\n{:#?}", stalled(fleet).await, person_inbox(fleet).await);
}

// Behaviour (#6005): a crew whose agent waits at a permission prompt needs a person, who is told
// once who asks for what, though the main agent's turn ended and other helpers work on and finish. The
// person's answer in the terminal ends that, whatever it was, and the message that waited is delivered.
#[tokio::test(start_paused = true)]
async fn a_permission_prompt_needs_a_person_until_it_is_answered() {
    let helper = "a helper agent (general-purpose) asks permission for Bash: touch asked.txt";
    let main = "its agent asks permission for Bash: touch asked.txt";
    let reads = "its agent asks permission for Read: {root}/work/secret.txt";
    for (scenario, recorded, asks) in [
        ("helper-approved", recorded::HELPER_APPROVED, helper),
        ("helper-refused", recorded::HELPER_REFUSED, helper),
        ("helper-stopped", recorded::HELPER_STOPPED, helper),
        ("helpers-helper-approved", recorded::HELPERS_HELPER_APPROVED, helper),
        ("main-approved", recorded::MAIN_APPROVED, reads),
        ("main-refused", recorded::MAIN_REFUSED, main),
    ] {
        let fleet = fleet().await;
        let crew = Crew::start(&fleet, scenario).await;
        let lines: Vec<&str> = recorded.lines().collect();
        let answered = lines.iter().position(|line| line.starts_with("{\"person\"")).expect("the person's answer");
        crew.fire(&fleet, lines[..answered].iter().copied()).await;
        crew.tell(&fleet, "waiting").await;

        // Longer than a hook's word stands alone, and than an idle crew is left before it is nudged.
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        let rows = stalled(&fleet).await;
        let [row] = rows.as_slice() else { panic!("{scenario}: one stalled crew: {rows:#?}") };
        assert_eq!((&row.convoy, row.role.as_str()), (&crew.convoy, "worker"), "{scenario}");
        assert!(row.evidence.as_deref().is_some_and(|evidence| evidence.contains(asks)), "{scenario}: {row:?}");
        let inbox = person_inbox(&fleet).await;
        assert!(matches!(inbox.as_slice(), [one] if one.body.contains(asks)), "{scenario}: one message: {inbox:#?}");
        let member = crew.member(&fleet).await;
        assert_eq!(member.attention, Some(CrewAttention::NeedsInput), "{scenario}: {member:?}");
        assert!(member.reason.as_deref().is_some_and(|reason| reason.contains(asks)), "{scenario}: {member:?}");
        let messages = fleet.rows("message", "").await;
        assert!(!messages.iter().any(|row| crew.took("waiting", row)), "{scenario}: nothing is typed at the prompt");

        crew.fire(&fleet, lines[answered + 1..].iter().copied()).await;
        nobody_is_needed(&fleet, scenario).await;
        crew.takes(&fleet, "waiting").await;
    }
}

// Behaviour (#6005): a daemon that restarts while a prompt is open goes on saying what it asks, in the
// same one message, and the answer still ends it.
#[tokio::test(start_paused = true)]
async fn a_restart_keeps_what_an_open_permission_prompt_asks() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "restarted").await;
    let lines: Vec<&str> = recorded::HELPER_APPROVED.lines().collect();
    let answered = lines.iter().position(|line| line.starts_with("{\"person\"")).expect("the person's answer");
    crew.fire(&fleet, lines[..answered].iter().copied()).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let before = person_inbox(&fleet).await;
    let fleet = fleet.restart().await;
    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    let asks = |evidence: &str| evidence.contains("asks permission for Bash: touch asked.txt");
    let rows = stalled(&fleet).await;
    assert!(matches!(rows.as_slice(), [row] if row.evidence.as_deref().is_some_and(asks)), "{rows:#?}");
    let after = person_inbox(&fleet).await;
    assert!(
        matches!((before.as_slice(), after.as_slice()), ([one], [same]) if one.message == same.message && asks(&same.body)),
        "{before:#?}\n{after:#?}"
    );
    crew.fire(&fleet, lines[answered + 1..].iter().copied()).await;
    nobody_is_needed(&fleet, "answered after the restart").await;
}

/// A way a message reaches a crew.
#[derive(Debug, Clone, Copy)]
enum Messaged {
    /// `flotilla convoy resume`.
    Resumed,
    /// Its supervisor's resume of a stalled crew.
    Supervised,
    /// An answer to the entry in the inbox.
    Answered,
}

impl Crew {
    async fn messaged(&self, fleet: &TestDaemon, how: Messaged) {
        let namespace = Some(NAMESPACE.to_owned());
        let role = "worker".to_owned();
        let action = match how {
            Messaged::Resumed => CommandAction::ConvoyResume {
                namespace,
                name: self.convoy.clone(),
                prompt: "Carry on.".into(),
                vessel: None,
                role: Some(role),
                reopen: false,
                invocation: None,
            },
            Messaged::Supervised => return crate::stalls_to_people::resume(fleet, &self.convoy).await,
            Messaged::Answered => {
                let message = person_inbox(fleet).await.first().expect("the entry").message.clone();
                CommandAction::PersonAnswer { namespace, message, body: "Carry on.".into() }
            }
        };
        let sent = fleet.execute(action).await;
        assert!(!matches!(sent, CommandValue::Error { .. }), "{how:?}: {sent:?}");
    }
}

/// Watches the inbox for five minutes: it holds one entry throughout, which says what the prompt asks.
/// The entry's message.
async fn stays_told(fleet: &TestDaemon, what: &str) -> String {
    let mut entry = String::new();
    for second in 0..5 * 60 {
        let inbox = person_inbox(fleet).await;
        let [one] = inbox.as_slice() else { panic!("{what}: one entry after {second}s: {inbox:#?}") };
        assert!(one.body.contains("asks permission for Bash: touch asked.txt"), "{what}: after {second}s: {one:#?}");
        entry.clone_from(&one.message);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    entry
}

/// Sends a crew at an open permission prompt a message as `how` says, before and after a restart: the
/// inbox goes on saying what the prompt asks, nothing is typed at it, and its answer ends the entry and
/// has the message delivered.
async fn a_message_answers_no_prompt(how: Messaged, restarts_first: bool) {
    a_message_answers_no_prompt_in(fleet().await, how, restarts_first).await;
}

async fn a_message_answers_no_prompt_in(mut fleet: TestDaemon, how: Messaged, restarts_first: bool) {
    let what = format!("{how:?}, restarted first: {restarts_first}");
    let lines: Vec<&str> = recorded::HELPER_APPROVED.lines().collect();
    let answered = lines.iter().position(|line| line.starts_with("{\"person\"")).expect("the person's answer");
    let crew = Crew::start(&fleet, "messaged").await;
    crew.fire(&fleet, lines[..answered].iter().copied()).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    if restarts_first {
        fleet = fleet.restart().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    let turns = fleet.counts().turns_received;
    let before = stays_told(&fleet, &format!("{what}: before the message")).await;
    crew.messaged(&fleet, how).await;
    let by_answer = matches!(how, Messaged::Answered);
    if by_answer {
        // The answer took the entry; the prompt it did not answer is told again.
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let after = stays_told(&fleet, &format!("{what}: after the message")).await;
    assert_eq!(before == after, !by_answer, "{what}: {before} {after}");
    fleet = fleet.restart().await;
    assert_eq!(stays_told(&fleet, &format!("{what}: after a restart")).await, after, "{what}: the same entry after a restart");
    assert_eq!(fleet.counts().turns_received, turns, "{what}: nothing is typed at the prompt");

    // Nor was any other entry raised, one replaced at once included, and each opened with what is asked.
    let bodies: Vec<_> =
        fleet.rows("message", "").await.iter().filter_map(|row| Some(row.get("body")?["tx"].as_str()?.to_owned())).collect();
    let told: Vec<_> = bodies.iter().filter(|body| body.contains("Supervise stalled crew ")).collect();
    assert_eq!(told.len(), 1 + usize::from(by_answer), "{what}: {told:#?}");
    let asks = "needs your input\n\nWaiting at a prompt: a helper agent (general-purpose) asks permission for Bash: touch asked.txt\n\n";
    assert!(told.iter().all(|body| body.contains(asks)), "{what}: {told:#?}");

    crew.fire(&fleet, lines[answered + 1..].iter().copied()).await;
    nobody_is_needed(&fleet, &what).await;
    let delivered = |row: &Row| {
        row.get("body").is_some_and(|body| body["tx"] == "Carry on.") && text(row, "receiver_id") == text(&crew.session, "resource.name")
    };
    fleet.wait_row("the message delivered", "message", "", delivered).await;
}

// Behaviour (#6051): `convoy resume` to a crew at a permission prompt leaves its entry in the inbox, with
// what is asked, over a restart too, until the prompt is answered.
#[tokio::test(start_paused = true)]
async fn a_resume_leaves_the_entry_of_an_open_permission_prompt() {
    a_message_answers_no_prompt(Messaged::Resumed, false).await;
}

// Behaviour (#6051): so does one sent after a daemon restarted while the prompt was open.
#[tokio::test(start_paused = true)]
async fn a_resume_after_a_restart_leaves_the_entry_of_an_open_permission_prompt() {
    a_message_answers_no_prompt(Messaged::Resumed, true).await;
}

// Behaviour (#6051): so does its supervisor's resume.
#[tokio::test(start_paused = true)]
async fn a_supervisors_resume_leaves_the_entry_of_an_open_permission_prompt() {
    a_message_answers_no_prompt(Messaged::Supervised, false).await;
}

// Behaviour (#6051): an answer in the inbox reaches the crew only once the prompt is answered: until
// then the prompt is told again.
#[tokio::test(start_paused = true)]
async fn an_answer_to_the_entry_of_an_open_permission_prompt_brings_it_back() {
    a_message_answers_no_prompt(Messaged::Answered, false).await;
}

// Behaviour (#6051): so it is where the ladder names no person, and its supervisor is not there.
#[tokio::test(start_paused = true)]
async fn an_answer_brings_the_entry_back_where_the_ladder_names_no_person() {
    let fleet = fleet().await;
    let mut workflow = fleet.get::<WorkflowTemplate>(LADDERED).await.expect("the laddered workflow").spec;
    workflow.supervision.as_mut().expect("a ladder").truncate(1);
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
    a_message_answers_no_prompt_in(fleet, Messaged::Answered, false).await;
}

// Behaviour (#6051): so it is for a prompt that only a notification tells of, which names no call, as
// for a sandboxed network request.
#[tokio::test(start_paused = true)]
async fn an_answer_brings_back_the_entry_of_a_prompt_that_names_no_call() {
    // The terminal takes no turn, as one showing a prompt.
    let fleet = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
    crate::stalls_to_people::ladder(&fleet).await;
    let crew = Crew::start(&fleet, "unnamed").await;
    crew.fire(&fleet, recorded::MAIN_REFUSED.lines().filter(|line| line.contains("\"permission_prompt\""))).await;
    let entry = || async {
        let inbox = person_inbox(&fleet).await;
        inbox.iter().find(|item| item.body.contains("needs your input\n\nWaiting at a prompt\n\n")).map(|item| item.message.clone())
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let told = entry().await.expect("the prompt is told");
    crew.messaged(&fleet, Messaged::Answered).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let again = entry().await.expect("the prompt is told again");
    assert_ne!(told, again);
    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    assert_eq!(entry().await, Some(again), "and stays told");
}

// Behaviour (#6051): a prompt opened just after a resume is told at once, not once the grace a resumed
// turn has is over.
#[tokio::test(start_paused = true)]
async fn a_permission_prompt_opened_after_a_resume_is_told_at_once() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "resumed").await;
    crew.messaged(&fleet, Messaged::Resumed).await;
    let lines: Vec<&str> = recorded::HELPER_APPROVED.lines().collect();
    let answered = lines.iter().position(|line| line.starts_with("{\"person\"")).expect("the person's answer");
    crew.fire(&fleet, lines[..answered].iter().copied()).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    stays_told(&fleet, "opened after a resume").await;
}

// Behaviour (#6051): a person who acknowledges the entry has set the prompt aside: it is not told
// again, though the crew is still listed as stalled. Another prompt is.
#[tokio::test(start_paused = true)]
async fn an_acknowledged_permission_prompt_stays_set_aside() {
    let fleet = fleet().await;
    let crew = Crew::start(&fleet, "acknowledged").await;
    let lines = recorded::HELPER_APPROVED.lines().take_while(|line| !line.starts_with("{\"person\""));
    crew.fire(&fleet, lines).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let message = person_inbox(&fleet).await.first().expect("the entry").message.clone();
    let acknowledged = fleet.execute(CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message }).await;
    assert_eq!(acknowledged, CommandValue::Ok);
    for _ in 0..5 * 60 {
        assert_eq!(person_inbox(&fleet).await.len(), 0, "set aside");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(stalled(&fleet).await.len(), 1);

    // The helper's prompt is answered as the main agent opens its own: that one is new to the person.
    let of_main = recorded::MAIN_REFUSED.lines().filter(|line| line.contains("\"PermissionRequest\""));
    crew.fire(&fleet, of_main).await;
    crew.fire(&fleet, recorded::HELPER_APPROVED.lines().skip_while(|line| !line.starts_with("{\"person\"")).skip(1).take(1)).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let inbox = person_inbox(&fleet).await;
    assert!(matches!(inbox.as_slice(), [one] if one.body.contains("its agent asks permission for Bash")), "{inbox:#?}");
}

// Behaviour (#6005): a crew whose terminal refuses every message, for a reason nothing recognises, needs
// a person: it is listed as stalled and one message says why. Once it takes the message neither is left.
#[tokio::test(start_paused = true)]
async fn a_crew_that_refuses_every_message_is_listed_as_stalled_until_it_takes_one() {
    let why = "composer selector did not match";
    let fleet = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
    crate::stalls_to_people::ladder(&fleet).await;
    let crew = Crew::start(&fleet, "refusing").await;
    crew.tell(&fleet, "refused").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(stalled(&fleet).await, [], "a refusal or two needs nobody");

    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let rows = stalled(&fleet).await;
    let [row] = rows.as_slice() else { panic!("one stalled crew: {rows:#?}") };
    assert_eq!((&row.convoy, row.role.as_str(), row.rung), (&crew.convoy, "worker", Some(StallRung::Operator)));
    assert!(row.evidence.as_deref().is_some_and(|evidence| evidence.contains(why)), "{row:?}");
    let inbox = person_inbox(&fleet).await;
    assert!(matches!(inbox.as_slice(), [one] if one.body.contains(why)), "one message for one row of refusals: {inbox:#?}");

    let settings = fleet.config_dir().join("daemon.toml");
    let refusing = std::fs::read_to_string(&settings).expect("the daemon's settings");
    std::fs::write(&settings, refusing.replace("refusal_rate = 1.0", "refusal_rate = 0.0")).expect("settings");
    // The dummy terminals read their rate as their process starts.
    let fleet = fleet.restart_process().await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    crew.takes(&fleet, "refused").await;
    let refuses = |row: &CrewStallRow| row.evidence.as_deref().is_some_and(|evidence| evidence.contains(why));
    assert!(!stalled(&fleet).await.iter().any(refuses), "it refuses nothing now");
    assert!(!person_inbox(&fleet).await.iter().any(|item| item.body.contains(why)), "nothing is left to tell a person");
}

// Behaviour (#6005): a crew that has done its work is owed the same: a message its terminal refuses
// lists it, though the stall judge no longer looks at it.
#[tokio::test(start_paused = true)]
async fn a_crew_that_is_done_and_refuses_a_message_is_listed_as_stalled() {
    let fleet = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
    crate::stalls_to_people::ladder(&fleet).await;
    let crew = Crew::start(&fleet, "done").await;
    crew.tell(&fleet, "refused").await;
    let done = CommandAction::CrewComplete { context: crew.context(), message: None, disposition: None };
    assert_eq!(fleet.execute(done).await, CommandValue::Ok);
    tokio::time::sleep(Duration::from_secs(4 * 60)).await;
    let rows = stalled(&fleet).await;
    let refuses = |row: &CrewStallRow| row.evidence.as_deref().is_some_and(|evidence| evidence.contains("did not match"));
    assert!(matches!(rows.as_slice(), [row] if row.role == "worker" && refuses(row)), "{rows:#?}");
}
