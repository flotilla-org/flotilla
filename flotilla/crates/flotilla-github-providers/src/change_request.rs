use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_forge_github::forge_budget::HOST_IDENTITY;
use flotilla_forge_github::gh_api_get;
use flotilla_forge_github::github::clamp_per_page;
use flotilla_forge_github::github::GhApi;
use flotilla_forge_github::github_observation::ObservationTelemetry;
use flotilla_forge_github::github_observation::ParsedObservationResponse;
use flotilla_forge_github::github_observation::QueryShape;
use flotilla_forge_github::github_poll::{OpenPoll, PollCache};
use flotilla_forge_github::pull_revision::{PullHead, PullRevision, Reply};
use flotilla_forge_github::reply::{GraphqlData, RateLimit};
use flotilla_protocol::{ChangeRequest, ChangeRequestStatus};
use flotilla_provider_runtime::gh_api_channel_label;
use flotilla_provider_runtime::reply_field::{Field, Text};
use flotilla_provider_runtime::run;
use flotilla_provider_runtime::run_output;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::ObservationError;

use flotilla_change_request::observation::{
    observe_github_pull_request, GithubCommit, GithubPage, GithubPageInfo, GithubPullRequest, GithubReviewThread, DEFAULT_REVIEW_BOT_LOGIN,
};
use flotilla_change_request::ChangedPart;
use serde::{de::DeserializeOwned, Deserialize};

use crate::check_pages::CheckPages;

#[cfg(test)]
#[path = "change_request_testing.rs"]
pub(crate) mod testing;

fn execution_root() -> &'static Path {
    Path::new("/")
}

const MAX_HISTORY_PAGE_QUERIES: usize = 8;
const MAX_HISTORY_PAGE_NODES: usize = 800;
const HISTORY_PAGE_SIZE: usize = 100;
const THREAD_PAGE_SIZE: usize = 20;
const THREAD_COMMENT_PREVIEW_SIZE: usize = 10;

/// What an observation reads of one page of a commit's checks.
const CHECK_PAGE: &str = "nodes { ... on CheckRun { databaseId name url conclusion status } ... on StatusContext { id context targetUrl state } } pageInfo { hasNextPage endCursor }";

/// What an observation reads of a pull request's reviews.
const REVIEWS: &str = "reviewRequests(first:100) { pageInfo { hasNextPage } nodes { requestedReviewer { __typename ... on User { login } } } } comments(last:100) { pageInfo { hasPreviousPage startCursor } nodes { databaseId createdAt author { login __typename } body } } reviews(last:100) { pageInfo { hasPreviousPage startCursor } nodes { fullDatabaseId submittedAt author { login __typename } state body } } reviewThreads(last:20) { pageInfo { hasPreviousPage startCursor } nodes { id isResolved comments(last:10) { pageInfo { hasPreviousPage startCursor } nodes { fullDatabaseId createdAt author { login __typename } body } } } } timelineItems(last:1,itemTypes:[HEAD_REF_FORCE_PUSHED_EVENT]) { nodes { ... on HeadRefForcePushedEvent { createdAt afterCommit { oid } } } }";

/// What an observation reads of a pull request to know `part` of it: always its state and head,
/// which the rest is about.
fn observed_selection(part: ChangedPart) -> String {
    let checks = format!("statusCheckRollup {{ contexts(first:100) {{ {CHECK_PAGE} }} }}");
    let head_at = "committedDate pushedDate";
    let (values, reviews, commit) = match part {
        ChangedPart::Checks => ("state isDraft headRefOid", "", checks),
        ChangedPart::Reviews => ("state isDraft headRefOid reviewDecision author { login }", REVIEWS, head_at.to_owned()),
        ChangedPart::Anything => {
            ("title state isDraft headRefOid reviewDecision mergeable author { login }", REVIEWS, format!("{head_at} {checks}"))
        }
    };
    format!("{values} {reviews} commits(last:1) {{ nodes {{ commit {{ oid {commit} }} }} }}")
}

enum HistoryPage {
    Comments,
    Reviews,
    Threads,
    ThreadComments(usize),
}

impl HistoryPage {
    fn page_info<'a>(&self, request: &'a GithubPullRequest) -> Option<&'a GithubPageInfo> {
        match self {
            Self::Comments => request.comments.get()?.page_info.get(),
            Self::Reviews => request.reviews.get()?.page_info.get(),
            Self::Threads => request.review_threads.get()?.page_info.get(),
            Self::ThreadComments(index) => thread(request, *index)?.comments.get()?.page_info.get(),
        }
    }

    /// Whether GitHub has older entries than those read.
    fn is_truncated(&self, request: &GithubPullRequest) -> bool {
        self.page_info(request).is_some_and(|page| page.has_previous_page == Field::Value(true))
    }

    /// Puts the older page in `fetched` before what `request` holds, and says how many entries it
    /// had. None where it has no list of them.
    fn prepend(&self, fetched: ObservedData<GithubPullRequest>, request: &mut GithubPullRequest) -> Option<usize> {
        if let Self::ThreadComments(index) = self {
            let Field::Value(threads) = &mut request.review_threads else { return None };
            let Field::Value(nodes) = &mut threads.nodes else { return None };
            let Field::Value(thread) = nodes.get_mut(*index)? else { return None };
            return older(fetched.node.into_value()?.comments, &mut thread.comments);
        }
        let fetched = fetched.repository.into_value()?.remove("pr")?.into_value()?;
        match self {
            Self::Reviews => older(fetched.reviews, &mut request.reviews),
            Self::Threads => {
                let threads = fetched.review_threads;
                let comments = threads.get().into_iter().flat_map(|page| page.nodes.values());
                let comments = comments.filter_map(|thread| Some(thread.comments.get()?.nodes.get()?.len())).sum::<usize>();
                Some(comments + older(threads, &mut request.review_threads)?)
            }
            _ => older(fetched.comments, &mut request.comments),
        }
    }

    fn max_nodes(&self) -> usize {
        match self {
            Self::Threads => THREAD_PAGE_SIZE * (1 + THREAD_COMMENT_PREVIEW_SIZE),
            _ => HISTORY_PAGE_SIZE,
        }
    }

    fn selection(&self, request: &GithubPullRequest, number: u64, cursor: &str) -> Result<String, String> {
        Ok(match self {
            Self::Comments => format!("comments(last:{HISTORY_PAGE_SIZE},before:{cursor}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ databaseId createdAt author {{ login __typename }} body }} }}"),
            Self::Reviews => format!("reviews(last:{HISTORY_PAGE_SIZE},before:{cursor}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ fullDatabaseId submittedAt author {{ login __typename }} state body }} }}"),
            Self::Threads => format!("reviewThreads(last:{THREAD_PAGE_SIZE},before:{cursor}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ id isResolved comments(last:{THREAD_COMMENT_PREVIEW_SIZE}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ fullDatabaseId createdAt author {{ login __typename }} body }} }} }} }}"),
            Self::ThreadComments(index) => {
                let id = thread(request, *index)
                    .and_then(|thread| thread.id.as_deref())
                    .ok_or_else(|| format!("change request {number} truncated thread has no id"))?;
                let id = serde_json::to_string(id).map_err(|error| error.to_string())?;
                format!("node(id:{id}) {{ ... on PullRequestReviewThread {{ comments(last:{HISTORY_PAGE_SIZE},before:{cursor}) {{ pageInfo {{ hasPreviousPage startCursor }} nodes {{ fullDatabaseId createdAt author {{ login __typename }} body }} }} }} }}")
            }
        })
    }
}

fn thread(request: &GithubPullRequest, index: usize) -> Option<&GithubReviewThread> {
    request.review_threads.get()?.nodes.get()?.get(index)?.get()
}

fn older<T>(fetched: Field<GithubPage<T>>, held: &mut Field<GithubPage<T>>) -> Option<usize> {
    let GithubPage { nodes, page_info } = fetched.into_value()?;
    let mut nodes = nodes.into_value()?;
    let count = nodes.len();
    nodes.extend(held.take().into_value().and_then(|page| page.nodes.into_value()).unwrap_or_default());
    *held = Field::Value(GithubPage { nodes: Field::Value(nodes), page_info });
    Some(count)
}

/// What the observation queries ask for: `R` under each of a repository's aliases, or one thread.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", bound = "R: Default + DeserializeOwned")]
struct ObservedData<R> {
    rate_limit: Field<RateLimit>,
    repository: Field<HashMap<String, Field<R>>>,
    node: Field<GithubReviewThread>,
}

impl<R: Default + DeserializeOwned + Send + 'static> GraphqlData for ObservedData<R> {
    fn rate_limit(&self) -> &Field<RateLimit> {
        &self.rate_limit
    }
}

pub struct GitHubChangeRequest {
    provider_name: String,
    repo_slug: String,
    api: Arc<dyn GhApi>,
    runner: Arc<dyn CommandRunner>,
    /// Whose calls `runner` makes, as rate-limit errors name it.
    identity: Arc<str>,
    review_bot_login: String,
    operator_login: Option<String>,
    poll: Option<PollCache>,
}

/// What is read of a pull request in GitHub's REST replies.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RestPull<'a> {
    number: Field<i64>,
    #[serde(borrow)]
    title: Field<Text<'a>>,
    #[serde(borrow)]
    head: Field<RestRef<'a>>,
    #[serde(borrow)]
    base: Field<RestRef<'a>>,
    #[serde(borrow)]
    state: Field<Text<'a>>,
    #[serde(borrow)]
    body: Field<Text<'a>>,
    draft: Field<bool>,
    #[serde(borrow)]
    merged_at: Field<Text<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RestRef<'a> {
    #[serde(borrow, rename = "ref")]
    name: Field<Text<'a>>,
}

impl RestRef<'_> {
    fn into_name(field: Field<Self>) -> Option<String> {
        field.into_value()?.name.into_value().map(String::from)
    }
}

/// What is read of a pull request for its branch's name alone.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RestMerge<'a> {
    #[serde(borrow)]
    head: Field<RestRef<'a>>,
    #[serde(borrow)]
    merged_at: Field<Text<'a>>,
}

impl GitHubChangeRequest {
    pub fn new(provider_name: String, repo_slug: String, api: Arc<dyn GhApi>, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            provider_name,
            repo_slug,
            api,
            runner,
            identity: HOST_IDENTITY.into(),
            review_bot_login: DEFAULT_REVIEW_BOT_LOGIN.to_string(),
            operator_login: None,
            poll: None,
        }
    }

    pub fn with_identity(mut self, identity: Arc<str>) -> Self {
        self.identity = identity;
        self
    }

    pub fn with_polls(mut self, polls: impl Into<PollCache>) -> Self {
        self.poll = Some(polls.into());
        self
    }

    pub fn with_review_bot_login(mut self, login: String) -> Self {
        self.review_bot_login = login;
        self
    }

    pub fn with_operator_login(mut self, login: String) -> Self {
        self.operator_login = Some(login);
        self
    }

    /// Read what tells a change apart, conditionally on what `held` was read from.
    async fn poll_revision(
        &self,
        number: u64,
        crew_logins: &flotilla_change_request::CrewGithubLoginsByRequest,
        held: Option<&PullRevision>,
    ) -> Result<PullRevision, flotilla_forge_github::github::GhApiFailure> {
        let endpoint = format!("repos/{}/pulls/{number}", self.repo_slug);
        let held_etag = held.and_then(|held| held.0.as_deref());
        let label = gh_api_channel_label("GET", &endpoint);
        let response = match self.api.get_if_changed(&endpoint, execution_root(), &label, held_etag).await {
            Ok(response) => response,
            Err(mut failure) => {
                // A private repository can hide lost access behind 404. Confirm
                // repository reachability before treating the pull as absent.
                if failure.response.as_ref().is_some_and(|response| response.status == 404) {
                    let repository = format!("repos/{}/pulls?state=all&per_page=1", self.repo_slug);
                    // Propagate confirmation failures so retry classification uses their access/rate-limit evidence, not the pull's 404.
                    self.api.get_classified_response(&repository, execution_root(), &gh_api_channel_label("GET", &repository)).await?;
                    failure.error = ObservationError::NotFound(failure.error.to_string());
                }
                return Err(failure);
            }
        };
        let (updated_at, sha) = match held {
            Some(held) if response.unchanged_since(held_etag) => (held.1.clone(), held.2.clone()),
            _ => {
                let pull: PullHead = serde_json::from_str(&response.body).map_err(|e| e.to_string())?;
                (pull.updated_at, pull.head.and_then(|head| head.sha))
            }
        };
        let mut checks = Vec::new();
        if let Some(sha) = &sha {
            // The replies held are about this head only while it is the head.
            let held = held.filter(|held| held.2.as_ref() == Some(sha)).map_or(&[][..], |held| &held.3);
            let held_checks = held.get(1..).unwrap_or_default();
            checks.push(self.poll_reply(&format!("commits/{sha}/status"), held.first(), true).await?.0);
            for index in 0.. {
                let page = if index == 0 { String::new() } else { format!("&page={}", index + 1) };
                let following = held_checks.get(index + 1);
                // An older build did not record whether another page follows, and a 304 does not
                // say, so that reply is read again.
                let (reply, more) = self
                    .poll_reply(&format!("commits/{sha}/check-runs?per_page=100{page}"), held_checks.get(index), following.is_some())
                    .await?;
                checks.push(reply);
                if !more.unwrap_or_else(|| following.is_some_and(|reply| *reply != Reply::past_the_last())) {
                    checks.push(Reply::past_the_last());
                    break;
                }
            }
        }
        Ok(PullRevision(response.etag, updated_at, sha, checks, crew_logins.get(&number).cloned()))
    }

    /// One reply of a revision, conditional on `held` if asked, and whether another page follows it;
    /// `None` where it has not changed.
    async fn poll_reply(
        &self,
        suffix: &str,
        held: Option<&Reply>,
        conditional: bool,
    ) -> Result<(Reply, Option<bool>), flotilla_forge_github::github::GhApiFailure> {
        let endpoint = format!("repos/{}/{suffix}", self.repo_slug);
        let etag = held.filter(|_| conditional).and_then(|held| held.0.as_deref());
        let response = self.api.get_if_changed(&endpoint, execution_root(), &gh_api_channel_label("GET", &endpoint), etag).await?;
        let more = (!response.unchanged_since(etag)).then_some(response.has_next_page);
        Ok((Reply::of(response, held), more))
    }

    /// The repository's poll state.
    async fn open_poll(&self, poll: &PollCache) -> Result<OpenPoll, String> {
        poll.open(&format!("{}/bound", self.repo_slug), |state| state.pulls.upgrade(PullRevision::upgraded)).await
    }

    /// `part` of pull request `number` as GitHub has it now; the other values are unknown.
    async fn read_now(
        &self,
        number: u64,
        crew_logins: &flotilla_change_request::CrewGithubLoginsByRequest,
        part: ChangedPart,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        let (mut observed, incomplete) = self.observe_changed(&[number], crew_logins, part).await?;
        if incomplete.contains(&number) {
            return Err(format!("GitHub pull request {number}'s checks could not all be read").into());
        }
        observed.remove(&number).unwrap_or_else(|| Err(format!("GitHub pull request {number} not found").into()))
    }

    /// The observations of `part` of each of `numbers`, and which of them lack some of their
    /// checks. Those say that their checks are unknown, and are not to be kept as what GitHub has.
    async fn observe_changed(
        &self,
        numbers: &[u64],
        crew_logins: &flotilla_change_request::CrewGithubLoginsByRequest,
        part: ChangedPart,
    ) -> Result<(flotilla_change_request::BoundObservations, HashSet<u64>), ObservationError> {
        if numbers.is_empty() {
            return Ok(Default::default());
        }
        let (owner, name) = self.repo_slug.split_once('/').ok_or("GitHub repository must have owner/name scope")?;
        let owner = serde_json::to_string(owner).map_err(|error| error.to_string())?;
        let name = serde_json::to_string(name).map_err(|error| error.to_string())?;
        let mut query = format!("query {{ rateLimit {{ cost }} repository(owner:{owner}, name:{name}) {{");
        // Keep every bound CR in one repository query so request count is
        // independent of convoy count. If a repository exceeds GitHub's query
        // limits, surface the forge error instead of silently omitting CRs.
        for number in numbers {
            let selection = observed_selection(part);
            query.push_str(&format!(" pr{number}: pullRequest(number:{number}) {{ {selection} }}"));
        }
        query.push_str(" } }");
        let mut telemetry = ObservationTelemetry::new(&self.repo_slug, numbers.len());
        let output = self.observation_call::<GithubPullRequest>(&query, QueryShape::BoundBatch, numbers.len(), &mut telemetry).await?;
        let success = output.success;
        let stderr = output.stderr.clone();
        let body = output.into_body()?;
        if let Some(errors) = body.errors.get() {
            let unexpected = errors.iter().filter(|error| error["type"] != "NOT_FOUND").collect::<Vec<_>>();
            if !unexpected.is_empty() {
                return Err(format!("GitHub GraphQL observation: {unexpected:?}").into());
            }
        } else if !success {
            return Err(format!("GitHub GraphQL observation failed: {stderr}").into());
        }
        let errors = body.errors.into_value().unwrap_or_default();
        let mut repository = body
            .data
            .into_value()
            .and_then(|data| data.repository.into_value())
            .ok_or_else(|| format!("GitHub GraphQL repository {} unavailable", self.repo_slug))?;
        let observed_at = flotilla_resources::clock::now();
        let mut statuses = HashMap::new();
        let mut requests = Vec::new();
        let (mut pages, mut nodes) = (0, 0);
        let mut cooldown: Option<ObservationError> = None;
        // The caller's order determines which PR receives history pagination
        // priority when the shared follow-up budget is exhausted.
        for number in numbers {
            let Some(mut request) = repository.remove(&format!("pr{number}")).and_then(Field::into_value) else {
                let explicitly_missing = errors
                    .iter()
                    .any(|error| error["type"] == "NOT_FOUND" && error["path"] == serde_json::json!(["repository", format!("pr{number}")]));
                let detail = format!("GitHub pull request {number} not found");
                statuses.insert(
                    *number,
                    Err(if explicitly_missing { ObservationError::NotFound(detail) } else { ObservationError::Failed(detail) }),
                );
                continue;
            };
            if let Some(error) = &cooldown {
                if Self::next_history_page(&request).is_some() {
                    statuses.insert(*number, Err(error.clone()));
                    continue;
                }
            }
            if let Err(error) = self.complete_history(*number, &mut request, &mut pages, &mut nodes, &mut telemetry).await {
                // Classification without a deadline remains an error, but does
                // not invent a timed cooldown; the bounded batch may continue.
                if error.retry_at().is_some() {
                    cooldown = Some(error.clone());
                }
                statuses.insert(*number, Err(error));
                continue;
            }
            requests.push((*number, request));
        }
        // Checks are read last, and only for what is otherwise complete.
        let commits = requests.iter_mut().filter_map(|(number, request)| Some((format!("pr{number}"), request.commit_mut()?)));
        let mut check_pages = CheckPages::new(commits);
        if let Some(error) = cooldown {
            check_pages.accept(Err(error));
        }
        while let Some((query, subjects)) = check_pages.next_query(&self.repo_slug, CHECK_PAGE)? {
            check_pages.accept(self.read_check_pages(&query, subjects, &mut telemetry).await);
        }
        let mut checks = check_pages.into_outcomes();
        let mut incomplete = HashSet::new();
        for (number, mut request) in requests {
            request.status_check_rollup = match checks.remove(&format!("pr{number}")).transpose() {
                // Without any, no check has reported on this commit.
                Ok(checks) => checks.map_or(Field::Null, Field::Value),
                // As an error, this carries when to read again.
                Err(error @ ObservationError::RateLimited { .. }) => {
                    statuses.insert(number, Err(error));
                    continue;
                }
                // An error would leave the last observation published, and that may say the checks
                // pass: say instead that they are unknown.
                Err(error) => {
                    tracing::warn!(repository = %self.repo_slug, number, %error, "change request checks are incomplete");
                    incomplete.insert(number);
                    Field::Null
                }
            };
            statuses.insert(
                number,
                Ok(observe_github_pull_request(
                    &request,
                    observed_at,
                    &self.review_bot_login,
                    self.operator_login.as_deref(),
                    crew_logins.get(&number).map(Vec::as_slice).unwrap_or(&[]),
                )),
            );
        }
        Ok((statuses, incomplete))
    }

    /// One query's reply. A request GitHub answers with an error reads as null in it.
    async fn read_check_pages(
        &self,
        query: &str,
        subjects: usize,
        telemetry: &mut ObservationTelemetry<'_>,
    ) -> Result<HashMap<String, Field<GithubCommit>>, ObservationError> {
        let output = self.observation_call::<GithubCommit>(query, QueryShape::HistoryChecks, subjects, telemetry).await?;
        if output.facts.status != 200 {
            return Err(format!("GitHub check page HTTP {}: {}", output.facts.status, output.stderr).into());
        }
        Ok(output.into_body()?.data.into_value().and_then(|data| data.repository.into_value()).unwrap_or_default())
    }

    async fn observation_call<R: Default + DeserializeOwned + Send + 'static>(
        &self,
        query: &str,
        shape: QueryShape,
        subjects: usize,
        telemetry: &mut ObservationTelemetry<'_>,
    ) -> Result<ParsedObservationResponse<ObservedData<R>>, ObservationError> {
        let argument = format!("query={query}");
        let call = telemetry.call(shape, subjects);
        let reply = async { run_output!(self.runner, "gh", &["api", "graphql", "--include", "-f", &argument], execution_root()) };
        let parsed = ParsedObservationResponse::read(reply).await;
        call.finish(parsed.as_ref().ok());
        let parsed = parsed?;
        if let Some(limit) = &parsed.facts.limit {
            return Err(limit.observation_error("GraphQL".into(), &self.identity));
        }
        Ok(parsed)
    }

    fn parse_state(state: &str) -> ChangeRequestStatus {
        match state.to_uppercase().as_str() {
            "OPEN" => ChangeRequestStatus::Open,
            "DRAFT" => ChangeRequestStatus::Draft,
            "MERGED" => ChangeRequestStatus::Merged,
            "CLOSED" => ChangeRequestStatus::Closed,
            _ => ChangeRequestStatus::Open,
        }
    }

    /// None for one without the number, title and branch every pull request has.
    fn change_request(&self, pull: RestPull) -> Option<(String, ChangeRequest)> {
        let id = pull.number.get()?.to_string();
        let state = pull.state.as_deref().unwrap_or("open");
        let status = if pull.merged_at.get().is_some() {
            ChangeRequestStatus::Merged
        } else if state.eq_ignore_ascii_case("open") && pull.draft == Field::Value(true) {
            ChangeRequestStatus::Draft
        } else {
            Self::parse_state(state)
        };
        let request = ChangeRequest {
            title: pull.title.into_value()?.into(),
            branch: RestRef::into_name(pull.head)?,
            status,
            body: pull.body.into_value().map(String::from),
            provider_name: self.provider_name.clone(),
            provider_display_name: "GitHub".into(),
        };
        Some((id, request))
    }

    fn next_history_page(request: &GithubPullRequest) -> Option<HistoryPage> {
        let threads = request.review_threads.get().and_then(|threads| threads.nodes.get()).map_or(0, Vec::len);
        [HistoryPage::Comments, HistoryPage::Reviews, HistoryPage::Threads]
            .into_iter()
            .chain((0..threads).map(HistoryPage::ThreadComments))
            .find(|page| page.is_truncated(request))
    }

    async fn complete_history(
        &self,
        number: u64,
        request: &mut GithubPullRequest,
        pages: &mut usize,
        nodes: &mut usize,
        telemetry: &mut ObservationTelemetry<'_>,
    ) -> Result<(), ObservationError> {
        while let Some(page) = Self::next_history_page(request) {
            if *pages >= MAX_HISTORY_PAGE_QUERIES || *nodes + page.max_nodes() > MAX_HISTORY_PAGE_NODES {
                return Err(format!("change request {number} review history exceeds per-cycle pagination budget").into());
            }
            let cursor = page
                .page_info(request)
                .and_then(|page| page.start_cursor.as_deref())
                .ok_or_else(|| format!("change request {number} truncated review history has no cursor"))?;
            let cursor = serde_json::to_string(cursor).map_err(|error| error.to_string())?;
            let selection = page.selection(request, number, &cursor)?;
            let query = if matches!(page, HistoryPage::ThreadComments(_)) {
                format!("query {{ rateLimit {{ cost }} {selection} }}")
            } else {
                let (owner, name) = self.repo_slug.split_once('/').ok_or("GitHub repository must have owner/name scope")?;
                let owner = serde_json::to_string(owner).map_err(|error| error.to_string())?;
                let name = serde_json::to_string(name).map_err(|error| error.to_string())?;
                format!("query {{ rateLimit {{ cost }} repository(owner:{owner},name:{name}) {{ pr:pullRequest(number:{number}) {{ {selection} }} }} }}")
            };
            let shape = match page {
                HistoryPage::Comments => QueryShape::HistoryComments,
                HistoryPage::Reviews => QueryShape::HistoryReviews,
                HistoryPage::Threads => QueryShape::HistoryThreads,
                HistoryPage::ThreadComments(_) => QueryShape::HistoryThreadComments,
            };
            let output = self.observation_call::<GithubPullRequest>(&query, shape, 1, telemetry).await?;
            let status = output.facts.status;
            let success = output.success;
            let body = output.into_body()?;
            if !success || !body.errors().is_empty() {
                let messages = body.errors().iter().filter_map(|error| error["message"].as_str()).collect::<Vec<_>>();
                return Err(format!("change request {number} review history page failed (HTTP {status}): {messages:?}").into());
            }
            let count = body
                .data
                .into_value()
                .and_then(|data| page.prepend(data, request))
                .ok_or_else(|| format!("change request {number} review history page is missing nodes"))?;
            *pages += 1;
            *nodes += count;
        }
        Ok(())
    }
}

#[async_trait]
impl flotilla_change_request::ChangeRequestTracker for GitHubChangeRequest {
    async fn observe_bound(
        &self,
        numbers: &[u64],
        crew_logins: &flotilla_change_request::CrewGithubLoginsByRequest,
        // GitHub reports a conflict plainly, as CONFLICTING.
        _merge_check: Option<&dyn flotilla_change_request::MergeCheck>,
    ) -> Result<flotilla_change_request::BoundObservations, ObservationError> {
        let Some(poll) = &self.poll else {
            return Ok(self.observe_changed(numbers, crew_logins, ChangedPart::Anything).await?.0);
        };
        let mut state = self.open_poll(poll).await?;
        state.pulls.forget_unasked(numbers.iter().map(u64::to_string));
        let mut changed = Vec::new();
        let mut revisions = HashMap::new();
        let mut statuses = HashMap::new();
        for number in numbers {
            let id = number.to_string();
            let held = state.pulls.revision(&id).and_then(PullRevision::decode);
            let revision = match self.poll_revision(*number, crew_logins, held.as_ref()).await {
                Ok(revision) => revision,
                Err(failure) => {
                    // Authentication, throttling and failures without an HTTP
                    // response apply to the whole scope. Other HTTP failures
                    // belong to this request, including its status/check reads.
                    // A 5xx response alone does not prove a scope-wide outage:
                    // preserve independent reads even for server errors.
                    let local = failure.response.as_ref().is_some_and(|response| !matches!(response.status, 401 | 403 | 429))
                        && !matches!(failure.error, ObservationError::RateLimited { .. });
                    if !local {
                        return Err(failure.error);
                    }
                    statuses.insert(*number, Err(failure.error));
                    continue;
                }
            };
            if held.as_ref().is_some_and(|held| revision.unchanged_from(held)) {
                if let Some(detail) = state.pulls.decode_detail(&id) {
                    let mut validated: flotilla_resources::ChangeRequestStatus = detail?;
                    if held.as_ref() != Some(&revision) {
                        let detail = state.pulls.detail(&id).cloned().ok_or("held PR has no detail")?;
                        state.pulls.record(&id, revision.encode()?, detail);
                    }
                    let now = flotilla_resources::clock::now();
                    validated.title.observed_at = now;
                    validated.author.observed_at = now;
                    validated.review_decision.observed_at = now;
                    validated.review_requested_from_owner.observed_at = now;
                    validated.state.observed_at = now;
                    validated.head_sha.observed_at = now;
                    validated.checks.observed_at = now;
                    validated.review.actionable_at_head.observed_at = now;
                    validated.mergeable.observed_at = now;
                    statuses.insert(*number, Ok(validated));
                    continue;
                }
            }
            revisions.insert(*number, revision);
            changed.push(*number);
        }
        let (observed, incomplete) = self.observe_changed(&changed, crew_logins, ChangedPart::Anything).await?;
        for (number, result) in observed {
            // Incomplete checks are not recorded, so that the next pass reads them again.
            if let Some(detail) = result.as_ref().ok().filter(|_| !incomplete.contains(&number)) {
                let revision = revisions.remove(&number).ok_or("changed PR has no revision")?.encode()?;
                state.pulls.record(&number.to_string(), revision, serde_json::to_value(detail).map_err(|e| e.to_string())?);
            }
            statuses.insert(number, result);
        }
        state.save()?;
        Ok(statuses)
    }

    async fn observe_change(
        &self,
        number: u64,
        changed: ChangedPart,
        held: Option<&flotilla_resources::ChangeRequestStatus>,
        crew_logins: &flotilla_change_request::CrewGithubLoginsByRequest,
        _merge_check: Option<&dyn flotilla_change_request::MergeCheck>,
    ) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        // The poll may not tell this change by its revision, as it does not a resolved thread, so
        // what it holds is dropped rather than read again as current.
        if let Some(poll) = &self.poll {
            let mut state = self.open_poll(poll).await?;
            state.pulls.forget(&number.to_string());
            state.save()?;
        }
        if let Some(held) = held.filter(|held| changed != ChangedPart::Anything && held.head_sha.value.is_some()) {
            let read = self.read_now(number, crew_logins, changed).await?;
            // Checks and reviews are about one head: at another, nothing held still stands.
            if read.head_sha.value == held.head_sha.value && read.state.value == held.state.value {
                let mut status = held.clone();
                (status.head_sha, status.state) = (read.head_sha, read.state);
                if changed == ChangedPart::Checks {
                    (status.checks, status.failing_checks) = (read.checks, read.failing_checks);
                } else {
                    status.review = read.review;
                    status.review_decision = read.review_decision;
                    status.review_requested_from_owner = read.review_requested_from_owner;
                }
                return Ok(status);
            }
        }
        self.read_now(number, crew_logins, ChangedPart::Anything).await
    }

    async fn list_change_requests(&self, limit: usize) -> Result<Vec<(String, ChangeRequest)>, String> {
        let per_page = clamp_per_page(limit);
        let endpoint = format!("repos/{}/pulls?state=open&per_page={}", self.repo_slug, per_page);
        let body = gh_api_get!(self.api, &endpoint, execution_root())?;
        let pulls: Vec<Field<RestPull>> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(pulls.into_iter().filter_map(|pull| self.change_request(pull.into_value()?)).collect())
    }

    async fn find_change_request_by_branch(&self, branch: &str) -> Result<Option<(String, ChangeRequest)>, ObservationError> {
        // Bare branches deliberately use the repository owner. Fork heads must
        // be supplied as fork_owner:branch: inferring an unspecified fork owner
        // would require the unfiltered history scan this lookup avoids.
        let head = if branch.contains(':') {
            branch.to_string()
        } else {
            let owner = self.repo_slug.split('/').next().ok_or("repository slug has no owner")?;
            format!("{owner}:{branch}")
        };
        let endpoint = format!("repos/{}/pulls?head={}&state=all&per_page=100", self.repo_slug, urlencoding::encode(&head));
        let response = self.api.get_classified_with_headers(&endpoint, execution_root(), &gh_api_channel_label("GET", &endpoint)).await?;
        let pulls: Vec<Field<RestPull>> = serde_json::from_str(&response.body).map_err(|error| error.to_string())?;
        Ok(pulls.into_iter().find_map(|pull| self.change_request(pull.into_value()?)))
    }

    async fn get_change_request(&self, id: &str) -> Result<(String, ChangeRequest), String> {
        let endpoint = format!("repos/{}/pulls/{}", self.repo_slug, id);
        let body = gh_api_get!(self.api, &endpoint, execution_root())?;
        let pull: Field<RestPull> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(pull.into_value().and_then(|pull| self.change_request(pull)).ok_or("malformed pull request")?)
    }

    async fn get_change_request_for_admission(
        &self,
        id: &str,
    ) -> Result<flotilla_change_request::ChangeRequestAdmission, ObservationError> {
        let endpoint = format!("repos/{}/pulls/{}", self.repo_slug, id);
        let response = self.api.get_classified_with_headers(&endpoint, execution_root(), &gh_api_channel_label("GET", &endpoint)).await?;
        let pull: Field<RestPull> = serde_json::from_str(&response.body).map_err(|error| error.to_string())?;
        let mut pull = pull.into_value().ok_or("malformed pull request")?;
        let base_ref = RestRef::into_name(pull.base.take());
        let (id, change_request) = self.change_request(pull).ok_or("malformed pull request")?;
        Ok(flotilla_change_request::ChangeRequestAdmission { id, change_request, base_ref })
    }

    async fn update_body(&self, id: &str, body: &str) -> Result<(), String> {
        run!(self.runner, "gh", &["pr", "edit", id, "--repo", &self.repo_slug, "--body", body], execution_root())?;
        Ok(())
    }

    async fn open_in_browser(&self, id: &str) -> Result<(), String> {
        run!(self.runner, "gh", &["pr", "view", id, "--repo", &self.repo_slug, "--web"], execution_root())?;
        Ok(())
    }

    async fn close_change_request(&self, id: &str) -> Result<(), String> {
        run!(self.runner, "gh", &["pr", "close", id, "--repo", &self.repo_slug], execution_root())?;
        Ok(())
    }

    async fn merge_change_request(&self, id: &str) -> Result<(), String> {
        run!(self.runner, "gh", &["pr", "merge", id, "--repo", &self.repo_slug, "--squash"], execution_root())?;
        Ok(())
    }

    async fn list_merged_branch_names(&self, limit: usize) -> Result<Vec<String>, String> {
        let per_page = clamp_per_page(limit);
        let endpoint = format!("repos/{}/pulls?state=closed&sort=updated&direction=desc&per_page={}", self.repo_slug, per_page);
        let body = gh_api_get!(self.api, &endpoint, execution_root())?;
        let pulls: Vec<Field<RestMerge>> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let merged = pulls.into_iter().filter_map(Field::into_value).filter(|pull| pull.merged_at.get().is_some());
        Ok(merged.filter_map(|pull| RestRef::into_name(pull.head)).collect())
    }
}

#[cfg(test)]
#[path = "change_request_poll_tests.rs"]
mod poll_tests;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use flotilla_forge_github::github::GhApiClient;
    use flotilla_forge_github::github::GithubRetrySource;
    use flotilla_provider_runtime::CommandOutput;

    use super::*;
    use flotilla_replay_testkit as replay;
    use flotilla_replay_testkit::testing::MockRunner;

    use crate::change_request::testing::fixture_path;
    use flotilla_change_request::ChangeRequestTracker;

    fn branch_lookup_page(items: serde_json::Value, has_next: bool) -> String {
        let link = if has_next { "Link: <https://api.github.com/repos/team/one/pulls?page=2>; rel=\"next\"\r\n" } else { "" };
        format!("HTTP/2 200 OK\r\n{link}\r\n{items}")
    }

    // GitHub's server-side head filter proves both presence and absence in one
    // call; explicit fork owners and URL metacharacters must survive encoding.
    #[tokio::test]
    async fn branch_lookup_filters_head_in_one_classified_request() {
        for (branch, encoded_head) in [("feature/wanted", "team%3Afeature%2Fwanted"), ("fork:feature/a+b", "fork%3Afeature%2Fa%2Bb")] {
            for found in [false, true] {
                // Subprocess boundary: gh emits an HTTP response with headers.
                let items = if found {
                    serde_json::json!([{
                        "number": 7, "title": "Wanted", "head": {"ref": branch.split_once(':').map_or(branch, |(_, name)| name)},
                        "state": "closed", "merged_at": "2026-09-01T00:00:00Z"
                    }])
                } else {
                    serde_json::json!([])
                };
                let runner = Arc::new(MockRunner::new(vec![Ok(branch_lookup_page(items, false))]));
                let provider = GitHubChangeRequest::new(
                    "github".into(),
                    "team/one".into(),
                    Arc::new(GhApiClient::new(runner.clone())),
                    runner.clone(),
                );
                let result = provider.find_change_request_by_branch(branch).await.expect("lookup");
                assert_eq!(result.is_some(), found);
                if let Some((id, request)) = result {
                    assert_eq!(id, "7");
                    assert_eq!(request.branch, branch.split_once(':').map_or(branch, |(_, name)| name));
                    assert_eq!(request.status, ChangeRequestStatus::Merged);
                }
                let calls = runner.calls();
                assert_eq!(calls.len(), 1);
                let expected = format!("repos/team/one/pulls?head={encoded_head}&state=all&per_page=100");
                assert!(calls[0].1.contains(&expected));
            }
        }
    }

    // Glue: the branch lookup must retain the shared REST rate-limit classifier.
    #[tokio::test]
    async fn branch_lookup_preserves_classified_rate_limit() {
        // Subprocess boundary: gh retains HTTP headers on stdout after failure.
        let runner = Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput {
            stdout: "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1893456000\r\n\r\n{\"message\":\"API rate limit exceeded\"}".into(),
            stderr: "gh: HTTP 403".into(),
            exit_code: Some(1),
        })]));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        let error = provider.find_change_request_by_branch("feature/wanted").await.expect_err("classified rate limit");
        assert!(matches!(error, ObservationError::RateLimited { .. }));
        assert!(error.retry_at().is_some());
        assert_eq!(runner.remaining(), 0);
        assert_eq!(runner.calls().len(), 1);
    }

    // This real API recording covers a merged PR and a nonexistent head using
    // the exact filtered endpoint exercised in production.
    #[tokio::test]
    async fn replayed_real_github_head_lookup_found_and_absent() {
        let fixture = fixture_path("github_head_lookup.yaml");
        let session = replay::test_session(&fixture, replay::Masks::new());
        let runner = replay::test_runner(&session);
        let api = replay::test_gh_api(&session);
        let provider = GitHubChangeRequest::new("github".into(), "flotilla-org/flotilla".into(), api, runner);
        let (id, request) = provider.find_change_request_by_branch("fix/observer-budget").await.expect("lookup").expect("merged PR");
        assert_eq!(id, "2506");
        assert_eq!(request.status, ChangeRequestStatus::Merged);
        assert!(provider.find_change_request_by_branch("flotilla-head-lookup-2583-absent").await.expect("absence").is_none());
        session.finish();
    }

    #[tokio::test]
    async fn bot_comment_after_head_is_actionable() {
        let request = serde_json::json!({
            "title": "Keep metadata current", "state": "OPEN", "isDraft": false, "headRefOid": "head-a", "reviewDecision": null,
            "mergeable": "MERGEABLE", "author": {"login": "flotilla-crew"},
            "reviewRequests": {"nodes": [{"requestedReviewer": {"login": "owner"}}]},
            "commits": {"nodes": [{"commit": {
                "committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}
            }}]},
            "comments": {"nodes": [{
                "databaseId": 42, "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "claude"}, "body": "Please fix the race"
            }]},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone())
                .with_operator_login("owner".into());
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(true));
        assert_eq!(statuses[&1].as_ref().expect("status").title.value.as_deref(), Some("Keep metadata current"));
        assert_eq!(statuses[&1].as_ref().expect("status").review_requested_from_owner.value, Some(true));
        assert_eq!(runner.calls().len(), 1);
    }

    #[tokio::test]
    async fn truncated_review_requests_keep_other_bound_observations() {
        let request = serde_json::json!({
            "title": "Keep metadata current", "state": "OPEN", "reviewDecision": null,
            "reviewRequests": {"pageInfo": {"hasNextPage": true}, "nodes": []},
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner)
            .with_operator_login("owner".into());
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        let status = statuses[&1].as_ref().expect("preserve PR status");
        assert_eq!(status.title.value.as_deref(), Some("Keep metadata current"));
        assert_eq!(status.state.value, Some(flotilla_resources::ObservedChangeRequestState::Open));
        assert_eq!(status.review_requested_from_owner.value, None);
    }

    #[tokio::test]
    async fn crew_marker_reply_addresses_reviewer_comment() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
            "comments": {"nodes": [
                {"databaseId": 42, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"}, "body": "Please fix the race"},
                {"databaseId": 43, "createdAt": "2026-09-30T12:00:00Z", "author": {"login": "flotilla-crew"},
                 "body": "Fixed.\n<!-- pr-shepherd-addresses:42 -->"}
            ]}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses =
            provider.observe_bound(&[1], &BTreeMap::from([(1, vec!["flotilla-crew".to_string()])]), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn bound_requests_only_trust_their_own_crew_identity() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
            "reviews": {"nodes": [{"fullDatabaseId": "42", "submittedAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "state": "COMMENTED", "body": "Please fix"}]},
            "comments": {"nodes": [{"databaseId": 43, "createdAt": "2026-09-30T12:00:00Z",
                "author": {"login": "crew-one"}, "body": "<!-- pr-shepherd-addresses:42 -->"}]}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request, "pr2": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let identities = BTreeMap::from([(1, vec!["crew-one".to_string()]), (2, vec!["crew-two".to_string()])]);
        let statuses = provider.observe_bound(&[1, 2], &identities, None).await.expect("observe both PRs");
        assert_eq!(statuses[&1].as_ref().expect("first status").review.actionable_at_head.value, Some(false));
        assert_eq!(statuses[&2].as_ref().expect("second status").review.actionable_at_head.value, Some(true));
    }

    #[tokio::test]
    async fn inline_review_comment_after_head_is_actionable() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
            "comments": {"nodes": []},
            "reviewThreads": {"nodes": [{"comments": {"nodes": [{
                "fullDatabaseId": "51", "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"},
                "body": "This branch can panic"
            }]}}]}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(true));
    }

    #[tokio::test]
    async fn pushing_a_new_head_recomputes_review_actionability() {
        let response = |head: &str, committed_at: &str| {
            let request = serde_json::json!({
                "state": "OPEN", "headRefOid": head, "reviewDecision": null,
                "commits": {"nodes": [{"commit": {"committedDate": committed_at, "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
                "comments": {"nodes": [{
                    "databaseId": 42, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"}, "body": "Please fix"
                }]}
            });
            format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}))
        };
        let runner =
            Arc::new(MockRunner::new(vec![Ok(response("head-a", "2026-09-30T10:00:00Z")), Ok(response("head-b", "2026-09-30T12:00:00Z"))]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let first = provider.observe_bound(&[1], &Default::default(), None).await.expect("first head");
        let second = provider.observe_bound(&[1], &Default::default(), None).await.expect("new head");
        assert_eq!(first[&1].as_ref().expect("first status").review.actionable_at_head.value, Some(true));
        assert_eq!(second[&1].as_ref().expect("second status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn delayed_push_uses_github_acceptance_time_for_feedback_cutoff() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-b", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {
                "committedDate": "2026-09-30T10:00:00Z", "pushedDate": "2026-09-30T12:00:00Z",
                "statusCheckRollup": {"contexts": {"nodes": []}}
            }}]},
            "comments": {"nodes": [{
                "databaseId": 42, "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "body": "Please fix"
            }]},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn matching_force_push_event_sets_feedback_cutoff_when_pushed_date_is_missing() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-b", "reviewDecision": null,
            "timelineItems": {"nodes": [{"createdAt": "2026-09-30T12:00:00Z", "afterCommit": {"oid": "head-b"}}]},
            "commits": {"nodes": [{"commit": {
                "committedDate": "2026-09-30T10:00:00Z", "pushedDate": null,
                "statusCheckRollup": {"contexts": {"nodes": []}}
            }}]},
            "comments": {"nodes": [{
                "databaseId": 42, "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "body": "Please fix"
            }]},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn force_push_without_after_commit_does_not_match_missing_head() {
        let request = serde_json::json!({
            "state": "OPEN", "reviewDecision": null,
            "timelineItems": {"nodes": [{"createdAt": "2026-09-30T12:00:00Z", "afterCommit": null}]},
            "commits": {"nodes": [{"commit": {
                "pushedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}
            }}]},
            "comments": {"nodes": [{"databaseId": 42, "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "body": "Please fix"}]},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("status").review.actionable_at_head.value, Some(true));
    }

    #[tokio::test]
    async fn review_with_feedback_is_actionable_until_crew_marks_it_addressed() {
        let response = |addressed: bool| {
            let comments = if addressed {
                vec![serde_json::json!({
                    "databaseId": 88, "createdAt": "2026-09-30T12:00:00Z", "author": {"login": "flotilla-crew"},
                    "body": "Fixed.\n<!-- pr-shepherd-addresses:77 -->"
                })]
            } else {
                Vec::new()
            };
            let request = serde_json::json!({
                "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
                "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
                "comments": {"nodes": comments},
                "reviews": {"nodes": [{
                    "fullDatabaseId": "77", "submittedAt": "2026-09-30T11:00:00Z",
                    "author": {"login": "reviewer"}, "body": "Please fix the race", "state": "COMMENTED"
                }]}
            });
            format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}))
        };
        let runner = Arc::new(MockRunner::new(vec![Ok(response(false)), Ok(response(true))]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let first = provider
            .observe_bound(&[1], &BTreeMap::from([(1, vec!["flotilla-crew".to_string()])]), None)
            .await
            .expect("unaddressed review");
        let second =
            provider.observe_bound(&[1], &BTreeMap::from([(1, vec!["flotilla-crew".to_string()])]), None).await.expect("addressed review");
        assert_eq!(first[&1].as_ref().expect("first status").review.actionable_at_head.value, Some(true));
        assert_eq!(second[&1].as_ref().expect("second status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn formal_changes_requested_review_is_actionable_until_addressed() {
        let response = |addressed: bool| {
            let comments = if addressed {
                vec![serde_json::json!({
                    "databaseId": 88, "createdAt": "2026-09-30T12:00:00Z", "author": {"login": "flotilla-crew"},
                    "body": "Fixed.\n<!-- pr-shepherd-addresses:77 -->"
                })]
            } else {
                Vec::new()
            };
            let request = serde_json::json!({
                "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
                "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
                "comments": {"nodes": comments},
                "reviews": {"nodes": [{
                    "fullDatabaseId": "77", "submittedAt": "2026-09-30T09:00:00Z",
                    "author": {"login": "reviewer"}, "state": "CHANGES_REQUESTED"
                }]}
            });
            format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}))
        };
        let runner = Arc::new(MockRunner::new(vec![Ok(response(false)), Ok(response(true))]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let first = provider
            .observe_bound(&[1], &BTreeMap::from([(1, vec!["flotilla-crew".to_string()])]), None)
            .await
            .expect("unaddressed formal review");
        let second = provider
            .observe_bound(&[1], &BTreeMap::from([(1, vec!["flotilla-crew".to_string()])]), None)
            .await
            .expect("addressed formal review");
        assert_eq!(first[&1].as_ref().expect("first status").review.actionable_at_head.value, Some(true));
        assert_eq!(second[&1].as_ref().expect("second status").review.actionable_at_head.value, Some(false));
    }

    #[tokio::test]
    async fn truncated_review_history_is_not_reported_as_clear() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {"committedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
            "comments": {"pageInfo": {"hasPreviousPage": true}, "nodes": []},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let response = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let runner = Arc::new(MockRunner::new(vec![Ok(response)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert!(statuses[&1].as_ref().expect_err("truncated history").to_string().contains("truncated"));
    }

    #[tokio::test]
    async fn older_comment_page_can_make_busy_request_actionable() {
        let request = serde_json::json!({
            "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
            "commits": {"nodes": [{"commit": {"pushedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
            "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "newer"}, "nodes": []},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let first = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let older = serde_json::json!({"data": {"repository": {"pr": {"comments": {
            "pageInfo": {"hasPreviousPage": false, "startCursor": "oldest"},
            "nodes": [{"databaseId": 42, "createdAt": "2026-09-30T11:00:00Z", "author": {"login": "reviewer"}, "body": "Please fix"}]
        }}}}});
        let runner = Arc::new(MockRunner::new(vec![Ok(first), Ok(format!("HTTP/2 200 OK\r\n\r\n{older}"))]));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert_eq!(statuses[&1].as_ref().expect("complete history").review.actionable_at_head.value, Some(true));
        assert_eq!(runner.calls().len(), 2);
    }

    #[tokio::test]
    async fn older_review_thread_and_thread_comment_pages_are_observed() {
        for case in ["reviews", "reviewThreads", "threadComments"] {
            let mut request = serde_json::json!({
                "state": "OPEN", "headRefOid": "head-a", "reviewDecision": null,
                "commits": {"nodes": [{"commit": {"pushedDate": "2026-09-30T10:00:00Z", "statusCheckRollup": {"contexts": {"nodes": []}}}}]},
                "comments": {"nodes": []}, "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
            });
            let comment = serde_json::json!({
                "fullDatabaseId": "42", "createdAt": "2026-09-30T11:00:00Z",
                "author": {"login": "reviewer"}, "body": "Please fix"
            });
            let page = serde_json::json!({"pageInfo": {"hasPreviousPage": false, "startCursor": "older"}});
            let older = match case {
                "reviews" => {
                    request["reviews"]["pageInfo"] = serde_json::json!({"hasPreviousPage": true, "startCursor": "newer"});
                    serde_json::json!({"data": {"repository": {"pr": {"reviews": {
                        "pageInfo": page["pageInfo"], "nodes": [{"fullDatabaseId": "42", "submittedAt": "2026-09-30T11:00:00Z",
                        "author": {"login": "reviewer"}, "body": "Please fix", "state": "COMMENTED"}]
                    }}}}})
                }
                "reviewThreads" => {
                    request["reviewThreads"]["pageInfo"] = serde_json::json!({"hasPreviousPage": true, "startCursor": "newer"});
                    serde_json::json!({"data": {"repository": {"pr": {"reviewThreads": {
                        "pageInfo": page["pageInfo"], "nodes": [{"id": "thread-a", "isResolved": false,
                        "comments": {"pageInfo": {"hasPreviousPage": false}, "nodes": [comment]}}]
                    }}}}})
                }
                _ => {
                    request["reviewThreads"]["nodes"] = serde_json::json!([{"id": "thread-a", "isResolved": false,
                        "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "newer"}, "nodes": []}}]);
                    serde_json::json!({"data": {"node": {"comments": {"pageInfo": page["pageInfo"], "nodes": [comment]}}}})
                }
            };
            let first = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
            let runner = Arc::new(MockRunner::new(vec![Ok(first), Ok(format!("HTTP/2 200 OK\r\n\r\n{older}"))]));
            let provider =
                GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
            let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
            assert_eq!(statuses[&1].as_ref().expect(case).review.actionable_at_head.value, Some(true), "{case}");
            assert_eq!(runner.calls().len(), 2, "{case}");
        }
    }

    // #2499: a rate-limited history call ends network pagination for the
    // whole batch, preserving requests already complete in the initial response.
    #[hegel::test]
    fn history_limit_stops_followups_for_every_remaining_subject(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Empty through multi-subject batches, including the fleet's six-subject
        // flotilla volume. All busy subjects have an unfinished history page.
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(10));
        let requests = (1..=count)
            .map(|number| {
                (
                    format!("pr{number}"),
                    serde_json::json!({
                        "state": "OPEN", "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []}
                    }),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let responses = if count == 0 {
            Vec::new()
        } else {
            vec![
            Ok(format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": requests}}))),
            Ok("HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 4989\r\nX-RateLimit-Reset: 1893456000\r\nRetry-After: 30\r\n\r\n{\"message\":\"secondary rate limit\"}".into()),
        ]
        };
        // MockRunner stands in for the subprocess/GitHub boundary; unexpected
        // extra requests fail rather than silently granting another response.
        let runner = Arc::new(MockRunner::new(responses));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let numbers = (1..=count as u64).collect::<Vec<_>>();
        let statuses = runtime.block_on(provider.observe_bound(&numbers, &Default::default(), None)).expect("batch results");
        assert_eq!(statuses.len(), count);
        assert!(statuses.values().all(|status| status.as_ref().is_err_and(|error| error.to_string().contains("kind=secondary"))));
        assert_eq!(runner.calls().len(), if count == 0 { 0 } else { 2 }, "no further history calls during a cooldown");
    }

    #[tokio::test]
    async fn pagination_budget_reports_busy_request_without_hiding_healthy_request() {
        let busy = serde_json::json!({
            "state": "OPEN", "headRefOid": "busy", "reviewDecision": null,
            "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}
        });
        let healthy = serde_json::json!({"title": "Healthy", "state": "OPEN", "reviewDecision": null,
            "comments": {"nodes": []}, "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}});
        let first = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": busy, "pr2": healthy}}}));
        let page = format!(
            "HTTP/2 200 OK\r\n\r\n{}",
            serde_json::json!({"data": {"repository": {"pr": {"comments": {
                "pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []
            }}}}})
        );
        let responses = std::iter::once(Ok(first)).chain(std::iter::repeat_n(Ok(page), MAX_HISTORY_PAGE_QUERIES)).collect();
        let runner = Arc::new(MockRunner::new(responses));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        let statuses = provider.observe_bound(&[1, 2], &Default::default(), None).await.expect("observe both PRs");
        assert!(statuses[&1].as_ref().expect_err("budget exhausted").to_string().contains("pagination budget"));
        assert_eq!(statuses[&2].as_ref().expect("healthy PR").title.value.as_deref(), Some("Healthy"));
        assert_eq!(runner.calls().len(), MAX_HISTORY_PAGE_QUERIES + 1);
    }

    #[tokio::test]
    async fn caller_history_priority_preserves_shared_budget_and_errors() {
        let busy = serde_json::json!({"state": "OPEN", "reviewDecision": null,
            "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}});
        let initial = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": busy, "pr2": busy}}}));
        let page = format!(
            "HTTP/2 200 OK\r\n\r\n{}",
            serde_json::json!({"data": {"repository": {"pr": {"comments": {
                "pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []}}}}})
        );
        let cycle = std::iter::once(Ok(initial)).chain(std::iter::repeat_n(Ok(page), MAX_HISTORY_PAGE_QUERIES)).collect::<Vec<_>>();
        let runner = Arc::new(MockRunner::new(cycle.iter().cloned().chain(cycle.iter().cloned()).collect()));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        for priority in [[1, 2], [2, 1]] {
            let statuses = provider.observe_bound(&priority, &Default::default(), None).await.expect("observe cycle");
            assert!(statuses.values().all(Result::is_err), "incomplete histories remain errors");
        }
        let calls = runner.calls();
        assert_eq!(calls.len(), 2 * (MAX_HISTORY_PAGE_QUERIES + 1));
        assert!(calls[1].1.last().expect("query").contains("number:1"));
        assert!(
            calls[MAX_HISTORY_PAGE_QUERIES + 2].1.last().expect("query").contains("number:2"),
            "later request must receive the next cycle's pagination budget"
        );
    }

    #[tokio::test]
    async fn pagination_node_budget_stops_large_thread_pages_before_query_limit() {
        let request = serde_json::json!({"state": "OPEN", "reviewDecision": null,
            "reviewThreads": {"pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []}});
        let first = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": request}}}));
        let comments = vec![serde_json::json!({"body": "note"}); THREAD_COMMENT_PREVIEW_SIZE];
        let threads = vec![
            serde_json::json!({"isResolved": true,
            "comments": {"pageInfo": {"hasPreviousPage": false}, "nodes": comments}});
            THREAD_PAGE_SIZE
        ];
        let page = format!(
            "HTTP/2 200 OK\r\n\r\n{}",
            serde_json::json!({"data": {"repository": {"pr": {"reviewThreads": {
                "pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": threads
            }}}}})
        );
        let responses = std::iter::once(Ok(first)).chain(std::iter::repeat_n(Ok(page), 3)).collect();
        let runner = Arc::new(MockRunner::new(responses));
        let provider =
            GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
        let statuses = provider.observe_bound(&[1], &Default::default(), None).await.expect("observe PR");
        assert!(statuses[&1].as_ref().expect_err("node budget exhausted").to_string().contains("pagination budget"));
        assert_eq!(runner.calls().len(), 4, "three 220-node pages leave too little budget for a fourth");
    }

    #[tokio::test]
    async fn failed_history_page_is_local_to_its_request() {
        let busy = serde_json::json!({"state": "OPEN", "reviewDecision": null,
            "comments": {"pageInfo": {"hasPreviousPage": true, "startCursor": "more"}, "nodes": []}});
        let healthy = serde_json::json!({"title": "Healthy", "state": "OPEN", "reviewDecision": null});
        let first = format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": {"pr1": busy, "pr2": healthy}}}));
        let failed = "HTTP/2 200 OK\r\n\r\n{\"errors\":[{\"message\":\"cursor expired\"}]}".to_string();
        let runner = Arc::new(MockRunner::new(vec![Ok(first), Ok(failed)]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[1, 2], &Default::default(), None).await.expect("observe both PRs");
        assert!(statuses[&1].as_ref().expect_err("failed page").to_string().contains("cursor expired"));
        assert_eq!(statuses[&2].as_ref().expect("healthy PR").title.value.as_deref(), Some("Healthy"));
    }

    #[tokio::test]
    async fn replayed_real_batched_github_observation() {
        let fixture = fixture_path("github_observer_busy.yaml");
        let session = replay::test_session(&fixture, replay::Masks::new());
        let runner = replay::test_runner(&session);
        let provider =
            GitHubChangeRequest::new("github".into(), "flotilla-org/flotilla".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let statuses = provider.observe_bound(&[2320], &Default::default(), None).await.expect("observe real PR");
        let status = statuses[&2320].as_ref().expect("complete real PR observation");
        assert_eq!(status.title.value.as_deref(), Some("fix: wake crews for unaddressed PR review feedback"));
        assert_eq!(status.head_sha.value.as_deref(), Some("1256f96194276ce7b7c7d4fa614d6782dbf1fabf"));
        assert_eq!(status.review.actionable_at_head.value, Some(true));
        session.finish();
    }

    #[tokio::test]
    async fn bound_observation_batches_n_requests_across_two_repositories() {
        fn response(numbers: &[u64]) -> String {
            let requests = numbers
                .iter()
                .map(|number| {
                    (
                        format!("pr{number}"),
                        serde_json::json!({
                            "state": "OPEN", "isDraft": false, "headRefOid": "abc", "reviewDecision": null,
                            "mergeable": "MERGEABLE", "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": []}}}}]}
                        }),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            format!("HTTP/2 200 OK\r\n\r\n{}", serde_json::json!({"data": {"repository": requests}}))
        }

        let runner = Arc::new(MockRunner::new(vec![Ok(response(&[1, 2, 3, 4])), Ok(response(&[5, 6, 7]))]));
        let api = Arc::new(GhApiClient::new(runner.clone()));
        let first = GitHubChangeRequest::new("github".into(), "team/one".into(), api.clone(), runner.clone());
        let second = GitHubChangeRequest::new("github".into(), "team/two".into(), api, runner.clone());

        assert_eq!(first.observe_bound(&[1, 2, 3, 4], &Default::default(), None).await.expect("first repository").len(), 4);
        assert_eq!(second.observe_bound(&[5, 6, 7], &Default::default(), None).await.expect("second repository").len(), 3);
        let calls = runner.calls();
        assert_eq!(calls.len(), 2, "one request per repository, independent of bound CR count");
        assert!(calls[0].1.iter().any(|argument| argument.contains("pr1:") && argument.contains("pr4:")));
        assert!(calls[1].1.iter().any(|argument| argument.contains("pr5:") && argument.contains("pr7:")));
    }

    #[tokio::test]
    async fn graphql_rate_limit_reports_budget_identity_and_reset() {
        let runner = Arc::new(MockRunner::new(vec![Ok(
            "HTTP/2 200 OK\r\nX-RateLimit-Reset: 1784736000\r\nX-RateLimit-Remaining: 0\r\n\r\n{\"errors\":[{\"message\":\"API rate limit exceeded\"}]}".into(),
        )]));
        let api = Arc::new(GhApiClient::new(runner.clone()));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), api, runner);
        let error = provider.observe_bound(&[1], &Default::default(), None).await.expect_err("rate limited");
        assert!(
            error.to_string().contains(
                "rate limited (budget=GraphQL, identity=host gh login, kind=primary, retry_source=x-ratelimit-reset, retry_at=2026-"
            ),
            "{error}"
        );
        assert!(error.retry_at().is_some());
    }

    // #2510: missing headers do not discard proven primary classification or
    // fabricate a retry deadline. Glue: classifier matrix owns response variants.
    #[tokio::test]
    async fn primary_limit_without_deadline_keeps_classification_without_timed_wait() {
        use flotilla_forge_github::github::{GithubRateLimit, GithubRateLimitKind};
        let runner = Arc::new(MockRunner::new(vec![Ok(
            "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\n\r\n{\"message\":\"API rate limit exceeded\"}".into(),
        )]));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner);
        let error = provider.observe_bound(&[1], &Default::default(), None).await.expect_err("classified limit");
        assert!(matches!(GithubRateLimit::from_observation_error(&error), Some(limit)
            if limit.kind == GithubRateLimitKind::Primary && limit.retry_source == GithubRetrySource::Unavailable));
        assert_eq!(error.retry_at(), None, "no fabricated deadline for a cache, completion or Landing wait");
    }

    // #3633: a null NOT_FOUND node still has an outcome alongside healthy PRs.
    #[tokio::test]
    async fn missing_bound_request_does_not_hide_other_observations() {
        let response = serde_json::json!({
            "data": {"repository": {"pr1": null, "pr2": {
                "state": "OPEN", "isDraft": false, "headRefOid": "abc", "reviewDecision": null,
                "mergeable": "MERGEABLE", "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": []}}}}]}
            }}},
            "errors": [{"type": "NOT_FOUND", "path": ["repository", "pr1"], "message": "Could not resolve pull request"}]
        });
        let runner = Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput {
            stdout: format!("HTTP/2 200 OK\r\n\r\n{response}"),
            stderr: "gh: Could not resolve pull request".into(),
            exit_code: Some(1),
        })]));
        let api = Arc::new(GhApiClient::new(runner.clone()));
        let provider = GitHubChangeRequest::new("github".into(), "team/one".into(), api, runner);
        let statuses = provider.observe_bound(&[1, 2], &Default::default(), None).await.expect("partial GraphQL result");
        assert!(matches!(statuses[&1], Err(ObservationError::NotFound(_))));
        assert!(statuses.contains_key(&2));
    }
    // Subprocess boundary: a hidden private repository must not turn a pull
    // 404 into collectible absence. Confirm pull-list reachability first.
    #[tokio::test]
    async fn pull_absence_requires_repository_pull_access() {
        for repository_status in [200, 401, 403, 404, 429, 500] {
            let output = |status| {
                Ok(CommandOutput {
                    stdout: format!("HTTP/2 {status} Result\r\n\r\n[]"),
                    stderr: String::new(),
                    exit_code: Some(if status == 200 { 0 } else { 1 }),
                })
            };
            let runner = Arc::new(MockRunner::with_outputs(vec![output(404), output(repository_status)]));
            let provider =
                GitHubChangeRequest::new("github".into(), "team/one".into(), Arc::new(GhApiClient::new(runner.clone())), runner.clone());
            let error = provider.poll_revision(70, &Default::default(), None).await.unwrap_err().error;
            assert_eq!(matches!(error, ObservationError::NotFound(_)), repository_status == 200);
            assert!(runner.calls()[1].1.contains(&"repos/team/one/pulls?state=all&per_page=1".to_string()));
            assert_eq!(runner.remaining(), 0);
        }
    }

    // #3633: each failed REST read affects only its PR; scope failures abort.
    // Subprocess boundary: gh emits HTTP status/headers and partial GraphQL data.
    #[tokio::test]
    async fn polling_batch_keeps_independent_outcomes() {
        for failed_read in 0..3 {
            // Exhaust the scope failures and common missing/server responses;
            // even 5xx errors must not hide a later successful PR observation.
            for (status, expect_local) in [
                (0, false), // no HTTP response: transport failure
                (401, false),
                (403, false),
                (429, false),
                (404, true),
                (410, true),
                (422, true),
                (500, true),
                (502, true),
                (503, true),
                (504, true),
            ] {
                let ok = |body: &str| {
                    Ok(CommandOutput { stdout: format!("HTTP/2 200 OK\r\n\r\n{body}"), stderr: String::new(), exit_code: Some(0) })
                };
                let mut outputs = Vec::new();
                for _ in 0..failed_read {
                    outputs.push(ok(r#"{"head":{"sha":"abc"}}"#));
                }
                if status == 0 {
                    outputs.push(Err("transport unavailable".into()));
                } else {
                    outputs.push(Ok(CommandOutput {
                        stdout: format!("HTTP/2 {status} Error\r\n\r\n{{\"message\":\"read failed\"}}"),
                        stderr: format!("gh: HTTP {status}"),
                        exit_code: Some(1),
                    }));
                }
                if status == 404 && failed_read == 0 {
                    outputs.push(ok("{}"));
                }
                if expect_local {
                    outputs.push(ok("{}"));
                    outputs.push(ok(r#"{"data":{"repository":{"pr2":{"title":"survivor","state":"OPEN"}}}}"#));
                }
                let runner = Arc::new(MockRunner::with_outputs(outputs));
                let directory = tempfile::tempdir().unwrap();
                let provider = GitHubChangeRequest::new(
                    "github".into(),
                    "team/one".into(),
                    Arc::new(GhApiClient::new(runner.clone())),
                    runner.clone(),
                )
                .with_polls(directory.path().to_path_buf());
                let result = provider.observe_bound(&[1, 2], &Default::default(), None).await;
                if expect_local {
                    let statuses = result.expect("independent outcomes");
                    assert!(statuses[&1].is_err());
                    // A 404 on status/check reads does not establish PR absence.
                    assert_eq!(matches!(statuses[&1], Err(ObservationError::NotFound(_))), status == 404 && failed_read == 0);
                    assert_eq!(statuses[&2].as_ref().unwrap().title.value.as_deref(), Some("survivor"));
                } else {
                    assert!(result.is_err(), "scope failure {status} must fail batch");
                }
                let calls = runner.calls();
                let endpoints =
                    ["repos/team/one/pulls/1", "repos/team/one/commits/abc/status", "repos/team/one/commits/abc/check-runs?per_page=100"];
                for (call, endpoint) in calls.iter().zip(endpoints).take(failed_read + 1) {
                    assert!(call.1.contains(&endpoint.to_string()), "unexpected REST read: {call:?}");
                    assert!(call.1.contains(&"--include".to_string()));
                }
                if expect_local {
                    assert!(calls[failed_read + 1 + usize::from(status == 404 && failed_read == 0)]
                        .1
                        .contains(&"repos/team/one/pulls/2".to_string()));
                    let query = calls.last().unwrap().1.join(" ");
                    assert!(query.contains("pr2: pullRequest(number:2)"));
                    assert!(!query.contains("pr1: pullRequest(number:1)"));
                }
                assert_eq!(runner.remaining(), 0);
            }
        }
    }
}
