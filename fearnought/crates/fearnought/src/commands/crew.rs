//! A crew by its address: the local flotillad's tables say which Tender
//! publication serves its conversation, and as which thread. One that has ended
//! is read from flotillad itself.
use std::collections::{HashMap, HashSet};
use std::env::var_os;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use fearnought_client::Route;
use reqwest::header::ACCEPT;
use reqwest::{Method, Request, Url};
use rigging_http_client::{http_channel_label, HttpClient, ReqwestHttpClient};
use serde_json::{from_slice, Map, Value};
use tender_types::paths::runtime_dir_from_env;
use tender_types::PublicationId;
use tokio::runtime::Builder;

type Row = Map<String, Value>;

/// The most rows flotillad puts on one page.
const ROWS: &str = "10000";

/// A crew member with a conversation, running or ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Crew {
    pub project: String,
    /// Its convoy as its inbox names it, which for a standing convoy is its role.
    pub convoy: String,
    /// The convoy's record.
    pub record: String,
    /// The name its convoy was started with, which `flotilla convoy` takes; empty if not known.
    pub name: String,
    pub vessel: String,
    pub role: String,
    /// The home its session's own address begins at, and the session's name.
    pub home: String,
    pub session: String,
    pub publication: Option<PublicationId>,
    /// Unset until its feeder has declared one.
    pub thread: Option<String>,
    /// Its session's address, once that has ended.
    pub ended: Option<String>,
}

impl Crew {
    fn read(process: &Row, session: &Row) -> Crew {
        let inbox = segments(text(session, "inbox"));
        let address = segments(text(session, "address"));
        let segment = |of: &[(String, String)], kind: &str| of.iter().find(|(k, _)| k == kind).map(|(_, v)| v.clone()).unwrap_or_default();
        let record = segment(&address, "convoy");
        let vessel = text(process, "holder").strip_prefix("vessel:").unwrap_or_default();
        Crew {
            project: segment(&inbox, "project"),
            convoy: segment(&inbox, "convoy"),
            vessel: work(&record, vessel).to_owned(),
            role: segment(&address, "role"),
            home: segment(&address, "host"),
            session: segment(&address, "session"),
            publication: match (text(process, "scope"), text(process, "name")) {
                ("", _) | (_, "") => None,
                (scope, name) => Some(PublicationId::new(scope, name)),
            },
            thread: Some(text(process, "thread")).filter(|thread| !thread.is_empty()).map(str::to_owned),
            record,
            name: String::new(),
            ended: None,
        }
    }

    /// Which launch of its role its session is: `<name>#<launch>`.
    fn launch(&self) -> u64 {
        self.session.rsplit_once('#').and_then(|(_, launch)| launch.parse().ok()).unwrap_or(0)
    }

    /// `NAME@PROJECT`, as `flotilla convoy` takes it.
    pub fn convoy_name(&self) -> Option<String> {
        (!self.name.is_empty() && !self.project.is_empty()).then(|| format!("{}@{}", self.name, self.project))
    }

    /// `project/convoy/vessel/role`, as its address book shows it. Of a retired
    /// session only the convoy's record is known.
    pub fn address(&self) -> String {
        let convoy = if self.convoy.is_empty() { &self.record } else { &self.convoy };
        [&self.project, convoy, &self.vessel, &self.role]
            .into_iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Whether `reference` names it, or something it is part of: an address
    /// (`project:P/convoy:C/role:R`), `CONVOY@PROJECT`, or
    /// `[PROJECT/]CONVOY[/VESSEL][/ROLE]`. A convoy goes by the name it was
    /// started with or its record's.
    pub fn is_named(&self, reference: &str) -> bool {
        let convoy = |name: &str| {
            !name.is_empty()
                && (self.name == name || [&self.convoy, &self.record].into_iter().any(|own| own == name || launch_of(own) == name))
        };
        if reference.contains(':') {
            let named = segments(reference);
            return !named.is_empty()
                && named.iter().all(|(kind, value)| match kind.as_str() {
                    "project" => self.project == *value,
                    "host" => self.home == *value,
                    "convoy" => convoy(value),
                    "vessel" => self.vessel == *value,
                    "role" => self.role == *value,
                    "session" => self.session == *value,
                    _ => false,
                });
        }
        if let Some((name, project)) = reference.split_once('@') {
            return convoy(name) && self.project == project;
        }
        let (project, vessel, role) = (|p: &str| self.project == p, |v: &str| self.vessel == v, |r: &str| self.role == r);
        match reference.split('/').collect::<Vec<_>>()[..] {
            [one] => convoy(one) || project(one) || role(one),
            [a, b] => (project(a) && convoy(b)) || (convoy(a) && (vessel(b) || role(b))),
            [a, b, c] => (project(a) && convoy(b) && (vessel(c) || role(c))) || (convoy(a) && vessel(b) && role(c)),
            [a, b, c, d] => project(a) && convoy(b) && vessel(c) && role(d),
            _ => false,
        }
    }

    /// Its vessel's server, whichever host the vessel is on: the publication it is
    /// served as. flotillad once it has ended.
    pub fn route(&self) -> Result<Route, String> {
        if self.ended.is_some() {
            return Ok(Route::Local(socket()?));
        }
        let publication = self.publication.clone().ok_or_else(|| format!("{} names no publication", self.address()))?;
        let tender = runtime_dir_from_env().map_err(|why| format!("no Tender here: {why}"))?;
        Ok(Route::Publication { tender, publication })
    }
}

/// A launch's name without its number: `convoy-1` of `convoy-1#42`.
fn launch_of(name: &str) -> &str {
    match name.rsplit_once('#') {
        Some((of, number)) if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => of,
        _ => name,
    }
}

/// The work the vessel record `vessel` serves in convoy `record`: a vessel is
/// named `<convoy>-<work>#<n>`.
fn work<'a>(record: &str, vessel: &'a str) -> &'a str {
    let vessel = launch_of(vessel);
    vessel.strip_prefix(launch_of(record)).and_then(|rest| rest.strip_prefix('-')).unwrap_or(vessel)
}

/// An address's `kind:value` segments, decoded; none if it isn't one.
fn segments(address: &str) -> Vec<(String, String)> {
    let segment = |segment: &str| segment.split_once(':').map(|(kind, value)| (kind.to_owned(), decode(value)));
    address.split('/').map(segment).collect::<Option<_>>().unwrap_or_default()
}

fn decode(value: &str) -> String {
    let (bytes, mut out, mut at) = (value.as_bytes(), vec![], 0);
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%').then(|| value.get(at + 1..at + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// As flotilla writes a segment's value in an address.
fn encode(value: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    value.bytes().map(|byte| if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

/// The fleet's crews with a conversation running, as the local flotillad's
/// tables have them, other homes' included.
pub fn running() -> Result<Vec<Crew>, String> {
    let socket = socket()?;
    let processes = rows(&socket, "process", "holder,scope,name,thread", Some(r#"state == "Realised""#))?;
    if processes.is_empty() {
        return Ok(vec![]);
    }
    let key = |row: &Row| (text(row, "resource.home").to_owned(), text(row, "resource.name").to_owned());
    // A feeder's process is named and homed as its session.
    let sessions: HashMap<_, Row> =
        rows(&socket, "agent_session", "address,inbox", None)?.into_iter().map(|session| (key(&session), session)).collect();
    named(&socket, processes.iter().filter_map(|process| Some(Crew::read(process, sessions.get(&key(process))?))).collect())
}

/// The crews `reference` names whose sessions have all ended, each as its last
/// session. One whose convoy is over too goes by its convoy's record or its
/// session's address: no table says what it was started as.
pub fn ended(reference: &str) -> Result<Vec<Crew>, String> {
    let socket = socket()?;
    // A session flotilla didn't start has no convoy, and no conversation kept.
    let sessions = rows(&socket, "agent_session", "address,inbox,state,vessel", Some("has(convoy)"))?;
    let read = |session: &Row| {
        let process = Row::from_iter([("holder".to_owned(), Value::from(format!("vessel:{}", text(session, "vessel"))))]);
        let over = ENDED.contains(&text(session, "state"));
        Crew { ended: over.then(|| text(session, "address").to_owned()), ..Crew::read(&process, session) }
    };
    let mut crews = named(&socket, sessions.iter().map(read).collect())?;
    crews.extend(retired(&socket, &crews)?);
    crews.retain(|crew| crew.is_named(reference));
    let unlisted = crews.is_empty();
    // One that runs has no conversation to open, or it would have been found running.
    let ended: Vec<Crew> = last(crews).into_iter().filter(|crew| crew.ended.is_some()).collect();
    if unlisted && segments(reference).last().is_some_and(|(kind, _)| kind == "session") {
        return Ok(vec![Crew::read(&Row::new(), &addressed(reference))]
            .into_iter()
            .map(|crew| Crew { ended: Some(reference.to_owned()), ..crew })
            .collect());
    }
    Ok(ended)
}

/// The last session of each crew in `sessions`: the one that runs, else its
/// newest launch. A crew is a role of a convoy's vessel, by what all its
/// sessions tell of it, retired ones too.
fn last(sessions: Vec<Crew>) -> Vec<Crew> {
    let mut last: HashMap<[String; 4], Crew> = HashMap::new();
    let current = |crew: &Crew| (crew.ended.is_none(), crew.launch());
    for crew in sessions {
        let seat = [&crew.home, launch_of(&crew.record), &crew.vessel, &crew.role].map(str::to_owned);
        match last.get(&seat) {
            Some(newer) if current(newer) >= current(&crew) => {}
            _ => drop(last.insert(seat, crew)),
        }
    }
    last.into_values().collect()
}

fn addressed(session: &str) -> Row {
    Row::from_iter([("address".to_owned(), Value::from(session))])
}

/// The sessions that `listed` has not and a launch was for: once nothing holds
/// a session its own table lists it no more, and its launch's still does.
fn retired(socket: &Path, listed: &[Crew]) -> Result<Vec<Crew>, String> {
    let held = Some("has(agent_session) && has(holder)");
    let mut launches = rows(socket, "terminal_session", "agent_session,holder", held)?;
    launches.extend(rows(socket, "process", "agent_session,holder", held)?);
    let listed: HashSet<&str> = listed.iter().map(|crew| crew.session.as_str()).collect();
    launches.retain(|launch| !listed.contains(text(launch, "agent_session")));
    if launches.is_empty() {
        return Ok(vec![]);
    }
    let vessels: HashMap<String, Row> = rows(socket, "vessel", "resource.name,convoy,convoy.home", None)?
        .into_iter()
        .map(|row| (text(&row, "resource.name").to_owned(), row))
        .collect();
    let crew = |launch: &Row| {
        let (session, vessel) = (text(launch, "agent_session"), text(launch, "holder").strip_prefix("vessel:")?);
        // `<what it runs in>-<vessel>-<role>#<n>`.
        let (_, role) = launch_of(session).split_once(&format!("-{vessel}-"))?;
        let convoy = vessels.get(vessel)?;
        let parts = [("host", text(convoy, "convoy.home")), ("convoy", text(convoy, "convoy")), ("role", role), ("session", session)];
        let address = parts.map(|(kind, value)| format!("{kind}:{}", encode(value))).join("/");
        Some(Crew { ended: Some(address.clone()), ..Crew::read(launch, &addressed(&address)) })
    };
    Ok(launches.iter().filter_map(crew).collect())
}

/// The states of a session that runs no more.
const ENDED: [&str; 2] = ["Ended", "Retired"];

/// `crews`, each with the name its convoy was started with.
fn named(socket: &Path, crews: Vec<Crew>) -> Result<Vec<Crew>, String> {
    let names: HashMap<_, _> = rows(socket, "convoys", "metadata.name,spec.project_ref,spec.role", None)?
        .iter()
        .map(|convoy| {
            let column = |name| text(convoy, name).to_owned();
            ((column("spec.project_ref"), column("metadata.name")), column("spec.role"))
        })
        .collect();
    let named = |crew: Crew| Crew { name: names.get(&(crew.project.clone(), crew.record.clone())).cloned().unwrap_or_default(), ..crew };
    Ok(crews.into_iter().map(named).collect())
}

fn socket() -> Result<PathBuf, String> {
    let env = |name: &str| var_os(name).filter(|value| !value.is_empty());
    Ok(daemon_socket(env).ok_or("no home directory to find flotillad's socket in")?)
}

/// As the `flotilla` command finds it.
fn daemon_socket(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(socket) = env("FLOTILLA_DAEMON_SOCKET") {
        return Some(socket.into());
    }
    let config = match (env("FLOTILLA_ROOT"), env("XDG_CONFIG_HOME")) {
        (Some(root), _) => PathBuf::from(root).join("config"),
        (None, Some(config)) => PathBuf::from(config).join("flotilla"),
        (None, None) => PathBuf::from(env("HOME")?).join(".config/flotilla"),
    };
    Some(config.join("run/flotilla.sock"))
}

fn rows(socket: &Path, table: &str, columns: &str, condition: Option<&str>) -> Result<Vec<Row>, String> {
    let mut url = Url::parse("http://flotilla.local/tables").expect("a URL");
    url.path_segments_mut().expect("it has a path").extend([table, "rows"]);
    url.query_pairs_mut().append_pair("columns", columns).append_pair("limit", ROWS);
    if let Some(condition) = condition {
        url.query_pairs_mut().append_pair("where", condition);
    }
    let mut request = Request::new(Method::GET, url);
    request.headers_mut().insert(ACCEPT, "application/x-ndjson".parse().expect("a header"));
    let label = http_channel_label("GET", request.url().as_str());
    let runtime = Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string())?;
    let response = ReqwestHttpClient::local(socket)
        .and_then(|client| runtime.block_on(client.execute(request, &label)))
        .map_err(|why| format!("no flotillad at {}: {why}", socket.display()))?;
    if !response.status().is_success() {
        let body = from_slice::<Value>(response.body()).unwrap_or_default();
        let why = body["message"].as_str().map_or_else(|| response.status().to_string(), str::to_owned);
        // A vessel's daemon socket serves its crew's commands, not the fleet's tables.
        return Err(format!("flotillad won't list the fleet's conversations here ({why}): name a crew from a shell on a host"));
    }
    let mut rows = vec![];
    for line in response.body().split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        let mut message: Row = from_slice(line).map_err(|error| format!("flotillad's {table} table: {error}"))?;
        match text(&message, "type") {
            "rows" if message.get("partial") == Some(&Value::Bool(true)) => {
                return Err(format!("flotillad's {table} table has more than {ROWS} rows"));
            }
            "rows" => {
                let page = message.remove("rows").and_then(|rows| if let Value::Array(rows) = rows { Some(rows) } else { None });
                rows.extend(page.into_iter().flatten().filter_map(|row| if let Value::Object(row) = row { Some(row) } else { None }));
            }
            "resync" => return Err(format!("flotillad's {table} table: {}", text(&message, "reason"))),
            _ => {}
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn crew() -> Crew {
        let row = |value: Value| value.as_object().unwrap().clone();
        let process = row(json!({
            "holder": "vessel:convoy-7-work#12", "scope": "vessel/convoy-7-work#12", "name": "agent-view/fearnought", "thread": "t",
        }));
        let session = row(json!({
            "address": "host:h1/convoy:convoy-7%239/role:coder/session:s%2342", "inbox": "project:my%20app/convoy:convoy-7%239/role:coder",
        }));
        Crew::read(&process, &session)
    }

    /// Session `launch` of `role` in convoy `record`, as its table lists it, or
    /// as its launch alone tells of it once it has retired.
    fn session(record: &str, role: &str, launch: u64, state: &str) -> Crew {
        let address = format!("host:h1/convoy:{}/role:{role}/session:s%23{launch}", encode(record));
        let mut row = addressed(&address);
        if state != "Retired" {
            row.insert("inbox".to_owned(), format!("project:app/convoy:{}/role:{role}", encode(record)).into());
        }
        let process = Row::from_iter([("holder".to_owned(), Value::from(format!("vessel:{}-work#{launch}", launch_of(record))))]);
        Crew { ended: (state != "Live").then_some(address), ..Crew::read(&process, &row) }
    }

    // A crew's retired sessions tell less of it than the one that is listed,
    // and are its own still; another convoy's aren't.
    #[test]
    fn a_crews_retired_sessions_count_as_its_own_and_no_other_convoys() {
        for later in ["Live", "Ended"] {
            let crew = [session("convoy-7#9", "coder", 42, "Retired"), session("convoy-7#9", "coder", 50, later)];
            for crew in [crew.to_vec(), crew.iter().rev().cloned().collect()] {
                assert!(crew.iter().all(|crew| crew.is_named("convoy-7#9/coder")));
                let last = last(crew);
                assert_eq!(last.iter().map(|crew| crew.session.as_str()).collect::<Vec<_>>(), ["s#50"], "{later}");
            }
        }
        let two = vec![session("convoy-7#9", "coder", 42, "Retired"), session("convoy-8#3", "coder", 50, "Retired")];
        let mut named: Vec<String> = last(two.clone()).iter().map(Crew::address).collect();
        named.sort();
        assert_eq!(named, ["convoy-7#9/work/coder", "convoy-8#3/work/coder"]);
        assert!(named.iter().zip(&two).all(|(name, crew)| crew.is_named(name)), "each is named by what it is listed as");
    }

    // A crew is found by every form its address is written in, whole or down to
    // the convoy or project it is in, and by nothing that names another.
    #[test]
    fn a_crew_answers_to_each_form_of_its_address() {
        let crew = crew();
        assert_eq!(crew.address(), "my app/convoy-7#9/work/coder");
        let names = [
            "my app/convoy-7#9/work/coder",
            "my app/convoy-7#9/coder",
            "my app/convoy-7",
            "convoy-7/work/coder",
            "convoy-7#9/coder",
            "convoy-7#9",
            "coder",
            "project:my%20app/convoy:convoy-7%239/role:coder",
            "project:my%20app/convoy:convoy-7%239/vessel:work/role:coder",
            "host:h1/convoy:convoy-7%239/role:coder/session:s%2342",
        ];
        for name in names {
            assert!(crew.is_named(name), "{name}");
        }
        let others = [
            "",
            "convoy-7#8",
            "convoy-70",
            "convoy-7#9/reviewer",
            "convoy-7#9/review/coder",
            "other/convoy-7#9/work/coder",
            "project:my%20app/convoy:convoy-7%239/role:reviewer",
            "person:coder",
            "coder@my app",
        ];
        for name in others {
            assert!(!crew.is_named(name), "{name}");
        }
        let started = Crew { name: "brief".into(), ..crew.clone() };
        for name in ["brief", "brief@my app", "convoy-7#9@my app", "my app/brief/work/coder", "project:my%20app/convoy:brief/role:coder"] {
            assert!(started.is_named(name) && started.convoy_name().as_deref() == Some("brief@my app"), "{name}");
        }
        assert!(!started.is_named("brief@other") && !started.is_named("@my app"));
        let standing = Crew { convoy: "governor".into(), ..crew };
        assert!(standing.is_named("governor@my app") && !standing.is_named("governor@other"));
    }
}
