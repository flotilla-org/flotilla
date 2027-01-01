//! A fleet's designation lists its homes and its people, each person with the Tender instances
//! that act for them (#4981). Each home's front door is published to them alone: a home calls and
//! follows it as a host, a person through their own Binding acts as themselves, and any other
//! instance of the account's Trusted Group is refused.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::{path::PathBuf, time::Duration};

use flotilla_client::SocketDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_daemon_testkit::{daemon::TestDaemon, daemon::NAMESPACE, tender::TestTender};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{
    result_set::{front_door, front_door_publication_name},
    By, Command, CommandAction, CommandValue,
};
use flotilla_resources::{
    FleetDesignation, FleetDesignationSpec, FleetPerson, Host, ResourceObject, WorkflowTemplate, FLEET_DESIGNATION_NAME,
};
use tender_types::{
    api::{Instance, PublishEndpoint},
    paths::binding_path,
    BindingState, Label, PublicationId, Scope,
};

use crate::logged;

/// The fleet's designation as the dummy catalog writes it, listing `homes` and `people`.
fn designation(homes: &[&Instance], people: &[(&str, &Instance)]) -> FleetDesignationSpec {
    FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: catalog::FLEET_PROJECT.into(),
        image_cache: None,
        homes: homes.iter().map(|home| home.fingerprint.0.clone()).collect(),
        people: people
            .iter()
            .map(|(name, instance)| FleetPerson { name: (*name).to_owned(), instances: vec![instance.fingerprint.0.clone()] })
            .collect(),
        ..Default::default()
    }
}

/// Where `tender` holds its Binding of `home`'s front door, once it is available, or `None` while
/// it holds none.
async fn front_door_binding(tender: &TestTender, home: &Instance) -> Option<PathBuf> {
    let scope = Scope::instance(&home.fingerprint);
    tender.bindings().await.into_iter().find_map(|binding| {
        (binding.publication.scope == scope
            && front_door(&binding.publication.name).is_some()
            && matches!(binding.state, BindingState::Available { .. }))
        .then_some(binding.local_endpoint)
    })
}

/// Waits, in Tender's real time, until `tender`'s Binding of `home`'s door is as `bound` says.
async fn until_bound(tender: &TestTender, home: &Instance, bound: bool) {
    for _ in 0..600 {
        if front_door_binding(tender, home).await.is_some() == bound {
            return;
        }
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
    }
    panic!("the Binding of the front door never became {}", if bound { "available" } else { "gone" });
}

/// Where `tender` holds its Binding of `publication`, once that is available.
async fn bound_to(tender: &TestTender, publication: &PublicationId) -> PathBuf {
    for _ in 0..600 {
        let bindings = tender.bindings().await;
        if bindings.iter().any(|binding| binding.publication == *publication && matches!(binding.state, BindingState::Available { .. })) {
            return binding_path(&tender.runtime, publication);
        }
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
    }
    panic!("no available Binding of {publication}");
}

/// Waits until the door's audience has been changed to the fleet's members `times` times, as its
/// publisher's own line records each.
async fn audience_changes(logs: &flotilla_log_testkit::Logs, changed: &str, times: usize) {
    for _ in 0..600 {
        if logs.lines().iter().filter(|line| line.contains(changed)).count() >= times {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the door's audience was not changed {times} times: {}", logs.text());
}

/// How a client fares connecting at `socket` and starting a convoy: its refusal, if any.
async fn refusal(socket: &std::path::Path) -> Option<String> {
    // Tender relays the connection in its own real time: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    match SocketDaemon::connect(socket).await {
        Ok(client) => client
            .execute(Command::builder().action(catalog::dispatch("refused", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).build())
            .await
            .err(),
        Err(refused) => Some(refused),
    }
}

// Two homes, a person's instance and a stranger's, all in the first home's Trusted Group. The
// stranger is never bound to the door, and reaching the main socket another way it is refused,
// named. A person listed
// before their instance is trusted is bound to the door once it is; the person starts a convoy through their own Binding and is recorded as its starter; the
// homes follow each other as before. A person taken out of `people` loses their Binding, and is
// refused when they call again.
#[tokio::test(start_paused = true)]
async fn the_front_door_admits_the_fleets_homes_and_people_and_refuses_anyone_else() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender(true).start().await;
    TestDaemon::trust(&first, &second).await;
    let dir = tempfile::tempdir_in("/tmp").expect("instances' directory");
    let (person, stranger) = (TestTender::start(&dir.path().join("p")), TestTender::start(&dir.path().join("s")));
    let (home, other_home) = (first.account_tender().identity().await, second.account_tender().identity().await);
    let (studio, outsider) = (person.identity().await, stranger.identity().await);
    first.account_tender().trust(&outsider, "outsider").await;
    person.trust(&home, "first").await;
    stranger.trust(&home, "first").await;
    // A second publication of the main socket, to the whole Trusted Group: a way to it the
    // designation does not govern.
    let side_door = PublicationId { scope: Scope::instance(&home.fingerprint), name: "side-door".into() };
    let published = PublishEndpoint {
        id: side_door.clone(),
        label: Label("side-door".into()),
        display: String::new(),
        endpoint: first.main_socket(),
        audience: None,
        needs_caller: false,
    };
    first.account_tender().publish(&published).await;

    let changed = format!(
        "changed a publication's audience to the fleet's members as they now are publication=tender/{}:{}",
        home.fingerprint.0,
        front_door_publication_name("lab", &first.home())
    );
    // Joining the hosts listed the second beside the first: the door's audience became both.
    audience_changes(&logs, &changed, 1).await;
    // A person is listed first and paired after: the door is published to them while their
    // instance is not yet trusted, and they are bound to it once it is.
    first.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &other_home], &[("james", &studio)])).await;
    audience_changes(&logs, &changed, 2).await;
    first.account_tender().trust(&studio, "studio").await;
    until_bound(&person, &home, true).await;
    let door = binding_path(
        &stranger.runtime,
        &PublicationId { scope: Scope::instance(&home.fingerprint), name: front_door_publication_name("lab", &first.home()) },
    );
    assert!(refusal(&door).await.is_some(), "the stranger reached the door without a Binding");
    let side = bound_to(&stranger, &side_door).await;
    assert_eq!(front_door_binding(&stranger, &home).await, None, "the stranger is bound to the door");
    let refused = refusal(&side).await.expect("the stranger is refused at the main socket");
    assert!(refused.contains(&outsider.fingerprint.0), "the refusal names the stranger's instance: {refused}");

    let through = front_door_binding(&person, &home).await.expect("the person's Binding");
    let client = {
        let _busy = rigging_process::busy::busy();
        let client = SocketDaemon::connect(&through).await.expect("the person connects through their Binding");
        client
            .execute(
                Command::builder().action(catalog::dispatch("for-james", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).build(),
            )
            .await
            .expect("the person starts a convoy");
        // A path the person names is one on their machine: the home writes nothing at it on its own.
        let theirs = dir.path().join("report.md");
        let refused = client.artifact_get("artifact/any".into(), theirs.clone()).await.expect_err("a path on another machine");
        assert!(refused.contains("not on the caller's machine") && !theirs.exists(), "{refused}");
        client
    };
    let started = first.wait_convoy("james's convoy", |convoy: &ConvoyRead| convoy.role() == "for-james").await;
    assert_eq!(started.launch.made_by, By::person("james"));
    // The connection's spans and the command's record name the person and the instance.
    logged(&logs, &["tender_caller{caller=james via studio}", "dispatch_execute", "caller_label=person:james via studio"]).await;
    second.wait_convoy("the person's convoy followed", |convoy: &ConvoyRead| convoy.role() == "for-james").await;
    second.apply::<WorkflowTemplate>("written-at-second", CrewMix::Coder.workflow(0)).await;
    first
        .wait("the other home's template followed", |template: &ResourceObject<WorkflowTemplate>| {
            template.metadata.name == "written-at-second"
        })
        .await;
    drop(client);
    // Two changes to the fleet's members, two changes of the door's audience: the door stays as it
    // is while they do.
    assert_eq!(logs.lines().iter().filter(|line| line.contains(&changed)).count(), 2, "{}", logs.text());

    first.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &other_home], &[])).await;
    until_bound(&person, &home, false).await;
    assert!(refusal(&through).await.is_some(), "a person taken out of the fleet called through their old Binding");
    let person_side = bound_to(&person, &side_door).await;
    let refused = refusal(&person_side).await.expect("the removed person is refused at the main socket");
    assert!(refused.contains(&studio.fingerprint.0), "the refusal names the person's instance: {refused}");
}

// Behaviour (#5116): a home follows only the homes its own designation lists. The first host's
// designation lists only itself; the second's lists both, so once the two Tenders trust each other
// the first holds a Binding of the second's door. The first does not follow it, so it holds none of the second's records, until its
// designation lists the second too.
#[tokio::test(start_paused = true)]
async fn a_home_follows_only_the_homes_its_designation_lists() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender(true).start().await;
    let (home, unlisted) = (first.account_tender().identity().await, second.account_tender().identity().await);
    second.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &unlisted], &[])).await;
    first.account_tender().trust(&unlisted, "second").await;
    second.account_tender().trust(&home, "first").await;
    until_bound(first.account_tender(), &unlisted, true).await;
    logged(&logs, &["not following a home whose Tender instance", &format!("home={}", second.home())]).await;
    let hosts = first.list::<Host>().await;
    assert!(hosts.iter().all(|host| host.spec.display_name != "second"), "the unlisted home's records were copied: {hosts:?}");

    first.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &unlisted], &[])).await;
    first.wait("the home, once listed, followed", |host: &ResourceObject<Host>| host.spec.display_name == "second").await;
}

/// Deletes `daemon`'s designation: the fleet then lists no homes there, as on a host set up from
/// nothing, before its first charter.
async fn undesignate(daemon: &TestDaemon) {
    let delete = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "FleetDesignation".into(),
        name: FLEET_DESIGNATION_NAME.into(),
        replica_origin: None,
    };
    let deleted = daemon.execute(delete).await;
    assert!(!matches!(deleted, CommandValue::Error { .. }), "delete the designation: {deleted:?}");
}

/// What `daemon`'s host says of a fleet that lists no homes, while it is degraded for it.
fn homeless(host: &ResourceObject<Host>) -> Option<&str> {
    let conditions = &host.status.as_ref()?.conditions;
    conditions.iter().find(|condition| condition.condition_type == "FleetHomes").map(|condition| condition.message.as_str())
}

// Behaviour (#5372): while a host's fleet lists no homes, its front door is published to nobody. A
// member of its Tender's Trusted Group that reaches the main socket another way is refused, and
// the refusal and the host's degraded condition say that no homes are listed and what to do. A
// caller on the machine is served, and applies the first charter, which opens the door to the
// homes it lists.
#[tokio::test(start_paused = true)]
async fn a_host_whose_fleet_lists_no_homes_serves_only_its_own_machine() {
    let host = TestDaemon::builder().tender(true).start().await;
    let dir = tempfile::tempdir_in("/tmp").expect("instance's directory");
    let member = TestTender::start(&dir.path().join("m"));
    let (home, trusted) = (host.account_tender().identity().await, member.identity().await);
    host.account_tender().trust(&trusted, "member").await;
    member.trust(&home, "host").await;
    host.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &trusted], &[])).await;
    until_bound(&member, &home, true).await;

    undesignate(&host).await;
    until_bound(&member, &home, false).await;
    let side_door = PublicationId { scope: Scope::instance(&home.fingerprint), name: "side-door".into() };
    let published = PublishEndpoint {
        id: side_door.clone(),
        label: Label("side-door".into()),
        display: String::new(),
        endpoint: host.main_socket(),
        audience: None,
        needs_caller: false,
    };
    host.account_tender().publish(&published).await;
    let refused = refusal(&bound_to(&member, &side_door).await).await.expect("the trusted member is refused");
    let degraded = host.wait("the host degraded", |host: &ResourceObject<Host>| homeless(host).is_some()).await;
    for said in [refused.as_str(), homeless(&degraded).expect("degraded")] {
        assert!(said.contains("holds no FleetDesignation of fleet `lab`") && said.contains("`spec.homes`"), "{said}");
    }

    assert_eq!(refusal(&host.main_socket()).await, None, "a caller on the machine is served");
    host.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &trusted], &[])).await;
    until_bound(&member, &home, true).await;
    host.wait("the host no longer degraded", |host: &ResourceObject<Host>| homeless(host).is_none()).await;
}

// Behaviour (#5372): a second home, set up from nothing, joins through the first home's charter
// alone. Listed there, it follows the first home's door while its own is shut, takes the
// designation, and opens its door to the homes it lists. Each home then keeps the other through a
// restart of either, as a roll restarts them, the second holding the designation as a replica.
#[tokio::test(start_paused = true)]
async fn a_second_home_joins_through_the_charter_alone_and_a_roll_keeps_both() {
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender(true).start().await;
    undesignate(&second).await;
    let (home, joining) = (first.account_tender().identity().await, second.account_tender().identity().await);
    first.account_tender().trust(&joining, "second").await;
    second.account_tender().trust(&home, "first").await;

    first.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&[&home, &joining], &[])).await;
    first.wait("the second home followed", |host: &ResourceObject<Host>| host.spec.display_name == "second").await;
    second
        .wait("the second home's door open", |host: &ResourceObject<Host>| host.spec.display_name == "second" && homeless(host).is_none())
        .await;

    let first = first.restart().await;
    written_at_each_reaches_the_other(&first, &second, "first-rolled").await;
    let second = second.restart().await;
    written_at_each_reaches_the_other(&first, &second, "second-rolled").await;
    let host = second.list::<Host>().await;
    assert!(host.iter().all(|host| homeless(host).is_none()), "{host:?}");
}

async fn written_at_each_reaches_the_other(first: &TestDaemon, second: &TestDaemon, after: &str) {
    for (at, to, name) in [(first, second, format!("{after}-at-first")), (second, first, format!("{after}-at-second"))] {
        at.apply::<WorkflowTemplate>(&name, CrewMix::Coder.workflow(0)).await;
        to.wait(&name, |template: &ResourceObject<WorkflowTemplate>| template.metadata.name == name).await;
    }
}

// Three homes that all reach each other, and a person's machine that dials the first alone and that
// each home trusts by its key. Through the first the person is bound to every home's front door and
// is themselves at each.
#[tokio::test(start_paused = true)]
async fn a_persons_machine_reaches_every_home_through_the_one_it_dials() {
    let mut homes = Vec::new();
    for name in ["first", "second", "third"] {
        homes.push(TestDaemon::builder().settings(&format!("host_name = \"{name}\"\n")).tender(true).start().await);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    let [first, second, third] = &homes[..] else { panic!("three homes") };
    TestDaemon::trust(first, second).await;
    TestDaemon::trust(first, third).await;
    TestDaemon::trust(second, third).await;
    let dir = tempfile::tempdir_in("/tmp").expect("instance's directory");
    let machine = TestTender::start(&dir.path().join("m"));
    let kiwi = machine.identity().await;
    let mut instances = Vec::new();
    for home in &homes {
        instances.push(home.account_tender().identity().await);
    }
    machine.trust(&instances[0], "first").await;
    machine.trust_key(&instances[1], "second").await;
    machine.trust_key(&instances[2], "third").await;
    let listed: Vec<&Instance> = instances.iter().collect();
    for (at, home) in homes.iter().enumerate() {
        home.account_tender().trust_key(&kiwi, "kiwi").await;
        home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation(&listed, &[("ada", &kiwi)])).await;
        until_bound(&machine, &instances[at], true).await;
        let door = front_door_binding(&machine, &instances[at]).await.expect("the person's Binding");
        let name = format!("adas-{at}");
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "WorkflowTemplate",
            "metadata": { "name": name, "namespace": NAMESPACE },
            "spec": CrewMix::Coder.workflow(0),
        });
        {
            let _busy = rigging_process::busy::busy();
            let client = SocketDaemon::connect(&door).await.expect("the person connects");
            let apply = CommandAction::ResourceApply { namespace: NAMESPACE.into(), document };
            client.execute(Command::builder().action(apply).build()).await.expect("the person writes there");
        }
        let written = home.wait_row("ada's template", "workflow_template", &format!("resource.name == \"{name}\""), |_| true).await;
        assert_eq!(written["made_by"], "person:ada", "{written:?}");
    }
}
