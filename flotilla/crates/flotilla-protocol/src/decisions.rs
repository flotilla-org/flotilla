//! A launch's decision document (#5047): for each role, how its model family, harness, version and
//! account were chosen — every option considered with its odds, what was ruled out and why, the
//! usage readings used, the features and pins, the weights version and the random seed.
//!
//! Admission writes one document per launch to the fleet's blob stores, beside the session logs,
//! at [`decision_key`]: the key derives from the launch, so no record points at it. The replicated
//! records keep only the pick, its probability and the weights version. The document is built from
//! the very [`Working`] the `dispatch.draw` span logs, and the account draw's [`AccountWorking`]
//! the `dispatch.account` span logs, so there is one account of a draw.
//!
//! Readers are tolerant (ADR 0047): a field a later format adds is ignored, a missing one stays
//! absent. [`DECISION_FORMAT`] rises only for a change a reader of the older format would misread.
//! The document names credentials, never their values, and holds no account email.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The format this generation writes.
pub const DECISION_FORMAT: u32 = 1;

/// The media type a decision document is stored with: JSON.
pub const DECISION_MEDIA_TYPE: &str = "application/vnd.flotilla.decision+json";

/// Where the decision document of `launch` is kept in a blob store: `decisions/<launch>`, the
/// launch's name percent-encoded outside the URI-unreserved characters, so the key is one path
/// segment and its own canonical form.
pub fn decision_key(launch: &str) -> String {
    let segment: String = launch
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    format!("decisions/{segment}")
}

/// One launch's decisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionDocument {
    pub format: u32,
    /// The launch's name, as its convoy is named.
    pub launch: String,
    /// When admission decided, RFC 3339.
    pub decided_at: String,
    /// The dispatch weights' version: `<record>@<revision>`, or `builtin`; none when nothing was
    /// drawn from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights_version: Option<String>,
    /// The seed of the random source every draw of the launch took from.
    pub seed: u64,
    /// Each role's decisions, by role.
    #[serde(default)]
    pub roles: BTreeMap<String, RoleDecision>,
}

/// A float-holding document is still compared whole in tests; no field is ever NaN.
impl Eq for DecisionDocument {}

impl DecisionDocument {
    /// The document as stored.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec_pretty(self).map_err(|error| format!("encode the decision document: {error}"))
    }

    /// A stored document, refusing a format newer than this generation reads.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let document: Self = serde_json::from_slice(bytes).map_err(|error| format!("decode the decision document: {error}"))?;
        if document.format > DECISION_FORMAT {
            return Err(format!("decision document format {} is newer than this build reads ({DECISION_FORMAT})", document.format));
        }
        Ok(document)
    }
}

/// How one role's agent and account were chosen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleDecision {
    /// The convoy's features, each with where it came from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<DecidedFeature>,
    /// What fixed part of the choice before any draw, by setting (`agent`, `model`, `shape`,
    /// `account`), with where each came from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pins: BTreeMap<String, DecidedPin>,
    /// The agent draw's working; none when nothing was drawn (`--agent`, or a harness the
    /// weights do not name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Working>,
    /// Each account requirement's draw.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AccountWorking>,
}

/// A convoy feature and where it came from: an issue's label, or the dispatcher's `--feature`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecidedFeature {
    pub name: String,
    pub source: String,
}

/// A setting fixed before the draw, and where it was fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecidedPin {
    pub value: String,
    pub from: String,
}

/// One drawn choice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Drawn {
    pub harness: String,
    /// The model family drawn.
    pub model: String,
    /// The harness's name for the family that was drawn, a name, alias or exact version; none
    /// runs the harness's default.
    #[serde(default)]
    pub spelling: Option<String>,
    /// The shape the harness runs in; none for a harness that declares no shapes.
    #[serde(default)]
    pub shape: Option<String>,
    /// The probability the family was drawn with.
    pub model_p: f64,
    /// The probability the harness was drawn with, given the family.
    pub harness_p: f64,
    /// The probability the name was drawn with, given the family and the harness.
    pub version_p: f64,
}

/// The accounts one role could use on one harness for this start (#5044): those granted to the
/// project for the harness's account access, less any at a reported usage limit (#4906).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountsFor {
    /// The access the harness's account must supply, such as `claude:subscription`.
    pub access: String,
    /// The usable credentials, sorted.
    #[serde(default)]
    pub usable: Vec<String>,
    /// Each granted credential that is not usable, with why.
    #[serde(default)]
    pub unusable: BTreeMap<String, String>,
    /// When the first unusable credential at a limit resets (RFC 3339, UTC).
    #[serde(default)]
    pub earliest_reset: Option<String>,
    /// Why the harness has no usable account beyond the credentials: no grant authorizes any, or
    /// the role's account pin is not one it can use.
    #[serde(default)]
    pub refusal: Option<String>,
    /// Each credential's pace and the readings it was judged from, their age and source (#5046);
    /// a credential with no reading is on pace and absent here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paces: BTreeMap<String, AccountPace>,
    /// Why readings beyond this host's own could not be read, when they could not: the draw went
    /// ahead as if those accounts had no reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readings_unavailable: Option<String>,
}

/// Why a harness or model was dropped before the draw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dropped {
    pub name: String,
    pub reason: String,
}

/// The agent draw's working, logged on the `dispatch.draw` span and kept in the decision document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Working {
    pub capability: String,
    pub surface: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub base: BTreeMap<String, f64>,
    /// Per model, the multiplier each feature with a cell for it applied.
    #[serde(default)]
    pub multipliers: BTreeMap<String, BTreeMap<String, f64>>,
    /// The sentence each applied feature's row gives for when it applies.
    #[serde(default)]
    pub feature_sentences: BTreeMap<String, String>,
    /// Per harness that declares account access, the accounts usable for this start and why each
    /// other is not, with the earliest reset.
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountsFor>,
    #[serde(default)]
    pub dropped_harnesses: Vec<Dropped>,
    #[serde(default)]
    pub dropped_models: Vec<Dropped>,
    /// The normalised family distribution drawn from.
    #[serde(default)]
    pub models: BTreeMap<String, f64>,
    /// The normalised harness distribution for the drawn family.
    #[serde(default)]
    pub harnesses: BTreeMap<String, f64>,
    /// Each harness's chance over every family it may be drawn for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_odds: BTreeMap<String, f64>,
    /// The normalised distribution over the drawn harness's names for the drawn family.
    #[serde(default)]
    pub versions: BTreeMap<String, f64>,
    #[serde(default)]
    pub drawn: Option<Drawn>,
}

/// One usage window as an account's judgement used it (#5046).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowJudged {
    pub window: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Where the reading came from: its source, and the host that received it when not this one.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub used_percent: f64,
    /// How long before the judgement the reading was received, in seconds.
    pub age_seconds: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// The window's pace in points; none when its length or reset is unknown, which counts as on
    /// pace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<f64>,
}

/// One account's judgement (#5046).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountPace {
    /// The tightest window's pace in points; 0 (on pace) with no window that has one.
    #[serde(default)]
    pub pace: f64,
    /// Each window read, newest reading per window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<WindowJudged>,
    /// Why the account is under the reserve, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under_reserve: Option<String>,
}

/// One requester's account draw at its placement, logged on the `dispatch.account` span and kept
/// in the decision document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountWorking {
    /// The access the requirement names, such as `claude:subscription`.
    pub requirement: String,
    /// The item that declared it: the harness adapter.
    pub item: String,
    /// The vessel the requester runs in.
    pub vessel: String,
    /// Every credential a grant authorizes for the requester, sorted.
    #[serde(default)]
    pub candidates: Vec<String>,
    /// Each candidate ruled out, with why.
    #[serde(default)]
    pub excluded: BTreeMap<String, String>,
    /// Each usable candidate's chance in the draw; with a pin, the pinned credential's 1.
    #[serde(default)]
    pub odds: BTreeMap<String, f64>,
    /// Each candidate's pace and the readings it was judged from, as for [`AccountsFor::paces`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paces: BTreeMap<String, AccountPace>,
    /// Who pinned the credential, when a pin chose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_by: Option<String>,
    /// The credential chosen; none when the draw was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawn: Option<String>,
    /// Why nothing could be chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// The AccountBinding this draw opened, by name: the one binding this working is the account
    /// of. A later binding of the same requester (a roll, a rebind) is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5047): a launch's key is one segment under `decisions/`, distinct for distinct
    // launches, so `a/b` and `a%2Fb` never share one.
    #[test]
    fn a_launch_key_is_one_encoded_segment() {
        assert_eq!(decision_key("convoy-1#3"), "decisions/convoy-1%233");
        assert_eq!(decision_key("project:p/convoy:governor#2"), "decisions/project%3Ap%2Fconvoy%3Agovernor%232");
        assert_ne!(decision_key("a/b"), decision_key("a%2Fb"));
    }

    // Compatibility (ADR 0047): a reader takes a document with fields it does not know, and one
    // missing every optional part; it refuses a format newer than it reads.
    #[test]
    fn a_reader_is_tolerant_and_refuses_a_newer_format() {
        let later = br#"{"format":1,"launch":"c#1","decided_at":"2026-12-22T00:00:00Z","seed":7,"later":true,
            "roles":{"coder":{"agent":{"capability":"code","surface":"cli","later":1},"accounts":[{"requirement":"a","item":"i","vessel":"v"}]}}}"#;
        let document = DecisionDocument::decode(later).expect("tolerant");
        assert_eq!(document.roles["coder"].agent.as_ref().map(|working| working.capability.as_str()), Some("code"));
        assert_eq!(document.weights_version, None);
        let newer = br#"{"format":2,"launch":"c#1","decided_at":"x","seed":7}"#;
        assert!(DecisionDocument::decode(newer).unwrap_err().contains("newer"));
    }
}

// #5270: the shared helper answers what the copies here answer, over generated text and all of ASCII.
#[cfg(test)]
mod shared_helper_comparison {
    use hegel::generators as gs;

    fn text(tc: &hegel::TestCase) -> String {
        if tc.draw(gs::booleans()) {
            tc.draw(gs::text().max_size(90))
        } else {
            tc.draw(gs::text().alphabet("aZ09 -_./:~é").max_size(90))
        }
    }

    #[hegel::test]
    fn decision_keys(tc: hegel::TestCase) {
        let text = text(&tc);
        assert_eq!(super::decision_key(&text), format!("decisions/{}", flotilla_address::encode(&text)));
    }

    #[test]
    fn decision_keys_over_ascii() {
        let ascii: String = (0..=0x7f_u8).map(char::from).collect();
        assert_eq!(super::decision_key(&ascii), format!("decisions/{}", flotilla_address::encode(&ascii)));
    }
}
