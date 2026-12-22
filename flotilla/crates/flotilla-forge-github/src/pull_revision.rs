//! What a pull request's poll read, kept to notice a change: each reply's ETag and a hash of its
//! body, never the body (#5149).
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::github::GhApiResponse;

const HASHED: &str = "sha256:";

/// A short stand-in for a reply's text, equal only when the text is.
pub fn hashed(text: &str) -> String {
    format!("{HASHED}{:x}", Sha256::digest(text.as_bytes()))
}

/// `text` as [`hashed`] leaves it, whether or not it already was: stored before #5149 it is a
/// JSON document, which never starts as a hash does.
pub fn hashed_once(text: &str) -> String {
    if text.starts_with(HASHED) {
        text.to_owned()
    } else {
        hashed(text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply(pub Option<String>, pub String);

impl Reply {
    /// The reply `response` stands for: `held` again where the forge says it has not changed.
    pub fn of(response: GhApiResponse, held: Option<&Self>) -> Self {
        match held {
            Some(held) if response.unchanged_since(held.0.as_deref()) => held.clone(),
            _ => Self(response.etag, hashed(&response.body)),
        }
    }
}

/// Stored as the JSON array it always was: the pull's ETag, `updated_at` and head, the status and
/// check-run replies, and the crew logins its details were read for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRevision(pub Option<String>, pub Option<String>, pub Option<String>, pub Vec<Reply>, pub Option<Vec<String>>);

impl PullRevision {
    pub fn decode(stored: &str) -> Option<Self> {
        serde_json::from_str(stored).ok()
    }

    pub fn encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    /// `stored` with hashes for any bodies an older build kept, so that its pull requests still
    /// match and none is fetched again. Text this build cannot read stays, and matches nothing.
    pub fn upgraded(stored: &str) -> String {
        let Some(mut revision) = Self::decode(stored) else { return stored.to_owned() };
        for Reply(_, body) in &mut revision.3 {
            *body = hashed_once(body);
        }
        revision.encode().unwrap_or_else(|_| stored.to_owned())
    }
}

/// The two fields a poll reads from GitHub's pull request document.
#[derive(Deserialize)]
pub struct PullHead {
    pub updated_at: Option<String>,
    pub head: Option<PullHeadCommit>,
}

#[derive(Deserialize)]
pub struct PullHeadCommit {
    pub sha: Option<String>,
}
