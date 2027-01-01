//! The MCP server over a service that declares its verb with `rigging-verbs-serve` alone.
use std::collections::BTreeSet;

use async_trait::async_trait;
use rigging_mcp::{About, Plain, Rules, Server, tables::Help};
use rigging_verbs::wire::{Invocation, Invoked};
use rigging_verbs_serve::{
    Address, Call, Catalog, Columns, Failure, Kind, NativeVerb, Presentation, Row, Service, SubjectTables, Verb, VerbRegistry,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

struct Harbour;

impl Service for Harbour {
    type Caller = ();
    type Terms = ();
    type Address = Address;

    fn address(text: &str) -> Result<Address, String> {
        text.parse().map_err(|error: rigging_address::Error| error.to_string())
    }

    fn kind(address: &Address) -> Kind<'_> {
        address.kind()
    }
}

struct Boats;

impl SubjectTables for Boats {
    fn columns(&self, _: Kind<'static>) -> Option<Columns> {
        Some(Columns { table: "boats".into(), columns: BTreeSet::from(["state".into()]), listed: BTreeSet::new() })
    }

    fn check_pick(&self, _: Kind<'static>, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Verb, Deserialize)]
#[verb(name = "boat.moor", subject = "boat", effect = "write", service = Harbour)]
struct Moor {
    berth: i64,
}

struct Mooring;

#[async_trait]
impl NativeVerb for Mooring {
    type Params = Moor;

    async fn run(&self, call: Call<'_, Harbour>, params: &Moor) -> Result<Option<Value>, Failure> {
        Ok(Some(json!(format!("{} at {}", call.subjects[0].address.name(), params.berth))))
    }
}

/// The harbour's verbs and its one table, of a boat adrift and a boat moored.
struct Served(Catalog<Harbour>);

fn state(boat: &str) -> Row {
    Row::from([("address".into(), json!(boat)), ("state".into(), json!(if boat == "boat:ada" { "adrift" } else { "moored" }))])
}

#[async_trait]
impl rigging_mcp::Service for Served {
    type Call = ();

    fn about(&self) -> About {
        let tables = Help { description: "Read the harbour's tables.".into(), conditions: "`state == \"adrift\"`".into() };
        About { name: "harbour".into(), title: "Harbour".into(), version: "1".into(), instructions: String::new(), tables: Some(tables) }
    }

    fn rules(&self) -> &dyn Rules {
        &Plain
    }

    async fn begin(&self, _: &Map<String, Value>) -> Result<(), String> {
        Ok(())
    }

    async fn listing(&self) -> Result<Value, String> {
        let listed = self.0.entries().map(|entry| {
            let mut row = entry.row();
            row.insert("params".into(), entry.param_rows().map(|param| json!(param)).collect());
            row
        });
        Ok(json!({"verbs": listed.collect::<Vec<_>>()}))
    }

    async fn invoke(&self, verb: &str, request: &Invocation, _: &()) -> Result<Invoked, String> {
        let entry = self.0.callable(verb).map_err(|refusal| refusal.to_string())?;
        let addresses = entry.addresses(request).map_err(|refusal| refusal.to_string())?;
        let params = entry.params(request.params.clone()).map_err(|refusal| refusal.to_string())?;
        let mut outcomes = Vec::new();
        for address in &addresses {
            match entry.subject(address, state(address.as_str())) {
                Ok(subject) => outcomes.extend(entry.run(&(), &[subject], &request.invocation, &params).await),
                Err(outcome) => outcomes.push(*outcome),
            }
        }
        Ok(Invoked { invocation: request.invocation.clone(), outcomes, renamed: Vec::new() })
    }

    async fn read(&self, path: &str) -> Result<Vec<Value>, String> {
        assert_eq!(path, "/tables/boats/rows?limit=50");
        let rows = ["boat:ada", "boat:bea"].map(state);
        Ok(vec![
            json!({"type": "rows", "rows": rows, "sequence": 1, "partial": false, "cursor": null}),
            json!({"type": "synced", "sequence": 1}),
        ])
    }
}

// Behaviour: a service declaring one verb on its own kind has it as a tool beside `table_read`; a
// call runs it with the caller's typed parameters, one whose `when` fails or whose parameters do not
// fit answers with an error saying so, and a table's rows give the addresses the verb takes.
#[tokio::test]
async fn any_services_verbs_and_tables_are_tools() {
    let mut registry = VerbRegistry::new();
    registry.register(Mooring).unwrap();
    registry.present([Presentation { when: vec![".state != moored".into()], ..Presentation::new("boat.moor") }]).unwrap();
    let server = Server::new(Served(Catalog::new(registry, &Boats).0));
    let request = async |method: &str, params: Value| {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        server.answer(&line).await.expect("answered")["result"].clone()
    };
    let listed = request("tools/list", json!({})).await;
    let names = listed["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(names, ["boat_moor", "table_read"]);

    let read = request("tools/call", json!({"name": "table_read", "arguments": {"table": "boats"}})).await;
    let rows = read["structuredContent"]["rows"].as_array().unwrap().clone();
    let mut said = Vec::new();
    for row in &rows {
        let call = json!({"name": "boat_moor", "arguments": {"subject": row["address"], "berth": 3}});
        let answer = request("tools/call", call).await;
        said.push((answer["isError"].as_bool().unwrap(), answer["content"][0]["text"].as_str().unwrap().to_owned()));
    }
    assert_eq!(said, [(false, "ada at 3".to_owned()), (true, "boat:bea: not applicable: `.state != moored` does not hold".to_owned())]);
    let refused = request("tools/call", json!({"name": "boat_moor", "arguments": {"subject": "boat:ada", "berth": "3"}})).await;
    assert_eq!(refused["isError"], true);
}
