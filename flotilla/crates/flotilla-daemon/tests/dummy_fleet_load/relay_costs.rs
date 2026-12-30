//! What flotillad asks of GitHub with flotilla.work's relay and without it, and how soon it knows of
//! a change: the same crews and the same [`script`](crate::edges::script) of changes at the stand-in
//! GitHub, with no relay, with one, with one event lost, and with the relay away for some minutes.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use flotilla_provider_runtime::forge_calls;
use flotilla_resources::{ChangeRequest, ChangeRequestStatus, Issue, IssueStatus, ReadWatchEvent, Resource};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_util::task::AbortOnDropHandle;

use crate::{
    edge_costs::{self, mb, Beside},
    edges::{
        github,
        relay::{self, Run},
        script::{self, Change, Value},
        SETTING,
    },
    env_or, Home, NAMESPACE,
};

/// How long the run goes on after the script's last change, for a check that pends or fails to be
/// noticed without an event.
const NOTICED: Duration = Duration::from_secs(150);
/// Where to write all that the runs found, as JSON.
const REPORT: &str = "FLOTILLA_LOAD_RELAY_REPORT";
/// Which runs to make, of off, on, lost and away.
const RUNS: &str = "FLOTILLA_LOAD_RELAY_RUNS";
/// The jobs that read because of an event.
const EVENT_READS: [&str; 2] = ["pr_event_read", "issue_event_read"];
/// The convoys a run needs: one on each pull request and each branch of the script's.
pub(crate) const CONVOYS: usize = (script::PULLS + script::OPENED) as usize;

/// How long a run with the script goes on.
pub(crate) fn window() -> Duration {
    script::LENGTH + NOTICED
}

/// What one run found.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Figures {
    /// The calls made to GitHub, by job.
    calls: BTreeMap<String, u64>,
    unchanged: u64,
    /// For how long each open pull request was followed, in all.
    pull_minutes: f64,
    changes: Vec<Noticed>,
    sent: u64,
    received: u64,
    dropped: u64,
    /// How many seconds after the relay went away flotillad gave its connection up.
    noticed_after: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Noticed {
    #[serde(flatten)]
    change: Change,
    /// How many seconds later a record showed it; none where none did.
    after: Option<f64>,
}

/// What a record of `number` said from `at` on; nothing once it is gone.
#[derive(Debug, Clone)]
struct Seen {
    at: DateTime<Utc>,
    number: u64,
    says: Option<Says>,
}

type Says = BTreeMap<String, String>;

/// A record of GitHub's: which it is, and its values as the script names them.
trait Recorded: Resource {
    fn of(spec: &Self::Spec) -> (&str, u64);
    fn says(status: &Self::Status) -> Says;
}

impl Recorded for ChangeRequest {
    fn of(spec: &Self::Spec) -> (&str, u64) {
        (&spec.scope, spec.number)
    }

    fn says(status: &ChangeRequestStatus) -> Says {
        let head = status.head_sha.value.clone().unwrap_or_default();
        let says: [Option<Value>; 5] = [
            status.state.value.map(|state| ("state".into(), format!("{state:?}"))),
            status.checks.value.map(|state| script::checks(&head, &format!("{state:?}"))),
            status.review_decision.value.map(|decision| ("review".into(), format!("{decision:?}"))),
            status.review.actionable_at_head.value.map(|actionable| ("feedback".into(), actionable.to_string())),
            Some(("head".into(), head)),
        ];
        says.into_iter().flatten().collect()
    }
}

impl Recorded for Issue {
    fn of(spec: &Self::Spec) -> (&str, u64) {
        (&spec.scope, spec.number)
    }

    fn says(status: &IssueStatus) -> Says {
        let says: [Option<Value>; 3] = [
            status.state.value.map(|state| ("state".into(), format!("{state:?}"))),
            status.title.value.clone().map(|title| ("title".into(), title)),
            status.labels.value.as_ref().map(|labels| ("labels".into(), labels.join(","))),
        ];
        says.into_iter().flatten().collect()
    }
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Notes in `log` what flotillad's records of the load's repository say, as they come to.
async fn note<T: Recorded>(home: &Home, log: &Log) -> AbortOnDropHandle<()>
where
    T::Status: Send + Sync,
{
    let records = home.daemon.resource_reads().listed::<T>();
    let mut changes = records.watch(NAMESPACE).await.expect("the records' changes");
    let repository = format!("{}/{}", github::OWNER, github::NAME);
    let mut names = BTreeMap::new();
    let mut held = records.local(NAMESPACE).await.expect("the records").into_iter().map(Some).collect::<Vec<_>>();
    let log = Arc::clone(log);
    AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            for record in held.drain(..).flatten() {
                let (scope, number) = T::of(&record.spec);
                let Some(status) = record.status.as_ref().filter(|_| scope == repository) else { continue };
                names.insert(record.metadata.name.clone(), number);
                log.lock().expect("what was seen").push(Seen { at: Utc::now(), number, says: Some(T::says(status)) });
            }
            match changes.next().await {
                Some(Ok(ReadWatchEvent::Added(changed) | ReadWatchEvent::Modified(changed))) => held.push(Some(changed.object)),
                Some(Ok(ReadWatchEvent::Deleted { tombstone, .. })) => {
                    if let Some(number) = names.get(&tombstone.name).copied() {
                        log.lock().expect("what was seen").push(Seen { at: Utc::now(), number, says: None });
                    }
                }
                Some(Err(error)) => panic!("the records' changes: {error}"),
                None => return,
            }
        }
    }))
}

fn calls() -> BTreeMap<String, u64> {
    let mut calls = BTreeMap::new();
    for (by, made) in forge_calls() {
        *calls.entry(by.caller.to_string()).or_default() += made;
    }
    calls
}

/// One run of the script, going on.
pub(crate) struct Running {
    began: DateTime<Utc>,
    calls: BTreeMap<String, u64>,
    did: BTreeMap<String, u64>,
    changes: Log,
    issues: Log,
    _noting: [AbortOnDropHandle<()>; 2],
}

impl Running {
    /// Has the script begin, once flotillad reads the relay where it has one.
    pub(crate) async fn begin(run: Run, home: &Home) -> Self {
        let connected = async {
            while run != Run::Off && !home.edges.did().contains_key(relay::CONNECTED) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        };
        let connected = tokio::time::timeout(Duration::from_secs(90), connected).await;
        connected.expect("flotillad reads the relay; what it answered is in the log above");
        let (changes, issues) = (Log::default(), Log::default());
        let noting = [note::<ChangeRequest>(home, &changes).await, note::<Issue>(home, &issues).await];
        home.edges.begin_script();
        Self { began: Utc::now(), calls: calls(), did: home.edges.did(), changes, issues, _noting: noting }
    }

    /// Ends the run at the first event that the relay does not take: what follows would say nothing.
    pub(crate) async fn refused(home: &Home) {
        while !home.edges.did().contains_key(relay::REFUSED) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("the relay did not take an event; what it answered is in the log above");
    }

    pub(crate) fn end(self, home: &Home) -> Figures {
        let (ended, did, told) = (Utc::now(), home.edges.did(), home.edges.told());
        let since = |now: BTreeMap<String, u64>, before: &BTreeMap<String, u64>| {
            let more = now.into_iter().map(|(what, count)| (count - before.get(&what).copied().unwrap_or_default(), what));
            more.filter(|(count, _)| *count > 0).map(|(count, what)| (what, count)).collect::<BTreeMap<_, _>>()
        };
        let did = since(did, &self.did);
        let of = |what: &str| did.get(what).copied().unwrap_or_default();
        let (seen, seen_issues) = (self.changes.lock().expect("what was seen"), self.issues.lock().expect("what was seen"));
        let is_issue = |change: &&Change| change.kind == "issue";
        let (issues, pulls): (Vec<_>, Vec<_>) = told.changes.iter().partition(is_issue);
        let mut changes = noticed(&pulls, &seen);
        changes.extend(noticed(&issues, &seen_issues));
        changes.sort_by_key(|noticed| noticed.change.at);
        Figures {
            calls: since(calls(), &self.calls),
            unchanged: of("gh replies unchanged"),
            pull_minutes: pull_minutes(&seen, self.began, ended),
            changes,
            sent: of(relay::SENT),
            received: of(relay::RECEIVED),
            dropped: of(relay::DROPPED),
            noticed_after: told.noticed_after,
        }
    }
}

/// When each change was first seen: once a record says what it made of its value, or what a later
/// change of the same value did, since the record then passed over the first.
fn noticed(changes: &[&Change], seen: &[Seen]) -> Vec<Noticed> {
    let first = |change: &Change| {
        let same = changes.iter().filter(|later| later.number == change.number && later.value.0 == change.value.0 && later.at >= change.at);
        let same = same.collect::<Vec<_>>();
        let shows = |seen: &&Seen| {
            let says = seen.says.as_ref().and_then(|says| says.get(&change.value.0));
            seen.number == change.number && says.is_some_and(|says| same.iter().any(|made| made.at <= seen.at && made.value.1 == *says))
        };
        seen.iter().find(shows).map(|seen| (seen.at - change.at).as_seconds_f64())
    };
    changes.iter().map(|change| Noticed { change: (*change).clone(), after: first(change) }).collect()
}

/// For how long, in all, each pull request had a record that did not say it was merged.
fn pull_minutes(seen: &[Seen], began: DateTime<Utc>, ended: DateTime<Utc>) -> f64 {
    let mut open = BTreeMap::new();
    let mut seconds = 0.0;
    for seen in seen {
        let follows = seen.says.as_ref().is_some_and(|says| says.get("state").is_none_or(|state| state != "Merged"));
        if follows {
            open.entry(seen.number).or_insert(seen.at.max(began));
        } else if let Some(from) = open.remove(&seen.number) {
            seconds += (seen.at - from).as_seconds_f64();
        }
    }
    seconds += open.values().map(|from| (ended - from).as_seconds_f64()).sum::<f64>();
    seconds / 60.0
}

/// The middle of `after`, and the worst.
fn middle_and_worst(mut after: Vec<f64>) -> Option<(f64, f64)> {
    after.sort_by(f64::total_cmp);
    Some((*after.get(after.len() / 2)?, *after.last()?))
}

/// One table of `runs`, each a column.
fn table(runs: &[(Run, edge_costs::Figures)]) -> String {
    let relayed =
        runs.iter().map(|(run, figures)| (*run, figures, figures.relay.as_ref().expect("a run of the script"))).collect::<Vec<_>>();
    let mut lines = Vec::new();
    let mut row = |name: &str, of: &dyn Fn(Run, &edge_costs::Figures, &Figures) -> String| {
        let cells = relayed.iter().map(|(run, figures, relay)| of(*run, figures, relay)).collect::<Vec<_>>();
        lines.push(format!("| {name} | {} |", cells.join(" | ")));
    };
    row("", &|run, _, _| {
        match run {
            Run::Off => "relay off",
            Run::On => "relay on",
            Run::Lost => "one event lost",
            Run::Away => "relay away",
        }
        .into()
    });
    row("---", &|_, _, _| "---:".into());
    row("Calls to GitHub", &|_, _, of| of.calls.values().sum::<u64>().to_string());
    row("… answered \"unchanged\"", &|_, _, of| of.unchanged.to_string());
    row("… for each followed pull request and minute", &|_, _, of| {
        format!("{:.2}", of.calls.values().sum::<u64>() as f64 / of.pull_minutes)
    });
    let jobs = relayed.iter().flat_map(|(_, _, of)| of.calls.keys()).collect::<BTreeSet<_>>();
    for job in jobs {
        row(&format!("… by `{job}`"), &|_, _, of| of.calls.get(job).copied().unwrap_or_default().to_string());
    }
    let after = |of: &Figures, kind: Option<&str>| {
        let changes = of.changes.iter().filter(|noticed| kind.is_none_or(|kind| noticed.change.kind == kind));
        middle_and_worst(changes.filter_map(|noticed| noticed.after).collect())
    };
    let seconds = |seconds: Option<f64>| seconds.map_or("-".to_owned(), |seconds| format!("{seconds:.1} s"));
    row("A change shown after, the middle", &|_, _, of| seconds(after(of, None).map(|(middle, _)| middle)));
    row("… the worst", &|_, _, of| seconds(after(of, None).map(|(_, worst)| worst)));
    for kind in ["merge", "red check"] {
        row(&format!("… the worst {kind}"), &|_, _, of| seconds(after(of, Some(kind)).map(|(_, worst)| worst)));
    }
    row("Changes shown, of those made", &|_, _, of| {
        format!("{} of {}", of.changes.iter().filter(|noticed| noticed.after.is_some()).count(), of.changes.len())
    });
    row("Events sent", &|_, _, of| of.sent.to_string());
    row("Events received", &|_, _, of| of.received.to_string());
    row("Reads they caused", &|_, _, of| EVENT_READS.iter().filter_map(|job| of.calls.get(*job)).sum::<u64>().to_string());
    row("The event lost shown after", &|run, _, of| {
        let lost = (run == Run::Lost).then(relay::lost_change);
        seconds(of.changes.iter().find(|noticed| Some(&noticed.change.name) == lost.as_ref()).and_then(|noticed| noticed.after))
    });
    row("The relay's loss noticed after", &|_, _, of| seconds(of.noticed_after));
    row("Memory named, MB", &|_, figures, _| mb(figures.running.named()));
    row("Memory unnamed, MB", &|_, figures, _| mb(figures.running.unnamed));
    row("Memory freed and kept, MB", &|_, figures, _| mb(figures.running.kept));
    row("Allocated, MB/s", &|_, figures, _| format!("{:.1}", figures.allocated.bytes / 1e6));
    lines.join("\n")
}

/// Runs the script with no relay, with one, with one event lost and with the relay away, side by
/// side in processes of their own, and prints one table of them. It takes about 25 minutes, and
/// needs `sh` and `curl`; `docs/development.md` says how to run it against a real relay.
///
/// `FLOTILLA_LOAD_RELAY_RUNS` names fewer runs, `FLOTILLA_LOAD_RELAY_LOSE` the change whose event is
/// lost, `FLOTILLA_LOAD_RELAY_AWAY_MINUTES` for how long the relay is away, and
/// `FLOTILLA_LOAD_RELAY_REPORT` a file for what each run found, change by change.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "measurement: 25 minutes of the dummy fleet"]
async fn load_relay() {
    if edge_costs::is_beside() {
        edge_costs::run_and_leave_figures().await;
        return;
    }
    let runs = env_or(RUNS, Run::ALL.map(Run::name).join(","));
    let runs = runs.split(',').map(|name| Run::named(name.trim())).collect::<Vec<_>>();
    // What is set wrong is said now, and not by a run.
    let relay = relay::Relay::given().map_or("the stand-in relay", |_| "the relay named");
    let (lost, away) = (relay::lost_change(), relay::away_for());
    let convoys = env_or("FLOTILLA_LOAD_RUNNING", 24usize).max(CONVOYS).to_string();
    let directory = tempfile::tempdir().expect("a directory");
    println!(
        "Runs {} side by side, with {relay}, for about {} minutes in {}. Lost: the event of `{lost}`. Away: {:.1} minutes.\n",
        runs.iter().map(|run| run.name()).collect::<Vec<_>>().join(", "),
        window().as_secs() / 60 + 2,
        directory.path().display(),
        away.as_secs_f64() / 60.0,
    );
    let began = Instant::now();
    let beside = runs.iter().map(|run| {
        let settings = [(SETTING, "github"), (relay::RUN, run.name()), ("FLOTILLA_LOAD_RUNNING", convoys.as_str())];
        (*run, Beside::start(directory.path(), run.name(), "relay_costs::load_relay", &settings))
    });
    let mut found = Vec::new();
    for (run, beside) in beside.collect::<Vec<_>>() {
        found.push((run, beside.figures().await));
    }
    if let Some(report) = std::env::var_os(REPORT).map(PathBuf::from) {
        let found = found.iter().map(|(run, figures)| (run.name(), figures)).collect::<BTreeMap<_, _>>();
        std::fs::write(&report, serde_json::to_vec_pretty(&found).expect("JSON")).expect("the report");
    }
    println!("{} crews, {} s.\n\n{}", found[0].1.crews, began.elapsed().as_secs(), table(&found));
    let mut never = Vec::new();
    for (run, figures) in &found {
        let changes = figures.relay.iter().flat_map(|of| &of.changes);
        never.extend(changes.filter(|noticed| noticed.after.is_none()).map(|noticed| format!("{}: {}", run.name(), noticed.change.name)));
    }
    assert!(never.is_empty(), "changes no record showed: {never:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_798_000_000 + seconds, 0).expect("a time")
    }

    fn seen(seconds: i64, number: u64, says: &[(&str, &str)]) -> Seen {
        let says = says.iter().map(|(which, says)| ((*which).to_owned(), (*says).to_owned())).collect::<Says>();
        Seen { at: at(seconds), number, says: (!says.is_empty()).then_some(says) }
    }

    // A change is seen when a record first says it, not when one said the same before it was made,
    // nor when another's does; and one passed over is seen with what came after it.
    #[test]
    fn a_change_is_noticed_once_a_record_shows_it_or_what_followed_it() {
        let change = |seconds, number, which: &str, says: &str| Change {
            name: String::new(),
            kind: String::new(),
            number,
            value: (which.into(), says.into()),
            at: at(seconds),
        };
        let changes = [
            change(10, 1, "checks", "a Pending"),
            change(20, 1, "checks", "a Pass"),
            change(30, 1, "state", "Merged"),
            change(30, 2, "state", "Merged"),
        ];
        let log = [
            seen(5, 1, &[("checks", "a Pass"), ("state", "Open")]),
            seen(12, 2, &[("checks", "a Pending"), ("state", "Open")]),
            seen(25, 1, &[("checks", "a Pass"), ("state", "Open")]),
            seen(42, 1, &[("checks", "a Pass"), ("state", "Merged")]),
        ];
        let noticed = noticed(&changes.iter().collect::<Vec<_>>(), &log);
        assert_eq!(noticed.iter().map(|noticed| noticed.after).collect::<Vec<_>>(), [Some(15.0), Some(5.0), Some(12.0), None]);
    }

    #[test]
    fn a_pull_request_is_followed_until_its_record_is_merged_or_gone() {
        let log = [
            seen(-30, 1, &[("state", "Open")]),
            seen(0, 2, &[("state", "Open")]),
            seen(60, 1, &[("state", "Merged")]),
            seen(90, 1, &[]),
            seen(120, 2, &[]),
            seen(180, 3, &[("state", "Open")]),
        ];
        assert_eq!(pull_minutes(&log, at(0), at(240)), 4.0);
    }
}
