//! `flotilla people` run as a person runs it, on machines of their own, against a home.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use flotilla_daemon_testkit::{daemon::TestDaemon, tender::TestTender};
use flotilla_resources::{FleetDesignation, FleetPerson, FLEET_DESIGNATION_NAME};
use serde_json::Value;

/// Someone's machine: its Tender, and the directories the command keeps things in.
struct Machine {
    root: PathBuf,
    tender: TestTender,
}

impl Machine {
    /// A machine called `name` under `dir`, whose Tender and `home`'s trust each other.
    async fn start(dir: &Path, name: &str, home: &TestDaemon) -> Self {
        let root = dir.join(name);
        std::fs::create_dir_all(&root).expect("the machine's directory");
        let tender = TestTender::start(&root);
        tender.trust(&home.account_tender().identity().await, "home").await;
        Self { root, tender }
    }

    async fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla-people"));
        command.arg("--socket").arg(self.root.join("no-flotillad"));
        command.arg("--config-dir").arg(self.root.join("flotilla")).arg("--state-dir").arg(self.root.join("flotilla")).args(args);
        let profile = std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile));
        command.env_clear().env("HOME", &self.root).env("TENDER_ROOT", &self.root).envs(profile);
        // Tender relays the command's connections in real time: the runtime waits on it as its own work.
        let run = move || command.output().expect("flotilla-people runs");
        tokio::task::spawn_blocking(run).await.expect("the command")
    }

    /// What `args` prints as JSON, having succeeded.
    async fn json(&self, args: &[&str]) -> Value {
        let Output { status, stdout, stderr } = self.run(&[&["--json"], args].concat()).await;
        assert!(status.success(), "{args:?}: {}", String::from_utf8_lossy(&stderr));
        serde_json::from_slice(&stdout).unwrap_or_else(|error| panic!("{args:?}: {error}: {}", String::from_utf8_lossy(&stdout)))
    }

    async fn refused(&self, args: &[&str]) -> String {
        let Output { status, stderr, .. } = self.run(args).await;
        assert!(!status.success(), "{args:?} was not refused");
        String::from_utf8_lossy(&stderr).into_owned()
    }

    /// Waits until the command says it reaches the fleet.
    async fn reaches(&self) {
        for _ in 0..300 {
            if self.run(&["list"]).await.status.success() {
                return;
            }
            let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
        }
        panic!("the machine never reached the fleet: {}", self.refused(&["list"]).await);
    }
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_else(|| panic!("no {field} in {value}"))
}

// Two people the charter lists move their fleet with the commands alone. The charter's lines are
// printed once both are in the roster under the charter's names; an offer is taken only with the
// number the other machine shows; and what is listed is who is in the fleet.
#[tokio::test(start_paused = true)]
async fn a_fleet_moves_with_the_commands_alone() {
    let home = TestDaemon::builder().tender(true).start().await;
    let dir = tempfile::tempdir_in("/tmp").expect("the machines' directory");
    let (kiwi, plum) = (Machine::start(dir.path(), "kiwi", &home).await, Machine::start(dir.path(), "plum", &home).await);
    let mut designation = home.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the designation").spec;
    designation.homes = vec![home.account_tender().identity().await.fingerprint.0];
    for (name, machine) in [("Ada", &kiwi), ("sam", &plum)] {
        let instance = machine.tender.identity().await;
        home.account_tender().trust_key(&instance, name).await;
        designation.people.push(FleetPerson { name: name.into(), instances: vec![instance.fingerprint.0] });
    }
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
    kiwi.reaches().await;
    plum.reaches().await;
    assert!(kiwi.refused(&["start", "--name", "ada"]).await.contains("flotilla people begin"));

    let ada = kiwi.json(&["begin", "--label", "kiwi"]).await;
    assert_eq!(text(&ada, "words").split_whitespace().count(), 12);
    let again = kiwi.refused(&["begin"]).await;
    assert!(again.contains(text(&ada, "person")), "{again}");
    let sam = plum.json(&["begin", "--label", "plum"]).await;
    kiwi.json(&["start", "--name", "ada"]).await;
    let listed = kiwi.json(&["list"]).await;
    let roster = text(&listed, "roster");
    let missing = kiwi.refused(&["move"]).await;
    assert!(missing.contains("sam") && missing.contains("--called Ada="), "{missing}");

    let offer = plum.json(&["offer", roster, "--name", "sam"]).await;
    let (packet, check) = (text(&offer, "offer"), text(&offer, "check"));
    let unsaid = kiwi.refused(&["add", packet]).await;
    assert!(unsaid.contains("--check") && unsaid.contains("sam"), "{unsaid}");
    let wrong = "0000 ".repeat(6);
    assert!(kiwi.refused(&["add", packet, "--check", &wrong]).await.contains("nothing was added"));
    kiwi.json(&["add", packet, "--check", check]).await;

    let moved = kiwi.json(&["move", "--called", "Ada=ada"]).await;
    let names = &moved["names_before"];
    assert_eq!((text(&moved, "roster"), &names["Ada"], &names["sam"]), (roster, &ada["person"], &sam["person"]));
    let mut designation = home.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the designation").spec;
    designation.people = Vec::new();
    designation.roster = Some(roster.to_owned());
    designation.names_before = serde_json::from_value(moved["names_before"].clone()).expect("names");
    home.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
    home.wait_row("sam in the roster", "fleet_people", "name == \"sam\"", |_| true).await;

    let listed = plum.json(&["list"]).await;
    let people: Vec<_> = listed["people"].as_array().expect("people").iter().map(|person| (text(person, "name"), &person["id"])).collect();
    assert_eq!((people, &listed["moved"]), (vec![("ada", &ada["person"]), ("sam", &sam["person"])], &Value::Bool(true)));
    kiwi.json(&["remove", "sam"]).await;
    let listed = kiwi.json(&["list"]).await;
    assert_eq!(listed["people"].as_array().map(Vec::len), Some(1), "{listed}");

    // A machine whose records are gone has them back from the fleet, and does not become somebody new.
    // Without its key too, it says whose it was.
    std::fs::remove_file(kiwi.root.join("flotilla/muster.sqlite")).expect("the records are lost");
    assert!(kiwi.refused(&["begin"]).await.contains("already a device"));
    std::fs::remove_file(kiwi.root.join("flotilla/device.key")).expect("the key is lost");
    let refused = kiwi.refused(&["begin"]).await;
    assert!(refused.contains("--anew") && refused.contains(text(&ada, "person")), "{refused}");
    let anew = kiwi.json(&["begin", "--anew"]).await;
    assert_ne!(anew["person"], ada["person"]);
}
