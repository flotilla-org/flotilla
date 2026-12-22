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
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use serde_json::json;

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
    checks: usize,
}

/// Stand-in at the `gh` process boundary: each pull's replies follow its counters, and a request
/// naming a reply's current ETag gets a 304.
#[derive(Default)]
struct Forge {
    pulls: Mutex<BTreeMap<u64, Pull>>,
    etags: bool,
    unconditional: Mutex<usize>,
    /// The pulls each GraphQL query asked for.
    details: Mutex<Vec<BTreeSet<u64>>>,
}

impl Forge {
    fn with_pulls(numbers: impl IntoIterator<Item = u64>, etags: bool) -> Arc<Self> {
        let pulls = numbers.into_iter().map(|number| (number, Pull::default())).collect();
        Arc::new(Self { pulls: Mutex::new(pulls), etags, ..Default::default() })
    }

    fn body(&self, path: &str) -> String {
        let pulls = self.pulls.lock().unwrap();
        if let Some(number) = path.strip_prefix("pulls/") {
            let pull = &pulls[&number.parse().unwrap()];
            return json!({"updated_at": format!("update-{}", pull.updates), "head": {"sha": format!("{number}-{}", pull.head)}})
                .to_string();
        }
        let commit = path.strip_prefix("commits/").expect("a commit's reply");
        let pull = &pulls[&commit.split('-').next().unwrap().parse().unwrap()];
        if commit.ends_with("/status") {
            json!({"statuses": [pull.status]}).to_string()
        } else {
            json!({"check_runs": [pull.checks]}).to_string()
        }
    }

    fn take_details(&self) -> Vec<BTreeSet<u64>> {
        std::mem::take(&mut self.details.lock().unwrap())
    }
}

#[async_trait]
impl CommandRunner for Forge {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let stdout = if args[1] == "graphql" {
            let asked: BTreeSet<u64> =
                args[4].split("pullRequest(number:").skip(1).map(|part| part.split(')').next().unwrap().parse().unwrap()).collect();
            let pulls = self.pulls.lock().unwrap();
            let node = |number: &u64| {
                let Pull { updates, head, status, checks } = &pulls[number];
                (format!("pr{number}"), json!({"title": format!("{updates}/{head}/{status}/{checks}"), "state": "OPEN"}))
            };
            let repository = serde_json::Value::Object(asked.iter().map(node).collect());
            self.details.lock().unwrap().push(asked);
            format!("HTTP/2 200 OK\r\n\r\n{}", json!({"data": {"repository": repository}}))
        } else {
            let path = args[2].strip_prefix("repos/team/repo/").expect("this repository");
            let body = self.body(path);
            let etag = etag(&body);
            if args.get(4) == Some(&format!("If-None-Match: {etag}").as_str()) {
                "HTTP/2 304 Not Modified\r\n\r\n".into()
            } else {
                *self.unconditional.lock().unwrap() += usize::from(args.len() == 3);
                let etag = if self.etags { format!("ETag: {etag}\r\n") } else { String::new() };
                format!("HTTP/2 200 OK\r\n{etag}\r\n{body}")
            }
        };
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// One daemon's poll: a provider built anew for each pass over what the daemon holds.
async fn pass(forge: &Arc<Forge>, cache: &ForgeCache, numbers: &[u64], crew: &CrewGithubLoginsByRequest) -> BTreeMap<u64, String> {
    let api = GhApiClient::new(forge.clone()).with_persistence(cache.rest.clone());
    let provider =
        GitHubChangeRequest::new("github".into(), "team/repo".into(), Arc::new(api), forge.clone()).with_polls(cache.polls.clone());
    let observed = provider.observe_bound(numbers, crew, None).await.expect("observed");
    observed.into_iter().map(|(number, status)| (number, status.expect("status").title.value.expect("title"))).collect()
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

// #5149: whatever happens between passes, a pass shows each pull request as GitHub now has it,
// asks for the details of exactly those that changed (`updated_at`, head, a status, a check, the
// crew it is read for), and touches the file only if one did. A daemon that holds the state never
// reads the file again; a restarted one reads it and asks for no more than the held one would.
// Generated: one to three pulls, one to eight steps of every kind of change on any pull, nothing,
// or a restart, against a forge that does and does not send ETags.
#[hegel::test]
fn a_pass_reads_what_changed_and_writes_only_then(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let count = tc.draw(gs::integers::<u64>().min_value(1).max_value(3));
    let etags = tc.draw(gs::booleans());
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let steps: Vec<(u8, u64)> = (0..steps)
        .map(|_| (tc.draw(gs::integers::<u8>().min_value(0).max_value(6)), tc.draw(gs::integers::<u64>().min_value(1).max_value(count))))
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let host = tempfile::tempdir().unwrap();
        let forge = Forge::with_pulls(1..=count, etags);
        let numbers: Vec<u64> = (1..=count).collect();
        let mut crew = CrewGithubLoginsByRequest::default();
        let mut cache = ForgeCache::under(host.path(), "observations");
        pass(&forge, &cache, &numbers, &crew).await;
        assert_eq!(forge.take_details(), vec![numbers.iter().copied().collect()]);
        for (step, number) in steps {
            // What a held state must not read, and a quiet pass must not replace.
            let file = stored_file(host.path());
            let before = std::fs::read(&file).unwrap();
            let restarted = step == 5;
            let mut changed = BTreeSet::from([number]);
            {
                let mut pulls = forge.pulls.lock().unwrap();
                let pull = pulls.get_mut(&number).unwrap();
                match step {
                    0 => pull.updates += 1,
                    1 => pull.head += 1,
                    2 => pull.status += 1,
                    3 => pull.checks += 1,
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
                assert_eq!(shown[number], format!("{}/{}/{}/{}", pull.updates, pull.head, pull.status, pull.checks));
            }
            let asked = forge.take_details();
            assert_eq!(asked, if changed.is_empty() { vec![] } else { vec![changed.clone()] });
            if etags {
                // Only a new head's two replies have no ETag to name.
                assert_eq!(*forge.unconditional.lock().unwrap(), if step == 1 { 2 } else { 0 });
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
// what GitHub has: the first pass names every ETag, fetches no details, and leaves hashes behind.
// So a fleet's first pass after the upgrade costs the rate limit nothing. A revision that cannot
// be read costs one fetch of its own pull request.
#[tokio::test]
async fn an_older_builds_file_is_taken_over_without_a_burst() {
    let host = tempfile::tempdir().unwrap();
    let forge = Forge::with_pulls(1..=40, true);
    let numbers: Vec<u64> = (1..=40).collect();
    let mut revisions = serde_json::Map::new();
    let mut details = serde_json::Map::new();
    let at = json!({"value": null, "observed_at": "2026-12-01T00:00:00Z"});
    for number in &numbers {
        let reply = |path: String| {
            let body = forge.body(&path);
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

    let shown = pass(&forge, &ForgeCache::under(host.path(), "observations"), &numbers, &Default::default()).await;
    assert_eq!(forge.take_details(), vec![BTreeSet::from([7])]);
    assert_eq!(*forge.unconditional.lock().unwrap(), 3, "the unreadable pull's three replies");
    assert_eq!(shown[&1], "held");
    assert_eq!(shown[&7], "0/0/0/0");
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
