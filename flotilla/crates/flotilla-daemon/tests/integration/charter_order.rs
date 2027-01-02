//! The order a charter's revision is applied in: a document after those it is refused without,
//! whatever their files are called. Read as `flotilla manifest status` reads it.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_protocol::{CommandAction, CommandValue, ManifestResolution};
use flotilla_resources::{DocumentPhase, ManifestRootStatus, FLEET_DESIGNATION_NAME};
use serde_json::{json, Value};

use super::charter_git_credential::{host_id, wait_status};

fn document(kind: &str, name: &str, spec: Value) -> String {
    json!({"apiVersion": "flotilla.work/v1", "kind": kind, "metadata": {"name": name, "namespace": NAMESPACE}, "spec": spec}).to_string()
}

fn project(name: &str, parent: Option<&str>) -> String {
    document("Project", name, json!({"display_name": name, "parent": parent}))
}

/// A daemon with no designation, as a new fleet's is, that then starts with `files` as its charter.
async fn start(charter: &tempfile::TempDir, files: &[(&str, String)]) -> TestDaemon {
    for (name, contents) in files {
        std::fs::write(charter.path().join(name), contents).expect("document");
    }
    let daemon = TestDaemon::builder().start().await;
    let removed = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "FleetDesignation".into(),
        name: FLEET_DESIGNATION_NAME.into(),
        replica_origin: None,
    };
    let removed = daemon.execute(removed).await;
    assert!(!matches!(removed, CommandValue::Error { .. }), "{removed:?}");
    let host = host_id(&daemon).await;
    let config = daemon.config_dir().join("daemon.toml");
    let stopped = daemon.stop().await;
    let directory = charter.path().display();
    let mut settings = std::fs::read_to_string(&config).expect("daemon.toml").parse::<toml::Table>().expect("TOML");
    let manifests = format!(
        "dir = \"{directory}/cache\"\nsource = \"charter\"\nreconciler_root = \"{host}\"\n\
         [binding]\nkind = \"local_directory\"\ndirectory = \"{directory}\"\n"
    );
    settings.insert("manifests".into(), manifests.parse::<toml::Table>().expect("TOML").into());
    std::fs::write(&config, toml::to_string(&settings).expect("TOML")).expect("daemon.toml");
    stopped.start().await
}

/// Each document's name, its phase and why, by file name.
fn told(status: &ManifestRootStatus) -> Vec<(&str, DocumentPhase, &str)> {
    status.documents.iter().map(|(key, state)| (key.name.as_str(), state.phase, state.reason.as_deref().unwrap_or_default())).collect()
}

// Behaviour: a charter's first read applies its designation after the Project it names, and a
// Project after its parent, though their files come in the other order: nothing is refused meanwhile.
#[tokio::test(start_paused = true)]
async fn a_first_revision_is_applied_in_the_order_its_documents_need() {
    let charter = tempfile::tempdir().expect("charter");
    let designation = json!({"fleet": "lab", "project": "root", "homes": ["a".repeat(64)]});
    let files = [
        ("a.json", document("FleetDesignation", FLEET_DESIGNATION_NAME, designation)),
        ("b.json", project("leaf", Some("branch"))),
        ("c.json", project("branch", Some("root"))),
        ("d.json", project("root", None)),
    ];
    let daemon = start(&charter, &files).await;
    let first = wait_status(&daemon, "a first pass", |status| !status.documents.is_empty()).await;
    let applied = |name| (name, DocumentPhase::Applied, "");
    assert_eq!(told(&first), ["fleet", "leaf", "branch", "root"].map(applied));
    assert!(first.stalled.is_none() && first.source_error.is_none(), "{first:?}");
}

// Behaviour: a document whose reference nothing declares is refused for that, and two that
// refer to each other are refused and each names the other. Neither holds up the rest, and they
// apply once the charter is mended.
#[tokio::test(start_paused = true)]
async fn a_reference_that_cannot_be_met_is_refused_and_says_so() {
    let charter = tempfile::tempdir().expect("charter");
    let files = [
        ("a.json", project("above", Some("one"))),
        ("b.json", project("one", Some("two"))),
        ("c.json", project("two", Some("one"))),
        ("d.json", project("orphan", Some("nowhere"))),
        ("e.json", project("sound", None)),
    ];
    let daemon = start(&charter, &files).await;
    let first = wait_status(&daemon, "a first pass", |status| !status.documents.is_empty()).await;
    let told = told(&first);
    assert!(told[..4].iter().all(|(_, phase, _)| *phase == DocumentPhase::Refused), "{told:?}");
    assert!(told[0].2.ends_with("Project `above` parent `one` is not declared"), "{told:?}");
    for (place, (own, other)) in [(1, ("one", "two")), (2, ("two", "one"))] {
        let expected = format!("Project/{NAMESPACE}/{own} and Project/{NAMESPACE}/{other} refer to each other");
        assert!(told[place].2.starts_with(&expected), "{told:?}");
    }
    assert!(told[3].2.ends_with("Project `orphan` parent `nowhere` is not declared"), "{told:?}");
    assert_eq!(told[4], ("sound", DocumentPhase::Applied, ""));

    std::fs::write(charter.path().join("c.json"), project("two", None)).expect("mended");
    std::fs::write(charter.path().join("d.json"), project("orphan", Some("sound"))).expect("mended");
    let applied = |status: &ManifestRootStatus| status.documents.values().all(|state| state.phase == DocumentPhase::Applied);
    wait_status(&daemon, "applied", applied).await;

    // Adopting one of a circle puts its live spec, which has no parent, in its file.
    std::fs::write(charter.path().join("c.json"), project("two", Some("one"))).expect("a circle again");
    wait_status(&daemon, "refused", |status| self::told(status).iter().filter(|told| told.1 == DocumentPhase::Refused).count() == 2).await;
    let adopt = CommandAction::ResourceManifestResolve {
        namespace: NAMESPACE.into(),
        kind: "Project".into(),
        name: "two".into(),
        resolution: ManifestResolution::Adopt,
    };
    let adopted = daemon.execute(adopt).await;
    assert!(!matches!(adopted, CommandValue::Error { .. }), "{adopted:?}");
    wait_status(&daemon, "adopted", applied).await;
}
