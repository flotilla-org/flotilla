//! Selection: which one existing facet a reference names, read from the daemon's described tables.
//! A facet is a terminal session's `cleat-session` facet; a convoy, vessel or role only narrows
//! which sessions are candidates.

use std::path::Path;

use binnacle_core::Key;
use binnacle_described::{decode_json_line, DescribedSource, Opening, Scope, Wire};
use binnacle_format::Value;
use flotilla_protocol::result_set::CleatEndpoint;
use serde::Serialize;

/// The recipe of the facet attach views.
pub const CLEAT_SESSION: &str = "cleat-session";
const TERMINALS: &str = "terminal_session";
const AGENTS: &str = "agent_session";
const CONVOYS: &str = "convoys";
const NAMESPACE: &str = "flotilla";

/// One terminal facet: where it is published and the session it opens there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Facet {
    /// Its address: its agent session's subject address, or `<home>/<name>` for a session no
    /// agent session holds.
    pub address: String,
    /// The home whose record it is, and the record's name.
    pub home: String,
    pub name: String,
    /// The cleat session it opens.
    pub session: String,
    /// The Tender scope of its Cleat daemon's publication, for a session in a vessel. A session
    /// in no vessel is published under its host's instance scope, which no record holds.
    pub scope: Option<String>,
    /// The name of its Cleat daemon's publication.
    pub publication: String,
}

/// A terminal session's facet with what selects it.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub facet: Facet,
    /// Whether it can be opened now, and why not when it cannot.
    pub reachable: bool,
    pub reason: Option<String>,
    names: Vec<String>,
    role: String,
    vessel: Option<String>,
    convoy: Option<String>,
    convoy_address: Option<String>,
    project: Option<String>,
}

/// Why a reference selects no one facet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing matches it.
    Unmatched(String),
    /// Every match has ended: each one's address and why.
    Ended(String, Vec<(String, String)>),
    /// Several live matches, none a clear winner: their addresses.
    Ambiguous(String, Vec<String>),
}

impl Refusal {
    /// Whether a later change to the tables could make the reference select one facet.
    pub fn may_resolve(&self) -> bool {
        !matches!(self, Refusal::Ambiguous(..))
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unmatched(reference) => write!(f, "no terminal session matches {reference}"),
            Refusal::Ended(reference, ended) => {
                write!(f, "every terminal session matching {reference} has ended:")?;
                ended.iter().try_for_each(|(address, reason)| write!(f, "\n  {address}: {reason}"))
            }
            Refusal::Ambiguous(reference, live) => {
                write!(f, "{reference} matches {} terminal sessions; name one:", live.len())?;
                live.iter().try_for_each(|address| write!(f, "\n  {address}"))
            }
        }
    }
}

/// The described tables selection reads.
pub struct Tables {
    terminals: DescribedSource,
    agents: DescribedSource,
    convoys: DescribedSource,
}

impl Tables {
    /// Reads them from the daemon on `socket`.
    pub async fn read(socket: &Path) -> Result<Tables, String> {
        Ok(Tables {
            terminals: described(socket, TERMINALS).await?,
            agents: described(socket, AGENTS).await?,
            convoys: described(socket, CONVOYS).await?,
        })
    }

    /// Every terminal session's facet.
    pub fn candidates(&self) -> Vec<Candidate> {
        self.terminals.row_keys().iter().filter_map(|&row| self.candidate(row)).collect()
    }

    fn candidate(&self, row: Key) -> Option<Candidate> {
        let terminals = &self.terminals;
        let facet = terminals.row_facets(row).into_iter().find(|facet| facet.facet.recipe == CLEAT_SESSION)?;
        let Opening::Endpoint(fields) = &facet.opening else { return None };
        let field = |name: &str| fields.get(name).and_then(|value| value.as_str()).filter(|value| !value.is_empty()).map(str::to_owned);
        let home = field("host").or_else(|| text(terminals, row, "resource.home"))?;
        let name = text(terminals, row, "resource.name")?;
        let agent = facet.of.as_ref().and_then(|of| {
            let key = self.agents.row_key(&of.values.iter().map(|value| (*value).clone()).collect::<Vec<Wire>>())?;
            Some((self.agents.row_subject(key)?.to_owned(), of.values.get(1)?.as_str()?.to_owned()))
        });
        let convoy = terminals.row_parent(row).and_then(|parent| parent.values.first()?.as_str().map(str::to_owned));
        let convoy_row = convoy.as_ref().and_then(|convoy| self.convoys.row_key(&[Wire::Text(convoy.clone())]));
        let publication = field("name").or_else(|| {
            let daemon = field("daemon")?;
            Some(CleatEndpoint { runtime_root: String::new(), daemon, session: String::new() }.home_publication_name(&home))
        });
        let mut names = vec![name.clone(), format!("{home}/{name}")];
        names.extend(text(terminals, row, "launch_of"));
        names.extend(agent.as_ref().map(|(_, session)| session.clone()));
        Some(Candidate {
            facet: Facet {
                address: agent.as_ref().map_or_else(|| format!("{home}/{name}"), |(address, _)| address.clone()),
                session: field("session").unwrap_or_default(),
                scope: field("scope"),
                publication: publication.unwrap_or_default(),
                home,
                name,
            },
            reachable: facet.reachable,
            reason: facet.reason.map(str::to_owned),
            names,
            role: text(terminals, row, "role").unwrap_or_default(),
            vessel: text(terminals, row, "vessel"),
            convoy_address: convoy_row.and_then(|key| self.convoys.row_subject(key)).map(str::to_owned),
            project: convoy_row.and_then(|key| text(&self.convoys, key, "spec.project_ref")),
            convoy,
        })
    }
}

impl Candidate {
    /// Whether `reference` names this facet or narrows to it: an address of it, its role, its
    /// convoy or a project holding it; a name of its session; or its convoy's name, `convoy/role`,
    /// `convoy/vessel/role`, `role@project` or its role.
    pub fn matches(&self, reference: &str) -> bool {
        if reference.contains(':') {
            let session = self.facet.address.as_str();
            let role = session.rsplit_once("/session:").map(|(role, _)| role);
            let convoy = self.convoy_address.as_deref();
            let vessel = convoy.zip(self.vessel.as_deref()).map(|(convoy, vessel)| format!("{convoy}/vessel:{vessel}"));
            let under = |address: &str| reference == address || address.starts_with(&format!("{reference}/"));
            return under(session) || role.is_some_and(under) || convoy.is_some_and(under) || vessel.as_deref().is_some_and(under);
        }
        if self.names.iter().any(|name| name == reference) {
            return true;
        }
        let role = self.role.as_str();
        let mut forms = vec![role.to_owned()];
        let shown = self.convoy_address.as_deref().and_then(convoy_named);
        for convoy in self.convoy.iter().chain(shown.as_ref()) {
            forms.push(convoy.clone());
            forms.push(format!("{convoy}/{role}"));
            forms.extend(self.vessel.as_ref().map(|vessel| format!("{convoy}/{vessel}/{role}")));
            forms.extend(self.project.as_ref().map(|project| format!("{convoy}@{project}")));
        }
        forms.extend(self.project.as_ref().map(|project| format!("{role}@{project}")));
        forms.iter().any(|form| form == reference)
    }
}

/// The convoy name a convoy address ends with, as a person names it.
fn convoy_named(address: &str) -> Option<String> {
    let encoded = address.rsplit('/').find_map(|segment| segment.strip_prefix("convoy:"))?;
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        let hex = (byte == b'%').then(|| bytes.clone().take(2).collect::<Vec<u8>>());
        match hex.and_then(|hex| u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()) {
            Some(value) => {
                decoded.push(value);
                bytes.nth(1);
            }
            None => decoded.push(byte),
        }
    }
    String::from_utf8(decoded).ok()
}

/// The one facet `reference` selects among `candidates`: the one live match.
pub fn choose(candidates: &[Candidate], reference: &str) -> Result<Facet, Refusal> {
    let matched: Vec<&Candidate> = candidates.iter().filter(|candidate| candidate.matches(reference)).collect();
    let live: Vec<&Candidate> = matched.iter().copied().filter(|candidate| candidate.reachable).collect();
    match live.as_slice() {
        [one] => Ok(one.facet.clone()),
        [] if matched.is_empty() => Err(Refusal::Unmatched(reference.to_owned())),
        [] => Err(Refusal::Ended(
            reference.to_owned(),
            matched.iter().map(|candidate| (candidate.facet.address.clone(), ended_reason(candidate))).collect(),
        )),
        several => {
            let mut addresses: Vec<String> = several.iter().map(|candidate| candidate.facet.address.clone()).collect();
            addresses.sort();
            Err(Refusal::Ambiguous(reference.to_owned(), addresses))
        }
    }
}

/// Why the facet `facet` is not open now among `candidates`, or none while it is.
pub fn ended(candidates: &[Candidate], facet: &Facet) -> Option<String> {
    match candidates.iter().find(|candidate| candidate.facet.home == facet.home && candidate.facet.name == facet.name) {
        None => Some(format!("{} ended: its terminal session is gone", facet.address)),
        Some(candidate) if !candidate.reachable => Some(format!("{} ended: {}", facet.address, ended_reason(candidate))),
        Some(_) => None,
    }
}

fn ended_reason(candidate: &Candidate) -> String {
    candidate.reason.clone().unwrap_or_else(|| "it is not running".to_owned())
}

/// `field` of `row`, as text.
fn text(source: &DescribedSource, row: Key, field: &str) -> Option<String> {
    let value = match source.cell(row, source.column_key(field)?)? {
        Value::Text(text) => text.clone(),
        Value::Category { value, .. } => value.clone(),
        _ => return None,
    };
    (!value.is_empty()).then_some(value)
}

/// The table `table`'s rows now, read once.
async fn described(socket: &Path, table: &str) -> Result<DescribedSource, String> {
    let mut source = DescribedSource::new(table, Scope::new(NAMESPACE));
    source.poll_request();
    let body = super::stream::get(socket, &format!("/tables/{table}/rows?limit=10000")).await?.bytes().await;
    let body = body.map_err(|error| format!("read the {table} table: {error}"))?;
    for line in body.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        source.receive(decode_json_line(line).map_err(|error| format!("the {table} table: {error}"))?);
        while source.poll_request().is_some() {}
    }
    Ok(source)
}
