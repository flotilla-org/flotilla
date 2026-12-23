//! The bound pull request poll over its held state (#5149): what it asks GitHub, and what it
//! reads and writes on this host.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_change_request::{ChangeRequestTracker, CrewGithubLoginsByRequest};
use flotilla_forge_github::{cache_directory::CacheDirectory, github_poll::ForgeCache, github_poll::PollState};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, ObservationError};
use flotilla_resources::{ChangeRequestStatus, ObservedChecks};
use serde_json::{json, Value};

use super::GitHubChangeRequest;
use flotilla_forge_github::{github::GhApiClient, pull_revision::hashed};

const KEY: &str = "team/repo/bound";

/// As opaque as GitHub's.
fn etag(body: &str) -> String {
    format!("W/\"{}\"", hashed(body))
}

#[derive(Clone, Default)]
struct Pull {
    updates: usize,
    head: usize,
    status: usize,
    /// Each check run's conclusion, null while it runs.
    runs: Vec<Value>,
}

impl Pull {
    /// The check runs of one page, counted from 0, and whether another follows.
    fn page(&self, page: usize) -> (&[Value], bool) {
        let end = self.runs.len().min((page + 1) * 100);
        (&self.runs[(page * 100).min(end)..end], end < self.runs.len())
    }

    fn pages(&self) -> usize {
        self.runs.len().div_ceil(100).max(1)
    }

    /// The oracle: what every check run together says.
    fn checks(&self) -> Option<ObservedChecks> {
        Some(if self.runs.contains(&json!("FAILURE")) {
            ObservedChecks::Fail
        } else if self.runs.contains(&Value::Null) {
            ObservedChecks::Pending
        } else {
            ObservedChecks::Pass
        })
    }
}

/// How GitHub fails to serve a check page after the first.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unread {
    Transport,
    ServerError,
    RateLimit,
    NoCommit,
    NullCheck,
    NoPageInfo,
    NoCursor,
}

/// Stand-in at the `gh` process boundary: each pull's replies follow its counters, and a request
/// naming a reply's current ETag gets a 304, which does not say whether another page follows.
#[derive(Default)]
struct Forge {
    pulls: Mutex<BTreeMap<u64, Pull>>,
    etags: bool,
    unconditional: Mutex<usize>,
    /// The pulls each GraphQL query asked for.
    details: Mutex<Vec<BTreeSet<u64>>>,
    /// The pulls each GraphQL query for a further check page asked for.
    check_pages: Mutex<Vec<BTreeSet<u64>>>,
    /// The first pull's check page, counted from 0, that is not served.
    unread: Mutex<Option<(usize, Unread)>>,
}

impl Forge {
    fn with_pulls(numbers: impl IntoIterator<Item = u64>, etags: bool) -> Arc<Self> {
        let pulls = numbers.into_iter().map(|number| (number, Pull::default())).collect();
        Arc::new(Self { pulls: Mutex::new(pulls), etags, ..Default::default() })
    }

    /// A REST reply's body, and whether it links to another page.
    fn reply(&self, path: &str) -> (String, bool) {
        let pulls = self.pulls.lock().unwrap();
        if let Some(number) = path.strip_prefix("pulls/") {
            let pull = &pulls[&number.parse().unwrap()];
            let body = json!({"updated_at": format!("update-{}", pull.updates), "head": {"sha": format!("{number}-{}", pull.head)}});
            return (body.to_string(), false);
        }
        let commit = path.strip_prefix("commits/").expect("a commit's reply");
        let pull = &pulls[&commit.split('-').next().unwrap().parse().unwrap()];
        if commit.ends_with("/status") {
            (json!({"statuses": [pull.status]}).to_string(), false)
        } else {
            let page = commit.split_once("&page=").map_or(1, |(_, page)| page.parse::<usize>().unwrap());
            let (runs, more) = pull.page(page - 1);
            (json!({"total_count": pull.runs.len(), "check_runs": runs}).to_string(), more)
        }
    }

    /// GraphQL's answer to one page of `pull`'s checks.
    fn contexts(pull: &Pull, page: usize) -> Value {
        let (runs, more) = pull.page(page);
        let node = |conclusion: &Value| json!({"databaseId": 1, "name": "ci", "conclusion": conclusion});
        json!({"contexts": {"nodes": runs.iter().map(node).collect::<Vec<_>>(),
            "pageInfo": {"hasNextPage": more, "endCursor": format!("after-{page}")}}})
    }

    fn graphql(&self, query: &str) -> Result<String, String> {
        let pulls = self.pulls.lock().unwrap();
        let mut asked = BTreeSet::new();
        let mut repository = serde_json::Map::new();
        if query.contains("pullRequest(number:") {
            for part in query.split("pullRequest(number:").skip(1) {
                let number: u64 = part.split(')').next().unwrap().parse().unwrap();
                asked.insert(number);
                let pull = &pulls[&number];
                let Pull { updates, head, status, .. } = pull;
                let rollup = if pull.runs.is_empty() { Value::Null } else { Self::contexts(pull, 0) };
                let commit = json!({"oid": format!("{number}-{head}"), "statusCheckRollup": rollup});
                repository.insert(
                    format!("pr{number}"),
                    json!({"title": format!("{updates}/{head}/{status}"), "state": "OPEN", "commits": {"nodes": [{"commit": commit}]}}),
                );
            }
            self.details.lock().unwrap().push(asked);
        } else {
            let mut answer = Ok(());
            for part in query.split(": object(oid:\"").skip(1) {
                let (commit, rest) = part.split_once('"').unwrap();
                let number: u64 = commit.split('-').next().unwrap().parse().unwrap();
                let pull = &pulls[&number];
                assert_eq!(commit, format!("{number}-{}", pull.head), "a page of the commit the first named");
                let cursor = rest.split_once("after:\"after-").expect("a cursor").1;
                let page = cursor.split('"').next().unwrap().parse::<usize>().unwrap() + 1;
                let mut rollup = Self::contexts(pull, page);
                let unread = self.unread.lock().unwrap().filter(|(unread, _)| number == 1 && *unread == page);
                match unread.map(|(_, how)| how) {
                    None => {}
                    Some(Unread::Transport) => answer = Err("connection reset".to_string()),
                    Some(Unread::ServerError) => answer = Err("HTTP/2 502 Bad Gateway\r\n\r\n{}".into()),
                    Some(Unread::RateLimit) => {
                        answer = Err("HTTP/2 403 Forbidden\r\nRetry-After: 30\r\n\r\n{\"message\":\"secondary rate limit\"}".into())
                    }
                    Some(Unread::NoCommit) => rollup = Value::Null,
                    Some(Unread::NullCheck) => rollup["contexts"]["nodes"][0] = Value::Null,
                    Some(Unread::NoPageInfo) => rollup["contexts"]["pageInfo"] = Value::Null,
                    Some(Unread::NoCursor) => rollup["contexts"]["pageInfo"] = json!({"hasNextPage": true, "endCursor": null}),
                }
                asked.insert(number);
                repository.insert(format!("pr{number}"), json!({"statusCheckRollup": rollup}));
            }
            self.check_pages.lock().unwrap().push(asked);
            match answer {
                Err(reply) if reply.starts_with("HTTP") => return Ok(reply),
                answer => answer?,
            }
        }
        Ok(format!("HTTP/2 200 OK\r\n\r\n{}", json!({"data": {"repository": repository}})))
    }

    fn take_details(&self) -> Vec<BTreeSet<u64>> {
        std::mem::take(&mut self.details.lock().unwrap())
    }

    fn take_check_pages(&self) -> Vec<BTreeSet<u64>> {
        std::mem::take(&mut self.check_pages.lock().unwrap())
    }
}

#[async_trait]
impl CommandRunner for Forge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let stdout = if args[1] == "graphql" {
            self.graphql(args[4])?
        } else {
            let path = args[2].strip_prefix("repos/team/repo/").expect("this repository");
            let (body, more) = self.reply(path);
            let etag = etag(&body);
            if args.get(4) == Some(&format!("If-None-Match: {etag}").as_str()) {
                "HTTP/2 304 Not Modified\r\n\r\n".into()
            } else {
                *self.unconditional.lock().unwrap() += usize::from(args.len() == 3);
                let etag = if self.etags { format!("ETag: {etag}\r\n") } else { String::new() };
                let link = if more { "Link: <next>; rel=\"next\"\r\n" } else { "" };
                format!("HTTP/2 200 OK\r\n{etag}{link}\r\n{body}")
            }
        };
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// One daemon's poll: a provider built anew for each pass over what the daemon holds.
async fn outcomes(
    forge: &Arc<Forge>,
    cache: &ForgeCache,
    numbers: &[u64],
    crew: &CrewGithubLoginsByRequest,
) -> BTreeMap<u64, Result<ChangeRequestStatus, ObservationError>> {
    let api = GhApiClient::new(forge.clone()).with_persistence(cache.rest.clone());
    let provider =
        GitHubChangeRequest::new("github".into(), "team/repo".into(), Arc::new(api), forge.clone()).with_polls(cache.polls.clone());
    provider.observe_bound(numbers, crew, None).await.expect("observed").into_iter().collect()
}

/// A pass in which every pull request was observed: each one's title and checks.
async fn pass(
    forge: &Arc<Forge>,
    cache: &ForgeCache,
    numbers: &[u64],
    crew: &CrewGithubLoginsByRequest,
) -> BTreeMap<u64, (String, Option<ObservedChecks>)> {
    let shown = |status: ChangeRequestStatus| (status.title.value.expect("title"), status.checks.value);
    outcomes(forge, cache, numbers, crew).await.into_iter().map(|(number, status)| (number, shown(status.expect("status")))).collect()
}

fn observations(state_dir: &Path) -> PathBuf {
    state_dir.join("forge-cache/github/observations")
}

fn stored_file(state_dir: &Path) -> PathBuf {
    let files = std::fs::read_dir(observations(state_dir)).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
    assert_eq!(files.len(), 1, "one file per repository, and no temporary left: {files:?}");
    files[0].clone()
}

fn stored(state_dir: &Path) -> PollState {
    CacheDirectory::from(observations(state_dir)).read(KEY).expect("readable").expect("stored")
}

// #5149, #5144: whatever happens between passes, a pass shows each pull request as GitHub now has it,
// asks for the details of exactly those that changed (`updated_at`, head, a status, a check, the
// crew it is read for), and touches the file only if one did. A daemon that holds the state never
// reads the file again; a restarted one reads it and asks for no more than the held one would.
// Generated: one to three pulls, one to eight steps of every kind of change on any pull, nothing,
// or a restart, against a forge that does and does not send ETags. Each pull has none to three
// pages of check runs, both sides of each page boundary, and a check that changes is on any page;
// it passes, fails or runs again, or is one more run.
#[hegel::test]
fn a_pass_reads_what_changed_and_writes_only_then(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(3));
    let etags = tc.draw(gs::booleans());
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let steps: Vec<(u8, u64)> = (0..steps)
        .map(|_| (tc.draw(gs::integers::<u8>().min_value(0).max_value(6)), tc.draw(gs::integers::<u64>().min_value(1).max_value(count))))
        .collect();
    let runs: Vec<usize> = (0..count).map(|_| tc.draw(gs::sampled_from(vec![0, 1, 99, 100, 101, 200, 201]))).collect();
    let changes: Vec<(usize, u8)> = steps
        .iter()
        .map(|_| (tc.draw(gs::integers::<usize>().min_value(0).max_value(210)), tc.draw(gs::integers::<u8>().min_value(0).max_value(2))))
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let host = tempfile::tempdir().unwrap();
        let forge = Forge::with_pulls(1..=count, etags);
        for (pull, runs) in forge.pulls.lock().unwrap().values_mut().zip(runs) {
            pull.runs = vec![json!("SUCCESS"); runs];
        }
        let numbers: Vec<u64> = (1..=count).collect();
        let mut crew = CrewGithubLoginsByRequest::default();
        let mut cache = ForgeCache::under(host.path(), "observations");
        pass(&forge, &cache, &numbers, &crew).await;
        assert_eq!(forge.take_details(), vec![numbers.iter().copied().collect()]);
        for ((step, number), (at, conclusion)) in steps.into_iter().zip(changes) {
            // What a held state must not read, and a quiet pass must not replace.
            let file = stored_file(host.path());
            let before = std::fs::read(&file).unwrap();
            let restarted = step == 5;
            let mut changed = BTreeSet::from([number]);
            let pages = forge.pulls.lock().unwrap()[&number].pages();
            {
                let mut pulls = forge.pulls.lock().unwrap();
                let pull = pulls.get_mut(&number).unwrap();
                match step {
                    0 => pull.updates += 1,
                    1 => pull.head += 1,
                    2 => pull.status += 1,
                    3 => {
                        let conclusion = [json!("SUCCESS"), json!("FAILURE"), Value::Null][usize::from(conclusion)].clone();
                        match pull.runs.get_mut(at) {
                            Some(run) if *run != conclusion => *run = conclusion,
                            _ => pull.runs.push(conclusion),
                        }
                    }
                    4 => crew.entry(number).or_default().push("crew".into()),
                    _ => changed.clear(),
                }
            }
            if restarted {
                cache = ForgeCache::under(host.path(), "observations");
            } else {
                std::fs::write(&file, b"unread").unwrap();
            }
            *forge.unconditional.lock().unwrap() = 0;
            let shown = pass(&forge, &cache, &numbers, &crew).await;
            for (number, pull) in forge.pulls.lock().unwrap().iter() {
                let checks = pull.checks().filter(|_| !pull.runs.is_empty());
                assert_eq!(shown[number], (format!("{}/{}/{}", pull.updates, pull.head, pull.status), checks));
            }
            let asked = forge.take_details();
            assert_eq!(asked, if changed.is_empty() { vec![] } else { vec![changed.clone()] });
            if etags {
                // Only a new head's replies, and a page a new check began, have no ETag to name.
                let pull = forge.pulls.lock().unwrap()[&number].clone();
                let new_page = step == 3 && pull.pages() > pages;
                assert_eq!(*forge.unconditional.lock().unwrap(), if step == 1 { 1 + pull.pages() } else { usize::from(new_page) });
            }
            let after = std::fs::read(&file).unwrap();
            match (changed.is_empty(), restarted) {
                (true, false) => assert_eq!(after, b"unread", "a quiet pass neither reads nor writes the file"),
                (true, true) => assert_eq!(after, before),
                (false, _) => assert!(after != b"unread" && after != before, "a change is written"),
            }
            std::fs::write(&file, if after == b"unread" { before } else { after }).unwrap();
        }
    });
}

// #5149: a file from an older build, with GitHub's whole replies in its revisions, still matches
// what GitHub has: the first pass fetches no details, and leaves hashes behind. Such a file does
// not say whether more check runs followed the first page (#5144), so that page alone is read
// again, once; only a pull request with more is fetched, whose held checks may lack some. A
// revision that cannot be read costs one fetch of its own pull request.
#[tokio::test]
async fn an_older_builds_file_is_taken_over_without_a_burst() {
    let host = tempfile::tempdir().unwrap();
    let forge = Forge::with_pulls(1..=40, true);
    let numbers: Vec<u64> = (1..=40).collect();
    forge.pulls.lock().unwrap().get_mut(&9).unwrap().runs = [vec![json!("SUCCESS"); 100], vec![json!("FAILURE")]].concat();
    let mut revisions = serde_json::Map::new();
    let mut details = serde_json::Map::new();
    let at = json!({"value": null, "observed_at": "2026-12-01T00:00:00Z"});
    for number in &numbers {
        let reply = |path: String| {
            let body = forge.reply(&path).0;
            (etag(&body), body)
        };
        let pull = reply(format!("pulls/{number}"));
        let checks = [reply(format!("commits/{number}-0/status")), reply(format!("commits/{number}-0/check-runs?per_page=100"))];
        let revision =
            if *number == 7 { "unreadable".into() } else { json!([pull.0, "update-0", format!("{number}-0"), checks, null]).to_string() };
        revisions.insert(number.to_string(), revision.into());
        details.insert(
            number.to_string(),
            json!({"title": {"value": "held", "observed_at": "2026-12-01T00:00:00Z"}, "state": at, "head_sha": at, "checks": at,
                "review": {"actionable_at_head": at}, "mergeable": at}),
        );
    }
    let empty = json!({"cursor": null, "revisions": {}, "details": {}});
    let older = json!({"pending": null, "issues": empty, "pulls": {"cursor": null, "revisions": revisions, "details": details}});
    CacheDirectory::from(observations(host.path())).write(KEY, &older).unwrap();

    let cache = ForgeCache::under(host.path(), "observations");
    let shown = pass(&forge, &cache, &numbers, &Default::default()).await;
    assert_eq!(forge.take_details(), vec![BTreeSet::from([7, 9])]);
    let first_pages = 39;
    assert_eq!(*forge.unconditional.lock().unwrap(), first_pages + 1 + 3, "with 9's second page and 7's three replies");
    assert_eq!(shown[&1].0, "held");
    assert_eq!(shown[&7].0, "0/0/0");
    assert_eq!(shown[&9], ("0/0/0".into(), Some(ObservedChecks::Fail)));
    pass(&forge, &cache, &numbers, &Default::default()).await;
    assert!(forge.take_details().is_empty());
    assert_eq!(*forge.unconditional.lock().unwrap(), first_pages + 4, "the next pass names every ETag");
    let file = std::fs::read_to_string(stored_file(host.path())).unwrap();
    assert!(!file.contains("check_runs") && !file.contains("statuses"), "no reply bodies are stored");
}

// #5149: a pull request nothing follows is forgotten after an hour, and one still followed is
// not, across the daemon's life. Following it again fetches it again.
#[tokio::test(start_paused = true)]
async fn a_pull_request_nothing_follows_is_forgotten() {
    let host = tempfile::tempdir().unwrap();
    let forge = Forge::with_pulls([1, 2], true);
    let cache = ForgeCache::under(host.path(), "observations");
    let crew = Default::default();
    pass(&forge, &cache, &[1, 2], &crew).await;
    forge.take_details();
    for minutes in [30, 29] {
        tokio::time::advance(Duration::from_secs(minutes * 60)).await;
        pass(&forge, &cache, &[2], &crew).await;
        assert!(stored(host.path()).pulls.detail("1").is_some(), "observers may alternate within the hour");
    }
    tokio::time::advance(Duration::from_secs(60)).await;
    pass(&forge, &cache, &[2], &crew).await;
    let left = stored(host.path());
    assert!(left.pulls.detail("1").is_none() && left.pulls.revision("1").is_none());
    assert!(left.pulls.detail("2").is_some());
    assert!(forge.take_details().is_empty(), "the pull request still followed was never read again");
    pass(&forge, &cache, &[1, 2], &crew).await;
    assert_eq!(forge.take_details(), vec![BTreeSet::from([1])]);
}

// #5144: an observation never reports a pull request's checks as complete when some were not read.
// If a later page cannot be read its checks are unknown, whatever the pages read say, while the
// rest of it and of the batch is observed; nothing is recorded, so the next pass reads it again.
// A rate limit is the outcome of what is unfinished instead, so that its retry time is kept.
// Further pages are asked for only where there are more, all pulls' together, and no more once one
// fails. Generated: every way to fail at either later page of a pull with three pages, whose
// failing, pending or no odd check is anywhere, beside pulls of one, one full and two pages.
#[hegel::test]
fn checks_with_an_unread_page_are_never_passing(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let mut long = vec![json!("SUCCESS"); 201];
    let odd = tc.draw(gs::sampled_from(vec![None, Some(json!("FAILURE")), Some(Value::Null)]));
    if let Some(conclusion) = odd {
        long[tc.draw(gs::sampled_from(vec![0, 99, 100, 199, 200]))] = conclusion;
    }
    let failed_page = tc.draw(gs::integers::<usize>().min_value(1).max_value(2));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    for how in [
        Unread::Transport,
        Unread::ServerError,
        Unread::RateLimit,
        Unread::NoCommit,
        Unread::NullCheck,
        Unread::NoPageInfo,
        Unread::NoCursor,
    ] {
        runtime.block_on(async {
            let host = tempfile::tempdir().unwrap();
            let forge = Forge::with_pulls(1..=4, true);
            for (pull, runs) in
                forge.pulls.lock().unwrap().values_mut().zip([long.clone(), long[..1].into(), long[..100].into(), long[..150].into()])
            {
                pull.runs = runs;
            }
            *forge.unread.lock().unwrap() = Some((failed_page, how));
            let expected = forge.pulls.lock().unwrap().clone();
            let cache = ForgeCache::under(host.path(), "observations");
            let numbers = [1, 2, 3, 4];
            let observed = outcomes(&forge, &cache, &numbers, &Default::default()).await;
            if how == Unread::RateLimit {
                assert!(observed[&1].as_ref().is_err_and(|error| error.retry_at().is_some()));
            } else {
                let status = observed[&1].as_ref().expect("the rest is observed");
                assert_eq!(status.title.value.as_deref(), Some("0/0/0"));
                assert_eq!((status.checks.value, status.failing_checks.len()), (None, 0), "{how:?}");
            }
            for number in [2, 3] {
                assert_eq!(observed[&number].as_ref().expect("read whole").checks.value, expected[&number].checks());
            }
            // The fourth's second page shares the first's query, and its fate if that query fails.
            let shared_failure = failed_page == 1 && matches!(how, Unread::Transport | Unread::ServerError | Unread::RateLimit);
            let fourth = observed[&4].as_ref().ok().and_then(|status| status.checks.value);
            assert_eq!(fourth, expected[&4].checks().filter(|_| !shared_failure));
            let asked = [BTreeSet::from([1, 4]), BTreeSet::from([1])];
            assert_eq!(forge.take_check_pages(), asked[..failed_page]);

            forge.take_details();
            *forge.unread.lock().unwrap() = None;
            let shown = pass(&forge, &cache, &numbers, &Default::default()).await;
            for number in numbers {
                assert_eq!(shown[&number].1, expected[&number].checks(), "{how:?}");
            }
            let again = if shared_failure { BTreeSet::from([1, 4]) } else { BTreeSet::from([1]) };
            assert_eq!(forge.take_details(), vec![again]);
            pass(&forge, &cache, &numbers, &Default::default()).await;
            assert!(forge.take_details().is_empty());
        });
    }
}
