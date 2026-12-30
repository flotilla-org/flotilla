//! Change-request observation interface and GitHub observation decoding.
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use crate::ChangedPart;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_provider_runtime::reply_field::Field;
use flotilla_provider_runtime::run;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::ObservationError;
use serde::{de, Deserialize, Deserializer};
use tokio::time::Instant;

use flotilla_resources::{
    address::{record_name, stored_service_scope, Address, AddressKind, GITHUB_FORGE_ID},
    ChangeRequestReviewObservation, ChangeRequestStatus, FailingCheck, Observation, ObservedChangeRequestState, ObservedChecks,
    ObservedMergeability, ObservedReviewDecision,
};

pub const DEFAULT_REVIEW_BOT_LOGIN: &str = "claude";

/// One change request observed in one namespace: the observers' key.
///
/// Its identity is the change request's [`Address`], so every spelling of
/// one change request (host or forge id, any repository case) is one
/// observation subject with one record. Its fields are private because it
/// keys maps: [`ChangeRequestKey::new`] is the only way to make one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChangeRequestKey {
    namespace: String,
    address: Address,
}

impl ChangeRequestKey {
    /// The key for a change-request address; any other address is refused.
    ///
    /// It checks the whole shape the accessors read (a forge, a repository,
    /// a number, a record name and a stored `(service, scope)`), so the
    /// accessors below cannot panic. The address grammar already puts a
    /// change request under a repository under a forge; this check states it
    /// here.
    pub fn new(namespace: impl Into<String>, address: Address) -> Result<Self, String> {
        if address.kind() != AddressKind::ChangeRequest {
            return Err(format!("{address} is not a change request"));
        }
        if address.get(AddressKind::Forge).is_none()
            || address.parent().is_none()
            || address.get(AddressKind::Repo).is_none()
            || address.number().is_none()
            || record_name(&address).is_none()
            || stored_service_scope(&address).is_none()
        {
            return Err(format!("{address} is not a change request under a forge repository"));
        }
        Ok(Self { namespace: namespace.into(), address })
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    /// The repository the change request belongs to.
    pub fn repository(&self) -> Address {
        self.address.parent().expect("ChangeRequestKey::new checked the repository")
    }

    /// The forge id: `github` for public GitHub.
    pub fn forge_id(&self) -> &str {
        self.address.get(AddressKind::Forge).expect("ChangeRequestKey::new checked the forge")
    }

    /// The repository's `owner/repo`, in its forge's case.
    pub fn repository_path(&self) -> &str {
        self.address.get(AddressKind::Repo).expect("ChangeRequestKey::new checked the repository")
    }

    pub fn number(&self) -> u64 {
        self.address.number().expect("ChangeRequestKey::new checked the number")
    }

    /// The name of the record that observes this change request.
    pub fn record_name(&self) -> String {
        record_name(&self.address).expect("ChangeRequestKey::new checked the record name")
    }

    /// The `(service, scope)` its record spec stores.
    pub fn stored_service_scope(&self) -> (String, String) {
        stored_service_scope(&self.address).expect("ChangeRequestKey::new checked the stored spelling")
    }
}

#[async_trait]
pub trait ChangeRequestObservationSource: Send + Sync {
    async fn observe(&self, subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError>;

    /// Observes `subject` in one read shared with `subjects`, its repository's others; with
    /// `after`, in a read begun after it.
    async fn observe_group(
        &self,
        subjects: &[ChangeRequestKey],
        subject: &ChangeRequestKey,
        after: Option<Instant>,
    ) -> Result<ChangeRequestStatus, ObservationError> {
        let _ = (subjects, after);
        self.observe(subject).await
    }

    /// Reads `subject` alone, now, as far as `changed` says. Its other values are those last
    /// observed, with the times they were read.
    async fn observe_change(&self, subject: &ChangeRequestKey, changed: ChangedPart) -> Result<ChangeRequestStatus, ObservationError> {
        let _ = changed;
        self.observe(subject).await
    }

    async fn observe_for_completion(&self, subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
        self.observe(subject).await
    }
}

pub struct GhChangeRequestObservationSource {
    runner: Arc<dyn CommandRunner>,
}

impl GhChangeRequestObservationSource {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

#[async_trait]
impl ChangeRequestObservationSource for GhChangeRequestObservationSource {
    async fn observe(&self, subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
        let repository = github_repository(subject)?;
        let number = subject.number().to_string();
        let output = run!(
            self.runner,
            "gh",
            &["pr", "view", &number, "--repo", repository, "--json", "state,headRefOid,statusCheckRollup,reviewDecision,mergeable",],
            Path::new("/"),
        )?;
        parse_gh_observation(&output, flotilla_resources::clock::now()).map_err(ObservationError::Failed)
    }

    async fn observe_for_completion(&self, subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
        let repository = github_repository(subject)?;
        let number = subject.number().to_string();
        let output = run!(
            self.runner,
            "gh",
            &["pr", "view", &number, "--repo", repository, "--json", "state,isDraft,headRefOid,statusCheckRollup,reviewDecision,mergeable"],
            Path::new("/"),
        )?;
        parse_gh_observation(&output, flotilla_resources::clock::now()).map_err(ObservationError::Failed)
    }
}

/// `gh` reads only public GitHub, the built-in `github` forge.
fn github_repository(subject: &ChangeRequestKey) -> Result<&str, ObservationError> {
    if subject.forge_id() != GITHUB_FORGE_ID {
        return Err(format!("change request observation forge `{}` is not available on this host", subject.forge_id()).into());
    }
    Ok(subject.repository_path())
}

pub fn parse_gh_observation(json: &str, observed_at: DateTime<Utc>) -> Result<ChangeRequestStatus, String> {
    parse_gh_observation_with_review_bot(json, observed_at, DEFAULT_REVIEW_BOT_LOGIN)
}

pub(crate) fn parse_gh_observation_with_review_bot(
    json: &str,
    observed_at: DateTime<Utc>,
    review_bot_login: &str,
) -> Result<ChangeRequestStatus, String> {
    parse_gh_observation_with_identity(json, observed_at, review_bot_login, None)
}

pub(crate) fn parse_gh_observation_with_identity(
    json: &str,
    observed_at: DateTime<Utc>,
    review_bot_login: &str,
    operator_login: Option<&str>,
) -> Result<ChangeRequestStatus, String> {
    parse_gh_observation_with_crew_identity(json, observed_at, review_bot_login, operator_login, &[])
}

pub(crate) fn parse_gh_observation_with_crew_identity(
    json: &str,
    observed_at: DateTime<Utc>,
    review_bot_login: &str,
    operator_login: Option<&str>,
    crew_logins: &[String],
) -> Result<ChangeRequestStatus, String> {
    let request: Field<GithubPullRequest> = serde_json::from_str(json).map_err(|error| format!("decode gh pr observation: {error}"))?;
    let request = request.into_value().unwrap_or_default();
    Ok(observe_github_pull_request(&request, observed_at, review_bot_login, operator_login, crew_logins))
}

/// What an observation reads of a pull request, named as GitHub's GraphQL and `gh pr view` do.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubPullRequest {
    pub title: Field<String>,
    pub author: Field<GithubActor>,
    pub state: Field<String>,
    pub is_draft: Field<bool>,
    pub head_ref_oid: Field<String>,
    pub mergeable: Field<String>,
    pub review_decision: Field<String>,
    pub review_requests: Field<GithubPage<GithubReviewRequest>>,
    pub comments: Field<GithubPage<GithubComment>>,
    pub reviews: Field<GithubPage<GithubComment>>,
    pub review_threads: Field<GithubPage<GithubReviewThread>>,
    pub timeline_items: Field<GithubPage<GithubForcePush>>,
    pub commits: Field<GithubPage<GithubPullRequestCommit>>,
    /// The checks of the head commit, every page of them. `gh pr view` puts them here; whoever
    /// queries them by the page does too.
    pub status_check_rollup: Field<Vec<Field<GithubCheck>>>,
}

/// One page of a GraphQL connection. Its nodes may be null.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubPage<T> {
    pub nodes: Field<Vec<Field<T>>>,
    pub page_info: Field<GithubPageInfo>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubPageInfo {
    pub has_next_page: Field<bool>,
    pub end_cursor: Field<String>,
    pub has_previous_page: Field<bool>,
    pub start_cursor: Field<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct GithubActor {
    pub login: Field<String>,
    #[serde(rename = "__typename")]
    pub kind: Field<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubReviewRequest {
    pub requested_reviewer: Field<GithubActor>,
}

/// A comment or a review.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubComment {
    pub database_id: Field<u64>,
    pub full_database_id: Field<BigInt>,
    pub created_at: Field<String>,
    pub submitted_at: Field<String>,
    pub author: Field<GithubActor>,
    pub state: Field<String>,
    pub body: Field<String>,
}

/// GraphQL's `BigInt`: a string of digits, or a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BigInt(pub u64);

impl<'de> Deserialize<'de> for BigInt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = BigInt;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a number or a string of digits")
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<BigInt, E> {
                Ok(BigInt(value))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<BigInt, E> {
                value.parse().map(BigInt).map_err(E::custom)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubReviewThread {
    pub id: Field<String>,
    pub is_resolved: Field<bool>,
    pub comments: Field<GithubPage<GithubComment>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubForcePush {
    pub created_at: Field<String>,
    pub after_commit: Field<GithubCommit>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct GithubPullRequestCommit {
    pub commit: Field<GithubCommit>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubCommit {
    pub oid: Field<String>,
    pub committed_date: Field<String>,
    pub pushed_date: Field<String>,
    pub status_check_rollup: Field<GithubRollup>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct GithubRollup {
    pub contexts: Field<GithubPage<GithubCheck>>,
}

/// A check run or a commit status.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubCheck {
    pub database_id: Field<u64>,
    pub name: Field<String>,
    pub url: Field<String>,
    pub conclusion: Field<String>,
    pub status: Field<String>,
    pub id: Field<String>,
    pub context: Field<String>,
    pub target_url: Field<String>,
    pub state: Field<String>,
}

impl<T> GithubPage<T> {
    fn nodes_of(page: &Field<Self>) -> impl DoubleEndedIterator<Item = &T> {
        page.get().into_iter().flat_map(|page| page.nodes.values())
    }
}

impl GithubPullRequest {
    /// The commit at its head.
    pub fn commit(&self) -> Option<&GithubCommit> {
        self.commits.get()?.nodes.get()?.first()?.get()?.commit.get()
    }

    pub fn commit_mut(&mut self) -> Option<&mut GithubCommit> {
        let Field::Value(commits) = &mut self.commits else { return None };
        let Field::Value(nodes) = &mut commits.nodes else { return None };
        let Some(Field::Value(node)) = nodes.first_mut() else { return None };
        let Field::Value(commit) = &mut node.commit else { return None };
        Some(commit)
    }
}

fn login(actor: &Field<GithubActor>) -> Option<&str> {
    actor.get()?.login.as_deref()
}

pub fn observe_github_pull_request(
    request: &GithubPullRequest,
    observed_at: DateTime<Utc>,
    review_bot_login: &str,
    operator_login: Option<&str>,
    crew_logins: &[String],
) -> ChangeRequestStatus {
    let crew_logins = crew_logins.iter().map(String::as_str).collect::<HashSet<_>>();
    let state = match request.state.as_deref() {
        Some("OPEN") if request.is_draft == Field::Value(true) => Some(ObservedChangeRequestState::Draft),
        Some("OPEN") => Some(ObservedChangeRequestState::Open),
        Some("MERGED") => Some(ObservedChangeRequestState::Merged),
        Some("CLOSED") => Some(ObservedChangeRequestState::Closed),
        _ => None,
    };
    let head_sha = request.head_ref_oid.as_deref().map(str::to_string);
    let checks = request.status_check_rollup.get().map(|_| {
        let mut checks = request.status_check_rollup.values();
        if checks.any(check_failed) {
            ObservedChecks::Fail
        } else if request.status_check_rollup.values().any(check_pending) {
            ObservedChecks::Pending
        } else {
            ObservedChecks::Pass
        }
    });
    let failing_checks = request.status_check_rollup.values().filter(|check| check_failed(check)).filter_map(failing_check).collect();
    let comments = GithubPage::nodes_of(&request.comments)
        .chain(
            GithubPage::nodes_of(&request.review_threads)
                .filter(|thread| thread.is_resolved != Field::Value(true))
                .flat_map(|thread| GithubPage::nodes_of(&thread.comments)),
        )
        .collect::<Vec<_>>();
    let addressed = comments
        .iter()
        .copied()
        .filter(|comment| login(&comment.author).is_some_and(|login| crew_logins.contains(login)))
        .filter_map(|comment| comment.body.as_deref())
        .flat_map(|body| {
            body.split("<!--")
                .skip(1)
                .filter_map(|part| part.split_once("-->")?.0.trim().strip_prefix("pr-shepherd-addresses:")?.parse::<u64>().ok())
        })
        .collect::<HashSet<_>>();
    // GitHub returns these timestamps in UTC ISO-8601 form, so lexical order is chronological.
    // pushedDate is often null. A force-push event identifies the current head only
    // when its afterCommit matches headRefOid. If neither is available, retain the
    // committedDate fallback for ordinary pushes; it can over-report feedback for
    // a delayed push, so callers must still handle such feedback explicitly.
    let commit = request.commit();
    let head_oid = request.head_ref_oid.as_deref();
    let force_push_at = GithubPage::nodes_of(&request.timeline_items)
        .rev()
        .find(|event| head_oid.is_some() && event.after_commit.get().and_then(|commit| commit.oid.as_deref()) == head_oid)
        .and_then(|event| event.created_at.as_deref());
    let head_at = force_push_at.or_else(|| commit?.pushed_date.as_deref()).or_else(|| commit?.committed_date.as_deref());
    let has_reviews = request.reviews.get().is_some_and(|reviews| reviews.nodes.get().is_some());
    let reviews = || GithubPage::nodes_of(&request.reviews);
    let actionable_at_head = request.review_decision.is_present().then(|| {
        let unaddressed = |item: &GithubComment| {
            actionable_author(item, login(&request.author), review_bot_login, &crew_logins)
                && github_comment_id(item).is_none_or(|id| !addressed.contains(&id))
        };
        let mut latest_formal = HashMap::new();
        for review in reviews() {
            if review.state.as_deref().is_some_and(|state| state != "COMMENTED" && state != "PENDING") {
                if let Some(login) = login(&review.author) {
                    latest_formal.insert(login, review);
                }
            }
        }
        // A formal change request remains open across new head commits until the reviewer
        // approves or the crew acknowledges it. It deliberately has no head-time cutoff.
        latest_formal.values().any(|review| review.state.as_deref() == Some("CHANGES_REQUESTED") && unaddressed(review))
            || head_at.is_some_and(|head_at| {
                comments.iter().copied().any(|item| {
                    unaddressed(item)
                        && substantive_feedback(item, review_bot_login)
                        && item
                            .created_at
                            .as_deref()
                            .or_else(|| item.submitted_at.as_deref())
                            .is_some_and(|created_at| created_at > head_at)
                }) || reviews().any(|review| {
                    unaddressed(review)
                        && substantive_feedback(review, review_bot_login)
                        && (review.state.as_deref() == Some("COMMENTED")
                            || login(&review.author)
                                .and_then(|login| latest_formal.get(login))
                                .is_some_and(|latest| std::ptr::eq(*latest, review)))
                        && review.submitted_at.as_deref().is_some_and(|submitted_at| submitted_at > head_at)
                })
            })
            || (!has_reviews && request.review_decision.as_deref() == Some("CHANGES_REQUESTED"))
    });
    let mergeable = match request.mergeable.as_deref() {
        Some("MERGEABLE") => Some(ObservedMergeability::Mergeable),
        Some("CONFLICTING") => Some(ObservedMergeability::Conflicting),
        _ => None,
    };
    let review_decision = match request.review_decision.as_deref() {
        Some("APPROVED") => Some(ObservedReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ObservedReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ObservedReviewDecision::Required),
        // An explicit null means GitHub has no review decision; an absent field
        // means the provider did not observe that fact.
        None if request.review_decision.is_present() => Some(ObservedReviewDecision::None),
        _ => None,
    };
    let review_requested_from_owner = operator_login.and_then(|operator| {
        let requests = request.review_requests.get()?;
        let nodes = requests.nodes.get()?;
        if requests.page_info.get().is_some_and(|page| page.has_next_page == Field::Value(true)) {
            return None;
        }
        let mut unidentified_reviewer = false;
        for request in nodes {
            let login = request.get().and_then(|request| login(&request.requested_reviewer));
            match login {
                Some(login) if login.eq_ignore_ascii_case(operator) => return Some(true),
                Some(_) => {}
                // A team request does not reveal whether the operator belongs to it.
                None => unidentified_reviewer = true,
            }
        }
        (!unidentified_reviewer).then_some(false)
    });
    ChangeRequestStatus {
        title: Observation { value: request.title.as_deref().map(str::to_string), observed_at },
        author: Observation { value: login(&request.author).map(str::to_string), observed_at },
        review_decision: Observation { value: review_decision, observed_at },
        review_requested_from_owner: Observation { value: review_requested_from_owner, observed_at },
        state: Observation { value: state, observed_at },
        head_sha: Observation { value: head_sha, observed_at },
        checks: Observation { value: checks, observed_at },
        failing_checks,
        review: ChangeRequestReviewObservation { actionable_at_head: Observation { value: actionable_at_head, observed_at } },
        mergeable: Observation { value: mergeable, observed_at },
    }
}

fn actionable_author(item: &GithubComment, pr_author: Option<&str>, review_bot_login: &str, crew_logins: &HashSet<&str>) -> bool {
    let Some(login) = login(&item.author) else { return false };
    if crew_logins.contains(login) || Some(login) == pr_author {
        return false;
    }
    // Only the configured review bot may contribute bot feedback.
    let app = item.author.get().is_some_and(|author| author.kind.as_deref() == Some("Bot"));
    let is_bot = app || login.ends_with("[bot]");
    !is_bot || (app && login == review_bot_login)
}

fn substantive_feedback(item: &GithubComment, review_bot_login: &str) -> bool {
    let raw = item.body.as_deref().unwrap_or_default();
    !raw.trim().is_empty()
        // A review wake is for findings the crew still has to act on (#3083).
        && !(login(&item.author) == Some(review_bot_login) && review_findings(raw) == Some(0))
}

/// The findings a `<!-- review-findings: N -->` marker on a comment's last line counts; a
/// marker elsewhere (quoted, say) counts nothing.
fn review_findings(body: &str) -> Option<u64> {
    let last = body.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    last.strip_prefix("<!--")?.strip_suffix("-->")?.trim().strip_prefix("review-findings:")?.trim().parse().ok()
}

fn github_comment_id(comment: &GithubComment) -> Option<u64> {
    comment.database_id.get().copied().or_else(|| comment.full_database_id.get().map(|id| id.0))
}

fn check_failed(check: &GithubCheck) -> bool {
    matches!(check.conclusion.as_deref(), Some("FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE"))
        || matches!(check.state.as_deref(), Some("FAILURE" | "ERROR"))
}

/// A check run's `name`, `url` and `databaseId`, or a commit status's `context`, `targetUrl` and
/// node `id`.
fn failing_check(check: &GithubCheck) -> Option<FailingCheck> {
    let (name, url, run) = match check.name.as_deref() {
        Some(name) => (name, &check.url, check.database_id.get()?.to_string()),
        None => (check.context.as_deref()?, &check.target_url, check.id.as_deref()?.to_string()),
    };
    Some(FailingCheck { name: name.to_string(), url: url.as_deref().map(str::to_string), run })
}

fn check_pending(check: &GithubCheck) -> bool {
    check.conclusion.is_null()
        || matches!(check.status.as_deref(), Some("QUEUED" | "IN_PROGRESS" | "WAITING" | "PENDING"))
        || matches!(check.state.as_deref(), Some("PENDING" | "EXPECTED"))
}

#[cfg(test)]
mod tests {
    use flotilla_resources::{FailingCheck, ObservedChangeRequestState, ObservedChecks, ObservedMergeability, ObservedReviewDecision};

    use super::{
        github_repository, parse_gh_observation, parse_gh_observation_with_crew_identity, parse_gh_observation_with_identity,
        parse_gh_observation_with_review_bot, ChangeRequestKey, DEFAULT_REVIEW_BOT_LOGIN,
    };

    fn key(service: &str, scope: &str) -> ChangeRequestKey {
        let address = flotilla_resources::address::stored_change_request_address(service, scope, 42, &[]).expect("address");
        ChangeRequestKey::new("flotilla", address).expect("key")
    }

    // #3359: a key's identity is its Address, so every spelling of one change
    // request is one key, and a key names only a change request.
    #[test]
    fn spellings_of_one_change_request_are_one_key() {
        assert_eq!(key("github.com", "Flotilla-Org/Flotilla"), key("github", "flotilla-org/flotilla"));
        assert_ne!(key("github.com", "flotilla-org/flotilla"), key("github.com", "flotilla-org/cleat"));
        let issue = flotilla_resources::address::stored_issue_address("github.com", "flotilla-org/flotilla", 42, &[]).expect("issue");
        assert!(ChangeRequestKey::new("flotilla", issue).is_err());
    }

    // `gh` reads only the built-in GitHub forge; another forge is refused
    // before any command runs.
    #[test]
    fn gh_reads_only_the_github_forge() {
        assert_eq!(github_repository(&key("github.com", "Flotilla-Org/Flotilla")).ok(), Some("flotilla-org/flotilla"));
        assert!(github_repository(&key("lab", "team/repo")).is_err());
    }

    fn review_actionable(request: serde_json::Value) -> bool {
        parse_gh_observation(&request.to_string(), "2026-09-30T12:00:00Z".parse().expect("time"))
            .expect("parse review")
            .review
            .actionable_at_head
            .value
            .expect("review observation")
    }

    #[test]
    fn approval_supersedes_requested_changes_even_when_old_review_has_feedback() {
        let request = serde_json::json!({
            "reviewDecision": "APPROVED", "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "reviews": {"nodes": [
                {"fullDatabaseId": "1", "submittedAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"},
                 "state": "CHANGES_REQUESTED", "body": "Please fix this"},
                {"fullDatabaseId": "2", "submittedAt": "2026-09-30T11:30:00Z", "author": {"login": "reviewer"},
                 "state": "APPROVED", "body": ""}
            ]}
        });
        assert!(!review_actionable(request));
    }

    #[test]
    fn commented_feedback_after_approval_is_actionable() {
        let request = serde_json::json!({
            "reviewDecision": "APPROVED", "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "reviews": {"nodes": [
                {"fullDatabaseId": "1", "submittedAt": "2026-09-30T09:00:00Z", "author": {"login": "reviewer"},
                 "state": "CHANGES_REQUESTED", "body": "Please fix this"},
                {"fullDatabaseId": "2", "submittedAt": "2026-09-30T10:30:00Z", "author": {"login": "reviewer"},
                 "state": "APPROVED", "body": ""},
                {"fullDatabaseId": "3", "submittedAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"},
                 "state": "COMMENTED", "body": "One more concern"}
            ]}
        });
        assert!(review_actionable(request));
    }

    #[test]
    fn resolved_review_thread_does_not_wake_crew() {
        let mut request = serde_json::json!({
            "reviewDecision": null, "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "reviewThreads": {"nodes": [{"isResolved": true, "comments": {"nodes": [{
                "fullDatabaseId": "42", "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "body": "Please fix"
            }]}}]}
        });
        assert!(!review_actionable(request.clone()));
        request["reviewThreads"]["nodes"][0]["isResolved"] = false.into();
        assert!(review_actionable(request));
    }

    #[test]
    fn only_configured_bot_identity_is_actionable() {
        let request = serde_json::json!({
            "reviewDecision": null, "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "comments": {"nodes": [{"databaseId": 42, "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "review-helper", "__typename": "Bot"}, "body": "Please fix"}]}
        });
        let observed_at = "2026-09-30T12:00:00Z".parse().expect("time");
        assert!(!review_actionable(request.clone()));
        assert_eq!(
            parse_gh_observation_with_review_bot(&request.to_string(), observed_at, "review-helper")
                .expect("parse")
                .review
                .actionable_at_head
                .value,
            Some(true)
        );
    }

    #[test]
    fn crew_markers_are_accepted_only_from_configured_credential_actor() {
        let mut request = serde_json::json!({
            "reviewDecision": null, "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "reviews": {"nodes": [{"fullDatabaseId": "77", "submittedAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "state": "COMMENTED", "body": "Please fix"}]},
            "comments": {"nodes": [{"databaseId": 88, "createdAt": "2026-09-30T12:00:00Z",
                "author": {"login": "other-app"}, "body": "<!-- pr-shepherd-addresses:77 -->"}]}
        });
        let observed_at = "2026-09-30T13:00:00Z".parse().expect("time");
        let observe = |request: &serde_json::Value, crew_logins: &[String]| {
            parse_gh_observation_with_crew_identity(&request.to_string(), observed_at, DEFAULT_REVIEW_BOT_LOGIN, None, crew_logins)
                .expect("parse")
                .review
                .actionable_at_head
                .value
        };
        let configured = ["crew-app".to_string()];
        assert_eq!(observe(&request, &configured), Some(true));
        assert_eq!(observe(&request, &[]), Some(true));
        assert_eq!(observe(&request, &["crew-app".to_string(), "other-app".to_string()]), Some(false));
        request["comments"]["nodes"][0]["author"]["login"] = "crew-app".into();
        assert_eq!(observe(&request, &configured), Some(false));
    }

    #[test]
    fn bot_chatter_empty_reviews_and_author_acknowledgments_do_not_wake_crew() {
        let mut request = serde_json::json!({
            "reviewDecision": null, "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "comments": {"nodes": [
                {"databaseId": 1, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "codecov", "__typename": "Bot"}, "body": "Coverage dropped"},
                {"databaseId": 2, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "author", "__typename": "User"}, "body": "Thanks"}
            ]},
            "reviews": {"nodes": [
                {"fullDatabaseId": "3", "submittedAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"}, "state": "APPROVED", "body": ""},
                {"fullDatabaseId": "4", "submittedAt": "2026-09-30T11:00:00Z", "author": {"login": "other"}, "state": "COMMENTED", "body": ""}
            ]}
        });
        assert!(!review_actionable(request.clone()));
        request["comments"]["nodes"].as_array_mut().expect("comments").push(serde_json::json!({
            "databaseId": 5, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "claude", "__typename": "Bot"},
            "body": "Please fix the race"
        }));
        assert!(review_actionable(request));
    }

    // A review wake is for findings the crew still has to act on. The
    // configured bot's last-line `<!-- review-findings: 0 -->` marker says it found none; every
    // other comment, a bot's without that marker and anyone else's with it included, is feedback.
    #[test]
    fn only_the_bots_findings_marker_quiets_a_review() {
        let observe = |body: &str, login: &str, typename: &str| {
            review_actionable(serde_json::json!({
                "reviewDecision": null, "author": {"login": "author"},
                "headRefOid": "new-head",
                "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
                "comments": {"nodes": [
                    // The previous round at the old head, answered by the crew before it pushed.
                    {"databaseId": 1, "createdAt": "2026-09-30T09:00:00Z", "author": {"login": "claude", "__typename": "Bot"},
                     "body": "**Review**\n\n1. The retry loop never ends."},
                    {"databaseId": 2, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": login, "__typename": typename},
                     "body": body}
                ]}
            }))
        };
        assert!(!observe("Looks settled; see the threads above.\n\n<!-- review-findings: 0 -->", "claude", "Bot"));
        for finding in [
            "**Re-review (static)**\n\nI found no new issues. The earlier points are resolved in abc123.",
            "No new issues found in the parser.\n\n1. The new cap drops queued episodes.\n\n<!-- review-findings: 1 -->",
            // Only a marker on the last line counts; a quoted one does not.
            "Please fix the race.\n\nThe bot now ends with `<!-- review-findings: 0 -->`.\n\n1. Rename `run`.",
        ] {
            assert!(observe(finding, "claude", "Bot"), "{finding}");
        }
        assert!(observe("LGTM.\n\n<!-- review-findings: 0 -->", "reviewer", "User"), "only the configured bot's marker counts");
    }

    // #3083 review: a formal changes-requested review from the bot stays
    // actionable whatever its body says; only comment-style reviews are quieted
    // by the findings marker.
    #[test]
    fn bot_changes_requested_review_stays_actionable_despite_quiet_body() {
        let request = serde_json::json!({
            "reviewDecision": "CHANGES_REQUESTED", "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "reviews": {"nodes": [{"fullDatabaseId": "9", "submittedAt": "2026-09-30T11:00:00Z",
                "author": {"login": "claude", "__typename": "Bot"}, "state": "CHANGES_REQUESTED",
                "body": "No new issues found.\n\n<!-- review-findings: 0 -->"}]}
        });
        assert!(review_actionable(request));
    }

    #[test]
    fn marker_in_non_crew_comment_cannot_suppress_feedback() {
        let request = serde_json::json!({
            "reviewDecision": null, "author": {"login": "author"},
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z"}}]},
            "comments": {"nodes": [
                {"databaseId": 42, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"}, "body": "Please fix"},
                {"databaseId": 43, "createdAt": "2026-09-30T11:30:00Z", "author": {"login": "other"},
                 "body": "<!-- pr-shepherd-addresses:42 -->"}
            ]}
        });
        assert!(review_actionable(request));
    }

    #[test]
    fn parses_gh_observation_vocabulary() {
        let status = parse_gh_observation(
            r#"{"state":"MERGED","headRefOid":"abc","statusCheckRollup":[{"conclusion":"SUCCESS","status":"COMPLETED"}],"reviewDecision":"CHANGES_REQUESTED","mergeable":"CONFLICTING"}"#,
            "2026-08-03T20:00:00Z".parse().expect("time"),
        )
        .expect("parse");
        assert_eq!(status.state.value, Some(ObservedChangeRequestState::Merged));
        assert_eq!(status.checks.value, Some(ObservedChecks::Pass));
        assert_eq!(status.review.actionable_at_head.value, Some(true));
        assert_eq!(status.mergeable.value, Some(ObservedMergeability::Conflicting));
    }

    #[test]
    fn observes_presentation_fields_and_configured_operator_request() {
        let observed_at = "2026-10-01T12:00:00Z".parse().expect("time");
        let status = parse_gh_observation_with_identity(
            r#"{"title":"Keep metadata current","state":"OPEN","isDraft":true,"author":{"login":"contributor"},"reviewDecision":"APPROVED","reviewRequests":{"nodes":[{"requestedReviewer":{"login":"owner"}}]}}"#,
            observed_at,
            DEFAULT_REVIEW_BOT_LOGIN,
            Some("OWNER"),
        )
        .expect("parse");
        assert_eq!(status.title.value.as_deref(), Some("Keep metadata current"));
        assert_eq!(status.author.value.as_deref(), Some("contributor"));
        assert_eq!(status.state.value, Some(ObservedChangeRequestState::Draft));
        assert_eq!(status.review_decision.value, Some(ObservedReviewDecision::Approved));
        assert_eq!(status.review_requested_from_owner.value, Some(true));
        assert_eq!(status.title.observed_at, observed_at);
    }

    #[test]
    fn operator_request_is_unknown_without_identity_or_with_team_request() {
        let observed_at = "2026-10-01T12:00:00Z".parse().expect("time");
        let request = r#"{"state":"OPEN","reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"Team"}}]}}"#;
        let unset = parse_gh_observation_with_identity(request, observed_at, DEFAULT_REVIEW_BOT_LOGIN, None).expect("parse");
        assert_eq!(unset.review_requested_from_owner.value, None);
        let team = parse_gh_observation_with_identity(request, observed_at, DEFAULT_REVIEW_BOT_LOGIN, Some("owner")).expect("parse");
        assert_eq!(team.review_requested_from_owner.value, None);
    }

    #[test]
    fn review_decision_distinguishes_changes_requested_from_review_required() {
        let observed_at = "2026-10-01T12:00:00Z".parse().expect("time");
        for (decision, expected) in
            [("CHANGES_REQUESTED", ObservedReviewDecision::ChangesRequested), ("REVIEW_REQUIRED", ObservedReviewDecision::Required)]
        {
            let request = serde_json::json!({"state": "OPEN", "reviewDecision": decision});
            let status = parse_gh_observation(&request.to_string(), observed_at).expect("parse");
            assert_eq!(status.review_decision.value, Some(expected));
        }
    }

    #[test]
    fn draft_pr_is_not_ready_for_a_crew_claim() {
        let status = parse_gh_observation(
            r#"{"state":"OPEN","isDraft":true,"headRefOid":"abc","statusCheckRollup":[],"reviewDecision":null,"mergeable":"MERGEABLE"}"#,
            "2026-08-03T20:00:00Z".parse().expect("time"),
        )
        .expect("parse draft");
        assert_eq!(status.state.value, Some(ObservedChangeRequestState::Draft));
    }

    // A failed check run is named with its run's URL and id, and a failed commit status by its
    // context, target URL and id; passing checks are not listed.
    #[test]
    fn failing_checks_are_named_with_their_links() {
        let status = parse_gh_observation(
            &serde_json::json!({"state": "OPEN", "headRefOid": "abc", "statusCheckRollup": [
                {"databaseId": 7, "name": "test", "url": "https://github.com/o/r/runs/7", "conclusion": "FAILURE", "status": "COMPLETED"},
                {"databaseId": 8, "name": "lint", "url": "https://github.com/o/r/runs/8", "conclusion": "SUCCESS", "status": "COMPLETED"},
                {"id": "SC_kwDOdeploy", "context": "ci/deploy", "targetUrl": null, "state": "ERROR"},
            ]})
            .to_string(),
            "2026-08-03T20:00:00Z".parse().expect("time"),
        )
        .expect("parse");
        assert_eq!(status.checks.value, Some(ObservedChecks::Fail));
        assert_eq!(
            status.failing_checks,
            [
                FailingCheck { name: "test".into(), url: Some("https://github.com/o/r/runs/7".into()), run: "7".into() },
                FailingCheck { name: "ci/deploy".into(), url: None, run: "SC_kwDOdeploy".into() },
            ]
        );
    }

    #[test]
    fn classic_success_status_without_check_run_fields_passes() {
        let status = parse_gh_observation(
            r#"{"state":"OPEN","headRefOid":"abc","statusCheckRollup":[{"state":"SUCCESS"}],"reviewDecision":"APPROVED","mergeable":"MERGEABLE"}"#,
            "2026-08-03T20:00:00Z".parse().expect("time"),
        )
        .expect("parse");
        assert_eq!(status.checks.value, Some(ObservedChecks::Pass));
    }

    #[test]
    fn explicit_null_review_decision_is_not_actionable() {
        let status = parse_gh_observation(
            r#"{"state":"OPEN","headRefOid":"abc","statusCheckRollup":[],"reviewDecision":null,"mergeable":"MERGEABLE"}"#,
            "2026-08-03T20:00:00Z".parse().expect("time"),
        )
        .expect("parse");
        assert_eq!(status.review.actionable_at_head.value, Some(false));
        assert_eq!(status.review_decision.value, Some(ObservedReviewDecision::None));
        let absent = parse_gh_observation(r#"{"state":"OPEN"}"#, "2026-08-03T20:00:00Z".parse().expect("time")).expect("parse");
        assert_eq!(absent.review_decision.value, None);
    }
}
