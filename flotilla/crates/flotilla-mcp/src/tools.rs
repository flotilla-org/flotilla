//! How flotilla's verb listing reads as MCP tools (`rigging-mcp`) for one agent: which verbs it is
//! offered, by whether it is a crew or a session of its own, and how a partial subject address
//! completes under the agent's context.
use flotilla_address::{complete, Address};
use rigging_mcp::Rules;
use serde_json::Value;

use crate::server::Caller;

/// Where the caller stands: an address the adapter resolved once, at startup, under which a
/// partial subject address completes (#4272), such as `project:flotilla/convoy:c/role:coder`
/// in a crew's vessel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    pub address: Option<Address>,
}

impl Context {
    pub fn new(address: Option<Address>) -> Self {
        Self { address }
    }

    /// The context's own address of `kind`, such as a crew's convoy within its role.
    fn own(&self, kind: &str) -> Option<Address> {
        let mut address = self.address.clone();
        while let Some(current) = address {
            if current.kind().as_str() == kind {
                return Some(current);
            }
            address = current.parent();
        }
        None
    }

    /// `typed` completed under the context: an address placed under the deepest ancestor its
    /// first segment may follow; text that is no address goes as typed, for the verb to read.
    fn complete(&self, typed: &str) -> Result<String, String> {
        let Ok(partial) = typed.parse::<Address>() else { return Ok(typed.to_owned()) };
        complete(&partial, self.address.as_ref(), &[]).map(|address| address.to_string()).map_err(|error| error.to_string())
    }
}

/// Whom the server calls as, and where they stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seat {
    pub context: Context,
    pub caller: Caller,
    /// Whether the agent's environment names its conversation, so that it has a session of its own
    /// from the start.
    pub named: bool,
}

impl Rules for Seat {
    /// A verb no crew may call (its `crew` grants are empty) is no tool for a crew: the route
    /// refuses it to any.
    fn offers(&self, row: &Value) -> bool {
        self.caller == Caller::User || row["crew"].as_array().is_some_and(|grants| !grants.is_empty())
    }

    /// An agent known to have a session of its own is not shown the verbs such a session has another
    /// for (#5459): a call to one is still sent, and the route's refusal names the other.
    fn shows(&self, row: &Value) -> bool {
        !(self.caller == Caller::User && self.named && row["outside"].is_string())
    }

    /// The daemon knows the calling session by its connection.
    fn knows_subject(&self, row: &Value) -> bool {
        row["own_session"].as_bool().unwrap_or(false)
    }

    fn complete(&self, typed: &str) -> Result<String, String> {
        self.context.complete(typed)
    }

    /// An example, the caller's own where its context has one, and, under a context, that a partial
    /// address completes there.
    fn address(&self, kind: &str) -> String {
        let example = match self.context.own(kind) {
            Some(own) => format!("{own} (yours)"),
            None => format!("{kind}:<name>"),
        };
        match &self.context.address {
            Some(address) => format!("{kind} address, e.g. {example}; a partial one completes under {address}"),
            None => format!("{kind} address, e.g. {example}"),
        }
    }
}

#[cfg(test)]
mod tests;
