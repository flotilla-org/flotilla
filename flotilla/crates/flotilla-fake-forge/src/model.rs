//! The shared forge state: named forges, their repositories, and the pull
//! requests, issues, comments, labels and reviews in each. Every operation
//! takes the one lock, so concurrent requests from several hosts see a single
//! sequence of changes.
//!
//! With a state file ([`FakeForge::keep_state_in`]) the repositories and their
//! items outlive a restart: each change is written there before the lock is
//! released, so a number the forge has answered with is never handed out again.

use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    fs::File,
    io::Write,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Source of the forge's timestamps. Rehearsals use the system clock; tests
/// inject a controllable one.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// One forge the fake serves, as a Forge record names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeSettings {
    /// The only API token this forge accepts.
    pub token: String,
    /// The login that owns the token: the author of pull requests opened
    /// through the API.
    pub login: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    Open,
    Closed,
    All,
}

impl StateFilter {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    fn admits(self, state: ItemState) -> bool {
        match self {
            Self::Open => state == ItemState::Open,
            Self::Closed => state == ItemState::Closed,
            Self::All => true,
        }
    }
}

/// Forgejo review states as the review list reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewState {
    Approved,
    RequestChanges,
    RequestReview,
    Comment,
    Pending,
}

/// Commit status of a pull request's head, set by scenario drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Pending,
    Success,
    Failure,
    Error,
}

/// Forgejo's merge check of a pull request (`PullRequestStatus`), set by
/// scenario drivers. The API shows only whether it is `Mergeable`: as in
/// Forgejo 16's `PullRequest.Mergeable()` (models/issues/pull.go), every other
/// status, and a draft, renders `mergeable: false`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    Checking,
    Conflict,
    #[default]
    Mergeable,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub user: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub id: u64,
    pub user: String,
    pub state: ReviewState,
    pub body: String,
    pub commit_id: String,
    pub stale: bool,
    pub dismissed: bool,
    pub submitted_at: DateTime<Utc>,
}

/// The pull-request half of an item; issues have none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullFacts {
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub draft: bool,
    /// A deleted head branch shows as `refs/pull/<number>/head`, as on
    /// Forgejo, and no longer matches a `head` filter.
    pub head_deleted: bool,
    pub merged_at: Option<DateTime<Utc>>,
    pub merged_by: Option<String>,
    pub merge_style: Option<String>,
    pub merge_commit_sha: Option<String>,
    pub checks: Option<CheckState>,
    pub merge_status: MergeStatus,
    pub reviews: Vec<Review>,
    pub requested_reviewers: Vec<String>,
}

impl PullFacts {
    /// The head ref Forgejo reports: the branch, or the pull ref once the
    /// branch is gone.
    pub fn head_ref(&self, number: u64) -> String {
        if self.head_deleted {
            format!("refs/pull/{number}/head")
        } else {
            self.head_branch.clone()
        }
    }
}

/// An issue or pull request. Both share one number sequence per repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub number: u64,
    pub user: String,
    pub title: String,
    pub body: String,
    pub state: ItemState,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub comments: Vec<Comment>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub pull: Option<PullFacts>,
}

impl Item {
    pub fn is_pull(&self) -> bool {
        self.pull.is_some()
    }

    pub fn merged(&self) -> bool {
        self.pull.as_ref().is_some_and(|pull| pull.merged_at.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub id: u64,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub id: u64,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    pub labels: Vec<Label>,
    pub items: BTreeMap<u64, Item>,
}

impl Repository {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    fn label_id(&self, name: &str) -> Option<u64> {
        self.labels.iter().find(|label| label.name == name).map(|label| label.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Forge {
    pub settings: ForgeSettings,
    /// Keyed by lower-cased `owner/name`: Forgejo names are case-insensitive.
    pub repositories: BTreeMap<String, Repository>,
}

/// Why the forge refused an operation. The API layer maps each to the status
/// Forgejo answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeError {
    UnknownForge(String),
    NotFound(String),
    /// The request is well formed but conflicts with the item's state.
    Conflict(String),
    /// The operation does not apply to the item, such as merging a closed pull.
    NotAllowed(String),
    Invalid(String),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownForge(forge) => write!(formatter, "no forge named `{forge}`"),
            Self::NotFound(message) | Self::Conflict(message) | Self::NotAllowed(message) | Self::Invalid(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for ForgeError {}

/// A repository named within a forge.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoRef {
    pub forge: String,
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    pub fn new(forge: impl Into<String>, owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self { forge: forge.into(), owner: owner.into(), name: name.into() }
    }

    fn key(&self) -> String {
        format!("{}/{}", self.owner, self.name).to_ascii_lowercase()
    }
}

impl fmt::Display for RepoRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}/{}", self.forge, self.owner, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPull {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
    /// The author; `None` means the forge's token owner.
    pub user: Option<String>,
    pub draft: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub user: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemEdit {
    pub title: Option<String>,
    pub body: Option<String>,
    pub state: Option<ItemState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReview {
    pub user: String,
    pub state: ReviewState,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullFilter {
    pub state: StateFilter,
    /// Exact head branch; a deleted head never matches.
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueFilter {
    pub state: StateFilter,
    /// Every named label must be present.
    pub labels: Vec<String>,
    /// Case-insensitive substring of the title or body.
    pub query: Option<String>,
    /// Updated at or after this time.
    pub since: Option<DateTime<Utc>>,
}

/// One page of a listing, with the total the `X-Total-Count` header reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
}

impl<T> Page<T> {
    fn of(all: Vec<T>, page: usize, limit: usize) -> Self {
        let total = all.len();
        let items = all.into_iter().skip(page.saturating_sub(1).saturating_mul(limit)).take(limit).collect();
        Self { items, total }
    }

    /// Whether a later page holds more items.
    pub fn has_next(&self, page: usize, limit: usize) -> bool {
        page.saturating_mul(limit) < self.total
    }
}

/// A request the API layer refused, kept for operators and tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub reason: String,
}

const REFUSALS_KEPT: usize = 200;

struct Inner {
    forges: BTreeMap<String, Forge>,
    next_id: u64,
    last_time: Option<DateTime<Utc>>,
    refusals: VecDeque<Refusal>,
    refusal_count: u64,
    /// Where every change is written, once [`FakeForge::keep_state_in`] has named it.
    state_file: Option<PathBuf>,
    /// A repository was created on first reference (which reads do too) and
    /// is not written yet.
    unsaved: bool,
}

/// The forge's contents as its state file holds them: each forge's
/// repositories, without the tokens, which stay in the configuration. Readers
/// ignore fields they do not know.
#[derive(Serialize)]
struct SavedRef<'a> {
    next_id: u64,
    forges: BTreeMap<&'a str, SavedForgeRef<'a>>,
}

#[derive(Serialize)]
struct SavedForgeRef<'a> {
    repositories: &'a BTreeMap<String, Repository>,
}

#[derive(Deserialize)]
struct Saved {
    next_id: u64,
    forges: BTreeMap<String, SavedForge>,
}

#[derive(Deserialize)]
struct SavedForge {
    repositories: BTreeMap<String, Repository>,
}

/// The lock held for one operation. On release it writes the state file when
/// the operation was a change, or a read created a repository.
struct Locked<'a> {
    inner: MutexGuard<'a, Inner>,
    changed: bool,
}

impl Deref for Locked<'_> {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        &mut self.inner
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        if self.changed || self.inner.unsaved {
            self.inner.save();
        }
    }
}

/// The shared in-memory forge.
pub struct FakeForge {
    public_url: String,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl FakeForge {
    /// A forge reached at `public_url` (scheme, host and port, no path), with
    /// no forges configured yet.
    pub fn new(public_url: impl Into<String>, clock: Arc<dyn Clock>) -> Self {
        Self {
            public_url: public_url.into().trim_end_matches('/').to_string(),
            clock,
            inner: Mutex::new(Inner {
                forges: BTreeMap::new(),
                next_id: 1,
                last_time: None,
                refusals: VecDeque::new(),
                refusal_count: 0,
                state_file: None,
                unsaved: false,
            }),
        }
    }

    pub fn public_url(&self) -> &str {
        &self.public_url
    }

    /// The web root a Forge record's `https_url` names for `forge`.
    pub fn service_url(&self, forge: &str) -> String {
        format!("{}/{forge}", self.public_url)
    }

    /// Lock for an operation that changes nothing, unless it creates a
    /// repository on first reference.
    fn lock(&self) -> Locked<'_> {
        Locked { inner: self.inner.lock().unwrap_or_else(PoisonError::into_inner), changed: false }
    }

    /// Keep the forge's contents in `path`: restore what a previous run left
    /// there, then write every change before answering it. Call it once the
    /// configured forges are added and before seeding or serving. A missing
    /// file starts empty and is written at once, so an unwritable path fails
    /// here rather than on the first change. Returns how many repositories
    /// were restored.
    pub fn keep_state_in(&self, path: &Path) -> Result<usize, String> {
        let mut inner = self.lock();
        let restored = match std::fs::read(path) {
            Ok(bytes) => {
                let saved: Saved =
                    serde_json::from_slice(&bytes).map_err(|error| format!("state file {} is not readable: {error}", path.display()))?;
                inner.restore(saved).map_err(|error| format!("state file {}: {error}", path.display()))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(format!("cannot read state file {}: {error}", path.display())),
        };
        inner.state_file = Some(path.to_path_buf());
        inner.write_state().map_err(|error| format!("cannot write state file {}: {error}", path.display()))?;
        Ok(restored)
    }

    pub fn add_forge(&self, name: impl Into<String>, settings: ForgeSettings) -> Result<(), ForgeError> {
        let name = name.into();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(ForgeError::Invalid(format!("forge name `{name}` must be ASCII letters, digits, `-` or `_`")));
        }
        if settings.token.trim().is_empty() {
            return Err(ForgeError::Invalid(format!("forge `{name}` needs a non-empty token")));
        }
        let mut inner = self.lock();
        inner.changed = true;
        if inner.forges.contains_key(&name) {
            return Err(ForgeError::Conflict(format!("forge `{name}` is already configured")));
        }
        inner.forges.insert(name, Forge { settings, repositories: BTreeMap::new() });
        Ok(())
    }

    pub fn forge_names(&self) -> Vec<String> {
        self.lock().forges.keys().cloned().collect()
    }

    /// The forge's settings, for authenticating a request.
    pub fn settings(&self, forge: &str) -> Option<ForgeSettings> {
        self.lock().forges.get(forge).map(|forge| forge.settings.clone())
    }

    /// Create the repository unless it exists. Every API reference to a
    /// repository goes through here, so a repository exists from its first
    /// reference.
    pub fn ensure_repository(&self, repo: &RepoRef) -> Result<Repository, ForgeError> {
        Ok(self.lock().repository(repo)?.clone())
    }

    /// Seed a repository with its default branch, before any reference.
    pub fn seed_repository(&self, repo: &RepoRef, default_branch: &str) -> Result<(), ForgeError> {
        let mut inner = self.lock();
        inner.changed = true;
        inner.repository(repo)?.default_branch = default_branch.to_string();
        Ok(())
    }

    pub fn create_pull(&self, repo: &RepoRef, new: NewPull) -> Result<Item, ForgeError> {
        if new.head.trim().is_empty() || new.base.trim().is_empty() {
            return Err(ForgeError::Invalid("a pull request needs a head and a base branch".into()));
        }
        if new.title.trim().is_empty() {
            return Err(ForgeError::Invalid("a pull request needs a title".into()));
        }
        if new.head == new.base {
            return Err(ForgeError::Invalid(format!("head and base are both `{}`", new.head)));
        }
        let (mut inner, now) = self.change();
        let login = inner.login(&repo.forge)?;
        let repository = inner.repository(repo)?;
        if let Some(existing) = repository.items.values().find(|item| {
            item.state == ItemState::Open
                && item.pull.as_ref().is_some_and(|pull| !pull.head_deleted && pull.head_branch == new.head && pull.base_branch == new.base)
        }) {
            return Err(ForgeError::Conflict(format!(
                "pull request already exists for these targets [id: {}, issue_id: {}, head_repo: {}, base_repo: {}, head_branch: {}, base_branch: {}]",
                existing.id,
                existing.number,
                repository.full_name(),
                repository.full_name(),
                new.head,
                new.base
            )));
        }
        let number = next_number(repository);
        let id = inner.next_id();
        let head_sha = commit_sha(&[&repo.to_string(), &number.to_string(), &new.head]);
        let item = Item {
            id,
            number,
            user: new.user.unwrap_or(login),
            title: new.title,
            body: new.body,
            state: ItemState::Open,
            labels: Vec::new(),
            assignees: Vec::new(),
            comments: Vec::new(),
            created_at: now,
            updated_at: now,
            closed_at: None,
            pull: Some(PullFacts {
                head_branch: new.head,
                base_branch: new.base,
                head_sha,
                draft: new.draft,
                head_deleted: false,
                merged_at: None,
                merged_by: None,
                merge_style: None,
                merge_commit_sha: None,
                checks: None,
                merge_status: MergeStatus::default(),
                reviews: Vec::new(),
                requested_reviewers: Vec::new(),
            }),
        };
        inner.repository(repo)?.items.insert(number, item.clone());
        Ok(item)
    }

    pub fn create_issue(&self, repo: &RepoRef, new: NewIssue) -> Result<Item, ForgeError> {
        if new.title.trim().is_empty() {
            return Err(ForgeError::Invalid("an issue needs a title".into()));
        }
        let (mut inner, now) = self.change();
        let login = inner.login(&repo.forge)?;
        let labels = unique(new.labels);
        inner.ensure_labels(repo, &labels)?;
        let number = next_number(inner.repository(repo)?);
        let id = inner.next_id();
        let item = Item {
            id,
            number,
            user: new.user.unwrap_or(login),
            title: new.title,
            body: new.body,
            state: ItemState::Open,
            labels,
            assignees: new.assignees,
            comments: Vec::new(),
            created_at: now,
            updated_at: now,
            closed_at: None,
            pull: None,
        };
        inner.repository(repo)?.items.insert(number, item.clone());
        Ok(item)
    }

    pub fn item(&self, repo: &RepoRef, number: u64) -> Result<Item, ForgeError> {
        Ok(self.lock().item(repo, number)?.clone())
    }

    pub fn pull(&self, repo: &RepoRef, number: u64) -> Result<Item, ForgeError> {
        Ok(self.lock().pull(repo, number)?.clone())
    }

    /// Edit an issue or pull request. Reopening a merged pull is refused.
    pub fn edit(&self, repo: &RepoRef, number: u64, edit: ItemEdit) -> Result<Item, ForgeError> {
        let (mut inner, now) = self.change();
        edit_item(inner.item(repo, number)?, repo, edit, now)
    }

    /// Edit a pull request: as [`FakeForge::edit`], but an issue number is
    /// not found, checked under the same lock as the edit.
    pub fn edit_pull(&self, repo: &RepoRef, number: u64, edit: ItemEdit) -> Result<Item, ForgeError> {
        let (mut inner, now) = self.change();
        edit_item(inner.pull(repo, number)?, repo, edit, now)
    }

    /// Merge an open pull request. A closed or merged one is refused, as
    /// Forgejo answers 405.
    pub fn merge(&self, repo: &RepoRef, number: u64, style: &str, merged_by: Option<String>) -> Result<Item, ForgeError> {
        self.merge_at(repo, number, style, merged_by, None)
    }

    /// [`Self::merge`], refused with a conflict unless the pull request's head is still `head`, as
    /// Forgejo answers 409 to a `head_commit_id` that is no longer the head.
    pub fn merge_at(
        &self,
        repo: &RepoRef,
        number: u64,
        style: &str,
        merged_by: Option<String>,
        head: Option<&str>,
    ) -> Result<Item, ForgeError> {
        let (mut inner, now) = self.change();
        let merged_by = match merged_by {
            Some(user) => user,
            None => inner.login(&repo.forge)?,
        };
        let item = inner.pull(repo, number)?;
        if let Some(head) = head {
            let current = &item.pull.as_ref().expect("pull() yields pulls").head_sha;
            if current != head {
                return Err(ForgeError::Conflict(format!("{repo}#{number}: head commit {head} is not the head {current}")));
            }
        }
        merge_item(item, repo, style, merged_by, now)
    }

    pub fn add_review(&self, repo: &RepoRef, number: u64, review: NewReview) -> Result<Review, ForgeError> {
        let (mut inner, now) = self.change();
        inner.pull(repo, number)?;
        let id = inner.next_id();
        let item = inner.pull(repo, number)?;
        let pull = item.pull.as_mut().expect("pull() yields pulls");
        let review = Review {
            id,
            user: review.user,
            state: review.state,
            body: review.body,
            commit_id: pull.head_sha.clone(),
            stale: false,
            dismissed: false,
            submitted_at: now,
        };
        pull.reviews.push(review.clone());
        item.updated_at = now;
        Ok(review)
    }

    pub fn dismiss_review(&self, repo: &RepoRef, number: u64, review_id: u64) -> Result<Review, ForgeError> {
        let (mut inner, now) = self.change();
        let item = inner.pull(repo, number)?;
        let review = item
            .pull
            .as_mut()
            .expect("pull() yields pulls")
            .reviews
            .iter_mut()
            .find(|review| review.id == review_id)
            .ok_or_else(|| ForgeError::NotFound(format!("{repo}#{number} has no review {review_id}")))?;
        review.dismissed = true;
        let review = review.clone();
        item.updated_at = now;
        Ok(review)
    }

    /// One page of a pull request's reviews, oldest first.
    pub fn reviews(&self, repo: &RepoRef, number: u64, page: usize, limit: usize) -> Result<Page<Review>, ForgeError> {
        let item = self.pull(repo, number)?;
        Ok(Page::of(item.pull.expect("pull").reviews, page, limit))
    }

    /// The commit status set on the pull request whose head is commit `sha`, and when it was
    /// set; none for any other commit, as Forgejo reports a commit no CI has reported on.
    pub fn commit_status(&self, repo: &RepoRef, sha: &str) -> Result<Option<(CheckState, DateTime<Utc>)>, ForgeError> {
        let mut inner = self.lock();
        let repository = inner.repository(repo)?;
        Ok(repository.items.values().find_map(|item| {
            let pull = item.pull.as_ref().filter(|pull| pull.head_sha == sha)?;
            Some((pull.checks?, item.updated_at))
        }))
    }

    pub fn set_checks(&self, repo: &RepoRef, number: u64, checks: CheckState) -> Result<Item, ForgeError> {
        self.change_pull(repo, number, |pull| pull.checks = Some(checks))
    }

    /// Set the pull request's merge check, as Forgejo's conflict checker does.
    pub fn set_merge_status(&self, repo: &RepoRef, number: u64, status: MergeStatus) -> Result<Item, ForgeError> {
        self.change_pull(repo, number, |pull| pull.merge_status = status)
    }

    /// Record a new head commit. Earlier reviews become stale, as Forgejo
    /// marks reviews of an outdated commit.
    pub fn push_head(&self, repo: &RepoRef, number: u64) -> Result<Item, ForgeError> {
        self.push_head_to(repo, number, None)
    }

    /// [`Self::push_head`] to `sha`, a commit a scenario driver names (one that exists in a real
    /// repository, so what the pull request holds can be fetched and built), or to a new made-up
    /// commit.
    pub fn push_head_to(&self, repo: &RepoRef, number: u64, sha: Option<&str>) -> Result<Item, ForgeError> {
        if let Some(sha) = sha {
            if sha.len() != 40 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()) {
                return Err(ForgeError::Invalid(format!("`{sha}` is not a 40-character lowercase commit")));
            }
        }
        self.change_pull(repo, number, |pull| {
            pull.head_sha = match sha {
                Some(sha) => sha.to_string(),
                None => commit_sha(&[&pull.head_sha, "push"]),
            };
            pull.checks = None;
            for review in &mut pull.reviews {
                review.stale = true;
            }
        })
    }

    pub fn delete_head(&self, repo: &RepoRef, number: u64) -> Result<Item, ForgeError> {
        self.change_pull(repo, number, |pull| pull.head_deleted = true)
    }

    pub fn set_draft(&self, repo: &RepoRef, number: u64, draft: bool) -> Result<Item, ForgeError> {
        self.change_pull(repo, number, |pull| pull.draft = draft)
    }

    pub fn request_review(&self, repo: &RepoRef, number: u64, login: &str) -> Result<Item, ForgeError> {
        self.change_pull(repo, number, |pull| {
            if !pull.requested_reviewers.iter().any(|existing| existing.eq_ignore_ascii_case(login)) {
                pull.requested_reviewers.push(login.to_string());
            }
        })
    }

    pub fn add_comment(&self, repo: &RepoRef, number: u64, user: &str, body: &str) -> Result<Comment, ForgeError> {
        self.comment_as(repo, number, Some(user), body)
    }

    /// A comment by `user`, or by the login that owns the forge's token.
    pub fn comment_as(&self, repo: &RepoRef, number: u64, user: Option<&str>, body: &str) -> Result<Comment, ForgeError> {
        if body.trim().is_empty() {
            return Err(ForgeError::Invalid("a comment needs a body".into()));
        }
        let (mut inner, now) = self.change();
        let user = match user {
            Some(user) => user.to_string(),
            None => inner.login(&repo.forge)?,
        };
        let user = user.as_str();
        inner.item(repo, number)?;
        let id = inner.next_id();
        let item = inner.item(repo, number)?;
        let comment = Comment { id, user: user.to_string(), body: body.to_string(), created_at: now };
        item.comments.push(comment.clone());
        item.updated_at = now;
        Ok(comment)
    }

    pub fn set_labels(&self, repo: &RepoRef, number: u64, labels: Vec<String>) -> Result<Item, ForgeError> {
        let (mut inner, now) = self.change();
        inner.item(repo, number)?;
        let labels = unique(labels);
        inner.ensure_labels(repo, &labels)?;
        let item = inner.item(repo, number)?;
        item.labels = labels;
        item.updated_at = now;
        Ok(item.clone())
    }

    /// Pull requests, newest first, as Forgejo's default listing orders them.
    pub fn list_pulls(&self, repo: &RepoRef, filter: &PullFilter, page: usize, limit: usize) -> Result<Page<Item>, ForgeError> {
        let mut inner = self.lock();
        let repository = inner.repository(repo)?;
        let matching = repository
            .items
            .values()
            .rev()
            .filter(|item| {
                item.pull.as_ref().is_some_and(|pull| {
                    filter.state.admits(item.state)
                        && filter.head.as_ref().is_none_or(|head| !pull.head_deleted && &pull.head_branch == head)
                })
            })
            .cloned()
            .collect();
        Ok(Page::of(matching, page, limit))
    }

    /// Issues (not pull requests), most recently updated first.
    pub fn list_issues(&self, repo: &RepoRef, filter: &IssueFilter, page: usize, limit: usize) -> Result<Page<Item>, ForgeError> {
        let mut inner = self.lock();
        let repository = inner.repository(repo)?;
        let query = filter.query.as_ref().map(|query| query.to_lowercase());
        let mut matching: Vec<Item> = repository
            .items
            .values()
            .filter(|item| {
                !item.is_pull()
                    && filter.state.admits(item.state)
                    && filter.labels.iter().all(|label| item.labels.contains(label))
                    && query
                        .as_ref()
                        .is_none_or(|query| item.title.to_lowercase().contains(query) || item.body.to_lowercase().contains(query))
                    && filter.since.is_none_or(|since| item.updated_at >= since)
            })
            .cloned()
            .collect();
        matching.sort_by(|left, right| right.updated_at.cmp(&left.updated_at).then(right.number.cmp(&left.number)));
        Ok(Page::of(matching, page, limit))
    }

    pub fn repository(&self, repo: &RepoRef) -> Result<Repository, ForgeError> {
        self.ensure_repository(repo)
    }

    /// Every forge and its contents, for the admin API and tests.
    pub fn snapshot(&self) -> BTreeMap<String, Forge> {
        let mut forges = self.lock().forges.clone();
        for forge in forges.values_mut() {
            forge.settings.token = "<redacted>".into();
        }
        forges
    }

    /// Merge every open, non-draft pull request opened at least `after` ago,
    /// in one critical section, so no admin change interleaves between
    /// choosing a pull request and merging it. Returns the merged pull requests.
    pub fn merge_due(&self, after: Duration) -> Vec<(RepoRef, u64)> {
        let after = chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX);
        let mut inner = self.lock();
        // Choose under the same lock as the merge, and take a change's timestamp (and its write)
        // only when something is due.
        let now = self.clock.now();
        let due: Vec<(String, String, u64)> = inner
            .forges
            .iter()
            .flat_map(|(forge, state)| {
                state.repositories.iter().flat_map(move |(key, repository)| {
                    repository
                        .items
                        .values()
                        .filter(move |item| {
                            item.state == ItemState::Open
                                && item.pull.as_ref().is_some_and(|pull| !pull.draft)
                                && now.signed_duration_since(item.created_at) >= after
                        })
                        .map(move |item| (forge.clone(), key.clone(), item.number))
                })
            })
            .collect();
        if due.is_empty() {
            return Vec::new();
        }
        inner.changed = true;
        let now = inner.tick(now);
        let mut merged = Vec::new();
        for (forge, key, number) in due {
            let Some(state) = inner.forges.get_mut(&forge) else { continue };
            let login = state.settings.login.clone();
            let Some(repository) = state.repositories.get_mut(&key) else { continue };
            let repo = RepoRef::new(&forge, &repository.owner, &repository.name);
            if let Some(item) = repository.items.get_mut(&number) {
                if merge_item(item, &repo, "merge", login, now).is_ok() {
                    merged.push((repo, number));
                }
            }
        }
        merged
    }

    pub fn record_refusal(&self, refusal: Refusal) {
        let mut inner = self.lock();
        inner.refusal_count += 1;
        if inner.refusals.len() == REFUSALS_KEPT {
            inner.refusals.pop_front();
        }
        inner.refusals.push_back(refusal);
    }

    /// The most recent refusals, oldest first, and the total ever refused.
    pub fn refusals(&self) -> (Vec<Refusal>, u64) {
        let inner = self.lock();
        (inner.refusals.iter().cloned().collect(), inner.refusal_count)
    }

    /// Lock for one change, with its timestamp taken under the same lock, so
    /// `updated_at` order is the order changes were made.
    fn change(&self) -> (Locked<'_>, DateTime<Utc>) {
        let mut inner = self.lock();
        inner.changed = true;
        let now = inner.tick(self.clock.now());
        (inner, now)
    }

    /// Change one pull request's facts and mark it updated.
    fn change_pull(&self, repo: &RepoRef, number: u64, change: impl FnOnce(&mut PullFacts)) -> Result<Item, ForgeError> {
        let (mut inner, now) = self.change();
        let item = inner.pull(repo, number)?;
        change(item.pull.as_mut().expect("pull() yields pulls"));
        item.updated_at = now;
        Ok(item.clone())
    }
}

impl Inner {
    /// Write the state file, if there is one. A change that cannot be written
    /// must not be answered, or a restart would hand out its numbers again, so
    /// a failed write stops the service; its supervisor restarts it from the
    /// last written state.
    fn save(&mut self) {
        if self.state_file.is_none() {
            return;
        }
        if let Err(error) = self.write_state() {
            let path = self.state_file.as_deref().map(Path::display);
            tracing::error!(state_file = ?path, %error, "fake forge cannot write its state; stopping");
            std::process::abort();
        }
    }

    /// Replace the state file with the current contents: a temporary file
    /// beside it, synced, then renamed over it.
    fn write_state(&mut self) -> std::io::Result<()> {
        let Some(path) = &self.state_file else { return Ok(()) };
        let saved = SavedRef {
            next_id: self.next_id,
            forges: self.forges.iter().map(|(name, forge)| (name.as_str(), SavedForgeRef { repositories: &forge.repositories })).collect(),
        };
        let bytes = serde_json::to_vec(&saved).map_err(std::io::Error::other)?;
        let mut temporary = path.clone().into_os_string();
        temporary.push(".new");
        let temporary = PathBuf::from(temporary);
        let mut file = File::create(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        if let Some(directory) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            File::open(directory)?.sync_all()?;
        }
        self.unsaved = false;
        Ok(())
    }

    /// Take a state file's repositories into the configured forges. A forge
    /// the configuration no longer declares is refused rather than dropped,
    /// since dropping it would let its numbers be handed out again.
    fn restore(&mut self, saved: Saved) -> Result<usize, String> {
        if let Some(unknown) = saved.forges.keys().find(|name| !self.forges.contains_key(*name)) {
            return Err(format!(
                "it holds forge `{unknown}`, which the config does not declare; declare it again, or move the state file aside to start empty"
            ));
        }
        let mut restored = 0;
        for (name, saved_forge) in saved.forges {
            let forge = self.forges.get_mut(&name).expect("checked above");
            restored += saved_forge.repositories.len();
            for repository in saved_forge.repositories.values() {
                for item in repository.items.values() {
                    self.last_time = self.last_time.max(Some(item.updated_at));
                }
            }
            forge.repositories = saved_forge.repositories;
        }
        self.next_id = self.next_id.max(saved.next_id);
        Ok(restored)
    }

    /// A strictly increasing timestamp, so `recentupdate` order is total.
    fn tick(&mut self, now: DateTime<Utc>) -> DateTime<Utc> {
        let next = match self.last_time {
            Some(last) if now <= last => last + chrono::Duration::milliseconds(1),
            _ => now,
        };
        self.last_time = Some(next);
        next
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// The login that owns the forge's token.
    fn login(&self, forge: &str) -> Result<String, ForgeError> {
        self.forges.get(forge).map(|forge| forge.settings.login.clone()).ok_or_else(|| ForgeError::UnknownForge(forge.to_string()))
    }

    fn repository(&mut self, repo: &RepoRef) -> Result<&mut Repository, ForgeError> {
        if !valid_name(&repo.owner) || !valid_name(&repo.name) {
            return Err(ForgeError::Invalid(format!("`{}/{}` is not a valid repository name", repo.owner, repo.name)));
        }
        let id = self.next_id;
        let forge = self.forges.get_mut(&repo.forge).ok_or_else(|| ForgeError::UnknownForge(repo.forge.clone()))?;
        let key = repo.key();
        if !forge.repositories.contains_key(&key) {
            tracing::info!(repository = %repo, "fake forge created repository");
            forge.repositories.insert(
                key.clone(),
                Repository {
                    id,
                    owner: repo.owner.clone(),
                    name: repo.name.clone(),
                    default_branch: "main".into(),
                    labels: Vec::new(),
                    items: BTreeMap::new(),
                },
            );
            self.next_id += 1;
            self.unsaved = true;
        }
        Ok(self.forges.get_mut(&repo.forge).and_then(|forge| forge.repositories.get_mut(&key)).expect("present above"))
    }

    fn item(&mut self, repo: &RepoRef, number: u64) -> Result<&mut Item, ForgeError> {
        self.repository(repo)?.items.get_mut(&number).ok_or_else(|| not_found(repo, number))
    }

    fn pull(&mut self, repo: &RepoRef, number: u64) -> Result<&mut Item, ForgeError> {
        let item = self.item(repo, number)?;
        if item.is_pull() {
            Ok(item)
        } else {
            Err(ForgeError::NotFound(format!("{repo}#{number} is an issue, not a pull request")))
        }
    }

    /// Give the repository each label it does not have yet.
    fn ensure_labels(&mut self, repo: &RepoRef, labels: &[String]) -> Result<(), ForgeError> {
        for label in labels {
            if self.repository(repo)?.label_id(label).is_none() {
                let id = self.next_id();
                self.repository(repo)?.labels.push(Label { id, name: label.clone(), color: label_color(label) });
            }
        }
        Ok(())
    }
}

fn edit_item(item: &mut Item, repo: &RepoRef, edit: ItemEdit, now: DateTime<Utc>) -> Result<Item, ForgeError> {
    if edit.title.as_ref().is_some_and(|title| title.trim().is_empty()) {
        return Err(ForgeError::Invalid("title cannot be empty".into()));
    }
    if edit.state == Some(ItemState::Open) && item.merged() {
        return Err(ForgeError::NotAllowed(format!("{repo}#{} is merged and cannot be reopened", item.number)));
    }
    if let Some(title) = edit.title {
        item.title = title;
    }
    if let Some(body) = edit.body {
        item.body = body;
    }
    if let Some(state) = edit.state.filter(|state| *state != item.state) {
        item.state = state;
        item.closed_at = (state == ItemState::Closed).then_some(now);
    }
    item.updated_at = now;
    Ok(item.clone())
}

fn merge_item(item: &mut Item, repo: &RepoRef, style: &str, merged_by: String, now: DateTime<Utc>) -> Result<Item, ForgeError> {
    let number = item.number;
    if item.state != ItemState::Open {
        return Err(ForgeError::NotAllowed(format!("{repo}#{number} is not open")));
    }
    let pull = item.pull.as_mut().expect("merge_item merges pulls");
    if pull.draft {
        return Err(ForgeError::NotAllowed(format!("{repo}#{number} is a draft")));
    }
    pull.merged_at = Some(now);
    pull.merged_by = Some(merged_by);
    pull.merge_style = Some(style.to_string());
    pull.merge_commit_sha = Some(commit_sha(&[&repo.to_string(), &number.to_string(), "merge", style]));
    item.state = ItemState::Closed;
    item.closed_at = Some(now);
    item.updated_at = now;
    Ok(item.clone())
}

fn next_number(repository: &Repository) -> u64 {
    repository.items.keys().next_back().map_or(1, |last| last + 1)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn not_found(repo: &RepoRef, number: u64) -> ForgeError {
    ForgeError::NotFound(format!("{repo}#{number} does not exist"))
}

/// A deterministic 40-hex commit id derived from `parts`.
fn commit_sha(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().iter().take(20).map(|byte| format!("{byte:02x}")).collect()
}

fn label_color(name: &str) -> String {
    commit_sha(&["label", name])[..6].to_string()
}

/// The commit a branch points at, stable per repository and branch.
pub(crate) fn branch_sha(repository: &str, branch: &str) -> String {
    commit_sha(&[repository, "branch", branch])
}

/// Names in first-seen order without repeats.
fn unique(names: Vec<String>) -> Vec<String> {
    let mut seen = Vec::with_capacity(names.len());
    for name in names {
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}
