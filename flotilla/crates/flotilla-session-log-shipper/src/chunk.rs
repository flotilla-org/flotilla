//! One stored object of a stream: a one-line JSON header, then the bytes it carries.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The header format this generation writes and reads.
pub(crate) const FORMAT: u32 = 1;

/// The first line of every object in a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Header {
    pub format: u32,
    /// The launch (AgentSession) that wrote this generation.
    pub launch: String,
    /// The transcript's path under the harness home.
    pub file: String,
    /// The file offset this generation starts at.
    pub start: u64,
    /// The file range `[offset, end)` this chunk's body holds. A close marker has no body:
    /// both are where the generation ends.
    pub offset: u64,
    pub end: u64,
    /// `sha256(previous chain ‖ body)`, hex; the previous chain is empty for a generation's first
    /// chunk. A close marker repeats its generation's last chain.
    pub chain: String,
    /// This object closes its generation: nothing follows it there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub close: bool,
}

impl Header {
    /// The header line a stored object starts with, before its body.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut object = serde_json::to_vec(self).expect("a header encodes");
        object.push(b'\n');
        object
    }

    /// The header and body of a stored object.
    pub(crate) fn decode(object: &[u8]) -> Result<(Self, &[u8]), String> {
        let newline = object.iter().position(|byte| *byte == b'\n').ok_or("an object without a header line")?;
        let header: Self = serde_json::from_slice(&object[..newline]).map_err(|error| format!("an unreadable header: {error}"))?;
        if header.format != FORMAT {
            return Err(format!("header format {} is not {FORMAT}", header.format));
        }
        Ok((header, &object[newline + 1..]))
    }
}

pub(crate) fn chain(previous: &str, body: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(previous.as_bytes());
    hash.update(body);
    format!("{:x}", hash.finalize())
}
