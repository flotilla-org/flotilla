//! Convoy titles and starters through the daemon (#4959): a convoy a crew starts records the
//! crew's session and thread, and is listed under it; a rename changes the title everywhere and
//! leaves the address; `contacts --title` resolves titles nearest the caller first.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    CrewScript,
};
use flotilla_protocol::{CommandAction, CommandValue, CrewCommandContext};
use flotilla_resources::{Convoy, ConvoyPhase, ResourceObject, TerminalSession};

/// Starts convoy `name` of the lone coder's workflow as the operator, titled `title`.
async fn start_titled(fleet: &TestDaemon, name: &str, title: &str) {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    if let CommandAction::ConvoyStart { intent } = &mut start {
        intent.title = Some(title.into());
    }
    let started = fleet.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
}

/// What `flotilla message contacts --title <title>` answers crew `crew_id`.
async fn contacts(fleet: &TestDaemon, crew_id: &str, title: &str) -> flotilla_messaging::TitledContacts {
    let context = CrewCommandContext { crew_id: Some(crew_id.into()), ..Default::default() };
    let answer = fleet.execute(CommandAction::QueryMessageContacts { context, title: Some(title.into()) }).await;
    let CommandValue::MessageContacts { text, book } = answer else { panic!("contacts: {answer:?}") };
    let titled = serde_json::from_value(book["titled"].clone()).unwrap_or_else(|error| panic!("titled: {error}: {book}"));
    assert!(text.contains(&format!("## Title `{title}`")), "the address book shows what the title resolved to: {text}");
    titled
}

fn names(contacts: &flotilla_messaging::TitledContacts) -> Vec<&str> {
    contacts.candidates.iter().map(|candidate| candidate.name.as_str()).collect()
}

// Behaviour (#4959): the Fleet project's governor, a crew, starts a titled convoy with its own
// crew commands: the convoy records the governor's session and thread as its starter and is
// listed under it, a `where` on the convoy table's starter column. Asked for that title, the
// governor's contacts give its own child over a same-titled convoy the operator started in the
// project; asked for a title two of the operator's convoys share, both are candidates, at the
// project level. A convoy the operator starts records no starter.
#[tokio::test(start_paused = true)]
async fn a_crew_started_convoy_records_its_starter_and_titles_resolve_nearest_first() {
    let fleet = TestDaemon::builder().start().await;
    let forge = fleet.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url;
    let starter = CrewScript::Starter { name: "child".into(), workflow: CrewMix::Coder.workflow_name().into(), title: "Review".into() };
    for catalog::CatalogDocument { kind, name, document } in
        catalog::standing_governor_running(&forge, starter).expect("governor documents")
    {
        let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {kind} {name}: {applied:?}");
    }
    let child = fleet.wait("the governor's child", |convoy: &ResourceObject<Convoy>| convoy.spec.role == "child").await;
    let governor = fleet
        .wait("the governor's generation", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(catalog::GOVERNOR_ROLE)
        })
        .await
        .metadata
        .name;
    let session = fleet.wait("the governor's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "governor").await;
    let crew_id = session.status.expect("status").crew.expect("crew identity").id;

    let started_by = child.spec.started_by.clone().expect("a convoy a crew started records its starter");
    let address: flotilla_address::Address = started_by.session.parse().expect("the starter's session address");
    assert_eq!(
        (address.get(flotilla_address::Kind::Convoy), address.get(flotilla_address::Kind::Role), address.name()),
        (Some(governor.as_str()), Some("governor"), crew_id.as_str()),
        "the starter is the governor's own session"
    );
    let sessions = fleet.rows("agent_session", "").await;
    let own = sessions.iter().find(|row| row["address"] == started_by.session.as_str()).unwrap_or_else(|| panic!("{sessions:?}"));
    assert_eq!((&own["harness"], &own["thread_id"]), (&started_by.harness.as_str().into(), &started_by.thread.as_str().into()), "{own:?}");
    assert_eq!(child.spec.title.as_deref(), Some("Review"));

    let under = fleet.rows("convoy", &format!("started_by_session == \"{}\"", started_by.session)).await;
    let listed: Vec<_> = under.iter().map(|row| row["launch_of"].as_str().unwrap_or_default().to_owned()).collect();
    assert_eq!(listed, [flotilla_resources::convoy::launch_of(&child.metadata.name).to_owned()], "{under:?}");
    // The operator's convoys are started now, so each is still open when the governor asks.
    start_titled(&fleet, "elsewhere", "Review").await;
    start_titled(&fleet, "twin-a", "Twin").await;
    start_titled(&fleet, "twin-b", "twin").await;
    let elsewhere = fleet.every::<Convoy>().await.into_iter().find(|convoy| convoy.spec.role == "elsewhere").expect("elsewhere");
    assert_eq!(elsewhere.spec.started_by, None, "an operator's start records no starter");
    assert!(!elsewhere.status.as_ref().is_some_and(|status| status.phase.is_terminal()), "the same-titled convoy is open");

    let review = contacts(&fleet, &crew_id, "review").await;
    assert_eq!((review.level, names(&review)), (Some(flotilla_messaging::TitleLevel::StartedByYou), vec![child.metadata.name.as_str()]));
    let twins = contacts(&fleet, &crew_id, "Twin").await;
    assert_eq!(twins.level, Some(flotilla_messaging::TitleLevel::Project));
    let mut wanted = vec![fleet_name(&fleet, "twin-a").await, fleet_name(&fleet, "twin-b").await];
    wanted.sort();
    let mut found: Vec<String> = names(&twins).into_iter().map(str::to_owned).collect();
    found.sort();
    assert_eq!(found, wanted, "every candidate at the nearest level");
}

/// The record name of the convoy whose role is `role`.
async fn fleet_name(fleet: &TestDaemon, role: &str) -> String {
    fleet
        .every::<Convoy>()
        .await
        .into_iter()
        .find(|convoy| convoy.spec.role == role)
        .unwrap_or_else(|| panic!("no convoy {role}"))
        .metadata
        .name
}

// Behaviour (#4959): an operator renames a stalled convoy through the `convoy.rename` verb after
// sending its crew a message. The title changes on the convoy, in the convoy table, whose
// caption is the title, and in the `convoys` subject table's caption column (#4962); the name, and so the address, stay; repeating the rename is done again;
// the message sent before the rename reaches the crew, which lands.
#[tokio::test(start_paused = true)]
async fn a_rename_changes_the_title_everywhere_and_leaves_the_address() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let stalled =
        |convoy: &ResourceObject<Convoy>| convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|s| s.stalled.is_some());
    let convoy = fleet.wait("a stall", stalled).await;
    let subject = format!("project:{}/convoy:{}", convoy.spec.project_ref, convoy.spec.role);
    let directory = tempfile::Builder::new().prefix("ft-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = fleet.serve_socket(&socket);
    let turns = fleet.counts().turns_received;

    let sent = fleet
        .execute(CommandAction::ConvoyResume {
            invocation: None,
            namespace: Some(NAMESPACE.into()),
            name: name.clone(),
            prompt: "Operator note: carry on.".into(),
            vessel: None,
            role: None,
            reopen: false,
        })
        .await;
    assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    for _ in 0..2 {
        let params = serde_json::json!({ "title": "Renamed work" });
        let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.rename", &subject, params).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.rename: {answer}");
    }
    let renamed = fleet.wait("renamed", |convoy: &ResourceObject<Convoy>| convoy.spec.title.as_deref() == Some("Renamed work")).await;
    assert_eq!(renamed.metadata.name, name, "a rename keeps the name");
    let launch_of = flotilla_resources::convoy::launch_of(&name).to_owned();
    let row = fleet
        .wait_row("the renamed row", "convoy", "", |row| row["launch_of"] == launch_of.as_str() && row["title"] == "Renamed work")
        .await;
    assert_eq!(row["named"], "Renamed work", "the table's caption is the title: {row:?}");
    fleet
        .wait_row("the renamed convoys row", "convoys", "", |row| {
            row["metadata.name"] == name.as_str() && row["spec.title"] == "Renamed work"
        })
        .await;
    fleet
        .wait("Landed", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|s| s.phase == ConvoyPhase::Landed)
        })
        .await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the message sent before the rename reached the crew");
}
