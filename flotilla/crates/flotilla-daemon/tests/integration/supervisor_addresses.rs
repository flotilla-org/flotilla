//! Who supervises a stalled crew when its workflow names them by address (#6200): each form of role
//! address is read alike when the workflow is applied, when a convoy starts and when a stall is
//! judged, one that does not read is refused where it is written, and one stored already costs
//! nothing but its own rung. Every test drives a real daemon as an operator, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    CrewScript,
};
use flotilla_protocol::{CommandAction, CommandValue, FleetHostRow, PersonInboxItem};
use flotilla_resources::{
    convoy::engine::role_inbox, convoy_reads::ConvoyRead, crew_role_address, ConvoyPhase, CrewWorkPhase, Host, Project, Resource,
    ResourceObject, SupervisionTarget, WorkflowTemplate,
};
use serde_json::json;

use crate::{
    dummy_fleet,
    later_build::{later_build, Cell},
    stalls_to_people::{self, LADDERED},
};

/// The crew that supervises by address.
#[derive(Debug, Clone, Copy)]
enum Supervisor {
    /// The worker of a convoy started as `first`.
    Started,
    /// The project's standing governor.
    Standing,
}

/// How its address is spelled.
#[derive(Debug, Clone, Copy)]
enum Spelled {
    /// `project/role`, or `project/convoy/vessel/role` with the launch's name.
    Slashed,
    /// `project:P/role:R`, or `project:P/convoy:C/role:R` with the launch.
    Kinded,
    /// `project:P/convoy:C/role:R` with the role the convoy holds.
    OfRole,
}

fn address(address: impl Into<String>) -> SupervisionTarget {
    SupervisionTarget::Address { address: address.into() }
}

fn absent_governor() -> SupervisionTarget {
    SupervisionTarget::ProjectCrew { convoy_role: "nobody".into(), vessel: String::new(), role: "nobody".into() }
}

/// Gives the laddered workflow the rungs `ladder`, then `person:operator`.
async fn supervised_by(fleet: &TestDaemon, ladder: Vec<SupervisionTarget>) {
    let mut workflow = fleet.get::<WorkflowTemplate>(LADDERED).await.expect("the workflow").spec;
    workflow.supervision = Some(ladder.into_iter().chain([address("person:operator")]).collect());
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
}

/// Starts the crew `supervisor`: its convoy, its vessel and its role.
async fn supervising(fleet: &TestDaemon, supervisor: Supervisor) -> [String; 3] {
    match supervisor {
        Supervisor::Started => {
            let first = stalls_to_people::start(fleet, "first", "coder await-turns=100").await;
            fleet.wait_convoy_named(&first, "Active", |convoy| convoy.phase == ConvoyPhase::Active).await;
            [first, "work".into(), "worker".into()]
        }
        Supervisor::Standing => {
            dummy_fleet::standing_governor(fleet, CrewScript::Supervisor).await;
            let governs = |convoy: &ConvoyRead| convoy.role() == "governor" && convoy.phase == ConvoyPhase::Active;
            let governor = fleet.wait_convoy("the governor Active", governs).await;
            let (vessel, _) = governor.crew.first_key_value().expect("the governor's vessel");
            [governor.launch.name.clone(), vessel.clone(), "governor".into()]
        }
    }
}

/// A workflow naming `supervisor` as `spelled`, after an absent governor if `second`, is applied; its
/// convoy starts; and when its crew stalls that supervisor is told.
async fn is_told(supervisor: Supervisor, spelled: Spelled, second: bool) {
    let fleet = stalls_to_people::fleet().await;
    let [convoy, vessel, role] = supervising(&fleet, supervisor).await;
    let slashed = match supervisor {
        Supervisor::Started => crew_role_address(catalog::FLEET_PROJECT, &convoy, &vessel, &role),
        Supervisor::Standing => format!("{}/{role}", catalog::FLEET_PROJECT),
    };
    let named = match spelled {
        Spelled::Slashed => slashed,
        Spelled::Kinded => role_inbox(&slashed).expect("the supervisor's inbox").to_string(),
        Spelled::OfRole => format!("project:{}/convoy:{}/role:{role}", catalog::FLEET_PROJECT, fleet.convoy(&convoy).expect("it").role()),
    };
    supervised_by(&fleet, second.then(absent_governor).into_iter().chain([address(&named)]).collect()).await;

    let asks = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    let told = |asks: &ConvoyRead| asks.stalls().any(|stall| stall.supervisor.as_ref().is_some_and(|by| by.convoy == convoy));
    fleet.wait_convoy_named(&asks, &format!("its stall told to {named}"), told).await;
    assert!(fleet_row(&fleet).await.stopped_controllers.is_empty());
}

macro_rules! is_told {
    ($($name:ident: $($argument:expr),*;)*) => {$(
        #[tokio::test(start_paused = true)]
        async fn $name() {
            is_told($($argument),*).await;
        }
    )*};
}

is_told! {
    a_started_crew_named_with_slashes_is_told: Supervisor::Started, Spelled::Slashed, false;
    a_started_crew_named_by_launch_is_told: Supervisor::Started, Spelled::Kinded, false;
    a_started_crew_named_by_its_convoys_role_is_told: Supervisor::Started, Spelled::OfRole, false;
    a_standing_crew_named_with_slashes_is_told: Supervisor::Standing, Spelled::Slashed, false;
    a_standing_crew_named_by_role_is_told: Supervisor::Standing, Spelled::Kinded, false;
    a_standing_crew_named_by_its_convoys_role_is_told: Supervisor::Standing, Spelled::OfRole, false;
    a_second_supervisor_named_with_slashes_is_told: Supervisor::Started, Spelled::Slashed, true;
    a_second_supervisor_named_by_launch_is_told: Supervisor::Started, Spelled::Kinded, true;
}

/// Addresses that name no role of a project in any form.
const UNREADABLE: [&str; 8] = [
    "fleet",
    "fleet/first/worker",
    "fleet//worker",
    "project:fleet",
    "project:fleet/role:",
    "project:fleet/convoy:first",
    "project:fleet/vessel:work/role:worker",
    "convoy:first/role:worker",
];

/// What applying `spec` as `T` `name` answers.
async fn apply<T: Resource>(fleet: &TestDaemon, name: &str, spec: T::Spec) -> CommandValue {
    let document = json!({
        "apiVersion": format!("{}/{}", T::API_PATHS.group, T::API_PATHS.version),
        "kind": T::API_PATHS.kind,
        "metadata": { "name": name, "namespace": NAMESPACE },
        "spec": spec,
    });
    fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await
}

// Behaviour: a workflow or a project naming a supervisor by an address that does not read is refused
// as it is applied, naming the address, wherever in its ladder it stands.
#[tokio::test(start_paused = true)]
async fn an_address_that_does_not_read_is_refused_as_it_is_applied() {
    let fleet = stalls_to_people::fleet().await;
    let workflow = fleet.get::<WorkflowTemplate>(LADDERED).await.expect("the workflow").spec;
    let project = fleet.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
    let mut taken = Vec::new();
    for unread in UNREADABLE {
        for ladder in [vec![address(unread)], vec![absent_governor(), address(unread), address("person:operator")]] {
            let workflow = flotilla_resources::WorkflowTemplateSpec { supervision: Some(ladder.clone()), ..workflow.clone() };
            let project = flotilla_resources::ProjectSpec { supervision: Some(ladder), ..project.clone() };
            for answer in [
                apply::<WorkflowTemplate>(&fleet, "misnamed", workflow).await,
                apply::<Project>(&fleet, catalog::FLEET_PROJECT, project).await,
            ] {
                match answer {
                    CommandValue::Error { message } if message.contains(&format!("`{unread}`")) => {}
                    answer => taken.push(format!("{unread}: {answer:?}").chars().take(160).collect::<String>()),
                }
            }
        }
    }
    assert!(taken.is_empty(), "{taken:#?}");
}

async fn inbox(fleet: &TestDaemon) -> Vec<PersonInboxItem> {
    let listing = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await;
    let CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
    listing.items
}

// Behaviour: a convoy whose stored ladder holds an address that does not read stalls. Its person is
// told of the stall and why that supervisor was not, the convoy beside it lands, and the controller
// never stops.
#[tokio::test(start_paused = true)]
async fn a_stored_address_that_does_not_read_costs_its_rung_alone() {
    let fleet = stalls_to_people::fleet().await;
    supervised_by(&fleet, vec![absent_governor(), address("fleet/reviewers")]).await;
    let asks = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    let dir = fleet.config_dir();
    let stopped = fleet.stop().await;
    let mut build = later_build(&dir);
    let convoy = build.record("convoy", &asks);
    build.respell("convoy", &convoy, "admission", "fleet/reviewers", "fleet!reviewers");
    drop(build);

    let fleet = stopped.start().await;
    stalls_to_people::worker_in(&fleet, &asks, CrewWorkPhase::Stalled).await;
    let beside = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&beside, "Landed", |convoy| convoy.phase == ConvoyPhase::Landed).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let waiting = inbox(&fleet).await;
    let told = |item: &PersonInboxItem| item.body.contains("Which way?") && item.body.contains("fleet!reviewers");
    assert!(waiting.len() == 1 && waiting.iter().all(told), "{waiting:#?}");
    assert!(fleet_row(&fleet).await.stopped_controllers.is_empty());
}

// Behaviour: a supervisor whose vessel does not read is taken for absent, as no one can say that it is at
// work: the stall it held goes to the person, and a convoy beside it lands.
#[tokio::test(start_paused = true)]
async fn a_supervisor_whose_vessel_does_not_read_stops_no_judging() {
    let fleet = stalls_to_people::fleet().await;
    let [first, ..] = supervising(&fleet, Supervisor::Started).await;
    supervised_by(&fleet, vec![address(format!("project:fleet/convoy:{}/role:worker", fleet.convoy(&first).expect("it").role()))]).await;
    let asks = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    let held = |asks: &ConvoyRead| asks.stalls().any(|stall| stall.supervisor.is_some());
    fleet.wait_convoy_named(&asks, "its stall held by its supervisor", held).await;
    let dir = fleet.config_dir();
    let stopped = fleet.stop().await;
    let mut build = later_build(&dir);
    let launch = first.split('#').next().expect("its name");
    let vessel = build.records("vessel").into_iter().find(|vessel| vessel.name.contains(launch)).expect("its vessel");
    // No build writes a priority below 0.
    build.write("vessel", &vessel, &[("priority", Cell::Int(-1))]);
    drop(build);

    let fleet = stopped.start().await;
    let beside = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&beside, "Landed", |convoy| convoy.phase == ConvoyPhase::Landed).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let waiting = inbox(&fleet).await;
    assert!(waiting.iter().any(|item| item.body.contains("Which way?")), "{waiting:#?}");
    assert!(fleet_row(&fleet).await.stopped_controllers.is_empty());
}

/// This host's row of `flotilla fleet`, which `fleet check` reads.
async fn fleet_row(fleet: &TestDaemon) -> FleetHostRow {
    let health = fleet.execute(CommandAction::QueryFleetHealth {}).await;
    let CommandValue::FleetHealth(health) = health else { panic!("fleet health: {health:?}") };
    health.hosts.into_iter().find(|host| host.is_local).expect("this host")
}

/// Binds `fleet`'s charter to a directory no host can name, and starts it again: its manifest
/// controller fails at each try. It starts once without, for the id the binding names.
async fn with_an_unusable_charter(fleet: TestDaemon) -> TestDaemon {
    let host = fleet.wait("this host", |_: &ResourceObject<Host>| true).await.metadata.name;
    let config = fleet.config_dir().join("daemon.toml");
    let stopped = fleet.stop().await;
    let mut document = std::fs::read_to_string(&config).expect("daemon.toml").parse::<toml::Table>().expect("TOML");
    let manifests = format!(
        "[manifests]\ndir = \"/nonexistent/charter\"\nsource = \"charter\"\nreconciler_root = \"{host}\"\n\n\
         [manifests.binding]\nkind = \"local_directory\"\ndirectory = \"relative/charter\"\n"
    );
    document.extend(manifests.parse::<toml::Table>().expect("TOML"));
    std::fs::write(&config, toml::to_string(&document).expect("TOML")).expect("daemon.toml");
    stopped.start().await
}

// Behaviour: a controller that has given up is named with its error by this host's row of the
// fleet, which `fleet check` exits by, and by the host list.
#[tokio::test(start_paused = true)]
async fn a_controller_that_has_given_up_is_named_by_the_fleet_check_and_the_host_list() {
    let fleet = with_an_unusable_charter(TestDaemon::builder().start().await).await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let row = fleet_row(&fleet).await;
    let stopped = &row.stopped_controllers;
    assert!(matches!(stopped.as_slice(), [one] if one.contains("manifest controller")), "{row:#?}");
    let listed = fleet.execute(CommandAction::QueryHostList {}).await;
    let CommandValue::HostList(listed) = listed else { panic!("a host list: {listed:?}") };
    assert_eq!(&listed.hosts[0].stopped_controllers, stopped);
}
