//! `flotilla store show` and `flotilla store log` over the store a stopped daemon left (#5081).

use std::collections::{BTreeMap, BTreeSet};

use flotilla_daemon::store_inspection::StoreInspection;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use serde_json::{json, Value};

use crate::unreadable_records::{decided, rewrite};

/// What a daemon under `dir` left, opened for reading alone.
fn inspection(dir: &std::path::Path) -> StoreInspection {
    let store = decided(dir).expect("the decided store");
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

// Behaviour: with no daemon, every record the daemon held is printed once, and a record named by its
// kind and name, or with its home, prints alone, its values under the names its kind declares. Its
// history begins with its creation, moves edge by edge from the state the last one reached, ends at
// the state the record is in, and says who wrote each entry and when. A name nothing is stored
// under is refused, saying what was looked for.
#[tokio::test(start_paused = true)]
async fn a_stopped_daemons_records_and_their_history_print_without_it() {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    let (dir, home) = (daemon.config_dir(), daemon.home().to_owned());
    let held: BTreeSet<_> = daemon.records().records.into_keys().collect();
    let stopped = daemon.stop().await;

    let mut store = inspection(&dir);
    let every = lines(|out| store.show(None, out));
    let printed: BTreeSet<_> =
        every.iter().map(|record| ["home", "kind", "name"].map(|field| text(record, field).to_owned()).into()).collect();
    assert_eq!(every.len(), printed.len(), "each record prints once");
    // The daemon may have written more as it stopped, and removes no record by then.
    assert!(printed.is_superset(&held), "not printed: {:?}", held.difference(&printed).collect::<Vec<_>>());

    let alone = show(&mut store, &format!("convoy/{convoy}"));
    let [record] = &alone[..] else { panic!("one convoy: {alone:?}") };
    assert_eq!((text(record, "kind"), text(record, "name"), text(record, "home")), ("Convoy", convoy.as_str(), home.as_str()));
    assert!(every.contains(record), "the same record prints alone as among them all");
    assert_eq!(show(&mut store, &format!("Convoy/{convoy}@{home}")), alone);
    assert!(record["value"]["work"].is_array() || record["value"].as_object().is_some_and(|value| value.values().any(Value::is_array)));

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
    rewrite(&dir, "UPDATE vessel SET priority = -1");
    let after = print(&mut inspection(&dir));
    let (mut vessels, mut others) = (0, 0);
    assert_eq!(before.keys().collect::<Vec<_>>(), after.keys().collect::<Vec<_>>());
    for (name, mut was) in before {
        if name.starts_with("Vessel/") {
            vessels += 1;
            was["value"]["priority"] = json!(-1);
        } else {
            others += 1;
        }
        assert_eq!(after[&name], was, "{name}");
    }
    assert!(vessels > 0 && others > 0);
    drop(stopped);
}
