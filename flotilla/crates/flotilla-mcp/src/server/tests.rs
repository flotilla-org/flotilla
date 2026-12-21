use std::sync::Mutex;

use flotilla_protocol::verbs::Outcome;

use super::*;

/// Stands in for the daemon socket: answers one listing and records each invocation.
struct Daemon {
    listing: Value,
    invoked: Mutex<Vec<(String, Invocation)>>,
}

#[async_trait]
impl Verbs for Daemon {
    async fn listing(&self) -> Result<Value, String> {
        Ok(self.listing.clone())
    }

    async fn invoke(&self, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
        self.invoked.lock().unwrap().push((verb.to_owned(), invocation.clone()));
        Ok(Invoked { invocation: invocation.invocation.clone(), outcomes: vec![Outcome::done(invocation.subjects[0].clone(), None)] })
    }
}

fn server() -> Server<Daemon> {
    let listing =
        json!({"verbs": [{"name": "convoy.look", "subject": "convoy", "effect": "read", "picks": "one", "crew": [], "params": []}]});
    Server::new(Daemon { listing, invoked: Mutex::default() }, Context::default(), Caller::User)
}

// Behaviour: over MCP's stdio framing (one JSON-RPC message a line) the server answers each
// request on its own line, in order, and nothing for a notification or a blank line. A line that
// is not a JSON object, a request with no method, and an unknown method are JSON-RPC errors, and
// the session goes on after each.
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
    ]
    .join("\n");
    let mut output = Vec::new();
    let mut server = server();
    server.serve(input.as_bytes(), &mut output).await.expect("served");
    let answers: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let codes = answers.iter().map(|answer| (answer["id"].clone(), answer["error"]["code"].clone())).collect::<Vec<_>>();
    assert_eq!(
        codes,
        [
            (json!(1), Value::Null),
            (Value::Null, json!(PARSE_ERROR)),
            (Value::Null, json!(INVALID_REQUEST)),
            (json!("x"), json!(INVALID_REQUEST)),
            (json!(2), json!(METHOD_NOT_FOUND)),
            (json!(3), Value::Null),
            (json!(4), Value::Null),
        ]
    );
    // An unknown revision is answered with the newest this server speaks.
    assert_eq!(answers[0]["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    assert_eq!(answers[0]["result"]["capabilities"], json!({"tools": {"listChanged": false}}));
    // A call before any listing lists first, then runs the verb.
    assert_eq!(answers[6]["result"]["isError"], false);
    let invoked = server.verbs.invoked.lock().unwrap();
    assert_eq!(
        invoked.iter().map(|(verb, called)| (verb.as_str(), called.subjects.clone())).collect::<Vec<_>>(),
        [("convoy.look", vec!["convoy:a".to_owned()])]
    );
}

// Behaviour: a client asking for a revision this server speaks is answered in it.
#[tokio::test]
async fn initialize_answers_in_the_revision_asked_for() {
    let mut server = server();
    for version in PROTOCOL_VERSIONS {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version}}).to_string();
        assert_eq!(server.answer(&line).await.unwrap()["result"]["protocolVersion"], version);
    }
}
