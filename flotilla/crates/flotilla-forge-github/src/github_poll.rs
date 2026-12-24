//! Poll state for GitHub observers: loaded once, held, and written only when it changed.
//!
//! The pull request poll and the dispatch boards share all three here, and share forgetting:
//! [`Collection::forget`] drops what is finished, [`Collection::forget_unasked`] what nothing
//! follows any more.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_provider_runtime::gh_api_channel_label;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use tokio::{sync::OwnedMutexGuard, time::Instant};

use crate::{cache_directory::CacheDirectory, github::GhApi, pull_revision::hashed};

/// Observers that alternate between subjects each still follow them; an hour outlasts every
/// observer's cadence. A subject followed again after it costs one fetch.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

/// The first page a collection's changes were last read from. While GitHub still answers 304 to
/// it, nothing in the collection has changed.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    endpoint: String,
    etag: String,
}

/// What changed in a collection, each item reduced to what is kept of it. Hand the probe to
/// [`Collection::settle`] once every item is recorded.
#[derive(Default)]
pub struct Changes {
    pub items: Vec<Value>,
    pub probe: Option<Probe>,
}

/// One followed set of issues or pull requests, by number. Every write goes through a method
/// that notes whether it changed anything.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Collection {
    cursor: Option<String>,
    revisions: BTreeMap<String, String>,
    details: BTreeMap<String, Value>,
    #[serde(default)]
    items: BTreeMap<String, Value>,
    #[serde(default)]
    check_revisions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probe: Option<Probe>,
    #[serde(skip)]
    asked_for: BTreeMap<String, Instant>,
    #[serde(skip)]
    changed: bool,
}

fn put<T: PartialEq>(map: &mut BTreeMap<String, T>, id: &str, value: T) -> bool {
    if map.get(id) == Some(&value) {
        return false;
    }
    map.insert(id.to_owned(), value);
    true
}

fn item_id(item: &Value) -> Result<String, String> {
    Ok(item["number"].as_u64().ok_or("poll item lacks number")?.to_string())
}

fn item_revision(item: &Value) -> Result<&str, String> {
    item["updated_at"].as_str().ok_or_else(|| "poll item lacks updated_at".into())
}

impl Collection {
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }
    pub fn revision(&self, id: &str) -> Option<&str> {
        self.revisions.get(id).map(String::as_str)
    }
    pub fn check_revision(&self, id: &str) -> Option<&str> {
        self.check_revisions.get(id).map(String::as_str)
    }
    pub fn detail(&self, id: &str) -> Option<&Value> {
        self.details.get(id)
    }
    /// A detail as the type it was recorded from.
    pub fn decode_detail<T: DeserializeOwned>(&self, id: &str) -> Option<Result<T, String>> {
        self.details.get(id).map(|detail| T::deserialize(detail).map_err(|error| error.to_string()))
    }
    pub fn details(&self) -> impl Iterator<Item = &Value> {
        self.details.values()
    }
    pub fn item(&self, id: &str) -> Option<&Value> {
        self.items.get(id)
    }

    /// The held items that are closed.
    pub fn closed(&self) -> Vec<String> {
        self.items.iter().filter(|(_, item)| item["state"] == "closed").map(|(id, _)| id.clone()).collect()
    }

    /// Whether some detail has no item, as in a cache older than items.
    pub fn lacks_items(&self) -> bool {
        self.details.keys().any(|id| !self.items.contains_key(id))
    }

    pub fn advance(&mut self, revision: &str) {
        if self.cursor.as_deref().is_none_or(|prior| prior < revision) {
            self.cursor = Some(revision.to_owned());
            self.changed = true;
        }
    }

    /// Keep `detail`, read at `revision`.
    pub fn record(&mut self, id: &str, revision: String, detail: Value) {
        self.changed |= put(&mut self.revisions, id, revision);
        self.changed |= put(&mut self.details, id, detail);
    }

    pub fn record_check_revision(&mut self, id: &str, revision: String) {
        self.changed |= put(&mut self.check_revisions, id, revision);
    }

    /// Keep an item whose detail is still to be read: the cursor waits for that.
    pub fn record_item(&mut self, item: &Value) -> Result<(), String> {
        self.changed |= put(&mut self.items, &item_id(item)?, item.clone());
        Ok(())
    }

    /// Keep an item with the detail read for it, or with the one already held.
    pub fn commit(&mut self, item: &Value, detail: Option<Value>) -> Result<(), String> {
        let (id, revision) = (item_id(item)?, item_revision(item)?);
        self.record_item(item)?;
        self.advance(revision);
        self.changed |= put(&mut self.revisions, &id, revision.to_owned());
        if let Some(detail) = detail {
            self.changed |= put(&mut self.details, &id, detail);
        }
        Ok(())
    }

    /// Drop what is finished.
    pub fn forget(&mut self, id: &str) {
        self.asked_for.remove(id);
        self.changed |= self.revisions.remove(id).is_some();
        self.changed |= self.details.remove(id).is_some();
        self.changed |= self.items.remove(id).is_some();
        self.changed |= self.check_revisions.remove(id).is_some();
    }

    /// Drop what nothing has asked for in an hour. What a file held counts as asked for when it
    /// is loaded.
    pub fn forget_unasked(&mut self, asked: impl IntoIterator<Item = String>) {
        let now = Instant::now();
        self.asked_for.extend(asked.into_iter().map(|id| (id, now)));
        for id in self.details.keys() {
            if !self.asked_for.contains_key(id) {
                self.asked_for.insert(id.clone(), now);
            }
        }
        let unasked = self.asked_for.iter().filter(|(_, at)| now.duration_since(**at) >= FORGOTTEN_AFTER);
        for id in unasked.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            self.forget(&id);
        }
    }

    /// Start the inventory again from `open`, keeping the details of what is still open.
    pub fn restart(&mut self, open: &BTreeSet<String>) {
        for id in self.details.keys().chain(self.revisions.keys()).filter(|id| !open.contains(*id)).cloned().collect::<Vec<_>>() {
            self.forget(&id);
        }
        self.items.clear();
        self.cursor = None;
        self.probe = None;
        self.changed = true;
    }

    /// The changes read with `probe` are all recorded.
    pub fn settle(&mut self, probe: Option<Probe>) {
        if self.probe != probe {
            self.probe = probe;
            self.changed = true;
        }
    }

    /// Reduce what an older build stored to what this one keeps. An item `keep` cannot read goes,
    /// and is read again.
    pub fn upgrade(
        &mut self,
        revision: impl Fn(&str) -> String,
        check_revision: impl Fn(&str) -> String,
        item: impl Fn(&Value) -> Result<Value, String>,
        detail: impl Fn(&mut Value),
    ) {
        for (stored, upgraded) in self
            .revisions
            .values_mut()
            .map(|stored| (upgraded_text(stored, &revision), stored))
            .chain(self.check_revisions.values_mut().map(|stored| (upgraded_text(stored, &check_revision), stored)))
            .filter_map(|(upgraded, stored)| Some((stored, upgraded?)))
        {
            *stored = upgraded;
            self.changed = true;
        }
        let prior = std::mem::take(&mut self.items);
        for (id, stored) in prior {
            let kept = item(&stored).ok();
            self.changed |= kept.as_ref() != Some(&stored);
            if let Some(kept) = kept {
                self.items.insert(id, kept);
            }
        }
        for stored in self.details.values_mut() {
            let before = stored.clone();
            detail(stored);
            self.changed |= before != *stored;
        }
    }

    /// The items that changed since the cursor, newest first, each reduced by `keep`.
    ///
    /// One conditional first page answers a quiet pass: a 304 to the page the held state came
    /// from means nothing changed. Issues then move to a `since` page, whose URI would otherwise
    /// change with the cursor and cost another 200; pull requests have no `since`, so the cursor
    /// bounds the pages read. A new collection starts from what is open.
    pub async fn changes(
        &self,
        api: &dyn GhApi,
        root: &Path,
        scope: &str,
        kind: &str,
        keep: impl Fn(&Value) -> Result<Value, String>,
    ) -> Result<Changes, String> {
        let state = if self.cursor.is_none() { "open" } else { "all" };
        let mut changes = Changes::default();
        let mut since = None;
        for page in 1..=100 {
            let endpoint = format!("repos/{scope}/{kind}?state={state}&sort=updated&direction=desc&per_page=100&page={page}");
            let endpoint = since.as_ref().map_or_else(|| endpoint.clone(), |since| format!("{endpoint}&since={since}"));
            let held = self.probe.as_ref().filter(|probe| page == 1 && probe.endpoint == endpoint);
            let held_etag = held.map(|probe| probe.etag.as_str());
            let mut response = api
                .get_if_changed(&endpoint, root, &gh_api_channel_label("GET", &endpoint), held_etag)
                .await
                .map_err(|failure| failure.legacy_message())?;
            if page == 1 {
                if response.unchanged_since(held_etag) {
                    changes.probe = held.cloned();
                    return Ok(changes);
                }
                changes.probe = response.etag.take().map(|etag| Probe { endpoint: endpoint.clone(), etag });
                if let Some(cursor) = self.cursor.as_ref().filter(|_| kind == "issues") {
                    // The page below may lag this one, which will not be read again once settled.
                    self.collect(&response.body, kind, &keep, &mut changes.items)?;
                    // GitHub's `since` is strictly after, while our local cursor
                    // is inclusive. Overlap one second, then deduplicate revisions.
                    let cursor = chrono::DateTime::parse_from_rfc3339(cursor).map_err(|e| e.to_string())?;
                    let cursor = cursor.checked_sub_signed(chrono::Duration::seconds(1)).ok_or("issue cursor underflow")?;
                    let cursor = urlencoding::encode(&cursor.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).into_owned();
                    let endpoint = format!("{endpoint}&since={cursor}");
                    since = Some(cursor);
                    response = api
                        .get_if_changed(&endpoint, root, &gh_api_channel_label("GET", &endpoint), None)
                        .await
                        .map_err(|failure| failure.legacy_message())?;
                }
            }
            let older = self.collect(&response.body, kind, &keep, &mut changes.items)?;
            if older || !response.has_next_page {
                return Ok(changes);
            }
        }
        Err("incremental collection exceeds 10,000 items; cursor was not advanced".into())
    }

    /// Add what one page changes to `found`, each item once at its latest revision, and say
    /// whether the page reached what is older than the cursor.
    fn collect(
        &self,
        page: &str,
        kind: &str,
        keep: impl Fn(&Value) -> Result<Value, String>,
        found: &mut Vec<Value>,
    ) -> Result<bool, String> {
        let page: Vec<Value> = serde_json::from_str(page).map_err(|e| e.to_string())?;
        let mut places =
            found.iter().enumerate().map(|(place, item)| Ok((item_id(item)?, place))).collect::<Result<BTreeMap<_, _>, String>>()?;
        for item in &page {
            let revision = item_revision(item)?;
            if self.cursor.as_deref().is_some_and(|cursor| revision < cursor) {
                return Ok(true);
            }
            // The issues endpoint includes PRs; the PR collection owns them.
            if kind == "issues" && item.get("pull_request").is_some() {
                continue;
            }
            let id = item_id(item)?;
            let kept = keep(item)?;
            if self.revision(&id) == Some(revision) && self.item(&id) == Some(&kept) {
                continue;
            }
            match places.get(&id) {
                Some(place) if revision >= item_revision(&found[*place])? => found[*place] = kept,
                Some(_) => {}
                None => {
                    places.insert(id, found.len());
                    found.push(kept);
                }
            }
        }
        Ok(false)
    }
}

fn upgraded_text(stored: &str, upgrade: impl Fn(&str) -> String) -> Option<String> {
    let upgraded = upgrade(stored);
    (upgraded != stored).then_some(upgraded)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PollState {
    // Older forge-cache records lack this field; an older cache also holds a `retry_at`, which
    // decoding ignores.
    #[serde(default)]
    pending: Option<PendingBoard>,
    pub issues: Collection,
    pub pulls: Collection,
    #[serde(skip)]
    pending_changed: bool,
}

/// An inventory is durable before detail work begins. Cursors may advance as
/// batches commit because the remaining revisions are retained here atomically.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PendingBoard {
    pub issues: Vec<Value>,
    pub pulls: Vec<Value>,
}

impl PendingBoard {
    pub fn is_empty(&self) -> bool {
        self.issues.is_empty() && self.pulls.is_empty()
    }
}

impl PollState {
    pub fn pending(&self) -> Option<&PendingBoard> {
        self.pending.as_ref()
    }

    /// The inventory left to read; an empty one is none.
    pub fn set_pending(&mut self, pending: PendingBoard) {
        let pending = Some(pending).filter(|pending| !pending.is_empty());
        self.pending_changed |= pending.is_some() || self.pending.is_some();
        self.pending = pending;
    }

    fn changed(&self) -> bool {
        self.pending_changed || self.issues.changed || self.pulls.changed
    }

    fn saved(&mut self) {
        self.pending_changed = false;
        self.issues.changed = false;
        self.pulls.changed = false;
    }
}

struct Slot {
    /// None until its first poll has loaded it.
    state: Arc<tokio::sync::Mutex<Option<PollState>>>,
    opened: Instant,
}

/// The poll states of one host, each loaded once and held. Clones share them: a provider is
/// rebuilt for each observation, so its factory holds this for the daemon's life.
#[derive(Clone, Default)]
pub struct PollCache {
    directory: Option<CacheDirectory>,
    held: Arc<Mutex<BTreeMap<String, Slot>>>,
}

impl From<PathBuf> for PollCache {
    fn from(directory: PathBuf) -> Self {
        Self { directory: Some(directory.into()), held: Arc::default() }
    }
}

impl PollCache {
    /// `key`'s state, for one poll at a time. The first poll loads it and passes it through
    /// `upgrade`. A key nothing opened in an hour is let go; its file stays for the sweep.
    pub async fn open(&self, key: &str, upgrade: impl FnOnce(&mut PollState)) -> Result<OpenPoll, String> {
        let state = {
            let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            held.retain(|_, slot| Arc::strong_count(&slot.state) > 1 || now.duration_since(slot.opened) < FORGOTTEN_AFTER);
            let slot = held.entry(key.to_owned()).or_insert_with(|| Slot { state: Arc::default(), opened: now });
            slot.opened = now;
            Arc::clone(&slot.state)
        };
        let mut state = state.lock_owned().await;
        if state.is_none() {
            let mut loaded = match &self.directory {
                Some(directory) => {
                    directory.read::<PollState>(key).map_err(|error| format!("read durable poll cursor: {error}"))?.unwrap_or_default()
                }
                None => PollState::default(),
            };
            upgrade(&mut loaded);
            *state = Some(loaded);
        }
        Ok(OpenPoll { directory: self.directory.clone(), key: key.to_owned(), state })
    }
}

/// One key's state while its poll runs.
pub struct OpenPoll {
    directory: Option<CacheDirectory>,
    key: String,
    state: OwnedMutexGuard<Option<PollState>>,
}

impl OpenPoll {
    /// Write what changed since the last write that succeeded; nothing where nothing did.
    pub fn save(&mut self) -> Result<(), String> {
        if let Some(directory) = &self.directory {
            if self.changed() {
                directory.write(&self.key, &**self)?;
            } else {
                directory.used(&self.key);
            }
        }
        self.saved();
        Ok(())
    }
}

impl Deref for OpenPoll {
    type Target = PollState;
    fn deref(&self) -> &PollState {
        self.state.as_ref().expect("an open poll is loaded")
    }
}

impl DerefMut for OpenPoll {
    fn deref_mut(&mut self) -> &mut PollState {
        self.state.as_mut().expect("an open poll is loaded")
    }
}

/// What a provider factory holds for the daemon's life: the REST replies every GitHub provider
/// shares on disk, and its own poll states.
#[derive(Clone)]
pub struct ForgeCache {
    pub rest: CacheDirectory,
    pub polls: PollCache,
}

impl ForgeCache {
    /// The host login's cache; `polls` names the poll states' directory.
    pub fn under(state_dir: &Path, polls: &str) -> Self {
        Self::within(state_dir.join("forge-cache/github"), polls)
    }

    /// `credential`'s cache: what one credential read is never served to another.
    pub fn of_credential(state_dir: &Path, credential: &str, polls: &str) -> Self {
        Self::within(state_dir.join("forge-cache/github/credentials").join(hashed(credential).replace(':', "-")), polls)
    }

    fn within(github: PathBuf, polls: &str) -> Self {
        Self { rest: github.join("rest").into(), polls: github.join(polls).into() }
    }
}

/// One [`ForgeCache`] for each identity GitHub is read as, shared by every provider built for it.
#[derive(Default)]
pub struct ForgeCaches(Mutex<HashMap<Option<String>, ForgeCache>>);

impl ForgeCaches {
    /// The cache of `credential`, or of the host login.
    pub fn of(&self, credential: Option<&str>, state_dir: &Path, polls: &str) -> ForgeCache {
        let mut caches = self.0.lock().expect("forge caches lock");
        caches
            .entry(credential.map(str::to_owned))
            .or_insert_with(|| match credential {
                Some(credential) => ForgeCache::of_credential(state_dir, credential, polls),
                None => ForgeCache::under(state_dir, polls),
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, sync::Mutex as StdMutex};

    use async_trait::async_trait;
    use flotilla_provider_runtime::ChannelLabel;
    use flotilla_provider_runtime::CommandOutput;
    use flotilla_provider_runtime::CommandRunner;
    use flotilla_replay_testkit::testing::MockRunner;

    use super::*;
    use crate::github::GhApiClient;

    // Stand-in at the gh/HTTP boundary: refuse requests with an incorrect
    // route, ordering, cursor or conditional header instead of accepting any argv.
    struct ContractRunner {
        inner: MockRunner,
        requests: StdMutex<VecDeque<Vec<String>>>,
    }
    #[async_trait]
    impl CommandRunner for ContractRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
        }
        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            assert_eq!(cmd, "gh");
            let expected = self.requests.lock().expect("request contract").pop_front().expect("unexpected request");
            assert_eq!(args, expected);
            self.inner.run_output(cmd, args, cwd, label).await
        }
        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }
    }

    fn whole(item: &Value) -> Result<Value, String> {
        Ok(item.clone())
    }

    #[tokio::test]
    async fn updated_cursor_stops_paging_and_keeps_equal_timestamp_updates() {
        let page = serde_json::json!([
            {"number":2,"updated_at":"2026-10-07T12:00:00Z"},
            {"number":1,"updated_at":"2026-10-07T11:59:59Z"}
        ]);
        let runner =
            Arc::new(MockRunner::new(vec![Ok(format!("HTTP/2 200 OK\r\nETag: page\r\nLink: <next>; rel=\"next\"\r\n\r\n{page}"))]));
        let api = GhApiClient::new(runner.clone());
        let collection = Collection { cursor: Some("2026-10-07T12:00:00Z".into()), ..Default::default() };
        let changed = collection.changes(&api, Path::new("/"), "team/repo", "pulls", whole).await.expect("incremental page").items;
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0]["number"], 2);
        assert_eq!(runner.calls().len(), 1, "older item prevents fetching the next page");
    }

    // #2868: a stable conditional probe keeps quiet polling free. Once the
    // probe changes, issues must use the durable inclusive since cursor.
    #[tokio::test]
    async fn changed_issues_use_since_without_moving_the_quiet_probe() {
        let initial = serde_json::json!([{"number":1,"updated_at":"2026-10-07T12:00:00Z","title":"Initial"}]);
        // Same-second changes must survive the overlap, even if updated_at
        // does not advance. The changed REST representation is a revision too.
        let updated = serde_json::json!([{"number":1,"updated_at":"2026-10-07T12:00:00Z","title":"Updated"}]);
        let response = |etag: &str, body: &Value| format!("HTTP/2 200 OK\r\nETag: {etag}\r\n\r\n{body}");
        let probe = "repos/team/repo/issues?state=all&sort=updated&direction=desc&per_page=100&page=1";
        let delta = format!("{probe}&since=2026-10-07T11%3A59%3A59Z");
        let runner = Arc::new(ContractRunner {
            inner: MockRunner::new(vec![
                Ok(response("open", &initial)),
                Ok(response("first", &initial)),
                Ok(response("delta", &initial)),
                Ok("HTTP/2 304 Not Modified\r\n\r\n".into()),
                Ok(response("changed", &updated)),
                // This page lags the one that changed.
                Ok(response("delta", &initial)),
            ]),
            requests: StdMutex::new(
                [
                    vec!["api", "--include", &probe.replace("state=all", "state=open")],
                    vec!["api", "--include", probe],
                    vec!["api", "--include", &delta],
                    vec!["api", "--include", probe, "-H", "If-None-Match: first"],
                    vec!["api", "--include", probe, "-H", "If-None-Match: first"],
                    vec!["api", "--include", &delta],
                ]
                .into_iter()
                .map(|args| args.into_iter().map(str::to_string).collect())
                .collect(),
            ),
        });
        let api = GhApiClient::new(runner.clone());
        let mut collection = Collection::default();
        // The first inventory is of open issues; the probe that follows it has its own URI.
        let first = collection.changes(&api, Path::new("/"), "team/repo", "issues", whole).await.expect("initial");
        for item in &first.items {
            collection.commit(item, Some(item.clone())).expect("commit");
        }
        collection.settle(first.probe);
        let settled = collection.changes(&api, Path::new("/"), "team/repo", "issues", whole).await.expect("settled");
        assert!(settled.items.is_empty());
        collection.settle(settled.probe);
        let quiet = collection.changes(&api, Path::new("/"), "team/repo", "issues", whole).await.expect("quiet");
        assert!(quiet.items.is_empty());
        collection.settle(quiet.probe);
        let delta = collection.changes(&api, Path::new("/"), "team/repo", "issues", whole).await.expect("changed");
        assert_eq!(delta.items, vec![updated[0].clone()]);
        let calls = runner.inner.calls();
        assert_eq!(calls.len(), 6);
        assert_eq!(runner.inner.remaining(), 0);
        assert!(runner.requests.lock().expect("request contract").is_empty());
    }

    // #5149: a change whose write failed is written by the next save, without another change; and
    // one key's poll does not wait for another's.
    #[tokio::test]
    async fn a_write_that_failed_is_made_by_the_next_save() {
        let root = tempfile::tempdir().expect("directory");
        let directory = root.path().join("polls");
        let cache = PollCache::from(directory.clone());
        let mut poll = cache.open("first", |_| ()).await.expect("nothing stored yet");
        std::fs::write(&directory, "in the way").expect("a file where the directory goes");
        poll.pulls.advance("2026-12-20T00:00:00Z");
        poll.save().expect_err("nowhere to write");
        std::fs::remove_file(&directory).expect("cleared");
        cache.open("second", |_| ()).await.expect("served while the first is polled");
        poll.save().expect("written");
        let stored = PollCache::from(directory).open("first", |_| ()).await.expect("stored");
        assert_eq!(stored.pulls.cursor(), Some("2026-12-20T00:00:00Z"));
    }
}
