//! The forge as GitHub's `gh` reads it: `gh api` calls answered from a [`FakeForge`]'s items, in
//! GitHub's own shapes and at the size GitHub's replies have (a pull request is about 20 KB, 100 of
//! them 2 MB). flotilla's GitHub client and providers read GitHub through `gh` alone, so a program
//! that hands its arguments to [`GitHub::gh`] and prints the answer is all they need of it.
//!
//! It answers the reads those providers make and refuses every other call. A REST reply carries an
//! ETag, and a request that names it is answered `304`. [`webhook`] has what GitHub sends of itself.

pub mod webhook;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Utc};
use http::StatusCode;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use url::form_urlencoded;

use crate::model::{CheckState, FakeForge, Item, ItemState, MergeStatus, Repository, ReviewState, StateFilter};
use crate::render::time;

const API: &str = "https://api.github.com";
const WEB: &str = "https://github.com";
/// How many check runs a commit with any has.
pub const CHECK_RUNS: u64 = 20;
/// What GitHub gives where a request names no page size.
const PER_PAGE: usize = 30;

/// What `gh` printed, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhAnswer {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// One forge of a [`FakeForge`], as github.com.
pub struct GitHub {
    forge: Arc<FakeForge>,
    mount: String,
    /// How far the check runs of each commit are that [`Self::set_check_runs`] was told of.
    runs: Mutex<Runs>,
}

type Runs = HashMap<String, RunsSoFar>;

/// Of a commit's check runs, those there are and those that have passed, both the first so many.
#[derive(Debug, Clone, Copy)]
struct RunsSoFar {
    created: u64,
    passed: u64,
}

/// One REST reply before its headers.
struct Reply {
    body: Value,
    more: bool,
}

/// Why GitHub refused a request, and with what status.
pub type Refused = (StatusCode, String);

impl GitHub {
    /// The forge mounted as `mount`.
    pub fn new(forge: Arc<FakeForge>, mount: impl Into<String>) -> Self {
        Self { forge, mount: mount.into(), runs: Mutex::default() }
    }

    /// Of the check runs of commit `sha`, only the first `created` exist and only the first `passed`
    /// of them have passed. The last of them all always is as the forge has the commit's checks. A
    /// commit never told of has every run, and all but the last have passed.
    pub fn set_check_runs(&self, sha: &str, created: u64, passed: u64) {
        self.runs().insert(sha.to_owned(), RunsSoFar { created, passed });
    }

    fn runs(&self) -> MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `gh` run with `args` answers.
    pub fn gh(&self, args: &[String]) -> GhAnswer {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        match args.as_slice() {
            ["--version"] => printed("gh version 2.80.0\n".into()),
            ["auth", "status", ..] => printed(String::new()),
            ["api", "graphql", rest @ ..] => match rest.iter().find_map(|arg| arg.strip_prefix("query=")) {
                Some(query) => self.graphql(query),
                None => refused("a GraphQL call names no query"),
            },
            ["api", rest @ ..] => self.api(rest),
            _ => refused(&format!("this GitHub does not answer `gh {}`", args.join(" "))),
        }
    }

    fn api(&self, args: &[&str]) -> GhAnswer {
        let (mut endpoint, mut include, mut held, mut filter) = (None, false, None, None);
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--include" => include = true,
                "--jq" => filter = args.next(),
                "-H" => held = args.next().and_then(|header| header.strip_prefix("If-None-Match: ")).or(held),
                named if endpoint.is_none() && !named.starts_with('-') => endpoint = Some(named),
                other => return refused(&format!("this GitHub reads no `{other}`")),
            }
        }
        let Some(endpoint) = endpoint else { return refused("no endpoint named") };
        let reply = match self.read(endpoint) {
            Ok(reply) => reply,
            Err((status, message)) => {
                let body = json!({ "message": message, "status": status.as_str() });
                let stdout = if include { format!("{}\r\n{body}", head(status, None, false)) } else { body.to_string() };
                return GhAnswer { stdout, stderr: format!("gh: {message} (HTTP {})\n", status.as_u16()), exit_code: 1 };
            }
        };
        if let Some(filter) = filter {
            // The one filter flotilla asks for: a field by name.
            return match reply.body[filter.trim_start_matches('.')].as_str() {
                Some(value) => printed(format!("{value}\n")),
                None => refused(&format!("`{filter}` names no text")),
            };
        }
        let body = reply.body.to_string();
        let etag = format!("W/\"{}\"", hex::encode(Sha256::digest(body.as_bytes())));
        if held == Some(etag.as_str()) {
            // `gh` ends with 1 for any answer but a success.
            let stdout = format!("{}\r\n", head(StatusCode::NOT_MODIFIED, Some(&etag), false));
            return GhAnswer { stdout, stderr: "gh: HTTP 304\n".into(), exit_code: 1 };
        }
        printed(if include { format!("{}\r\n{body}", head(StatusCode::OK, Some(&etag), reply.more)) } else { body })
    }

    fn read(&self, endpoint: &str) -> Result<Reply, Refused> {
        let (path, query) = endpoint.split_once('?').unwrap_or((endpoint, ""));
        let query = Query(form_urlencoded::parse(query.as_bytes()).into_owned().collect());
        let segments = path.split('/').collect::<Vec<_>>();
        if segments == ["search", "issues"] {
            return self.search(&query);
        }
        let ["repos", owner, name, rest @ ..] = segments.as_slice() else { return Err(not_found()) };
        let repository = self.repository(owner, name)?;
        let runs = self.runs();
        let shapes = Shapes(&repository, &runs);
        match rest {
            [] => Ok(Reply { body: shapes.repository(), more: false }),
            ["pulls"] => {
                let head = query.get("head").map(|head| head.split_once(':').map_or(head, |(_, branch)| branch).to_owned());
                let of = |item: &&Item| item.pull.as_ref().is_some_and(|pull| head.as_ref().is_none_or(|head| pull.head_branch == *head));
                Ok(query.page(listed(&repository, query.state()?).iter().copied().filter(of).collect(), |item| shapes.pull(item)))
            }
            ["pulls", number] => {
                let item = numbered(&repository, number)?;
                item.pull.as_ref().ok_or_else(not_found)?;
                Ok(Reply { body: shapes.pull(item), more: false })
            }
            ["issues"] => {
                let labels = query.get("labels").map(|labels| labels.split(',').map(str::to_owned).collect::<Vec<_>>()).unwrap_or_default();
                let of = |item: &&Item| labels.iter().all(|label| item.labels.contains(label));
                // As GitHub's, a listing of issues holds the pull requests too.
                Ok(query.page(listed(&repository, query.state()?).into_iter().filter(of).collect(), |item| shapes.issue(item)))
            }
            ["issues", number] => Ok(Reply { body: shapes.issue(numbered(&repository, number)?), more: false }),
            ["commits", sha, "status"] => {
                let body = json!({ "state": "pending", "statuses": [], "sha": sha, "total_count": 0, "repository": shapes.minimal_repository(),
                    "commit_url": shapes.api(&format!("commits/{sha}")), "url": shapes.api(&format!("commits/{sha}/status")) });
                Ok(Reply { body, more: false })
            }
            ["commits", sha, "check-runs"] => {
                let runs = check_runs(&repository, &runs, sha).into_iter().map(|(id, state, at)| shapes.check_run(sha, id, state, at));
                let runs = runs.collect::<Vec<_>>();
                Ok(Reply { body: json!({ "total_count": runs.len(), "check_runs": runs }), more: false })
            }
            _ => Err(not_found()),
        }
    }

    fn search(&self, query: &Query) -> Result<Reply, Refused> {
        let terms = query.get("q").unwrap_or_default();
        let scope = terms.split_whitespace().find_map(|term| term.strip_prefix("repo:")).and_then(|scope| scope.split_once('/'));
        let (owner, name) = scope.ok_or((StatusCode::UNPROCESSABLE_ENTITY, "a search names one repository".to_owned()))?;
        let repository = self.repository(owner, name)?;
        let words = terms.split_whitespace().filter(|term| !term.contains(':')).map(str::to_lowercase).collect::<Vec<_>>();
        let of = |item: &&Item| {
            let text = format!("{} {}", item.title, item.body).to_lowercase();
            !item.is_pull() && words.iter().all(|word| text.contains(word))
        };
        let found = listed(&repository, StateFilter::Open).into_iter().filter(of).collect::<Vec<_>>();
        let total = found.len();
        let runs = self.runs();
        let Reply { body, more } = query.page(found, |item| Shapes(&repository, &runs).issue(item));
        Ok(Reply { body: json!({ "total_count": total, "incomplete_results": false, "items": body }), more })
    }

    /// The one GraphQL query the providers make of an unpaged history: `prN: pullRequest(number:N)`
    /// for each change request bound.
    fn graphql(&self, query: &str) -> GhAnswer {
        let named = |field: &str| query.split_once(field)?.1.split('"').nth(1).map(str::to_owned);
        let (Some(owner), Some(name)) = (named("repository(owner:"), named("name:")) else {
            return refused("a GraphQL query names no repository");
        };
        let repository = match self.repository(&owner, &name) {
            Ok(repository) => repository,
            Err((_, message)) => return refused(&message),
        };
        let runs = self.runs();
        let mut answers = Map::new();
        let mut errors = Vec::new();
        for number in query.split("pullRequest(number:").skip(1).filter_map(|rest| rest.split(')').next()) {
            let field = format!("pr{number}");
            let pull = numbered(&repository, number).ok().filter(|item| item.is_pull());
            if pull.is_none() {
                errors.push(json!({ "type": "NOT_FOUND", "path": ["repository", field], "message": "Could not resolve to a PullRequest" }));
            }
            answers.insert(field, pull.map_or(Value::Null, |item| Shapes(&repository, &runs).observed(item)));
        }
        let mut document = json!({ "data": { "rateLimit": { "cost": 1 }, "repository": answers } });
        let failed = !errors.is_empty();
        if failed {
            document["errors"] = errors.into();
        }
        let stdout = format!("{}\r\n{document}", head(StatusCode::OK, None, false));
        GhAnswer { stdout, stderr: String::new(), exit_code: failed.into() }
    }

    fn repository(&self, owner: &str, name: &str) -> Result<Repository, Refused> {
        let forges = self.forge.snapshot();
        let held = forges.get(&self.mount).and_then(|forge| forge.repositories.get(&format!("{owner}/{name}")));
        held.cloned().ok_or_else(not_found)
    }
}

/// A request's parameters.
struct Query(Vec<(String, String)>);

impl Query {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    fn number(&self, name: &str, unnamed: usize) -> usize {
        self.get(name).and_then(|value| value.parse().ok()).unwrap_or(unnamed)
    }

    fn state(&self) -> Result<StateFilter, Refused> {
        let state = self.get("state").unwrap_or("open");
        StateFilter::parse(state).ok_or_else(|| (StatusCode::UNPROCESSABLE_ENTITY, format!("no state `{state}`")))
    }

    fn page(&self, items: Vec<&Item>, shape: impl Fn(&Item) -> Value) -> Reply {
        let (page, take) = (self.number("page", 1).max(1), self.number("per_page", PER_PAGE).clamp(1, 100));
        let before = (page - 1).saturating_mul(take);
        Reply { more: items.len() > before.saturating_add(take), body: items.into_iter().skip(before).take(take).map(shape).collect() }
    }
}

fn printed(stdout: String) -> GhAnswer {
    GhAnswer { stdout, stderr: String::new(), exit_code: 0 }
}

fn refused(why: &str) -> GhAnswer {
    GhAnswer { stdout: String::new(), stderr: format!("gh: {why}\n"), exit_code: 1 }
}

fn not_found() -> Refused {
    (StatusCode::NOT_FOUND, "Not Found".into())
}

/// The status line and headers `gh api --include` prints, less the blank line after them.
fn head(status: StatusCode, etag: Option<&str>, more: bool) -> String {
    let mut head = format!("HTTP/2.0 {status}\r\nContent-Type: application/json; charset=utf-8\r\nX-Ratelimit-Remaining: 4999\r\n");
    if let Some(etag) = etag {
        head.push_str(&format!("Etag: {etag}\r\n"));
    }
    if more {
        head.push_str(&format!("Link: <{API}/next>; rel=\"next\"\r\n"));
    }
    head
}

fn numbered<'a>(repository: &'a Repository, number: &str) -> Result<&'a Item, Refused> {
    number.parse().ok().and_then(|number: u64| repository.items.get(&number)).ok_or_else(not_found)
}

/// Every item admitted, the most recently updated first.
fn listed(repository: &Repository, state: StateFilter) -> Vec<&Item> {
    let mut items = repository.items.values().filter(|item| state.admits(item.state)).collect::<Vec<_>>();
    items.sort_by_key(|item| std::cmp::Reverse((item.updated_at, item.number)));
    items
}

/// The check runs of commit `sha`, by id: the last is as the state set, and the others have passed
/// unless `runs` says that they have not.
fn check_runs(repository: &Repository, runs: &Runs, sha: &str) -> Vec<(u64, CheckState, DateTime<Utc>)> {
    let pull = repository.items.values().find_map(|item| {
        let pull = item.pull.as_ref().filter(|pull| pull.head_sha == sha)?;
        Some((item, pull.checks?))
    });
    let Some((item, state)) = pull else { return Vec::new() };
    let so_far = runs.get(sha).copied().unwrap_or(RunsSoFar { created: CHECK_RUNS, passed: CHECK_RUNS });
    let state = |run| match run {
        CHECK_RUNS => state,
        _ if run <= so_far.passed => CheckState::Success,
        _ => CheckState::Pending,
    };
    (1..=so_far.created).map(|run| (item.id * 1000 + run, state(run), item.created_at)).collect()
}

/// A run's `status` and `conclusion`.
fn run_state(state: CheckState) -> (&'static str, Option<&'static str>) {
    match state {
        CheckState::Pending => ("in_progress", None),
        CheckState::Success => ("completed", Some("success")),
        CheckState::Failure | CheckState::Error => ("completed", Some("failure")),
    }
}

/// `value` with a URL for each of `suffixes`, named as GitHub names it.
fn with_urls(mut value: Value, base: &str, suffixes: &[(&str, &str)]) -> Value {
    for (name, suffix) in suffixes {
        value[*name] = format!("{base}{suffix}").into();
    }
    value
}

const USER_URLS: [(&str, &str); 10] = [
    ("url", ""),
    ("followers_url", "/followers"),
    ("following_url", "/following{/other_user}"),
    ("gists_url", "/gists{/gist_id}"),
    ("starred_url", "/starred{/owner}{/repo}"),
    ("subscriptions_url", "/subscriptions"),
    ("organizations_url", "/orgs"),
    ("repos_url", "/repos"),
    ("events_url", "/events{/privacy}"),
    ("received_events_url", "/received_events"),
];

const REPOSITORY_URLS: [(&str, &str); 38] = [
    ("url", ""),
    ("forks_url", "/forks"),
    ("keys_url", "/keys{/key_id}"),
    ("collaborators_url", "/collaborators{/collaborator}"),
    ("teams_url", "/teams"),
    ("hooks_url", "/hooks"),
    ("issue_events_url", "/issues/events{/number}"),
    ("events_url", "/events"),
    ("assignees_url", "/assignees{/user}"),
    ("branches_url", "/branches{/branch}"),
    ("tags_url", "/tags"),
    ("blobs_url", "/git/blobs{/sha}"),
    ("git_tags_url", "/git/tags{/sha}"),
    ("git_refs_url", "/git/refs{/sha}"),
    ("trees_url", "/git/trees{/sha}"),
    ("statuses_url", "/statuses/{sha}"),
    ("languages_url", "/languages"),
    ("stargazers_url", "/stargazers"),
    ("contributors_url", "/contributors"),
    ("subscribers_url", "/subscribers"),
    ("subscription_url", "/subscription"),
    ("commits_url", "/commits{/sha}"),
    ("git_commits_url", "/git/commits{/sha}"),
    ("comments_url", "/comments{/number}"),
    ("issue_comment_url", "/issues/comments{/number}"),
    ("contents_url", "/contents/{+path}"),
    ("compare_url", "/compare/{base}...{head}"),
    ("merges_url", "/merges"),
    ("archive_url", "/{archive_format}{/ref}"),
    ("downloads_url", "/downloads"),
    ("issues_url", "/issues{/number}"),
    ("pulls_url", "/pulls{/number}"),
    ("milestones_url", "/milestones{/number}"),
    ("notifications_url", "/notifications{?since,all,participating}"),
    ("labels_url", "/labels{/name}"),
    ("releases_url", "/releases{/id}"),
    ("deployments_url", "/deployments"),
    ("mirror_url", "/mirror"),
];

/// A repository's items as GitHub renders them.
struct Shapes<'a>(&'a Repository, &'a Runs);

impl Shapes<'_> {
    fn api(&self, path: &str) -> String {
        format!("{API}/repos/{}/{path}", self.0.full_name())
    }

    fn web(&self, path: &str) -> String {
        format!("{WEB}/{}/{path}", self.0.full_name())
    }

    fn user(&self, login: &str) -> Value {
        let user = json!({
            "login": login, "id": 1, "node_id": "U_kgDOAAAAAQ", "avatar_url": "https://avatars.githubusercontent.com/u/1?v=4",
            "gravatar_id": "", "html_url": format!("{WEB}/{login}"), "type": "User", "user_view_type": "public", "site_admin": false,
        });
        with_urls(user, &format!("{API}/users/{login}"), &USER_URLS)
    }

    fn minimal_repository(&self) -> Value {
        let repository = json!({
            "id": self.0.id, "node_id": "R_kgDOAAAAAQ", "name": self.0.name, "full_name": self.0.full_name(), "private": false,
            "owner": self.user(&self.0.owner), "html_url": format!("{WEB}/{}", self.0.full_name()), "description": null, "fork": false,
        });
        with_urls(repository, &format!("{API}/repos/{}", self.0.full_name()), &REPOSITORY_URLS)
    }

    fn repository(&self) -> Value {
        let mut repository = self.minimal_repository();
        // The forge keeps no time of a repository's own: its first item's stands for them all.
        let made = self.0.items.values().next().map(|item| time(item.created_at));
        let more = json!({
            "git_url": format!("git://github.com/{}.git", self.0.full_name()), "ssh_url": format!("git@github.com:{}.git", self.0.full_name()),
            "clone_url": format!("{WEB}/{}.git", self.0.full_name()), "svn_url": format!("{WEB}/{}", self.0.full_name()), "homepage": null,
            "size": 100_000, "stargazers_count": 1, "watchers_count": 1, "language": "Rust", "has_issues": true, "has_projects": true,
            "has_downloads": true, "has_wiki": true, "has_pages": false, "has_discussions": false, "forks_count": 1, "archived": false,
            "disabled": false, "open_issues_count": self.0.items.len(), "license": null, "allow_forking": true, "is_template": false,
            "web_commit_signoff_required": false, "topics": [], "visibility": "public", "forks": 1, "open_issues": self.0.items.len(),
            "watchers": 1, "default_branch": self.0.default_branch, "created_at": made, "updated_at": made, "pushed_at": made,
            "has_pull_requests": true, "pull_request_creation_policy": "collaborators_only",
        });
        for (name, value) in more.as_object().into_iter().flatten() {
            repository[name] = value.clone();
        }
        repository
    }

    fn labels(&self, names: &[String]) -> Value {
        let labels = names.iter().filter_map(|name| self.0.labels.iter().find(|label| label.name == *name));
        labels
            .map(|label| {
                json!({ "id": label.id, "node_id": "LA_kwDOAAAAAQ", "url": self.api(&format!("labels/{}", label.name)), "name": label.name,
                    "color": label.color, "default": false, "description": "" })
            })
            .collect()
    }

    fn users(&self, logins: &[String]) -> Value {
        logins.iter().map(|login| self.user(login)).collect()
    }

    fn pull(&self, item: &Item) -> Value {
        let pull = item.pull.as_ref().expect("a pull request");
        let end = |branch: &str, sha: &str| {
            json!({ "label": format!("{}:{branch}", self.0.owner), "ref": branch, "sha": sha, "user": self.user(&self.0.owner),
                "repo": self.repository() })
        };
        let own = |suffix: &str| self.api(&format!("pulls/{}{suffix}", item.number));
        let link = |suffix: &str| json!({ "href": own(suffix) });
        json!({
            "url": own(""), "id": item.id, "node_id": "PR_kwDOAAAAAQ", "html_url": self.web(&format!("pull/{}", item.number)),
            "diff_url": self.web(&format!("pull/{}.diff", item.number)), "patch_url": self.web(&format!("pull/{}.patch", item.number)),
            "issue_url": self.api(&format!("issues/{}", item.number)), "number": item.number, "state": item.state, "locked": false,
            "title": item.title, "user": self.user(&item.user), "body": item.body, "created_at": time(item.created_at),
            "updated_at": time(item.updated_at), "closed_at": item.closed_at.map(time), "merged_at": pull.merged_at.map(time),
            "merge_commit_sha": pull.merge_commit_sha, "assignee": item.assignees.first().map(|login| self.user(login)),
            "assignees": self.users(&item.assignees), "requested_reviewers": self.users(&pull.requested_reviewers), "requested_teams": [],
            "labels": self.labels(&item.labels), "milestone": null, "draft": pull.draft, "commits_url": own("/commits"),
            "review_comments_url": own("/comments"), "review_comment_url": self.api("pulls/comments{/number}"),
            "comments_url": self.api(&format!("issues/{}/comments", item.number)),
            "statuses_url": self.api(&format!("statuses/{}", pull.head_sha)),
            "head": end(&pull.head_branch, &pull.head_sha), "base": end(&pull.base_branch, &"0".repeat(40)),
            "_links": { "self": link(""), "html": link(""), "issue": link(""), "comments": link("/comments"),
                "review_comments": link("/comments"), "review_comment": link("/comments{/number}"), "commits": link("/commits"),
                "statuses": link("/statuses") },
            "author_association": "MEMBER", "auto_merge": null, "active_lock_reason": null,
        })
    }

    /// An issue, or a pull request as a listing of issues has it.
    fn issue(&self, item: &Item) -> Value {
        let own = |suffix: &str| self.api(&format!("issues/{}{suffix}", item.number));
        let kind = if item.is_pull() { "pull" } else { "issues" };
        let mut issue = json!({
            "url": own(""), "repository_url": format!("{API}/repos/{}", self.0.full_name()), "labels_url": own("/labels{/name}"),
            "comments_url": own("/comments"), "events_url": own("/events"), "html_url": self.web(&format!("{kind}/{}", item.number)),
            "id": item.id, "node_id": "I_kwDOAAAAAQ", "number": item.number, "title": item.title, "user": self.user(&item.user),
            "labels": self.labels(&item.labels), "state": item.state, "locked": false,
            "assignee": item.assignees.first().map(|login| self.user(login)), "assignees": self.users(&item.assignees), "milestone": null,
            "comments": item.comments.len(), "created_at": time(item.created_at), "updated_at": time(item.updated_at),
            "closed_at": item.closed_at.map(time), "author_association": "MEMBER", "active_lock_reason": null, "body": item.body,
            "closed_by": null, "timeline_url": own("/timeline"), "performed_via_github_app": null, "state_reason": null,
            "reactions": { "url": own("/reactions"), "total_count": 0, "+1": 0, "-1": 0, "laugh": 0, "hooray": 0, "confused": 0,
                "heart": 0, "rocket": 0, "eyes": 0 },
        });
        if let Some(pull) = &item.pull {
            issue["draft"] = pull.draft.into();
            issue["pull_request"] = json!({
                "url": self.api(&format!("pulls/{}", item.number)), "html_url": self.web(&format!("pull/{}", item.number)),
                "diff_url": self.web(&format!("pull/{}.diff", item.number)), "patch_url": self.web(&format!("pull/{}.patch", item.number)),
                "merged_at": pull.merged_at.map(time),
            });
        }
        issue
    }

    /// GitHub Actions, which GitHub says all of in every run it made.
    fn app(&self, at: DateTime<Utc>) -> Value {
        json!({ "id": 15368, "client_id": "Iv1.05c79e9ad1f6bdfa", "slug": "github-actions", "node_id": "MDM6QXBwMTUzNjg=",
                "owner": self.user("github"), "name": "GitHub Actions", "description": "Automate your workflow from idea to production",
                "external_url": "https://help.github.com/en/actions", "html_url": format!("{WEB}/apps/github-actions"),
                "created_at": time(at), "updated_at": time(at),
                "permissions": { "actions": "write", "administration": "read", "attestations": "write", "checks": "write",
                    "contents": "write", "deployments": "write", "discussions": "write", "issues": "write", "merge_queues": "write",
                    "metadata": "read", "packages": "write", "pages": "write", "pull_requests": "write",
                    "repository_hooks": "write", "repository_projects": "write", "security_events": "write", "statuses": "write",
                    "vulnerability_alerts": "read" },
                "events": ["branch_protection_rule", "check_run", "check_suite", "create", "delete", "deployment", "deployment_status",
                    "discussion", "discussion_comment", "fork", "gollum", "issue_comment", "issues", "label", "merge_group", "milestone",
                    "page_build", "public", "pull_request", "pull_request_review", "pull_request_review_comment", "push",
                    "registry_package", "release", "repository", "repository_dispatch", "status", "watch", "workflow_dispatch",
                    "workflow_run"] })
    }

    fn check_run(&self, sha: &str, id: u64, state: CheckState, at: DateTime<Utc>) -> Value {
        let (status, conclusion) = run_state(state);
        let own = self.api(&format!("check-runs/{id}"));
        json!({
            "id": id, "name": format!("Check {}", id % 1000), "node_id": "CR_kwDOAAAAAQ", "head_sha": sha, "external_id": format!("{id}"),
            "url": own, "html_url": self.web(&format!("actions/runs/{id}/job/{id}")), "details_url": self.web(&format!("actions/runs/{id}")),
            "status": status, "conclusion": conclusion, "started_at": time(at), "completed_at": conclusion.map(|_| time(at)),
            "output": { "title": null, "summary": null, "text": null, "annotations_count": 0, "annotations_url": format!("{own}/annotations") },
            "check_suite": { "id": id },
            "app": self.app(at), "pull_requests": [],
        })
    }

    /// A change request as the observer's GraphQL query selects it.
    fn observed(&self, item: &Item) -> Value {
        let pull = item.pull.as_ref().expect("a pull request");
        let page = |nodes: Vec<Value>| json!({ "nodes": nodes, "pageInfo": { "hasPreviousPage": false, "hasNextPage": false } });
        let author = |login: &str| json!({ "login": login, "__typename": "User" });
        let comments = item.comments.iter().map(|comment| {
            json!({ "databaseId": comment.id, "createdAt": time(comment.created_at), "author": author(&comment.user), "body": comment.body })
        });
        let given = pull.reviews.iter().filter(|review| !review.dismissed);
        let mut decided = given.clone().filter_map(|review| match review.state {
            ReviewState::Approved => Some("APPROVED"),
            ReviewState::RequestChanges => Some("CHANGES_REQUESTED"),
            _ => None,
        });
        let reviews = given.map(|review| {
            let state = match review.state {
                ReviewState::Approved => "APPROVED",
                ReviewState::RequestChanges => "CHANGES_REQUESTED",
                ReviewState::RequestReview | ReviewState::Pending => "PENDING",
                ReviewState::Comment => "COMMENTED",
            };
            json!({ "fullDatabaseId": review.id.to_string(), "submittedAt": time(review.submitted_at), "author": author(&review.user),
                "state": state, "body": review.body })
        });
        let runs = check_runs(self.0, self.1, &pull.head_sha).into_iter().map(|(id, state, _)| {
            let (status, conclusion) = run_state(state);
            json!({ "databaseId": id, "name": format!("Check {}", id % 1000), "url": self.web(&format!("actions/runs/{id}/job/{id}")),
                "conclusion": conclusion.map(str::to_uppercase), "status": status.to_uppercase() })
        });
        let runs = runs.collect::<Vec<_>>();
        let rollup = (!runs.is_empty()).then(|| json!({ "contexts": page(runs) }));
        let asked = pull.requested_reviewers.iter().map(|login| json!({ "requestedReviewer": author(login) }));
        let state = match (pull.merged_at, item.state) {
            (Some(_), _) => "MERGED",
            (None, ItemState::Open) => "OPEN",
            (None, ItemState::Closed) => "CLOSED",
        };
        let mergeable = match pull.merge_status {
            MergeStatus::Mergeable => "MERGEABLE",
            MergeStatus::Conflict => "CONFLICTING",
            MergeStatus::Checking | MergeStatus::Error => "UNKNOWN",
        };
        json!({
            "title": item.title, "state": state, "isDraft": pull.draft, "headRefOid": pull.head_sha, "mergeable": mergeable,
            "reviewDecision": decided.next_back(), "author": author(&item.user), "reviewRequests": page(asked.collect()),
            "comments": page(comments.collect()), "reviews": page(reviews.collect()), "reviewThreads": page(Vec::new()),
            "timelineItems": { "nodes": [] },
            "commits": { "nodes": [{ "commit": { "oid": pull.head_sha, "committedDate": time(item.created_at), "pushedDate": null,
                "statusCheckRollup": rollup } }] },
        })
    }
}
