//! `porthole mcp`: the daemon's verbs as MCP tools over stdio, called as the agent whose token
//! the command was given.
use std::sync::Arc;

use async_trait::async_trait;
use rigging_address::{Address, encode};
use rigging_mcp::{About, Rules, Server};
use rigging_verbs::wire::{Invocation, Invoked};
use serde_json::{Map, Value};

use crate::client::{ClientError, DaemonClient};

const INSTRUCTIONS: &str = "\
Porthole reads and drives the windows of this computer. A window is surface:<id>, the id `porthole launch`, `porthole attach` \
or `porthole track` printed. Read it with surface_tree (some apps build their elements only when first asked, so read \
again if little comes back), then name one of its elements as \
surface:<id>/element:<which>, where <which> is a ref from that reading (e12) or a selector matching exactly one element \
(button[name='Save']). Give `expect` a selector for what should appear when the action works: the answer's `state` says whether it \
did. `delivery` says what is known of the action itself; `executed` means the app accepted it, `uncertain` that it may have \
happened, so look before trying again. A refusal did nothing. When permission is needed, a person approves it in Porthole.";

struct Daemon(DaemonClient);

struct Windows;

impl Rules for Windows {
    /// The daemon keeps no record of a call: a second press is a second press.
    fn repeats(&self) -> bool {
        false
    }

    /// An agent types a selector as it reads; an address holds it encoded.
    fn complete(&self, typed: &str) -> Result<String, String> {
        if typed.parse::<Address>().is_ok() {
            return Ok(typed.to_owned());
        }
        Ok(match typed.split_once("/element:") {
            Some((surface, selector)) => format!("{surface}/element:{}", encode(selector)),
            None => typed.to_owned(),
        })
    }

    fn address(&self, kind: &str) -> String {
        match kind {
            "element" => {
                "surface:<id>/element:<which>, such as surface:surf_1/element:e12 or surface:surf_1/element:button[name='Save']".into()
            }
            kind => format!("{kind}:<id>"),
        }
    }
}

#[async_trait]
impl rigging_mcp::Service for Daemon {
    type Call = ();

    fn about(&self) -> About {
        About {
            name: "porthole".into(),
            title: "Porthole".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: INSTRUCTIONS.into(),
            tables: None,
        }
    }

    fn rules(&self) -> &dyn Rules {
        &Windows
    }

    async fn begin(&self, _: &Map<String, Value>) -> Result<(), String> {
        Ok(())
    }

    async fn listing(&self) -> Result<Value, String> {
        self.0.get_json("/verbs").await.map_err(said)
    }

    async fn invoke(&self, verb: &str, invocation: &Invocation, _: &()) -> Result<Invoked, String> {
        self.0.post_json(&format!("/verbs/{verb}"), invocation).await.map_err(said)
    }

    async fn read(&self, _: &str) -> Result<Vec<Value>, String> {
        Err("porthole serves no tables".into())
    }
}

/// The error with its details, which say how to get a permission that is missing.
fn said(error: ClientError) -> String {
    match &error {
        ClientError::Api(wire) => match &wire.details {
            Some(details) => format!("{}: {} {details}", wire.code, wire.message),
            None => format!("{}: {}", wire.code, wire.message),
        },
        _ => error.to_string(),
    }
}

pub async fn run(client: &DaemonClient) -> Result<(), ClientError> {
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    Arc::new(Server::new(Daemon(client.clone())))
        .serve(input, tokio::io::stdout())
        .await
        .map_err(|error| ClientError::Local(format!("mcp: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selector_is_encoded_once_however_the_agent_gives_it() {
        let encoded = "surface:surf_1/element:button%5Bname%3D%27Save%20as%2F50%25%27%5D";
        for typed in ["surface:surf_1/element:button[name='Save as/50%']", encoded] {
            assert_eq!(Windows.complete(typed).unwrap(), encoded);
        }
        for whole in ["surface:surf_1", "surface:surf_1/element:e7"] {
            assert_eq!(Windows.complete(whole).unwrap(), whole);
        }
    }
}
