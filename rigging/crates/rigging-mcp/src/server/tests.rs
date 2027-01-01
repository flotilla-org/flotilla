use std::sync::Mutex;

use async_trait::async_trait;
use rigging_verbs::wire::{Invocation, Invoked, Outcome};

use super::*;
use crate::{Plain, Rules, tables::Help};

/// Stands in for a service: answers one listing and records each invocation.
struct Harbour {
    listing: Value,
    invoked: Mutex<Vec<(String, Invocation)>>,
}

#[async_trait]
impl Service for Harbour {
    type Call = ();

    fn about(&self) -> About {
        let tables = Help { description: "Read the harbour's tables.".into(), conditions: "`berth > 3`".into() };
        About {
            name: "harbour-mcp".into(),
            title: "Harbour".into(),
            version: "1".into(),
            instructions: "Moor boats.".into(),
            tables: Some(tables),
        }
    }

    fn rules(&self) -> &dyn Rules {
        &Plain
    }

    async fn begin(&self, _: &Map<String, Value>) -> Result<(), String> {
        Ok(())
    }

    async fn listing(&self) -> Result<Value, String> {
        Ok(self.listing.clone())
    }

    async fn invoke(&self, verb: &str, invocation: &Invocation, _: &()) -> Result<Invoked, String> {
        self.invoked.lock().unwrap().push((verb.to_owned(), invocation.clone()));
        Ok(Invoked {
            invocation: invocation.invocation.clone(),
            outcomes: vec![Outcome::done(invocation.subjects[0].clone(), None)],
            renamed: Vec::new(),
        })
    }

    async fn read(&self, path: &str) -> Result<Vec<Value>, String> {
        Err(format!("no table is read here: {path}"))
    }
}

fn server() -> Server<Harbour> {
    let listing =
        json!({"verbs": [{"name": "convoy.look", "subject": "convoy", "effect": "read", "picks": "one", "crew": [], "params": []}]});
    Server::new(Harbour { listing, invoked: Mutex::default() })
}

// Behaviour: over MCP's stdio framing (one JSON-RPC message a line) the server answers each
// request once, on a line of its own, and nothing for a notification or a blank line. A line that
// is not a JSON object, a request with no method, and an unknown method are JSON-RPC errors, and
// the session goes on after each. Answers come in any order, so they are matched by id.
#[tokio::test]
async fn stdio_answers_each_request_on_its_own_line() {
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "",
        "not json",
        "[1]",
        r#"{"jsonrpc":"2.0","id":"x"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"convoy_look","arguments":{"subject":"convoy:a"}}}"#,
        "",
    ]
    .join("\n");
    let server = Arc::new(server());
    let (client, stdio) = tokio::io::duplex(64 * 1024);
    let (stdin, stdout) = tokio::io::split(stdio);
    let serving = tokio::spawn(Arc::clone(&server).serve(tokio::io::BufReader::new(stdin), stdout));
    let (answers, mut requests) = tokio::io::split(client);
    requests.write_all(input.as_bytes()).await.expect("written");
    let mut lines = tokio::io::BufReader::new(answers).lines();
    let mut answers = Vec::new();
    for _ in 0..7 {
        answers.push(serde_json::from_str::<Value>(&lines.next_line().await.unwrap().expect("an answer")).unwrap());
    }
    requests.shutdown().await.expect("the input ends");
    serving.await.unwrap().expect("served");
    assert_eq!(lines.next_line().await.unwrap(), None, "nothing else is answered");
    let mut codes = answers.iter().map(|answer| (answer["id"].to_string(), answer["error"]["code"].as_i64())).collect::<Vec<_>>();
    codes.sort();
    let expected = [
        ("\"x\"", Some(INVALID_REQUEST)),
        ("1", None),
        ("2", Some(METHOD_NOT_FOUND)),
        ("3", None),
        ("4", None),
        ("null", Some(PARSE_ERROR)),
        ("null", Some(INVALID_REQUEST)),
    ];
    assert_eq!(codes, expected.map(|(id, code)| (id.to_owned(), code)));
    let answer = |id: i64| &answers.iter().find(|answer| answer["id"] == id).expect("answered")["result"];
    // An unknown revision is answered with the newest this server speaks.
    assert_eq!(answer(1)["protocolVersion"], PROTOCOL_VERSIONS[0]);
    assert_eq!(answer(1)["serverInfo"], json!({"name": "harbour-mcp", "title": "Harbour", "version": "1"}));
    assert_eq!(answer(1)["capabilities"], json!({"tools": {"listChanged": false}}));
    // A call before any listing lists first, then runs the verb.
    assert_eq!(answer(4)["isError"], false);
    let invoked = server.service.invoked.lock().unwrap();
    assert_eq!(
        invoked.iter().map(|(verb, called)| (verb.as_str(), called.subjects.clone())).collect::<Vec<_>>(),
        [("convoy.look", vec!["convoy:a".to_owned()])]
    );
}

// Behaviour: a client asking for a revision this server speaks is answered in it.
#[tokio::test]
async fn initialize_answers_in_the_revision_asked_for() {
    let server = server();
    for version in PROTOCOL_VERSIONS {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version}}).to_string();
        assert_eq!(server.answer(&line).await.unwrap()["result"]["protocolVersion"], version);
    }
}
