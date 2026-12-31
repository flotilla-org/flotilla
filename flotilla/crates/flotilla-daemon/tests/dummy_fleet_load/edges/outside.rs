//! What is outside flotillad, in one process: this test binary again, running [`stand_ins`] alone.
//! It works from the directory the two share, and ends when the process that started it does.

use std::{
    collections::{BTreeMap, HashMap},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{body::Body, extract::Request, response::Response, Router};
use flotilla_fake_forge::{github::GitHub, CheckState, FakeForge, ForgeSettings, ItemEdit, NewIssue, NewPull, RepoRef, SystemClock};
use flotilla_relay_store_testkit::Relay;
use http::StatusCode;
use http_body_util::BodyExt;
use object_store::client::{HttpRequestBody, HttpService};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::task::AbortOnDropHandle;

use super::{
    github,
    relay::{Events, Run},
    script::{self, Change, Playing},
    Edges,
};
use crate::env_or;

const DIRECTORY: &str = "FLOTILLA_LOAD_OUTSIDE";
const READY: &str = "ready";
const DID: &str = "did.json";
/// What the script's run has to tell, a [`Told`].
const TOLD: &str = "told.json";
/// The file that has the script begin.
const BEGIN: &str = "begin";
/// The agent's executable, which the client compares with the one it runs. Docker's vessels share
/// one copy of the real one's bytes; each of these has one of its own, so it is kept small.
const AGENT: &[u8] = b"a stand-in for drydock-agent\n";

/// Where each vessel has its directory.
pub(super) fn vessels(directory: &Path) -> PathBuf {
    directory.join("v")
}

/// The agent's executable, as its client reads it.
pub(super) fn agent(directory: &Path) -> PathBuf {
    directory.join("agent")
}

/// How much each crew writes a second.
pub(super) fn log_bytes() -> u64 {
    env_or("FLOTILLA_LOAD_LOG_BYTES", 8_000)
}

/// A vessel's transcripts, each in its project's directory.
pub(super) fn projects(vessel: &Path) -> PathBuf {
    vessel.join("p")
}

/// What the process outside has done, by name; it says so each second.
pub(super) fn did(directory: &Path) -> BTreeMap<String, u64> {
    std::fs::read(directory.join(DID)).ok().and_then(|did| serde_json::from_slice(&did).ok()).unwrap_or_default()
}

/// What the process outside has to tell of the script's run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Told {
    /// The changes made that a record is to show, in turn.
    pub(crate) changes: Vec<Change>,
    /// How many seconds after the relay went away flotillad gave its connection up.
    pub(crate) noticed_after: Option<f64>,
}

/// Leaves `what` as the file `name`: whole, for whoever reads it meanwhile.
fn leave(directory: &Path, name: &str, what: &[u8]) {
    let new = directory.join(format!("{name}.new"));
    std::fs::write(&new, what).expect("what was counted");
    std::fs::rename(new, directory.join(name)).expect("what was counted");
}

fn tell(directory: &Path, told: &Mutex<Told>) {
    let told = told.lock().expect("what is told");
    leave(directory, TOLD, &serde_json::to_vec(&*told).expect("JSON"));
}

/// Has the script begin.
pub(super) fn begin(directory: &Path) {
    std::fs::write(directory.join(BEGIN), "").expect("the script's beginning");
}

/// What the script's run has to tell so far.
pub(super) fn told(directory: &Path) -> Told {
    std::fs::read(directory.join(TOLD)).ok().and_then(|told| serde_json::from_slice(&told).ok()).unwrap_or_default()
}

/// The process outside.
pub(super) struct Outside(Child);

impl Outside {
    pub(super) fn start(directory: &Path) -> Self {
        let _ = std::fs::remove_dir_all(directory);
        std::fs::create_dir_all(vessels(directory)).expect("the edges' directory");
        std::fs::write(agent(directory), AGENT).expect("the agent's executable");
        let mut child = Command::new(std::env::current_exe().expect("this program"))
            .args(["edges::outside::stand_ins", "--exact", "--ignored", "--nocapture"])
            .env(DIRECTORY, directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("the process outside");
        let began = Instant::now();
        while !directory.join(READY).exists() {
            assert!(child.try_wait().expect("its state").is_none(), "the process outside ended as it started");
            assert!(began.elapsed() < Duration::from_secs(60), "the process outside is not ready");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self(child)
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

pub(super) type Counts = Arc<Mutex<BTreeMap<String, u64>>>;

pub(super) fn count(did: &Counts, what: &str, more: usize) {
    *did.lock().expect("counts").entry(what.to_owned()).or_default() += more as u64;
}

/// Not a test: what [`Outside::start`] runs. Without its directory it does nothing.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "started by a load run with FLOTILLA_LOAD_EDGES"]
async fn stand_ins() {
    let Some(directory) = std::env::var_os(DIRECTORY).map(PathBuf::from) else { return };
    let edges = Edges::chosen();
    let (did, told) = (Counts::default(), Arc::new(Mutex::new(Told::default())));
    let mut serving = Vec::new();
    if edges.session_logs {
        serving.push(relay(&directory, &did).await);
        serving.push(AbortOnDropHandle::new(tokio::task::spawn_blocking({
            let (directory, did) = (directory.clone(), Arc::clone(&did));
            move || write_transcripts(&directory, &did)
        })));
    }
    if edges.github {
        serving.extend(forge(&directory, &did, &told).await);
    }
    if edges.vessels {
        serving.push(AbortOnDropHandle::new(tokio::spawn(agents(directory.clone(), Arc::clone(&did)))));
    }
    let counted = directory.clone();
    serving.push(AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let did = serde_json::to_vec(&*did.lock().expect("counts")).expect("counts");
            leave(&counted, DID, &did);
            tell(&counted, &told);
        }
    })));
    std::fs::write(directory.join(READY), "").expect("ready");
    // The process that started this one holds the other end.
    tokio::task::spawn_blocking(|| std::io::stdin().read_to_end(&mut Vec::new())).await.expect("stdin").expect("stdin");
    std::process::exit(0);
}

/// flotilla.work's relay on loopback, its `[relay]` section's endpoint and token file left in the
/// directory.
async fn relay(directory: &Path, did: &Counts) -> AbortOnDropHandle<()> {
    let relay = Relay::stand_in();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("the relay's address");
    let address = listener.local_addr().expect("the relay's address");
    let config = relay.config();
    let config = json!({ "endpoint": format!("http://{address}"), "install": config.install_id, "token_file": config.consumer_token_file });
    std::fs::write(directory.join("relay.json"), config.to_string()).expect("the relay's address");
    let did = Arc::clone(did);
    let answer = move |request: Request| {
        let (relay, did) = (relay.clone(), Arc::clone(&did));
        async move {
            let (parts, body) = request.into_parts();
            let body = body.collect().await.expect("a request's body").to_bytes();
            count(&did, "bytes shipped", body.len());
            let answer = relay.call(http::Request::from_parts(parts, HttpRequestBody::from(body))).await.expect("the relay answers");
            let (parts, body) = answer.into_parts();
            Response::from_parts(parts, Body::from(body.collect().await.expect("an answer's body").to_bytes()))
        }
    };
    AbortOnDropHandle::new(tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(answer)).await.expect("the relay serves");
    }))
}

/// Puts the load's repository on `forge`, with so many pull requests and then issues, and says which
/// it is and the number of its first issue.
pub(super) fn seeded(forge: &FakeForge, pulls: u64, issues: u64) -> (RepoRef, u64) {
    forge.add_forge("github", ForgeSettings { token: "unused".into(), login: "flotilla-crew[bot]".into() }).expect("a forge");
    let repository = RepoRef::new("github", github::OWNER, github::NAME);
    forge.seed_repository(&repository, "main").expect("a repository");
    // At the sizes of flotilla's own: what each says is about 3.6 KB.
    let text = |of: &str| words(3_600, Sha256::digest(of.as_bytes())[0].into());
    for number in 1..=pulls {
        let title = format!("Change {number}");
        let pull = NewPull { head: format!("work-{number}"), base: "main".into(), body: text(&title), title, user: None, draft: false };
        forge.create_pull(&repository, pull).expect("a pull request");
        // One in eight still runs its checks, which are read every 15 s; the rest are settled.
        let checks = if number % 8 == 0 { CheckState::Pending } else { CheckState::Success };
        forge.set_checks(&repository, number, checks).expect("its checks");
    }
    for number in 1..=issues {
        let title = format!("Issue {number}");
        let issue = NewIssue { body: text(&title), title, labels: vec!["ready".into()], assignees: vec!["crew".into()], user: None };
        forge.create_issue(&repository, issue).expect("an issue");
    }
    (repository, pulls + 1)
}

/// GitHub behind `gh`, and what goes on there: the script, where this run has it.
async fn forge(directory: &Path, did: &Counts, told: &Arc<Mutex<Told>>) -> [AbortOnDropHandle<()>; 2] {
    let forge = Arc::new(FakeForge::new("https://github.com", Arc::new(SystemClock)));
    let (pulls, issues) = (env_or("FLOTILLA_LOAD_PULLS", github::PULLS), env_or("FLOTILLA_LOAD_ISSUES", 200u64));
    let (repository, first_issue) = seeded(&forge, pulls, issues);
    let github = Arc::new(GitHub::new(Arc::clone(&forge), "github"));
    let goes_on = match Run::chosen() {
        Some(run) => {
            let events = match run {
                Run::Off => None,
                _ => Some(Events::begin(run, directory, did, told).await),
            };
            let github = Arc::clone(&github);
            tokio::spawn(play(
                Playing { forge, github, repository, first_issue, opened: Vec::new() },
                events,
                directory.to_owned(),
                Arc::clone(told),
            ))
        }
        None => tokio::spawn(edit_issues(forge, repository, first_issue, issues)),
    };
    let did = Arc::clone(did);
    let answer = move |request: Request| {
        let (github, did) = (Arc::clone(&github), Arc::clone(&did));
        async move {
            let arguments = request.into_body().collect().await.expect("gh's arguments").to_bytes();
            let arguments = String::from_utf8(arguments.to_vec()).expect("gh's arguments");
            let answer = github.gh(&arguments.split_terminator('\0').map(str::to_owned).collect::<Vec<_>>());
            let unchanged = answer.stdout.starts_with("HTTP/2.0 304");
            count(&did, if unchanged { "gh replies unchanged" } else { "gh replies with a body" }, 1);
            count(&did, "gh bytes", answer.stdout.len());
            // The script's `curl` fails on an error, printing what came with it.
            let (status, printed) = match answer.exit_code {
                0 => (StatusCode::OK, answer.stdout),
                _ => (StatusCode::INTERNAL_SERVER_ERROR, answer.stdout),
            };
            Response::builder().status(status).body(Body::from(printed)).expect("an answer")
        }
    };
    let listener = tokio::net::UnixListener::bind(directory.join("gh.sock")).expect("the forge's socket");
    let serving = tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(answer)).await.expect("the forge serves");
    });
    [serving, goes_on].map(AbortOnDropHandle::new)
}

/// People and crews edit an issue every 20 s; what is read and has not changed is answered 304.
async fn edit_issues(forge: Arc<FakeForge>, repository: RepoRef, first_issue: u64, issues: u64) {
    let mut turn = 0;
    loop {
        turn += 1;
        tokio::time::sleep(Duration::from_secs(20)).await;
        let edit = ItemEdit { title: Some(format!("Edited {turn} times")), ..ItemEdit::default() };
        forge.edit(&repository, first_issue + turn % issues.max(1), edit).expect("an edit");
    }
}

/// Makes the script's changes at their times, from when it is told to begin, and sends the events of
/// each where there is a relay.
async fn play(mut github: Playing, events: Option<Events>, directory: PathBuf, told: Arc<Mutex<Told>>) {
    while !directory.join(BEGIN).exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let began = tokio::time::Instant::now();
    let _faults = events.as_ref().and_then(Events::faults);
    for step in script::steps() {
        tokio::time::sleep_until(began + step.at).await;
        let (webhook, change) = github.play(step);
        if change.is_some() {
            told.lock().expect("what is told").changes.extend(change);
            // At once: a crew submits a pull request as soon as it is merged.
            tell(&directory, &told);
        }
        if let Some(events) = &events {
            events.send(webhook, step.to_string());
        }
    }
    // The relay is read until the run ends.
    std::future::pending::<()>().await;
}

/// Serves drydock's agent in each vessel's directory while it is there.
async fn agents(directory: PathBuf, did: Counts) {
    let fingerprint = hex::encode(Sha256::digest(AGENT));
    let mut running: HashMap<PathBuf, AbortOnDropHandle<()>> = HashMap::new();
    loop {
        running.retain(|vessel, _| vessel.exists());
        for vessel in entries(&vessels(&directory)) {
            if running.contains_key(&vessel) {
                continue;
            }
            let socket = vessel.join("agent.sock");
            let Ok(listener) = tokio::net::UnixListener::bind(&socket) else { continue };
            drydock_agent::socket::protect(&socket).expect("the agent's socket");
            let agent = drydock_agent::Agent::new(listener, fingerprint.clone(), agent(&directory)).with_store(directory.join("store"));
            let served = tokio::spawn(async move { drop(agent.run().await) });
            count(&did, "vessel agents served", 1);
            running.insert(vessel, AbortOnDropHandle::new(served));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn entries(directory: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(directory).into_iter().flatten().filter_map(|entry| Some(entry.ok()?.path())).collect()
}

/// The sizes of transcripts seen on feta, in MB, given to the crews in turn: 1 to 54, most about 10.
const TRANSCRIPT_MB: [u64; 12] = [10, 9, 11, 1, 10, 25, 10, 8, 54, 10, 12, 4];

struct Transcript {
    file: std::fs::File,
    session: String,
    left: u64,
    lines: u64,
}

/// Writes each crew's transcript on from the line its dummy began it with: what it has said so far
/// at once, then `FLOTILLA_LOAD_LOG_BYTES` a second.
fn write_transcripts(directory: &Path, did: &Counts) {
    let (percent, rate) = (env_or("FLOTILLA_LOAD_LOG_PERCENT", 100u64), log_bytes());
    let mut open: HashMap<PathBuf, Transcript> = HashMap::new();
    let mut found = 0;
    let mut written = Instant::now();
    loop {
        open.retain(|path, _| path.exists());
        for path in entries(&vessels(directory)).iter().flat_map(|vessel| entries(&projects(vessel))).flat_map(|project| entries(&project))
        {
            let session = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned);
            let Some(session) = session.filter(|_| path.extension().is_some_and(|end| end == "jsonl") && !open.contains_key(&path)) else {
                continue;
            };
            let Ok(file) = std::fs::OpenOptions::new().append(true).open(&path) else { continue };
            let left = TRANSCRIPT_MB[found % TRANSCRIPT_MB.len()] * 10_000 * percent;
            found += 1;
            count(did, "transcripts", 1);
            open.insert(path, Transcript { file, session, left, lines: 0 });
        }
        for transcript in open.values_mut().filter(|transcript| transcript.left > 0) {
            // Whole lines a write, since the dummy crew appends its own between them.
            let step = transcript.left.min(1_000_000);
            count(did, "bytes written", step as usize);
            transcript.append(step);
            transcript.left -= step;
        }
        if written.elapsed() >= Duration::from_secs(1) {
            written = Instant::now();
            open.values_mut().filter(|transcript| transcript.left == 0).for_each(|transcript| transcript.append(rate));
        }
        if open.values().all(|transcript| transcript.left == 0) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Transcript {
    /// Appends lines as Claude Code writes them, `bytes` or a little more.
    fn append(&mut self, bytes: u64) {
        let mut out = Vec::new();
        while (out.len() as u64) < bytes {
            let n = self.lines;
            self.lines += 1;
            let mut line = BufWriter::new(&mut out);
            serde_json::to_writer(&mut line, &self.line(n)).expect("a line");
            line.write_all(b"\n").expect("a line");
        }
        // Gone with its vessel.
        let _ = self.file.write_all(&out);
    }

    /// Of every three lines: what the agent says, a call it makes, and what that returned.
    fn line(&self, n: u64) -> serde_json::Value {
        let turn = n / 3;
        let agent = |id: String, stop: Option<&str>, block: serde_json::Value| {
            json!({ "id": id, "type": "message", "role": "assistant", "model": "claude-opus-5-6", "stop_reason": stop, "stop_sequence": null,
                "content": [block], "usage": { "input_tokens": 6, "cache_creation_input_tokens": 912, "cache_read_input_tokens": 91_304,
                    "output_tokens": 412, "service_tier": "standard" } })
        };
        let (kind, message) = match n % 3 {
            0 => ("assistant", agent(format!("msg-{turn}"), None, json!({ "type": "text", "text": words(600, n) }))),
            1 => {
                let input = json!({ "command": words(200, n), "description": "Look at the code" });
                let call = json!({ "type": "tool_use", "id": format!("toolu-{turn}"), "name": "Bash", "input": input });
                ("assistant", agent(format!("msg-{turn}-call"), Some("tool_use"), call))
            }
            _ => {
                let result =
                    json!({ "type": "tool_result", "tool_use_id": format!("toolu-{turn}"), "content": words(5_000, n), "is_error": false });
                ("user", json!({ "role": "user", "content": [result] }))
            }
        };
        let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        json!({ "parentUuid": format!("{}-{}", self.session, n.saturating_sub(1)), "uuid": format!("{}-{n}", self.session), "isSidechain": false,
            "userType": "external", "cwd": "/workspace", "sessionId": self.session, "version": "2.1.337", "gitBranch": "work", "type": kind,
            "message": message, "timestamp": timestamp })
    }
}

/// About `bytes` of text that `seed` tells apart.
fn words(bytes: usize, seed: u64) -> String {
    const WORDS: [&str; 16] = [
        "vessel", "crew", "convoy", "reads", "the", "store", "and", "waits", "for", "its", "reply", "from", "a", "socket", "again,", "then",
    ];
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut text = String::with_capacity(bytes + 32);
    while text.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        text.push_str(WORDS[(state >> 40) as usize % WORDS.len()]);
        // As much of a log is names and hashes as is words.
        match state % 9 {
            0 => text.push_str(&format!(" {:08x}\n", state >> 32)),
            _ => text.push(' '),
        }
    }
    text
}
