//! The webhooks GitHub sends about what the forge holds. Each is one of GitHub's published examples
//! (`fixtures/github-webhooks`, whose README says which) with the forge's values in place of the
//! example's, so that it has every field GitHub sends.

use serde_json::{json, Value};

use super::{check_runs, numbered, run_state, time, GitHub, Refused, Shapes};
use crate::model::{Comment, Item, PullFacts, RepoRef, Repository, Review, ReviewState};

const PULL_REQUEST: &str = include_str!("../../fixtures/github-webhooks/pull_request.json");
const PULL_REQUEST_REVIEW: &str = include_str!("../../fixtures/github-webhooks/pull_request_review.json");
const CHECK_RUN: &str = include_str!("../../fixtures/github-webhooks/check_run.json");
const CHECK_SUITE: &str = include_str!("../../fixtures/github-webhooks/check_suite.json");
const ISSUE_COMMENT: &str = include_str!("../../fixtures/github-webhooks/issue_comment.json");
const ISSUES: &str = include_str!("../../fixtures/github-webhooks/issues.json");

/// The repository the examples are of.
const EXAMPLE_OWNER: &str = "Codertocat";
const EXAMPLE_NAME: &str = "Hello-World";

/// One webhook, unsigned.
#[derive(Debug, Clone, PartialEq)]
pub struct Webhook {
    /// What GitHub names it in `X-GitHub-Event`.
    pub event: &'static str,
    pub body: Value,
}

/// What a webhook is about.
#[derive(Debug, Clone, Copy)]
pub enum About<'a> {
    /// A pull request, `opened`, `synchronize` (pushed to) or `closed`.
    Pull,
    /// A review of it, `submitted`.
    Review(&'a Review),
    /// A comment on it or on an issue, `created`.
    Comment(&'a Comment),
    /// The check run of its head that has this place among them, counted from 1: `created` or
    /// `completed`.
    CheckRun(u64),
    /// Its head's check runs together, `completed`.
    CheckSuite,
    /// An issue, `edited`, `labeled` or `closed`.
    Issue,
}

impl GitHub {
    /// The webhook GitHub sends when `action` happened to item `number` of `repo`, as it is now.
    pub fn webhook(&self, repo: &RepoRef, number: u64, about: About<'_>, action: &str) -> Result<Webhook, Refused> {
        let repository = self.repository(&repo.owner, &repo.name)?;
        let runs = self.runs();
        let shapes = Shapes(&repository, &runs);
        let item = numbered(&repository, &number.to_string())?;
        let pull = || item.pull.as_ref().ok_or_else(super::not_found);
        let (event, mut body) = match about {
            About::Pull => {
                let mut body = example(PULL_REQUEST, &repository);
                body["number"] = number.into();
                overlay(&mut body["pull_request"], shapes.pull(item));
                body["pull_request"]["merged"] = pull()?.merged_at.is_some().into();
                body["after"] = pull()?.head_sha.clone().into();
                if action != "synchronize" {
                    let body = body.as_object_mut().expect("an example is an object");
                    body.remove("before");
                    body.remove("after");
                }
                ("pull_request", body)
            }
            About::Review(review) => {
                let mut body = example(PULL_REQUEST_REVIEW, &repository);
                overlay(&mut body["pull_request"], shapes.pull(item));
                let page = shapes.web(&format!("pull/{number}#pullrequestreview-{}", review.id));
                let pull = shapes.api(&format!("pulls/{number}"));
                let given = json!({ "id": review.id, "user": shapes.user(&review.user), "body": review.body, "commit_id": review.commit_id,
                    "submitted_at": time(review.submitted_at), "state": state(review.state), "html_url": page, "pull_request_url": pull,
                    "_links": { "html": { "href": page }, "pull_request": { "href": pull } } });
                overlay(&mut body["review"], given);
                ("pull_request_review", body)
            }
            About::Comment(comment) => {
                let mut body = example(ISSUE_COMMENT, &repository);
                overlay(&mut body["issue"], shapes.issue(item));
                let own = shapes.api(&format!("issues/comments/{}", comment.id));
                let given = json!({ "id": comment.id, "url": own, "issue_url": shapes.api(&format!("issues/{number}")),
                    "html_url": shapes.web(&format!("issues/{number}#issuecomment-{}", comment.id)), "user": shapes.user(&comment.user),
                    "created_at": time(comment.created_at), "updated_at": time(comment.created_at), "body": comment.body });
                overlay(&mut body["comment"], given);
                ("issue_comment", body)
            }
            About::CheckRun(run) => {
                let sha = &pull()?.head_sha;
                let found = check_runs(&repository, &runs, sha).into_iter().find(|(id, ..)| id % 1000 == run);
                let (id, state, at) = found.ok_or_else(super::not_found)?;
                let mut body = example(CHECK_RUN, &repository);
                let mut own = shapes.check_run(sha, id, state, at);
                // A reply to a read names no pull request of a run's, and the webhook does.
                own.as_object_mut().expect("a check run").remove("pull_requests");
                overlay(&mut body["check_run"], own);
                body["check_run"]["check_suite"]["head_branch"] = pull()?.head_branch.clone().into();
                body["check_run"]["check_suite"]["head_sha"] = sha.clone().into();
                of_pull(&mut body["check_run"]["check_suite"]["pull_requests"][0], &shapes, item, pull()?);
                of_pull(&mut body["check_run"]["pull_requests"][0], &shapes, item, pull()?);
                ("check_run", body)
            }
            About::CheckSuite => {
                let (sha, checks) = (&pull()?.head_sha, pull()?.checks.ok_or_else(super::not_found)?);
                let (status, conclusion) = run_state(checks);
                let mut body = example(CHECK_SUITE, &repository);
                let suite = json!({ "id": item.id, "head_branch": pull()?.head_branch, "head_sha": sha, "after": sha, "status": status,
                    "conclusion": conclusion, "url": shapes.api(&format!("check-suites/{}", item.id)),
                    "check_runs_url": shapes.api(&format!("check-suites/{}/check-runs", item.id)),
                    "latest_check_runs_count": check_runs(&repository, &runs, sha).len(), "head_commit": { "id": sha } });
                overlay(&mut body["check_suite"], suite);
                of_pull(&mut body["check_suite"]["pull_requests"][0], &shapes, item, pull()?);
                ("check_suite", body)
            }
            About::Issue => {
                let mut body = example(ISSUES, &repository);
                overlay(&mut body["issue"], shapes.issue(item));
                if action == "labeled" {
                    body["label"] = body["issue"]["labels"].as_array().and_then(|labels| labels.last()).cloned().unwrap_or_default();
                }
                ("issues", body)
            }
        };
        body["action"] = action.into();
        overlay(&mut body["repository"], shapes.repository());
        Ok(Webhook { event, body })
    }
}

/// An example, of `repository` instead of its own.
fn example(text: &str, repository: &Repository) -> Value {
    let text = text.replace(EXAMPLE_OWNER, &repository.owner).replace(EXAMPLE_NAME, &repository.name);
    serde_json::from_str(&text).expect("GitHub's example is JSON")
}

/// Puts the values of `given` in place of those `example` has, and leaves the example's others.
fn overlay(example: &mut Value, given: Value) {
    match (example, given) {
        (Value::Object(example), Value::Object(given)) => {
            for (name, value) in given {
                overlay(example.entry(name).or_insert(Value::Null), value);
            }
        }
        (example, given) => *example = given,
    }
}

/// A pull request as a check run and a check suite name it.
fn of_pull(example: &mut Value, shapes: &Shapes<'_>, item: &Item, pull: &PullFacts) {
    let given = json!({ "url": shapes.api(&format!("pulls/{}", item.number)), "id": item.id, "number": item.number,
        "head": { "ref": pull.head_branch, "sha": pull.head_sha }, "base": { "ref": pull.base_branch } });
    overlay(example, given);
}

/// A review's state as webhooks have it, in small letters.
fn state(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Approved => "approved",
        ReviewState::RequestChanges => "changes_requested",
        ReviewState::Comment | ReviewState::RequestReview | ReviewState::Pending => "commented",
    }
}
