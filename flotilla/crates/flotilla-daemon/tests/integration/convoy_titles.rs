//! Convoy titles and starters through the daemon (#4959): a convoy a crew starts records the
//! crew's session and thread, and is listed under it; a rename changes the title everywhere and
//! leaves the address; `contacts --title` resolves titles nearest the caller first.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    CrewScript,
};
use flotilla_protocol::{CommandAction, CommandValue, ConvoyAutoAttach, ConvoyStartIntent, CrewCommandContext, IssueSelector};
use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::ConvoyPhase;

use crate::branch_freshness::Lab;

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
    let child = fleet.wait_convoy("the governor's child", |convoy: &ConvoyRead| convoy.role() == "child").await;
    let governor = fleet
        .wait_convoy("the governor's generation", |convoy: &ConvoyRead| convoy.launch.ensured_from() == Some(catalog::GOVERNOR_ROLE))
        .await
        .launch
        .name;
    let session = crate::crew_terminal(&fleet, &governor, "governor").await;
    let crew_id = crate::text(&session, "resource.name").to_owned();

    let started_by = child.launch.started_by.clone().expect("a convoy a crew started records its starter");
    let address: flotilla_address::Address = started_by.session.parse().expect("the starter's session address");
    assert_eq!(
        (address.get(flotilla_address::Kind::Convoy), address.get(flotilla_address::Kind::Role), address.name()),
        (Some(governor.as_str()), Some("governor"), crew_id.as_str()),
        "the starter is the governor's own session"
    );
    let sessions = fleet.rows("agent_session", "").await;
    let own = sessions.iter().find(|row| row["address"] == started_by.session.as_str()).unwrap_or_else(|| panic!("{sessions:?}"));
    assert_eq!((&own["harness"], &own["thread_id"]), (&started_by.harness.as_str().into(), &started_by.thread.as_str().into()), "{own:?}");
    assert_eq!(child.launch.title.as_deref(), Some("Review"));

    let under = fleet.rows("convoy", &format!("started_by_session == \"{}\"", started_by.session)).await;
    let listed: Vec<_> = under.iter().map(|row| row["launch_of"].as_str().unwrap_or_default().to_owned()).collect();
    assert_eq!(listed, [flotilla_resources::convoy::launch_of(&child.launch.name).to_owned()], "{under:?}");
    // The operator's convoys are started now, so each is still open when the governor asks.
    start_titled(&fleet, "elsewhere", "Review").await;
    start_titled(&fleet, "twin-a", "Twin").await;
    start_titled(&fleet, "twin-b", "twin").await;
    let elsewhere = fleet.every_convoy().await.into_iter().find(|convoy| convoy.role() == "elsewhere").expect("elsewhere");
    assert_eq!(elsewhere.launch.started_by, None, "an operator's start records no starter");
    assert!(!elsewhere.is_over(), "the same-titled convoy is open");

    let review = contacts(&fleet, &crew_id, "review").await;
    assert_eq!((review.level, names(&review)), (Some(flotilla_messaging::TitleLevel::StartedByYou), vec![child.launch.name.as_str()]));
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
    fleet.every_convoy().await.into_iter().find(|convoy| convoy.role() == role).unwrap_or_else(|| panic!("no convoy {role}")).launch.name
}

// Behaviour (#4959): an operator renames a stalled convoy through the `convoy.rename` verb after
// sending its crew a message. The title changes on the convoy, in the convoy table, whose
// caption is the title, and in the `convoys` subject table's caption column (#4962); the name, and so the address, stay; repeating the rename is done again;
// the message sent before the rename reaches the crew, which lands.
#[tokio::test(start_paused = true)]
async fn a_rename_changes_the_title_everywhere_and_leaves_the_address() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let stalled = |convoy: &ConvoyRead| convoy.launch.name == name && convoy.stalled().is_some();
    let convoy = fleet.wait_convoy("a stall", stalled).await;
    let subject = format!("project:{}/convoy:{}", convoy.launch.project, convoy.role());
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
    let renamed = fleet.wait_convoy("renamed", |convoy: &ConvoyRead| convoy.launch.title.as_deref() == Some("Renamed work")).await;
    assert_eq!(renamed.launch.name, name, "a rename keeps the name");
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
    fleet.wait_convoy("Landed", |convoy: &ConvoyRead| convoy.launch.name == name && convoy.phase == ConvoyPhase::Landed).await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the message sent before the rename reached the crew");
}

/// Starts a convoy on `issues` in the lab's project with `brief`, titled `title` if one is given,
/// through the `convoy.start` verb if `verb`, else as `flotilla convoy start` does: the title it
/// is listed under.
async fn listed_title(lab: &Lab, socket: &std::path::Path, verb: bool, issues: &[u64], brief: &str, title: Option<&str>) -> String {
    let name = format!("titled-{}", lab.daemon.every_convoy().await.len());
    let intent = ConvoyStartIntent::builder()
        .project_ref("app".into())
        .name(name.clone())
        .issues(issues.iter().map(|issue| IssueSelector::Id(issue.to_string())).collect())
        .workflow_ref(CrewMix::Coder.workflow_name().into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .instruction(brief.into())
        .maybe_title(title.map(str::to_owned))
        .auto_attach(ConvoyAutoAttach::Never)
        .build();
    if verb {
        let params = serde_json::json!({ "brief": brief, "intent": intent });
        let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(socket, "convoy.start", "project:app", params).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.start: {answer}");
    } else {
        let started = lab.daemon.execute(CommandAction::ConvoyStart { intent: Box::new(intent) }).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    }
    let role = name.as_str();
    let row = lab.daemon.wait_row("the started convoy", "convoys", "", |row| row["spec.role"] == role).await;
    row["spec.title"].as_str().unwrap_or_default().to_owned()
}

// Behaviour: a convoy started on an issue with no title is listed under the issue's title and
// number, the title shortened to keep the number whole; on several, under the first's and how many
// more. A title given wins. With no issue, the brief's link is shortened to its number. The
// command line's start and the verb's, which people and crews use, title alike.
#[tokio::test(start_paused = true)]
async fn a_convoy_started_without_a_title_is_titled_from_its_issue_else_its_brief() {
    let lab = Lab::start().await;
    let directory = tempfile::Builder::new().prefix("ft-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = lab.daemon.serve_socket(&socket);
    let short = lab.create_issue("Crew starts without its brief");
    let long = lab.create_issue("A convoy's title is cut to almost nothing when its brief starts with a link");
    let brief = format!("Fix https://lab.example/lab/acme/app/issues/{short} in one pull request");
    for verb in [false, true] {
        let title = |issues: Vec<u64>, title: Option<&'static str>| {
            let (lab, socket, brief) = (&lab, &socket, &brief);
            async move { listed_title(lab, socket, verb, &issues, brief, title).await }
        };
        assert_eq!(title(vec![short], None).await, format!("Crew starts without its brief (#{short})"));
        assert_eq!(title(vec![long], None).await, format!("A convoy's title is cut to almost nothing… (#{long})"));
        assert_eq!(title(vec![short, long], None).await, format!("Crew starts without its brief (#{short} and 1 more)"));
        assert_eq!(title(vec![short], Some("Briefless")).await, "Briefless");
        assert_eq!(title(vec![], None).await, format!("Fix #{short} in one pull request"));
    }
}
