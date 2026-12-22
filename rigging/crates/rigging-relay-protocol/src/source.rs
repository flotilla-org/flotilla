//! Per-source configuration, set with `PUT /admin/installs/<install>/sources/<source>`.
//!
//! Everything source-specific comes from here: how a delivery is verified, where its
//! event, delivery id and action are, which deliveries are kept, which subjects they are
//! about and which fields are copied out of their bodies. Pointers are JSON pointers (RFC 6901) into the body; a `*` segment
//! expands over every element of an array.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    pub verify: Verify,
    pub event: Locator,
    pub delivery_id: Locator,
    /// Where a delivery's action is, such as `{"pointer": "/action"}` for GitHub. Read only
    /// by [`KeepRule::actions`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Locator>,
    /// The deliveries to keep. Absent keeps every verified delivery; otherwise a verified
    /// delivery no rule matches is acknowledged and not kept, so an empty list keeps none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<KeepRule>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<SubjectRule>,
    /// Named pointers whose values are copied into each delivery's `fields`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lowercase_subjects: bool,
}

/// How a delivery proves it came from the source, checked against each of the source's secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verify {
    /// `X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the body>`.
    GithubHmac,
    /// `X-Forgejo-Signature: <hex HMAC-SHA256 of the body>`.
    ForgejoHmac,
    /// Standard Webhooks: `webhook-id`, `webhook-timestamp` and `webhook-signature`
    /// (or their `svix-` aliases), HMAC-SHA256 over `id.timestamp.body` with a
    /// `whsec_` base64 secret.
    StandardWebhooks,
    /// E2B: `e2b-signature: <unpadded base64 SHA-256 of the secret followed by the body>`.
    E2bSha256,
}

/// Where a value is found: a request header, or a pointer into the body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Locator {
    Header(String),
    Pointer(String),
}

/// Deliveries of one event to keep.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeepRule {
    pub event: String,
    /// Keep only deliveries whose action, found by [`SourceConfig::action`], is one of these;
    /// every delivery of the event when empty. A delivery without an action matches none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
}

/// One way of deriving subjects from a delivery.
///
/// `template` is text with pointers in braces, such as
/// `cr/github.com/{/repository/full_name}/{/pull_request/number}`; it yields one subject
/// per combination of the values its pointers find, and none when a pointer finds nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectRule {
    /// Events the rule applies to; every event when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// The rule applies only when this pointer exists and is not null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// The rule applies only when this pointer is missing or null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<String>,
    pub template: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_configuration_without_a_keep_list_keeps_parsing_and_keeps_everything() {
        let stored = json!({
            "verify": "github_hmac",
            "event": { "header": "X-GitHub-Event" },
            "delivery_id": { "header": "X-GitHub-Delivery" },
            "fields": { "action": "/action" }
        });
        let config: SourceConfig = serde_json::from_value(stored.clone()).expect("a configuration stored before keep lists");
        assert_eq!((&config.action, &config.keep), (&None, &None));
        assert_eq!(serde_json::to_value(&config).expect("serialize"), stored, "it is written back unchanged");
    }

    #[test]
    fn a_keep_list_names_events_and_optionally_their_actions() {
        let given = json!({
            "verify": "github_hmac",
            "event": { "header": "X-GitHub-Event" },
            "delivery_id": { "header": "X-GitHub-Delivery" },
            "action": { "pointer": "/action" },
            "keep": [{ "event": "check_suite" }, { "event": "check_run", "actions": ["completed"] }]
        });
        let config: SourceConfig = serde_json::from_value(given.clone()).expect("parse");
        assert_eq!(config.action, Some(Locator::Pointer("/action".into())));
        assert_eq!(
            config.keep,
            Some(vec![
                KeepRule { event: "check_suite".into(), actions: Vec::new() },
                KeepRule { event: "check_run".into(), actions: vec!["completed".into()] },
            ])
        );
        assert_eq!(serde_json::to_value(&config).expect("serialize"), given);
        let empty: SourceConfig = serde_json::from_value(json!({
            "verify": "github_hmac", "event": { "header": "e" }, "delivery_id": { "header": "d" }, "keep": []
        }))
        .expect("an empty list");
        assert_eq!(empty.keep, Some(Vec::new()), "an empty list is not an absent one");
        let typo = json!({ "verify": "github_hmac", "event": { "header": "e" }, "delivery_id": { "header": "d" },
            "keep": [{ "event": "check_run", "action": ["completed"] }] });
        assert!(serde_json::from_value::<SourceConfig>(typo).is_err(), "unknown keys in a rule are refused");
    }
}
