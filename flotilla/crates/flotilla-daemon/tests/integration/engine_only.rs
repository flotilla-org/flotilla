//! The fleet on the engine store alone (#3108, ADR 0064): a daemon runs an ordinary
//! convoy from admission to delivery, and every fact it reads or writes on the way is
//! an engine record.

use std::collections::BTreeMap;

use crate::text;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::table::{Message as TableMessage, Row};

/// A row whose `column` names `name`: a reference to it, or an address ending in it.
fn names<'a>(column: &'a str, name: &'a str) -> impl Fn(&Row) -> bool + 'a {
    move |row| {
        let value = text(row, column);
        value == name || value.ends_with(&format!(":{name}")) || value.ends_with(&format!("/{name}"))
    }
}

// One coder and its reviewer, each in its own vessel: admission opens the convoy,
// placement leases a vessel per crew, each vessel's environment is realised, the
// coder's checkout and both crews' terminal sessions are realised; the crews take
// turns and exchange messages; the coder's change request on the dummy forge keeps
// its promise; the convoy is delivered, and everything held for it ends Gone.
#[tokio::test(start_paused = true)]
async fn on_the_engine_alone_a_convoy_is_delivered_and_its_resources_end_gone() {
    let daemon = TestDaemon::builder().start().await;
    delivered_convoy(&daemon).await;
}

// `flotilla apply` of an AccountProvision writes the engine's record, and the provision
// controller wakes on that change alone: its place is no environment, so it removes it. The old
// store is recorded rather than refused, because other controllers still reach it.
#[tokio::test(start_paused = true)]
async fn an_applied_account_provision_wakes_its_controller_on_the_engine() {
    use flotilla_resources::account_access::{ProvisionPlan, UpdateMode};
    let daemon = TestDaemon::builder().start().await;
    let spec = flotilla_resources::AccountProvisionSpec {
        binding: flotilla_schema::Ref::new("absent-binding".to_owned(), "elsewhere".to_owned()),
        place: "no-such-environment".into(),
        environment_kind: "docker".into(),
        plan: ProvisionPlan {
            implementation: "claude-direct".into(),
            effective_access: "account".into(),
            mechanism: "oauth-token".into(),
            update_mode: UpdateMode::Push,
        },
        home: "/home/agent/.claude".into(),
        delivered: None,
    };
    daemon.apply::<flotilla_resources::AccountProvision>("applied", spec).await;
    daemon.wait_gone::<flotilla_resources::AccountProvision>("applied").await;
}

// Clones, environments, checkouts and image builds are the engine's tables alone (#5086): a crew's
// launches are rows there, and every resource verb on one of the four kinds, by its kind or its
// plural, is refused naming the table that holds it.
#[tokio::test(start_paused = true)]
async fn the_resource_commands_refuse_the_lifecycle_kinds_naming_their_tables() {
    use flotilla_protocol::{CommandAction, CommandValue};
    let daemon = TestDaemon::builder().start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let mut held = Vec::new();
    for table in ["clone", "environment", "checkout"] {
        let row = daemon.wait_row("the crew's launch", table, "", |_| true).await;
        held.push((table, text(&row, "resource.name").to_owned()));
    }
    let refused = |value: CommandValue, table: &str| match value {
        CommandValue::Error { message } => {
            assert!(message.contains(&format!("flotilla table {table}")), "{message}")
        }
        other => panic!("not refused: {other:?}"),
    };
    // The clone's verb, though, is not a read: `flotilla reconcile` still renews it, found at this home.
    let clone = held[0].1.clone();
    let renewed =
        daemon.execute(CommandAction::ResourceReconcileNow { namespace: "flotilla".into(), kind: "clone".into(), name: clone }).await;
    assert!(matches!(&renewed, CommandValue::ResourceReconciled { message, .. } if message.starts_with("Clone/")), "{renewed:?}");
    held.push(("image_build", "any".to_owned()));
    for ((table, name), (kind, plural)) in held.into_iter().zip([
        ("Clone", "clones"),
        ("Environment", "environments"),
        ("Checkout", "checkouts"),
        ("ImageBuild", "imagebuilds"),
    ]) {
        let list = CommandAction::QueryResourceList { namespace: "flotilla".into(), kind: plural.into(), include_replicas: true };
        refused(daemon.execute(list).await, table);
        let get = CommandAction::QueryResourceGet { namespace: "flotilla".into(), kind: kind.into(), name: name.clone() };
        refused(daemon.execute(get).await, table);
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": kind, "metadata": {"name": name, "namespace": "flotilla"}, "spec": {},
        });
        refused(daemon.execute(CommandAction::ResourceApply { namespace: "flotilla".into(), document }).await, table);
        let delete = CommandAction::ResourceDelete { namespace: "flotilla".into(), kind: kind.into(), name, replica_origin: None };
        refused(daemon.execute(delete).await, table);
    }
}

// No registered kind falls through to the old store by the generic resource verbs: each is served
// by an engine port or refused there. A kind registered later without a port fails here.
#[tokio::test(start_paused = true)]
async fn every_registered_kind_is_served_by_the_engine_or_refused() {
    use flotilla_protocol::CommandAction;
    let daemon = TestDaemon::builder().start().await;
    for registered in flotilla_store::REGISTERED_RESOURCE_KINDS {
        let (kind, plural) = (registered.kind.to_owned(), registered.plural.to_owned());
        let name = format!("no-fall-through-{plural}");
        let actions = [
            CommandAction::QueryResourceList { namespace: "flotilla".into(), kind: plural.clone(), include_replicas: true },
            CommandAction::QueryResourceGet { namespace: "flotilla".into(), kind: kind.clone(), name: name.clone() },
            CommandAction::ResourceApply {
                namespace: "flotilla".into(),
                document: serde_json::json!({
                    "apiVersion": "flotilla.work/v1", "kind": kind, "metadata": {"name": name, "namespace": "flotilla"}, "spec": {},
                }),
            },
            CommandAction::ResourceStatusPatch {
                namespace: "flotilla".into(),
                kind: kind.clone(),
                name: name.clone(),
                status: serde_json::json!({}),
            },
            CommandAction::ResourceDelete { namespace: "flotilla".into(), kind: kind.clone(), name: name.clone(), replica_origin: None },
        ];
        for action in actions {
            // Served or refused, either is an answer; reaching the old store is not.
            daemon.execute(action).await;
        }
    }
}

// The engine serves its kinds in the daemon's namespace alone: the resource commands refuse a write
// through any other, naming the namespace, and nothing is written.
#[tokio::test(start_paused = true)]
async fn the_resource_commands_refuse_writes_through_another_namespace() {
    use flotilla_protocol::{CommandAction, CommandValue};
    use flotilla_resources::AccessDelivery;
    let daemon = TestDaemon::builder().start().await;
    let refused = |value: CommandValue| match value {
        CommandValue::Error { message } => assert!(message.contains("AccessDelivery is served in namespace flotilla"), "{message}"),
        other => panic!("not refused: {other:?}"),
    };
    let spec = serde_json::json!({
        "access": flotilla_resources::access_delivery::access_key("flotilla", "demo", "implement", "coder"),
        "place": "env-a", "harness": "claude-code", "home": "/home/a", "needs": {},
    });
    let apply = CommandAction::ResourceApply {
        namespace: "elsewhere".into(),
        document: serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": "AccessDelivery", "metadata": {"name": "access-a", "namespace": "elsewhere"}, "spec": spec,
        }),
    };
    refused(daemon.execute(apply).await);
    let patch = CommandAction::ResourceStatusPatch {
        namespace: "elsewhere".into(),
        kind: "AccessDelivery".into(),
        name: "access-a".into(),
        // AccessDelivery's status is unit.
        status: serde_json::Value::Null,
    };
    refused(daemon.execute(patch).await);
    let delete = CommandAction::ResourceDelete {
        namespace: "elsewhere".into(),
        kind: "AccessDelivery".into(),
        name: "access-a".into(),
        replica_origin: None,
    };
    refused(daemon.execute(delete).await);
    assert!(daemon.get::<AccessDelivery>("access-a").await.is_none(), "nothing was written in the engine's namespace");
}

// The resource commands read a crew's messages from the engine. A message's state moves only
// through its machine, so a delete is refused, naming the command that does change it.
#[tokio::test(start_paused = true)]
async fn the_resource_commands_read_messages_from_the_engine() {
    use flotilla_protocol::{CommandAction, CommandValue};
    use flotilla_resources::Message;
    let daemon = TestDaemon::builder().start().await;
    daemon.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    daemon.wait("a message for the dispatched crew", |_: &flotilla_resources::ResourceObject<Message>| true).await;
    let listed = daemon.list::<Message>().await;
    let name = listed[0].metadata.name.clone();
    let got = daemon.get::<Message>(&name).await.expect("the listed message reads by name");
    assert_eq!(got.spec, listed[0].spec);
    let deleted = daemon
        .execute(CommandAction::ResourceDelete { namespace: "flotilla".into(), kind: "Message".into(), name, replica_origin: None })
        .await;
    let CommandValue::Error { message } = deleted else { panic!("a message delete is refused: {deleted:?}") };
    assert!(message.contains("flotilla message acknowledge"), "{message}");
}

// A home's messages reach a peer by following its log: listed there through the resource
// commands, with the old store's replication never consulted for them.
#[tokio::test(start_paused = true)]
async fn messages_reach_a_peer_by_log_following() {
    let (a, b) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"engine-a\"\n").start(),
        TestDaemon::builder().settings("host_name = \"engine-b\"\n").start()
    );
    a.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    a.wait("a message at its home", |_: &flotilla_resources::ResourceObject<flotilla_resources::Message>| true).await;
    let sent = message_names(&a).await;
    let _peering = TestDaemon::link(&a, &b).await;
    for name in &sent {
        b.wait("the message at the peer", |message: &flotilla_resources::ResourceObject<flotilla_resources::Message>| {
            message.metadata.name == *name
        })
        .await;
    }
    // A host role's message (A's forge observer's) lists at both homes with its receiver as the
    // engine stores it: no convoy, vessel or project names a host role.
    let receivers = |listed: Vec<flotilla_resources::ResourceObject<flotilla_resources::Message>>| {
        listed.into_iter().map(|message| (message.metadata.name, message.spec.receiver)).collect::<std::collections::BTreeMap<_, _>>()
    };
    let (at_a, at_b) = (receivers(a.list().await), receivers(b.list().await));
    let host_role = at_a
        .iter()
        .find(|(_, receiver)| receiver.starts_with("host:") && receiver.contains("/role:"))
        .unwrap_or_else(|| panic!("a message to a host role: {at_a:?}"));
    assert_eq!(at_b.get(host_role.0), Some(host_role.1), "the host role's message at the peer");
}

/// The names of the Messages `daemon` lists.
async fn message_names(daemon: &TestDaemon) -> std::collections::BTreeSet<String> {
    daemon.list::<flotilla_resources::Message>().await.into_iter().map(|message| message.metadata.name).collect()
}

// Each stage waits for a state its record reached, read from the kind's log: the dummy fleet
// moves records on between two reads, so the current state may already be past it.
async fn delivered_convoy(daemon: &TestDaemon) {
    // A coder and its supervisor: their needs differ, so each has a vessel.
    daemon.request_convoy(CrewMix::CoderSupervisor, DUMMY_FULFILMENT_KIND).await;
    // Admission: the convoy is Open, holding its crews' promises.
    let open = daemon.wait_reached("Open", "convoy", "Open", |_| true).await;
    // The engine convoy is a launch of the admitted convoy's name: the launch holds the vessels,
    // the checkouts and the promises.
    let launch = text(&open, "resource.name").to_owned();
    let convoy = text(&open, "launch_of").to_owned();
    assert!(!convoy.is_empty() && launch.starts_with(&format!("{convoy}#")), "the convoy row names its launch: {open:?}");
    let promises = daemon.rows("convoy_promises", "").await;
    assert!(promises.iter().any(|row| text(row, "resource.name") == launch), "the convoy's promises: {promises:?}");

    // Placement and provisioning: a vessel per crew, each Realised, with its
    // environment, the coder's checkout and both terminal sessions.
    let of_convoy = |rows: Vec<Row>| rows.into_iter().filter(names("convoy", &launch)).collect::<Vec<_>>();
    daemon.wait_reached("a vessel Realised", "vessel", "Realised", names("convoy", &launch)).await;
    let vessels: Vec<String> = of_convoy(daemon.rows("vessel", "").await).iter().map(|row| text(row, "resource.name").to_owned()).collect();
    assert_eq!(vessels.len(), 2, "a vessel per crew: {vessels:?}");
    for vessel in &vessels {
        daemon.wait_reached("its environment Realised", "environment", "Realised", names("holder", vessel)).await;
    }
    daemon.wait_reached("the coder's checkout Realised", "checkout", "Realised", names("holder", &launch)).await;
    for vessel in &vessels {
        daemon.wait_reached("its terminal session Realised", "terminal_session", "Realised", names("holder", vessel)).await;
    }

    // Crew turns and messages: each crew's session takes its turns, and the coder's
    // review request and the supervisor's answer settle in their inboxes.
    daemon.wait_row("a live agent session", "agent_session", "", |_| true).await;
    daemon
        .wait_reached("a settled message in the convoy's inboxes", "message", "Settled", |row| {
            text(row, "inbox").contains(&format!("convoy:{convoy}"))
        })
        .await;

    // The change request: the dummy forge's, observed on the engine, keeps the coder's promise.
    daemon
        .wait_row("the coder's change request submitted", "convoy_promises_submissions", "", |row| text(row, "resource.name") == launch)
        .await;
    daemon
        .wait_row("a kept promise", "convoy_promises", "", |row| text(row, "resource.name") == launch && text(row, "progress") == "Kept")
        .await;

    // Landing: every promise kept, the convoy is Delivered.
    daemon.wait_reached("Delivered", "convoy", "Delivered", |row| text(row, "resource.name") == launch).await;

    // Teardown: everything held for the convoy ends Gone, and the vendor's backings are destroyed.
    for vessel in &vessels {
        daemon.wait_reached("the vessel Gone", "vessel", "Gone", |row| text(row, "resource.name") == vessel).await;
        daemon.wait_reached("its environment Gone", "environment", "Gone", names("holder", vessel)).await;
        daemon.wait_reached("its terminal session Gone", "terminal_session", "Gone", names("holder", vessel)).await;
    }
    daemon.wait_reached("the coder's checkout Gone", "checkout", "Gone", names("holder", &launch)).await;
    for table in ["vessel", "environment", "terminal_session", "checkout"] {
        let held = |row: &Row| {
            names("convoy", &launch)(row) || names("holder", &launch)(row) || vessels.iter().any(|vessel| names("holder", vessel)(row))
        };
        let live: Vec<Row> = daemon
            .rows(table, "")
            .await
            .into_iter()
            .filter(|row| matches!(text(row, "state"), "Requested" | "Realised"))
            .filter(held)
            .collect();
        assert!(live.is_empty(), "{table} still live for {convoy}: {live:?}");
    }
    let counts = daemon.counts();
    assert_eq!((counts.environments_provisioned, counts.environments_destroyed, counts.live_environments), (2, 2, 0), "{counts:?}");
    assert_eq!((counts.change_requests_opened, counts.crews_failed, counts.command_errors), (1, 0, 0), "{counts:?}");
}

// The resource commands neither read nor delete vessels and terminal sessions, and say where they
// are read.
#[tokio::test(start_paused = true)]
async fn the_resource_commands_refuse_vessels_and_terminal_sessions_naming_their_tables() {
    use flotilla_protocol::{CommandAction, CommandValue};
    let daemon = TestDaemon::builder().start().await;
    for (kind, table) in [("vessels", "flotilla table vessels"), ("TerminalSession", "flotilla table terminal_session")] {
        let list = CommandAction::QueryResourceList { namespace: "flotilla".into(), kind: kind.into(), include_replicas: true };
        let delete =
            CommandAction::ResourceDelete { namespace: "flotilla".into(), kind: kind.into(), name: "any#1".into(), replica_origin: None };
        for action in [list, delete] {
            match daemon.execute(action).await {
                CommandValue::Error { message } => assert!(message.contains(table), "{message}"),
                other => panic!("{kind} not refused: {other:?}"),
            }
        }
    }
}

// A home's vessel and terminal session launches reach a peer by following its log, and its tables
// list them there.
#[tokio::test(start_paused = true)]
async fn vessels_and_terminal_sessions_reach_a_peer_by_log_following() {
    let (a, b) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"engine-a\"\n").start(),
        TestDaemon::builder().settings("host_name = \"engine-b\"\n").start()
    );
    a.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    let tables = [("vessels", "metadata.name"), ("terminal_session", "resource.name")];
    let mut held = Vec::new();
    for (table, name) in tables {
        a.wait_row("one at its home", table, "", |_| true).await;
        held.extend(a.rows(table, "").await.iter().map(|row| (table, name, text(row, name).to_owned())));
    }
    let _peering = TestDaemon::link(&a, &b).await;
    for (table, column, name) in &held {
        b.wait_row("it at the peer", table, "", |row| text(row, column) == name).await;
    }
}

// Behaviour (#5273): the `vessels` table streams a vessel from its request to its release, when its
// row goes, and a client following it holds the rows a listing reads. A ready vessel's row says
// where it is, and its address is under its convoy's.
#[tokio::test(start_paused = true)]
async fn a_watch_of_vessels_agrees_with_their_listing() {
    let daemon = TestDaemon::builder().start().await;
    let mut watch = daemon.watch_table("vessels").await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let mut held: BTreeMap<String, Row> = BTreeMap::new();
    let (mut ready, mut released) = (false, false);
    let mut parent = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60 * 60);
    while !released {
        assert!(tokio::time::Instant::now() < deadline, "the vessel is not released: {held:?}");
        match watch.next().await {
            TableMessage::Rows { rows, .. } => held.extend(rows.into_iter().map(|row| (text(&row, "metadata.name").to_owned(), row))),
            TableMessage::Upsert { row, .. } => {
                assert_eq!(text(&row, "spec.convoy_ref"), convoy);
                parent = text(&row, "convoy").to_owned();
                let became_ready = text(&row, "status.phase") == "Ready" && !ready;
                ready |= became_ready;
                let changed = text(&row, "metadata.name").to_owned();
                held.insert(changed, row.clone());
                if became_ready {
                    assert!(!text(&row, "environment").is_empty() && !text(&row, "host").is_empty(), "{row:?}");
                    assert!(!parent.is_empty() && text(&row, "address").starts_with(&format!("{parent}/vessel:")), "{row:?}");
                    assert_eq!(held.values().cloned().collect::<Vec<_>>(), daemon.rows("vessels", "").await);
                }
            }
            TableMessage::Delete { key, .. } => released = held.remove(key[0].as_str().expect("a name")).is_some(),
            TableMessage::Resync { reason } => panic!("the table streams without a resync: {reason}"),
            _ => {}
        }
    }
    // Its role may be served by a later convoy, so one that is over goes by its own name.
    assert!(parent.ends_with(&format!("/convoy:{}", convoy.replace('#', "%23"))), "{parent}");
    assert!(ready && held.is_empty(), "{held:?}");
    assert!(daemon.rows("vessels", "").await.is_empty());
}
