//! A fleet whose people are in Muster (#5370): who gets in at each home, and how a home that has
//! lost its copy gets it back. Each person's machine is a Tender of its own and what `flotilla people`
//! does there.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use flotilla_client::SocketDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    tender::TestTender,
};
use flotilla_dummy_fleet::catalog::{self, CrewMix};
use flotilla_people::machine::{offered, FleetLink, Machine, Packet, Places};
use flotilla_protocol::{result_set::front_door, Command, CommandAction, CommandValue};
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, FleetPerson, Host, Project, ResourceObject, FLEET_DESIGNATION_NAME};
use rigging_stream::local::LocalEndpoint;
use tender_types::{api::Instance, BindingState, Scope};

/// Waits, in Tender's real time, for `found` to find something.
async fn in_real_time<T, F: std::future::Future<Output = Option<T>>>(what: &str, mut found: impl FnMut() -> F) -> T {
    for _ in 0..600 {
        if let Some(found) = found().await {
            return found;
        }
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
    }
    panic!("{what} never came");
}

/// One device of a person's: its Tender, and what `flotilla people` keeps there.
struct Device {
    tender: TestTender,
    instance: Instance,
    machine: Machine,
}

impl Device {
    async fn start(dir: &Path, name: &str) -> Self {
        let tender = TestTender::start(&dir.join(name));
        let instance = tender.identity().await;
        let places = Places {
            state_dir: dir.join(format!("{name}-state")),
            daemon_socket: dir.join("no-flotillad.sock"),
            tender: Ok(tender.runtime.clone()),
        };
        let machine = Machine::open(places).await.expect("a machine's records");
        Self { tender, instance, machine }
    }

    /// This device's Binding of `home`'s front door, while it has an available one.
    async fn door(&self, home: &Instance) -> Option<PathBuf> {
        let scope = Scope::instance(&home.fingerprint);
        self.tender.bindings().await.into_iter().find_map(|binding| {
            let available = matches!(binding.state, BindingState::Available { .. });
            let door = binding.publication.scope == scope && front_door(&binding.publication.name).is_some();
            (door && available).then_some(binding.local_endpoint)
        })
    }

    async fn let_in(&self, home: &Instance) -> PathBuf {
        in_real_time("the front door", || self.door(home)).await
    }

    async fn shut_out(&self, home: &Instance) {
        in_real_time("the front door shut", || async { self.door(home).await.is_none().then_some(()) }).await;
    }

    /// Meets the fleet at `home`'s front door.
    async fn meet(&self, home: &Instance) -> FleetLink {
        let door = self.let_in(home).await;
        // Tender relays each connection in its own real time: the runtime waits on it as its own work.
        let _busy = rigging_process::busy::busy();
        self.machine.meet("lab", "lab", Arc::new(LocalEndpoint(door))).await.expect("the home answers")
    }

    async fn give(&self, link: &FleetLink) -> usize {
        let _busy = rigging_process::busy::busy();
        self.machine.give(link).await.expect("the home takes it")
    }

    /// Writes a record at `home` through its front door.
    async fn write(&self, home: &Instance, name: &str) {
        let door = self.let_in(home).await;
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "WorkflowTemplate",
            "metadata": { "name": name, "namespace": NAMESPACE },
            "spec": CrewMix::Coder.workflow(0),
        });
        let _busy = rigging_process::busy::busy();
        let client = SocketDaemon::connect(&door).await.expect("the front door admits them");
        let apply = CommandAction::ResourceApply { namespace: NAMESPACE.into(), document };
        client.execute(Command::builder().action(apply).build()).await.expect("they write there");
    }
}

fn designation(homes: &[&Instance]) -> FleetDesignationSpec {
    FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: catalog::FLEET_PROJECT.into(),
        homes: homes.iter().map(|home| home.fingerprint.0.clone()).collect(),
        ..Default::default()
    }
}

fn listing(homes: &[&Instance], people: &[(&str, &Device)]) -> FleetDesignationSpec {
    let person =
        |(name, device): &(&str, &Device)| FleetPerson { name: (*name).to_owned(), instances: vec![device.instance.fingerprint.0.clone()] };
    FleetDesignationSpec { people: people.iter().map(person).collect(), ..designation(homes) }
}

async fn pair(home: &TestDaemon, device: &Device) {
    home.account_tender().trust_key(&device.instance, "paired").await;
    device.tender.trust(&home.account_tender().identity().await, home.host_name().as_str()).await;
}

/// Who `home` says wrote the record called `name`: as the record says them, and as people do.
async fn writer(home: &TestDaemon, name: &str) -> (String, String) {
    let row = home.wait_row("the record", "workflow_template", &format!("resource.name == \"{name}\""), |_| true).await;
    let said = |column: &str| row[column].as_str().expect("a writer").to_owned();
    (said("made_by"), said("made_by_name"))
}

fn person(id: &impl std::fmt::Display, name: &str) -> (String, String) {
    (format!("person:{id}"), format!("person:{name}"))
}

// A fleet of two homes whose charter lists ada moves to a roster, and everyone in it gets in at both.
// ada is then the person her id says, at each home; someone she adds through the first home is let in
// by the second with nobody pairing them there; a second device of hers gets in on her own word; and
// each is shut out of both homes once she removes them.
#[tokio::test(start_paused = true)]
async fn a_moved_fleet_admits_at_every_home_whoever_its_roster_has() {
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender(true).start().await;
    TestDaemon::trust(&first, &second).await;
    let (one, two) = (first.account_tender().identity().await, second.account_tender().identity().await);
    let dir = tempfile::tempdir_in("/tmp").expect("the devices' directory");
    let kiwi = Device::start(dir.path(), "kiwi").await;
    pair(&first, &kiwi).await;
    for home in [&first, &second] {
        home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, listing(&[&one, &two], &[("ada", &kiwi)])).await;
    }
    kiwi.write(&one, "before-the-move").await;
    assert_eq!(writer(&first, "before-the-move").await, person(&"ada", "ada"));

    // ada becomes a person and starts the roster, while the charter still decides.
    let ada = kiwi.machine.begin("kiwi", false).await.expect("a new person");
    assert_eq!(ada.words.split_whitespace().count(), 12);
    let link = kiwi.meet(&one).await;
    kiwi.machine.charter(&link, &[], &Default::default()).err().expect("there is no roster to move to yet");
    let roster = kiwi.machine.start(&link, "ada").await.expect("the fleet's first roster");
    assert_eq!(kiwi.give(&link).await, 2, "her device list and the roster's first change");
    let moved = kiwi.machine.charter(&link, &[], &Default::default()).expect("everyone the charter lists is in the roster");
    assert_eq!(moved.names_before["ada"], ada.person);
    let after = FleetDesignationSpec {
        roster: Some(roster.to_string()),
        names_before: moved.names_before.iter().map(|(name, id)| (name.clone(), id.to_string())).collect(),
        ..designation(&[&one, &two])
    };
    // The second home hears of the roster from the first, and takes a charter that names it then.
    for home in [&first, &second] {
        let taken = async || {
            let document = serde_json::json!({
                "apiVersion": "flotilla.work/v1",
                "kind": "FleetDesignation",
                "metadata": { "name": FLEET_DESIGNATION_NAME, "namespace": NAMESPACE },
                "spec": after,
            });
            let applied = home.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
            (!matches!(applied, CommandValue::Error { .. })).then_some(())
        };
        in_real_time("the charter taken", taken).await;
        home.wait_row("ada in the roster", "fleet_people", "name == \"ada\"", |_| true).await;
    }

    // She is herself at both homes, and the second trusts her device though nobody paired them.
    kiwi.tender.trust_key(&two, "second").await;
    let as_ada = person(&ada.person, "ada");
    for (home, instance, name) in [(&first, &one, "at-first"), (&second, &two, "at-second")] {
        kiwi.write(instance, name).await;
        assert_eq!(writer(home, name).await, as_ada);
    }

    // sam offers themselves, and ada adds them at the first home alone.
    let plum = Device::start(dir.path(), "plum").await;
    let sam = plum.machine.begin("plum", false).await.expect("another person");
    let offer = plum.machine.offer_person(&roster.to_string(), "sam").await.expect("an offer");
    let shown = offered(Packet::read(&offer.packet.text().expect("text")).expect("read")).expect("an offer");
    assert_eq!(shown.check, offer.check);
    let link = kiwi.meet(&one).await;
    kiwi.machine.add(&link, shown).await.expect("sam is added");
    kiwi.give(&link).await;
    // A second device of ada's, approved on the first.
    let mango = Device::start(dir.path(), "mango").await;
    let offer = mango.machine.offer_device(&ada.person.to_string(), "mango", false).await.expect("an offer");
    kiwi.machine.add_device(offer).await.expect("the device is hers");
    kiwi.give(&link).await;
    for device in [&plum, &mango] {
        device.tender.trust(&one, "first").await;
        device.tender.trust_key(&two, "second").await;
    }
    for (device, whose, called, name) in [(&plum, &sam.person, "sam", "sams"), (&mango, &ada.person, "ada", "adas")] {
        for (home, instance) in [(&first, &one), (&second, &two)] {
            let name = format!("{name}-at-{}", home.host_name());
            device.write(instance, &name).await;
            assert_eq!(writer(home, &name).await, person(whose, called));
        }
    }

    // A server she uses is her too, and keeps nothing it could sign with.
    let server = Device::start(dir.path(), "server").await;
    let offer = server.machine.offer_device(&ada.person.to_string(), "server", true).await.expect("an offer");
    kiwi.machine.add_device(offer).await.expect("the server is hers");
    kiwi.give(&link).await;
    server.tender.trust(&one, "first").await;
    server.write(&one, "from-the-server").await;
    assert_eq!(writer(&first, "from-the-server").await, as_ada);
    let there = server.meet(&one).await;
    assert!(!dir.path().join("server-state").join("device.key").exists());
    assert!(server.machine.remove(&there, "sam").await.expect_err("it approves nothing").contains("--server"));

    // Both are cut off at both homes at once.
    let link = kiwi.meet(&one).await;
    kiwi.machine.remove(&link, "sam").await.expect("sam is removed");
    kiwi.machine.remove_device("mango").await.expect("the device is removed");
    kiwi.give(&link).await;
    for device in [&plum, &mango] {
        for home in [&one, &two] {
            device.shut_out(home).await;
        }
    }
    kiwi.write(&two, "still-ada").await;

    // Renamed, she is one person in every record, those from before the move among them.
    let link = kiwi.meet(&one).await;
    kiwi.machine.rename(&link, "ada", "adele").await.expect("ada is renamed");
    kiwi.give(&link).await;
    second.wait_row("the new name", "fleet_people", "name == \"adele\"", |_| true).await;
    assert_eq!(writer(&second, "still-ada").await, person(&ada.person, "adele"));
    assert_eq!(writer(&first, "before-the-move").await, person(&"ada", "adele"));
}

// A home that has lost its people's file, with no other home to ask, knows nobody. It still lets in
// what its Tender trusts to give the people back, and nothing more, and then knows them again.
#[tokio::test(start_paused = true)]
async fn a_home_that_lost_its_people_has_them_back_from_a_persons_machine() {
    let home = TestDaemon::builder().tender(true).start().await;
    let one = home.account_tender().identity().await;
    let dir = tempfile::tempdir_in("/tmp").expect("the devices' directory");
    let kiwi = Device::start(dir.path(), "kiwi").await;
    pair(&home, &kiwi).await;
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, listing(&[&one], &[("ada", &kiwi)])).await;
    let ada = kiwi.machine.begin("kiwi", false).await.expect("a new person");
    let link = kiwi.meet(&one).await;
    let roster = kiwi.machine.start(&link, "ada").await.expect("the fleet's first roster").to_string();
    kiwi.give(&link).await;
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, FleetDesignationSpec { roster: Some(roster), ..designation(&[&one]) }).await;
    home.wait_row("ada in the roster", "fleet_people", "name == \"ada\"", |_| true).await;

    let state = home.config_dir();
    let stopped = home.stop().await;
    std::fs::remove_file(state.join("muster.sqlite")).expect("the file is lost");
    let home = stopped.start().await;
    let refused = async || {
        let door = kiwi.door(&one).await?;
        let _busy = rigging_process::busy::busy();
        SocketDaemon::connect(&door).await.err().filter(|refused| refused.contains("flotilla people sync"))
    };
    in_real_time("the refusal that says how to give the people back", refused).await;

    let link = kiwi.meet(&one).await;
    assert_eq!(kiwi.give(&link).await, 2);
    home.wait_row("ada in the roster again", "fleet_people", "name == \"ada\"", |_| true).await;
    kiwi.write(&one, "ada-again").await;
    assert_eq!(writer(&home, "ada-again").await, person(&ada.person, "ada"));
}

// After the move a charter goes on naming people as it did: what is sent to whoever holds a role
// reaches them, and a name nobody has is reported on the host, and taken for nobody.
#[tokio::test(start_paused = true)]
async fn a_moved_fleets_charters_name_people_and_a_name_nobody_has_is_reported() {
    let home = TestDaemon::builder().tender(true).start().await;
    let one = home.account_tender().identity().await;
    let dir = tempfile::tempdir_in("/tmp").expect("the devices' directory");
    let kiwi = Device::start(dir.path(), "kiwi").await;
    pair(&home, &kiwi).await;
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, listing(&[&one], &[("ada", &kiwi)])).await;
    kiwi.machine.begin("kiwi", false).await.expect("a new person");
    let link = kiwi.meet(&one).await;
    let roster = kiwi.machine.start(&link, "ada").await.expect("the fleet's first roster").to_string();
    // A home takes no charter that names a roster it doesn't hold, and says so.
    let unheard = "c".repeat(64);
    let document = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "FleetDesignation",
        "metadata": { "name": FLEET_DESIGNATION_NAME, "namespace": NAMESPACE },
        "spec": FleetDesignationSpec { roster: Some(unheard.clone()), ..designation(&[&one]) },
    });
    let early = home.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    let CommandValue::Error { message } = early else { panic!("the charter was taken before its roster: {early:?}") };
    assert!(message.contains(&unheard), "{message}");
    kiwi.give(&link).await;

    let mut project = home.get::<Project>(catalog::FLEET_PROJECT).await.expect("the fleet's project").spec;
    let held_by =
        |name: &str| flotilla_resources::RoleDefinition { principal: Some(format!("person:{name}").into()), ..Default::default() };
    project.role_definitions.insert("owner".into(), held_by("ada"));
    project.role_definitions.insert("gardener".into(), held_by("carol"));
    home.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, FleetDesignationSpec { roster: Some(roster), ..designation(&[&one]) }).await;

    fn reported(host: &ResourceObject<Host>) -> Option<&str> {
        let conditions = &host.status.as_ref()?.conditions;
        conditions.iter().find(|condition| condition.condition_type == "FleetPeople").map(|condition| condition.message.as_str())
    }
    let host = home.wait("the name reported", |host: &ResourceObject<Host>| reported(host).is_some()).await;
    let said = reported(&host).expect("reported");
    assert!(said.contains("`gardener`") && said.contains("nobody in this fleet is called `carol`") && !said.contains("ada"), "{said}");
}
