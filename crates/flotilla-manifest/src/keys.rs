//! Every key spelling and source id flotilla writes into a PM metadata plane, and the
//! change-request fact keys the convoy explanation reads. One place, so a rename is mechanical.

/// Source id for the pane stamp published by `flotilla attach`.
pub const SOURCE_ATTACH: &str = "flotilla-attach";
/// Producer provenance exposed as a fact for presentation surfaces.
pub const SOURCE_FLOTILLA: &str = "flotilla";

// Pane-stamp keys (`flotilla attach`, Pane target, no TTL).

/// `<host>/<session-name>` — the canonical pane → session join key.
pub const KEY_SESSION: &str = "flotilla.session";
/// Denormalized binding facts: survive daemon outages and give grouping
/// rules something direct to match on.
pub const KEY_VESSEL: &str = "flotilla.vessel";
/// Canonical `<namespace>/<convoy>@<origin>` resource identity.
pub const KEY_CONVOY: &str = "flotilla.convoy";
pub const KEY_NAMESPACE: &str = "flotilla.namespace";
pub const KEY_HOST: &str = "flotilla.host";
pub const KEY_CREW_ROLE: &str = "flotilla.crew.role";
pub const KEY_ATTACH_REF: &str = "flotilla.attach.ref";

// Cross-producer vocabulary.

/// Canonical presentation entity kind. Its value belongs to the
/// publisher-owned open entity-kind vocabulary.
pub const KEY_ENTITY_KIND: &str = "entity.kind";
/// Canonical id within `entity.kind`'s one permitted id dialect.
pub const KEY_ENTITY_ID: &str = "entity.id";
/// Producer provenance suitable for a surface badge.
pub const KEY_SOURCE: &str = "source";
/// Human-readable convoy name without an associated change-request suffix, on an awareness node.
pub const KEY_CONVOY_NAME: &str = "flotilla.convoy.name";

// Change-request facts the convoy explanation reads (`projection::change_request_facts`).
// title, author, web_url, head_sha, state, checks, mergeable and review_decision are Text;
// requested-from-owner and actionable-at-head are Bool. State: open|draft|merged|closed; checks:
// pass|fail|pending; mergeable: mergeable|conflicting; review_decision:
// approved|changes_requested|required|none. Readiness: ready_to_merge|awaiting_review_response|
// checks_pending|review_required|unknown|ci_failing|conflicting|draft|merged_not_landed|closed.
// Raw Unknown values are absent while their observation time remains visible; all observed_at
// companions are RFC 3339 Text.
pub const KEY_CHANGE_REQUEST_READINESS: &str = "flotilla.change_request.readiness";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_TITLE: &str = "flotilla.change_request.title";
pub const KEY_CHANGE_REQUEST_TITLE_OBSERVED_AT: &str = "flotilla.change_request.title.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_AUTHOR: &str = "flotilla.change_request.author";
pub const KEY_CHANGE_REQUEST_AUTHOR_OBSERVED_AT: &str = "flotilla.change_request.author.observed_at";
/// The web URL the forge reports for the change request; absent when Unknown, never built from
/// forge, scope and number. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_WEB_URL: &str = "flotilla.change_request.web_url";
pub const KEY_CHANGE_REQUEST_WEB_URL_OBSERVED_AT: &str = "flotilla.change_request.web_url.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_STATE: &str = "flotilla.change_request.state";
pub const KEY_CHANGE_REQUEST_STATE_OBSERVED_AT: &str = "flotilla.change_request.state.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_CHECKS: &str = "flotilla.change_request.checks";
pub const KEY_CHANGE_REQUEST_CHECKS_OBSERVED_AT: &str = "flotilla.change_request.checks.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_MERGEABLE: &str = "flotilla.change_request.mergeable";
pub const KEY_CHANGE_REQUEST_MERGEABLE_OBSERVED_AT: &str = "flotilla.change_request.mergeable.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_HEAD_SHA: &str = "flotilla.change_request.head_sha";
pub const KEY_CHANGE_REQUEST_HEAD_SHA_OBSERVED_AT: &str = "flotilla.change_request.head_sha.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD: &str = "flotilla.change_request.review.actionable_at_head";
pub const KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD_OBSERVED_AT: &str = "flotilla.change_request.review.actionable_at_head.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_REVIEW_DECISION: &str = "flotilla.change_request.review_decision";
pub const KEY_CHANGE_REQUEST_REVIEW_DECISION_OBSERVED_AT: &str = "flotilla.change_request.review_decision.observed_at";
/// Observed value; absent when Unknown. Its companion time is RFC 3339.
pub const KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER: &str = "flotilla.change_request.review_requested_from_owner";
pub const KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER_OBSERVED_AT: &str =
    "flotilla.change_request.review_requested_from_owner.observed_at";
