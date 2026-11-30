//! #4416, #4406: the real PM connector over the dummy fleet. The daemon's own
//! convoys are live local rows; each must reach the PM under its host's address,
//! once, with no namespace and no fallback home.
#![cfg(unix)]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_cli::pm_connect::Connector;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::{
    catalog::{CrewMix, DUMMY_FULFILMENT_KIND},
    DUMMY_CLEAT_DAEMON,
};
use flotilla_manifest::{
    entity,
    entity::EntityRef,
    keys::{
        KEY_PRIMARY_ACTION_KIND, KEY_PRIMARY_ACTION_TARGET, KEY_PRIMARY_DIRECT_PUBLICATION_LABEL, KEY_PRIMARY_DIRECT_PUBLICATION_NAME,
        KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE, KEY_PRIMARY_DIRECT_REASON, KEY_PRIMARY_DIRECT_SESSION, KEY_READINESS_ATTACH_AVAILABLE,
    },
    recipe::{FlotillaRecipes, ViewerBinding, ViewerBindings},
    sink::PatchSink,
    wire::{MetadataPatch, MetadataTarget, MetadataValue},
};
use flotilla_resources::{Convoy, ConvoyPhase, ResourceObject, TerminalSession, TerminalSessionPhase, Vessel, CONVOY_LABEL};

#[derive(Default)]
struct Sink {
    patches: Mutex<Vec<MetadataPatch>>,
    published: tokio::sync::Notify,
}

#[async_trait]
impl PatchSink for Sink {
    async fn send(&self, patch: &MetadataPatch) -> Result<(), String> {
        self.patches.lock().expect("patches").push(patch.clone());
        self.published.notify_waiters();
        Ok(())
    }
}

impl Sink {
    /// Every entity of `kind` the connector has published to.
    fn entities(&self, kind: &str) -> BTreeSet<String> {
        self.patches
            .lock()
            .expect("patches")
            .iter()
            .filter_map(|patch| match &patch.target {
                MetadataTarget::Entity(entity) if entity.kind == kind => Some(entity.id.clone()),
                _ => None,
            })
            .collect()
    }

    /// The facts `target` holds once every patch so far is applied.
    fn facts(&self, target: &EntityRef) -> BTreeMap<String, MetadataValue> {
        let mut facts = BTreeMap::new();
        for patch in self.patches.lock().expect("patches").iter() {
            if !matches!(&patch.target, MetadataTarget::Entity(entity) if entity == target) {
                continue;
            }
            for key in &patch.unset {
                facts.remove(key);
            }
            facts.extend(patch.set.iter().map(|(key, update)| (key.clone(), update.value.clone())));
        }
        facts
    }

    /// `target`'s facts once `done` holds of them, within the test's virtual-time bound.
    async fn wait_facts(
        &self,
        target: &EntityRef,
        done: impl Fn(&BTreeMap<String, MetadataValue>) -> bool,
    ) -> BTreeMap<String, MetadataValue> {
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let published = self.published.notified();
                tokio::pin!(published);
                published.as_mut().enable();
                let facts = self.facts(target);
                if done(&facts) {
                    return facts;
                }
                published.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{target:?} never reached the wanted facts; it holds {:#?}", self.facts(target)))
    }
}

/// The PM connector over `fleet`, minting with `mint`, publishing into the returned sink.
fn connect(fleet: &TestDaemon, mint: FlotillaRecipes) -> (Arc<Sink>, tokio::task::JoinHandle<Result<(), String>>) {
    let sink = Arc::new(Sink::default());
    let connector = run_into(fleet, mint, &sink);
    (sink, connector)
}

/// A PM connector over `fleet`, minting with `mint`, publishing into `sink`.
fn run_into(fleet: &TestDaemon, mint: FlotillaRecipes, sink: &Arc<Sink>) -> tokio::task::JoinHandle<Result<(), String>> {
    let (daemon, sink) = (fleet.handle(), sink.clone());
    tokio::spawn(async move { Connector::default().run(daemon, sink, Arc::new(mint), Duration::from_secs(60)).await })
}

#[tokio::test(start_paused = true)]
async fn every_live_local_row_publishes_one_entity_under_its_hosts_address() {
    let fleet = TestDaemon::builder().settings("host_name = \"feta\"\n").start().await;
    let mut launches = BTreeSet::new();
    for mix in [CrewMix::Coder, CrewMix::Coder] {
        let name = fleet.dispatch(mix, DUMMY_FULFILMENT_KIND).await;
        fleet
            .wait("Landed", |convoy: &flotilla_resources::ResourceObject<Convoy>| {
                convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
            })
            .await;
        launches.insert(name);
    }

    let sink = Arc::new(Sink::default());
    let connector = tokio::spawn({
        let (daemon, sink) = (fleet.handle(), sink.clone());
        async move { Connector::default().run(daemon, sink, Arc::new(FlotillaRecipes::new("flotilla")), Duration::from_secs(60)).await }
    });
    let expected: BTreeSet<String> =
        launches.iter().map(|launch| entity::convoy(fleet.host_name().as_str(), launch).expect("valid address").id).collect();
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let published = sink.published.notified();
            tokio::pin!(published);
            published.as_mut().enable();
            if !sink.entities("convoy").is_empty() && !sink.entities("vessel").is_empty() {
                break;
            }
            published.await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let all: Vec<_> = sink.patches.lock().expect("patches").iter().map(|patch| format!("{:?}", patch.target)).collect();
        panic!("a local convoy is published under the host's address; published {all:#?}, wanted {expected:?}")
    });
    connector.abort();

    let convoys = sink.entities("convoy");
    // The awareness view may show fewer convoys than ran, never one spelled any other way.
    assert!(convoys.is_subset(&expected), "every published convoy is a launch's one spelling: {convoys:?} of {expected:?}");
    for id in convoys.iter().chain(&sink.entities("vessel")) {
        let address: Address = id.parse().unwrap_or_else(|error| panic!("{id} is canonical address text: {error}"));
        assert_eq!(address.get(Kind::Host), Some("feta"), "{id} is homed on the daemon's host");
        assert!(address.segments().len() <= 3 && !id.contains('@'), "{id} carries no namespace");
    }
    assert!(!sink.entities("vessel").is_empty(), "the convoys' vessels are published too");
}

// #4474: a crew's attach action is published from its session's own facts, as soon as the
// session runs with an observed Cleat endpoint; nothing guesses whether attaching would work.
#[tokio::test(start_paused = true)]
async fn a_running_crews_vessel_offers_attach_from_its_sessions_facts() {
    let fleet = TestDaemon::builder().settings("host_name = \"feta\"\n").agent("turn_delay_ms = 60000").start().await;
    let launch = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let session = fleet
        .wait("a running crew session with an endpoint", |session: &ResourceObject<TerminalSession>| {
            session.metadata.labels.get(CONVOY_LABEL) == Some(&launch)
                && session
                    .status
                    .as_ref()
                    .is_some_and(|status| status.phase == TerminalSessionPhase::Running && status.cleat_endpoint.is_some())
        })
        .await;

    let (sink, connector) = connect(&fleet, FlotillaRecipes::new("flotilla"));
    let host = fleet.host_name().as_str();
    let target = entity::vessel(host, &launch, "coder").expect("valid address");
    let facts = sink.wait_facts(&target, |facts| facts.contains_key(KEY_PRIMARY_ACTION_KIND)).await;
    connector.abort();

    assert_eq!(facts[KEY_PRIMARY_ACTION_KIND], MetadataValue::Text("attach".to_owned()));
    assert_eq!(facts[KEY_PRIMARY_ACTION_TARGET], MetadataValue::Text(format!("session:{host}/{}", session.metadata.name)));
    assert_eq!(facts[KEY_READINESS_ATTACH_AVAILABLE], MetadataValue::Bool(true));
}

// #4482: a running crew's vessel entity names its Cleat daemon's Tender publication once the
// viewer's Tender holds its Binding: `vessel/<the Vessel launch>` and `cleat/<logical daemon>`,
// as the daemon carrying the vessel publishes it.
#[tokio::test(start_paused = true)]
async fn a_running_crews_vessel_names_its_cleat_publication() {
    let fleet = TestDaemon::builder().settings("host_name = \"feta\"\n").agent("turn_delay_ms = 60000").start().await;
    let launch = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let vessel = fleet.wait("a launched Vessel", |vessel: &ResourceObject<Vessel>| vessel.spec.convoy_ref == launch).await;
    let scope = format!("vessel/{}", vessel.metadata.name);
    let name = format!("cleat/{DUMMY_CLEAT_DAEMON}");
    let bindings = ViewerBindings::new(Ok(vec![ViewerBinding { scope: scope.clone(), name: name.clone(), reachable: Ok(()) }]));

    let (sink, connector) = connect(&fleet, FlotillaRecipes::new("flotilla").with_bindings(bindings));
    let target = entity::vessel(fleet.host_name().as_str(), &launch, &vessel.spec.vessel_name).expect("valid address");
    let facts = sink.wait_facts(&target, |facts| facts.contains_key(KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE)).await;
    connector.abort();

    assert_eq!(facts[KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE], MetadataValue::Text(scope));
    assert_eq!(facts[KEY_PRIMARY_DIRECT_PUBLICATION_NAME], MetadataValue::Text(name));
    assert_eq!(facts[KEY_PRIMARY_DIRECT_PUBLICATION_LABEL], MetadataValue::Text("cleat".to_owned()));
}

// #4499: an entity's direct-attach facts are its current state, whatever an earlier connector
// published: once the vessel's publication can be bound its reason is gone, and once it cannot
// its publication is. Each connector run starts afresh against the PM, which keeps the facts the
// last run left.
#[tokio::test(start_paused = true)]
async fn a_vessels_direct_facts_are_its_publication_or_why_it_has_none() {
    let fleet = TestDaemon::builder().settings("host_name = \"feta\"\n").agent("turn_delay_ms = 60000").start().await;
    let launch = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let vessel = fleet.wait("a launched Vessel", |vessel: &ResourceObject<Vessel>| vessel.spec.convoy_ref == launch).await;
    let bound =
        ViewerBinding { scope: format!("vessel/{}", vessel.metadata.name), name: format!("cleat/{DUMMY_CLEAT_DAEMON}"), reachable: Ok(()) };
    let target = entity::vessel(fleet.host_name().as_str(), &launch, &vessel.spec.vessel_name).expect("valid address");
    let publication = [
        KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE,
        KEY_PRIMARY_DIRECT_PUBLICATION_NAME,
        KEY_PRIMARY_DIRECT_PUBLICATION_LABEL,
        KEY_PRIMARY_DIRECT_SESSION,
    ];
    let sink = Arc::new(Sink::default());
    for (listing, published) in [(vec![], false), (vec![bound], true), (vec![], false)] {
        let mint = FlotillaRecipes::new("flotilla").with_bindings(ViewerBindings::new(Ok(listing)));
        let connector = run_into(&fleet, mint, &sink);
        let wanted = if published { KEY_PRIMARY_DIRECT_PUBLICATION_SCOPE } else { KEY_PRIMARY_DIRECT_REASON };
        let facts = sink.wait_facts(&target, |facts| facts.contains_key(wanted)).await;
        connector.abort();
        assert_eq!(facts.contains_key(KEY_PRIMARY_DIRECT_REASON), !published, "{facts:#?}");
        for key in publication {
            assert_eq!(facts.contains_key(key), published, "{key}: {facts:#?}");
        }
    }
}
