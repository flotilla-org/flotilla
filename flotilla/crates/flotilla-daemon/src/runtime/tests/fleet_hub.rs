//! A home's Tender goes where its fleet's designation says the hub is. Tender and the hub are real, and
//! both move in real time.

use flotilla_resources::{FleetDesignation, FleetDesignationSpec};
use flotilla_test_support::TestSocketDir;
use tender_hub::Settings;
use tender_types::{
    api::{HubState, HubStatus},
    hub::HubAddress,
};
use tokio::{net::TcpListener, sync::watch};

use super::{
    cleat_publications::TestTender,
    tender_events::{daemon_here, Designation},
    *,
};
use crate::{
    fleet_members::FleetMembers,
    runtime::{
        fleet_hub::spawn_fleet_hub,
        health::RuntimeHealth,
        tender_link::{TenderControl, TenderLink},
    },
};

// A home is on the hub its designation names, also once its Tender has started again, and leaves when
// the line goes or the home is no longer listed. A designation that can't be read changes nothing.
#[tokio::test]
async fn a_homes_tender_is_on_the_hub_that_the_designation_names() {
    let dir = TestSocketDir::new();
    let mut here = TestTender::start(&dir.path().join("here")).await;
    let home = here.scope().await.owner().expect("an instance");
    let settings = Settings::new([7; 32], [home.clone()]);
    let place = settings.place_of(&home).expect("its place").clone();
    let hub = tender_hub_server::Hub::open(&dir.path().join("hub"), settings).expect("a hub");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = HubAddress::new(&format!("http://{}", listener.local_addr().expect("its address")), &place).expect("an address");
    let serving = tokio::spawn(hub.serve(listener));

    let listed = |homes: Vec<String>, hub: Option<&HubAddress>| FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        homes,
        hub: hub.map(HubAddress::to_string),
        ..Default::default()
    };
    let named = listed(vec![home.0.clone()], Some(&address));
    let designation = Arc::new(Designation(watch::Sender::new(Some(named.clone()))));
    let daemon = daemon_here(&dir).await;
    daemon.resource_reads().install::<FleetDesignation>(Arc::clone(&designation) as _);
    let following = spawn_fleet_hub(TenderLink::new(Ok(here.paths.runtime.clone()), RuntimeHealth::default()), FleetMembers::new(daemon));
    let connected = Some(HubStatus { address: address.clone(), state: HubState::Connected });
    let runtime = here.paths.runtime.clone();
    let becomes = async |expected: &Option<HubStatus>| {
        let control = TenderControl::open(&runtime).expect("control");
        let same = tokio::time::timeout(Duration::from_secs(20), async {
            while control.hub().await.ok().as_ref() != Some(expected) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        assert!(same.await.is_ok(), "Tender's hub is {:?}", control.hub().await);
    };

    becomes(&connected).await;
    designation.0.send_replace(None);
    here.restart().await;
    becomes(&connected).await;
    for without in [listed(vec![home.0.clone()], None), listed(vec!["a".repeat(64)], Some(&address))] {
        designation.0.send_replace(Some(without));
        becomes(&None).await;
        designation.0.send_replace(Some(named.clone()));
        becomes(&connected).await;
    }
    following.abort();
    serving.abort();
}
