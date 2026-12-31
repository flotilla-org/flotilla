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
use flotilla_resources::StallRung;

use crate::{
    message_delivery::operator_message,
    person_push::person_inbox,
    stalls_to_people::{fleet, start},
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
struct Crew {
    convoy: String,
    session: Row,
}

impl Crew {
    async fn start(fleet: &TestDaemon, name: &str) -> Self {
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
    async fn member(&self, fleet: &TestDaemon) -> CrewListMember {
        let CommandValue::CrewList(list) = fleet.execute(CommandAction::QueryCrewList { context: self.context() }).await else {
            panic!("a crew list")
        };
        list.members.into_iter().find(|member| member.role == "worker").expect("the worker")
    }

    /// Fires `hooks`, lines of a recording, from its terminal, as of its own session: that the
    /// recorded one ended is no part of what the crew does.
    async fn fire<'a>(&self, fleet: &TestDaemon, hooks: impl Iterator<Item = &'a str>) {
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
async fn stalled(fleet: &TestDaemon) -> Vec<CrewStallRow> {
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
