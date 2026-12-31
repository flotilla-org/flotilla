//! What the tables say of themselves: the title and description of each, and the links it declares.
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use axum::{body::to_bytes, Router};
use flotilla_schema::Described;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::time::timeout;

use super::table_tests::{call, served};
use crate::{
    runtime::{decided_registry, install_empty_tables},
    server::tests::empty_daemon,
};

/// The router over a daemon that holds nothing and serves every table a running one does.
async fn every_table() -> (tempfile::TempDir, Router) {
    let (directory, daemon) = empty_daemon().await;
    install_empty_tables(&daemon);
    (directory, served(&daemon))
}

async fn read(router: &Router, path: &str) -> Value {
    let response = call(router, path, false).await;
    assert!(response.status().is_success(), "{path}: {}", response.status());
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 24).await.unwrap()).unwrap()
}

/// The rows a read of `path` carries.
async fn rows(router: &Router, path: &str) -> Vec<Value> {
    let response = call(router, path, false).await;
    assert!(response.status().is_success(), "{path}: {}", response.status());
    let body = to_bytes(response.into_body(), 1 << 24).await.unwrap();
    let messages = serde_json::Deserializer::from_slice(&body).into_iter::<Value>().map(Result::unwrap);
    messages.flat_map(|message| message["rows"].as_array().cloned().unwrap_or_default()).collect()
}

/// Every table `listed` names, by name, as its own description gives it.
async fn described(router: &Router, listed: &Value) -> BTreeMap<String, Value> {
    let mut described = BTreeMap::new();
    for table in listed["tables"].as_array().unwrap() {
        let schema = read(router, table["link"].as_str().unwrap()).await;
        assert!(described.insert(table["name"].as_str().unwrap().to_owned(), schema).is_none(), "{table} is listed twice");
    }
    described
}

fn field<'a>(schema: &'a Value, name: &str) -> Option<&'a Value> {
    schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == name)
}

/// What a field holds, as a condition compares it: an address is its text.
fn holds(field: &Value) -> &str {
    match field["type"].as_str().unwrap() {
        "address" => "string",
        other => other,
    }
}

fn roles(field: &Value) -> impl Iterator<Item = &str> {
    field["roles"].as_array().into_iter().flatten().filter_map(Value::as_str)
}

// Behaviour (#577): the listing has an entry for each table its kinds name, itself among them, that
// says what the table's own description says; and the table of the tables has those entries as rows.
#[tokio::test(start_paused = true)]
async fn the_listing_and_the_table_of_the_tables_say_what_each_table_says_of_itself() {
    let (_directory, router) = every_table().await;
    let listed = read(&router, "/tables").await;
    let entries = listed["tables"].as_array().unwrap();
    let of_kinds: Vec<_> = (listed["kinds"].as_array().unwrap().iter())
        .flat_map(|kind| kind["tables"].as_array().unwrap().iter().map(|name| (name.clone(), kind["kind"].clone())))
        .collect();
    assert_eq!(entries.iter().map(|entry| (entry["name"].clone(), entry["kind"].clone())).collect::<Vec<_>>(), of_kinds);
    for (table, kind) in [("tables", "Table"), ("inbox", "InboxRow"), ("host", "Host")] {
        assert!(of_kinds.contains(&(json!(table), json!(kind))), "{table} of {kind}");
    }
    let described = described(&router, &listed).await;
    for entry in entries {
        let schema = &described[entry["name"].as_str().unwrap()];
        for member in ["title", "description", "foreignKeys"] {
            assert_eq!(entry.get(member), schema.get(member), "{member} of {}", entry["name"]);
        }
    }

    let schema = &described["tables"];
    assert_eq!(schema["primaryKey"], json!(["name"]));
    assert!(roles(field(schema, "title").unwrap()).any(|role| role == "caption"));
    assert_eq!(field(schema, "foreignKeys").unwrap()["type"], "array");
    assert!(schema["fields"].as_array().unwrap().iter().all(|field| field["title"].is_string()));

    let mut listed_rows = rows(&router, "/tables/tables/rows?limit=1000").await;
    let mut entries = entries.clone();
    for row in listed_rows.iter_mut().chain(&mut entries) {
        row.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    }
    let by_name = |rows: Vec<Value>| rows.into_iter().map(|row| (row["name"].to_string(), row)).collect::<BTreeMap<_, _>>();
    assert_eq!(by_name(listed_rows), by_name(entries));
    let found = rows(&router, "/tables/tables/rows?where=title%3D%3D%22Hosts%22").await;
    assert_eq!(found.iter().map(|row| &row["name"]).collect::<Vec<_>>(), ["host"]);

    // A watch of it stays open, though nothing changes it.
    let mut watched = call(&router, "/tables/tables/rows?watch=true", false).await.into_body().into_data_stream();
    let mut said = Vec::new();
    while !String::from_utf8_lossy(&said).contains("synced") {
        said.extend_from_slice(&watched.next().await.expect("the watch opens").unwrap());
    }
    assert!(!matches!(timeout(Duration::from_secs(1), watched.next()).await, Ok(None)), "the watch ended");
}

// Behaviour (#577): the main table of every kind says in its own words what it is called and
// holds, and no two tables are called the same.
#[tokio::test(start_paused = true)]
async fn every_main_table_declares_a_title_and_a_description() {
    let (_directory, router) = every_table().await;
    let listed = read(&router, "/tables").await;
    let described = described(&router, &listed).await;
    // A mark declares both, and a table with no parent has a description by no other way.
    let main = |name: &str| {
        !name.ends_with(".log")
            && !name.contains("_row_")
            && !decided_registry().unwrap().iter().any(|set| set.tables[1..].iter().any(|table| table.name == name))
    };
    let silent: Vec<_> =
        (described.iter()).filter(|(name, schema)| main(name) && schema.get("description").is_none()).map(|(name, _)| name).collect();
    assert_eq!(silent, Vec::<&String>::new());
    let mut titles = BTreeSet::new();
    for (name, schema) in &described {
        assert!(titles.insert(schema["title"].as_str().unwrap()), "{name} is called {} as another table is", schema["title"]);
    }
}

// Behaviour (#577): each link a table declares names a table served here, by fields that can be
// asked for by value and that hold what the linking fields do. Every link declared is served.
#[tokio::test(start_paused = true)]
async fn every_declared_link_names_a_served_table_by_fields_that_hold_its_values() {
    let (_directory, router) = every_table().await;
    let listed = read(&router, "/tables").await;
    let described = described(&router, &listed).await;
    let mut wrong = Vec::new();
    for (name, schema) in &described {
        for link in schema["foreignKeys"].as_array().unwrap() {
            let reference = &link["reference"];
            let Some(target) = described.get(reference["resource"].as_str().unwrap()) else {
                wrong.push(format!("{name}: {link} names no table"));
                continue;
            };
            let (own, theirs) = (link["fields"].as_array().unwrap(), reference["fields"].as_array().unwrap());
            assert!(!own.is_empty() && own.len() == theirs.len(), "{name}: {link}");
            for (own, theirs) in own.iter().zip(theirs) {
                let (Some(own), Some(theirs)) = (field(schema, own.as_str().unwrap()), field(target, theirs.as_str().unwrap())) else {
                    wrong.push(format!("{name}: {link} names no field"));
                    continue;
                };
                if holds(own) != holds(theirs) {
                    wrong.push(format!("{name}: {link} joins {own} to {theirs}"));
                }
                if !theirs["whereOperators"].as_array().is_some_and(|operators| operators.contains(&json!("=="))) {
                    wrong.push(format!("{name}: {link} asks for {theirs}"));
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());

    for table in decided_registry().unwrap().iter().flat_map(|set| &set.tables) {
        for mark in &table.described {
            let Described::Link { table: target, fields } = mark else { continue };
            let own: Vec<_> = fields.iter().map(|(own, _)| own).collect();
            let served = described[&table.name]["foreignKeys"].as_array().unwrap().iter();
            assert!(
                served.clone().any(|link| link["fields"] == json!(own) && link["reference"]["resource"] == *target),
                "{}: {mark:?}",
                table.name
            );
        }
    }
}

// Behaviour (#577): a record's own name captions it where its table says nothing, but not where the
// table holds subjects: a surface takes a subject's caption from whichever of its tables has one.
#[tokio::test(start_paused = true)]
async fn a_records_name_captions_it_unless_it_is_a_subject() {
    let (_directory, router) = every_table().await;
    for (table, captions) in [
        ("host", vec!["resource.name"]),
        ("person", vec!["resource.name"]),
        ("convoy", vec!["named"]),
        ("change_request", vec![]),
        ("message", vec![]),
        ("host_units", vec![]),
        ("host.log", vec![]),
    ] {
        let schema = read(&router, &format!("/tables/{table}")).await;
        let captioned: Vec<_> = (schema["fields"].as_array().unwrap().iter())
            .filter(|field| roles(field).any(|role| role == "caption"))
            .map(|field| field["name"].as_str().unwrap())
            .collect();
        assert_eq!(captioned, captions, "{table}");
    }
}

// Behaviour (#5997): the listing and the table of the tables are read where the runtime has one
// thread for blocking work: a read holds it and waits for no other.
#[test]
fn the_tables_are_listed_on_one_blocking_thread() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(1).enable_all().build().unwrap();
    runtime.block_on(async {
        let (_directory, router) = every_table().await;
        let read = async { (read(&router, "/tables").await, rows(&router, "/tables/tables/rows?limit=1000").await) };
        let (listed, rows) = timeout(Duration::from_secs(60), read).await.expect("neither waits for a second thread");
        assert_eq!(listed["tables"].as_array().unwrap().len(), rows.len());
    });
}
