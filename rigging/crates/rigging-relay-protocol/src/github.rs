//! GitHub App installation tokens, minted by the relay for an install bound to the installation.
//!
//! The relay holds no App key: it checks the install's binding, then asks flotilla.work's minter,
//! which alone holds it. Both routes take the install's consumer token as
//! `Authorization: Bearer <token>`:
//!
//! - `GET /i/<install>/github/installation?repository=<owner>/<name>` answers the bound
//!   [`Installation`] whose account owns the repository.
//! - `POST /i/<install>/github/tokens` with a [`TokenRequest`] answers a [`Token`] narrowed as
//!   asked.
//!
//! A refusal is a `text/plain` body naming what was refused; it never carries a token or key.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The most repositories one token may name, GitHub's limit.
pub const MAX_REPOSITORIES: usize = 500;

/// A request for an installation token.
///
/// Unknown fields are refused rather than ignored: a field this relay does not know might narrow
/// the token, and ignoring it would mint a broader one than was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenRequest {
    pub installation_id: u64,
    /// Repository names (without the owner) the token may reach: at least one, at most
    /// [`MAX_REPOSITORIES`]. An empty list would reach every repository of the installation, so
    /// the relay refuses it.
    pub repositories: Vec<String>,
    /// Permission name to level (`read`, `write` or `admin`). Absent, GitHub grants the App's
    /// permissions, capped by the installation's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<BTreeMap<String, String>>,
}

/// A minted installation token. It is never logged: `Debug` leaves the value out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub token: String,
    /// RFC 3339 UTC time at which GitHub expires the token (an hour after minting).
    pub expires_at: String,
    /// The permissions GitHub granted, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<BTreeMap<String, String>>,
    /// The repositories the token reaches, as GitHub named them.
    #[serde(default)]
    pub repositories: Vec<String>,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("permissions", &self.permissions)
            .field("repositories", &self.repositories)
            .finish()
    }
}

/// A GitHub App installation bound to an install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installation {
    pub installation_id: u64,
    /// The login of the account (organization or user) the App is installed on.
    pub account: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_request_refuses_an_unknown_field() {
        let error = serde_json::from_str::<TokenRequest>(r#"{"installation_id":1,"repositories":["a"],"repository_ids":[2]}"#)
            .expect_err("unknown field");
        assert!(error.to_string().contains("repository_ids"), "{error}");
    }

    #[test]
    fn a_token_debug_leaves_the_value_out() {
        let token =
            Token { token: "secret-value".into(), expires_at: "2026-12-22T10:00:00Z".into(), permissions: None, repositories: vec![] };
        assert!(!format!("{token:?}").contains("secret-value"));
    }
}
