//! `flotilla store show` and `flotilla store log` over the store a stopped daemon left (#5081).

use std::collections::{BTreeMap, BTreeSet};

use flotilla_daemon::store_inspection::StoreInspection;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_resources::WorkflowTemplate;
use serde_json::{json, Value};

use crate::later_build::{later_build, store_file, Cell};

/// What a daemon under `dir` left, opened for reading alone.
fn inspection(dir: &std::path::Path) -> StoreInspection {
    let store = store_file(dir).expect("the engine's store");
    StoreInspection::open(store.parent().expect("its state directory")).expect("the store opens")
}

fn lines(print: impl FnOnce(&mut Vec<u8>) -> Result<(), String>) -> Vec<Value> {
    let mut printed = Vec::new();
    print(&mut printed).expect("prints");
    String::from_utf8(printed).expect("UTF-8").lines().map(|line| serde_json::from_str(line).expect("one JSON value a line")).collect()
}

fn show(store: &mut StoreInspection, record: &str) -> Vec<Value> {
    lines(|out| store.show(Some(&record.parse().expect("a record's name")), out))
}

fn log(store: &mut StoreInspection, record: &str) -> Vec<Value> {
    lines(|out| store.log(&record.parse().expect("a record's name"), out))
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

// Behaviour: with no daemon, every record the daemon held as it ended is printed once, and a record
// named by its kind and name, or with its home, prints alone, its values under the names its kind
// declares. Its history begins with its creation, moves edge by edge from the state the last one
// reached, ends at the state the record is in, and says who wrote each entry and when. The history
// of a removed record ends with its removal. A name nothing is stored under is refused, saying what
// was looked for.
#[tokio::test(start_paused = true)]
async fn a_stopped_daemons_records_and_their_history_print_without_it() {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    let (dir, home) = (daemon.config_dir(), daemon.home().to_owned());
    let held: BTreeSet<_> = daemon.records().records.into_keys().map(|(home, kind, name)| [home, kind, name]).collect();
    let stopped = daemon.stop().await;

    let mut store = inspection(&dir);
    let every = lines(|out| store.show(None, out));
    let printed: BTreeSet<_> = every.iter().map(|record| ["home", "kind", "name"].map(|field| text(record, field).to_owned())).collect();
    assert_eq!(every.len(), printed.len(), "each record prints once");
    // The daemon works on until it has stopped, so it may have written more, and removed a record
    // nothing needs any more. The log it left says which: a record lost has no removal there.
    let lost: Vec<_> = held
        .difference(&printed)
        .filter(|[home, kind, name]| {
            let history = log(&mut store, &format!("{kind}/{name}@{home}"));
            text(history.last().expect("an entry"), "what") != "delete"
        })
        .collect();
    assert!(lost.is_empty(), "neither printed nor removed: {lost:?}");

    let alone = show(&mut store, &format!("convoy/{convoy}"));
    let [record] = &alone[..] else { panic!("one convoy: {alone:?}") };
    assert_eq!((text(record, "kind"), text(record, "name"), text(record, "home")), ("Convoy", convoy.as_str(), home.as_str()));
    assert!(every.contains(record), "the same record prints alone as among them all");
    assert_eq!(show(&mut store, &format!("Convoy/{convoy}@{home}")), alone);
    let seats: Vec<_> = record["value"]["seats"].as_array().expect("its seats").iter().map(|seat| text(seat, "role")).collect();
    assert_eq!(seats, ["coder"], "a table's rows print in the record under the field that holds them");
    let promises = record["value"]["promises"].as_array().expect("its promises");
    let submitted: Vec<_> = promises.iter().map(|promise| promise["submissions"].as_array().map(Vec::len)).collect();
    assert_eq!(submitted, [Some(1); 3], "each promise with its own submissions, not every promise's");

    let history = log(&mut store, &format!("convoy/{convoy}"));
    assert_eq!(text(&history[0], "what"), "create");
    assert!(history.windows(2).all(|pair| pair[0]["position"].as_u64() < pair[1]["position"].as_u64()), "oldest first");
    let edges: Vec<_> = history.iter().filter(|entry| entry.get("edge").is_some()).collect();
    assert!(edges.windows(2).all(|pair| pair[0]["to"] == pair[1]["from"]), "each edge leaves the state the last reached");
    assert_eq!(edges.last().map(|edge| text(edge, "to")), Some("Retired"));
    assert_eq!(record["value"]["state"], json!("Retired"));
    assert!(history.iter().all(|entry| !text(&entry["why"], "writer").is_empty() && !text(&entry["why"], "at").is_empty()));
    assert_eq!(history.last().expect("an entry")["position"], record["position"], "the record is as its last entry left it");
    assert_eq!(history.last().expect("an entry")["why"], record["why"]);

    let refused = store.show(Some(&"convoy/none".parse().expect("a name")), &mut Vec::new()).expect_err("nothing is there");
    assert!(refused.contains("Convoy") && refused.contains("none"), "{refused}");
    let refused = store.log(&"boat/none".parse().expect("a name"), &mut Vec::new()).expect_err("no such kind");
    assert!(refused.contains("boat") && refused.contains("TerminalSession"), "{refused}");
    drop(store);
    drop(stopped);
}

// Behaviour: more records and a longer history than one read takes print whole, each once.
#[tokio::test(start_paused = true)]
async fn records_and_a_history_longer_than_a_page_print_whole() {
    const MANY: u32 = 600;
    let daemon = TestDaemon::builder().start().await;
    for at in 0..MANY {
        daemon.apply::<WorkflowTemplate>("often", CrewMix::LongRunner.workflow(at + 1)).await;
        daemon.apply::<WorkflowTemplate>(&format!("one-{at}"), CrewMix::Coder.workflow(1)).await;
    }
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let mut store = inspection(&dir);
    let every = lines(|out| store.show(None, out));
    let names: Vec<_> = every.iter().map(|record| text(record, "name")).filter(|name| name.starts_with("one-")).collect();
    assert_eq!((names.len(), names.iter().collect::<BTreeSet<_>>().len()), (MANY as usize, MANY as usize));
    let history = log(&mut store, "WorkflowTemplate/often");
    assert_eq!(history.len(), MANY as usize, "one entry an apply");
    assert!(history.windows(2).all(|pair| pair[0]["position"].as_u64() < pair[1]["position"].as_u64()), "each once, oldest first");
    drop(stopped);
}

// Behaviour (#5339): a record this build cannot decode prints like any other, what it does not know
// as it is stored, and the others print as they did.
#[tokio::test(start_paused = true)]
async fn a_record_this_build_cannot_decode_prints_as_it_is_stored() {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let print = |store: &mut StoreInspection| -> BTreeMap<String, Value> {
        lines(|out| store.show(None, out))
            .into_iter()
            .map(|record| (format!("{}/{}@{}", text(&record, "kind"), text(&record, "name"), text(&record, "home")), record))
            .collect()
    };
    let before = print(&mut inspection(&dir));
    // No build writes a priority below 0.
    let mut build = later_build(&dir);
    for vessel in build.records("vessel") {
        build.write("vessel", &vessel, &[("priority", Cell::Int(-1))]);
    }
    drop(build);
    let after = print(&mut inspection(&dir));
    let (mut vessels, mut others) = (0, 0);
    assert_eq!(before.keys().collect::<Vec<_>>(), after.keys().collect::<Vec<_>>());
    for (name, mut was) in before {
        if name.starts_with("Vessel/") {
            vessels += 1;
            was["value"]["priority"] = json!(-1);
            for written in ["position", "why"] {
                was[written] = after[&name][written].clone();
            }
        } else {
            others += 1;
        }
        assert_eq!(after[&name], was, "{name}");
    }
    assert!(vessels > 0 && others > 0);
    drop(stopped);
}
