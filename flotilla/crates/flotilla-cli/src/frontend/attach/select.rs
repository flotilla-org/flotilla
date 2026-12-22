//! Selection: which one existing facet a reference names, read from the daemon's described tables.
//! A facet is one a terminal session's row offers, of whatever recipe; a convoy, vessel or role
//! only narrows which sessions are candidates.

use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

use binnacle_core::Key;
use binnacle_described::{DescribedSource, Opening, Wire};
use binnacle_format::Value;
use flotilla_address::{Address, BuiltinForges, Kind};
use flotilla_resources::{convoy::launch_of, convoy_address::RoleAddress, vessel_records::work_of, ConvoyPhase, CrewWorkPhase};
use serde::Serialize;

use super::tables::Tables;

/// One facet, as `--json` prints it: its address, its recipe, and its endpoint as the table
/// describes it, each field by the recipe's name for it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Facet {
    /// Its agent session's subject address, or `host:<home>/terminal:<name>` for a session no
    /// agent session holds.
    pub address: String,
    pub recipe: String,
    pub endpoint: BTreeMap<String, serde_json::Value>,
    /// The identity of its terminal_session row, which stays the facet's while its address
    /// changes, as when an agent session comes to hold the terminal.
    #[serde(skip)]
    terminal: Vec<u8>,
}

impl Facet {
    /// The endpoint's `field`, as text.
    pub fn field(&self, field: &str) -> Option<&str> {
        self.endpoint.get(field).and_then(serde_json::Value::as_str).filter(|value| !value.is_empty())
    }
}

/// A facet a selection matched, as a refusal lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Match {
    pub address: String,
    pub recipe: String,
    /// Why it cannot be opened now, when it cannot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Why a reference selects no one facet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum Refusal {
    /// Nothing matches it.
    Unmatched { reference: String },
    /// No match runs yet, and at least one is starting.
    Starting { reference: String, matches: Vec<Match> },
    /// The convoy it names enters at `role`, whose session does not run yet.
    EntryNotRunning { reference: String, convoy: String, role: String },
    /// Every match has ended.
    Ended { reference: String, matches: Vec<Match> },
    /// Several live matches, none the one its convoy enters at.
    Ambiguous { reference: String, matches: Vec<Match> },
    /// The convoy it names has ended, in this phase.
    ConvoyEnded { reference: String, convoy: String, phase: String, message: Option<String> },
    /// The convoy it named is gone.
    ConvoyDeleted { reference: String, convoy: String },
}

impl Refusal {
    /// Whether a later change to the tables could make the reference select one facet.
    pub fn may_resolve(&self) -> bool {
        matches!(self, Refusal::Unmatched { .. } | Refusal::Starting { .. } | Refusal::EntryNotRunning { .. } | Refusal::Ended { .. })
    }

    /// Whether the reference's session has yet to appear or start, rather than having ended.
    pub fn is_starting(&self) -> bool {
        matches!(self, Refusal::Unmatched { .. } | Refusal::Starting { .. } | Refusal::EntryNotRunning { .. })
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unmatched { reference } => write!(f, "no terminal session matches {reference}"),
            Refusal::Starting { reference, matches } => {
                write!(f, "no terminal session matching {reference} runs yet:")?;
                matches.iter().try_for_each(|found| write!(f, "\n  {}: {}", found.address, found.reason.as_deref().unwrap_or_default()))
            }
            Refusal::EntryNotRunning { convoy, role, .. } => {
                write!(f, "convoy {convoy} enters at its {role}, whose session does not run yet")
            }
            Refusal::Ended { reference, matches } => {
                write!(f, "every terminal session matching {reference} has ended:")?;
                matches.iter().try_for_each(|found| write!(f, "\n  {}: {}", found.address, found.reason.as_deref().unwrap_or_default()))
            }
            Refusal::Ambiguous { reference, matches } => {
                write!(f, "{reference} matches {} terminal sessions; name one:", matches.len())?;
                matches.iter().try_for_each(|found| write!(f, "\n  {}", found.address))
            }
            Refusal::ConvoyEnded { convoy, phase, message, .. } => {
                write!(f, "convoy {convoy} has ended: {phase}")?;
                message.iter().try_for_each(|message| write!(f, ": {message}"))
            }
            Refusal::ConvoyDeleted { convoy, .. } => write!(f, "convoy {convoy} was deleted"),
        }
    }
}

/// What a reference names: an address, a facet or one of the places it lies under; or a plain
/// name of a session, a convoy, `convoy/role`, `convoy/vessel/role` or a role.
#[derive(Clone, Debug)]
enum Named {
    Address(Address),
    Plain(Vec<String>),
}

impl Named {
    /// `role@project` is the standing convoy `project:<project>/convoy:<role>`, as everywhere in
    /// the CLI; an address or lenient short form resolves to its address; anything else is plain.
    fn parse(reference: &str) -> Result<Named, String> {
        if reference.contains('@') && !reference.contains(':') {
            let role = RoleAddress::from_str(reference)?;
            let convoy = Address::project(&role.project).and_then(|project| project.child(Kind::Convoy, &role.role));
            return convoy.map(Named::Address).map_err(|error| format!("{reference}: {error}"));
        }
        match flotilla_address::resolve(reference, &BuiltinForges) {
            Ok(address) => Ok(Named::Address(address)),
            Err(error) if reference.contains(':') => Err(format!("{reference}: {error}")),
            Err(_) => Ok(Named::Plain(reference.split('/').map(str::to_owned).collect())),
        }
    }
}

/// A convoy row.
#[derive(Clone, Debug)]
struct Convoy {
    record: String,
    /// Its subject address, and its record's.
    places: Vec<Address>,
    phase: Option<ConvoyPhase>,
    phase_text: String,
    message: Option<String>,
    /// The vessel and role it enters at: its frozen workflow's first vessel's first crew member.
    entry: Option<(String, String)>,
    /// Whether its entry is an agent whose crew has yet to finish its work.
    entry_due: bool,
}

impl Convoy {
    fn read(convoys: &DescribedSource, row: Key) -> Option<Convoy> {
        let record = text(convoys, row, "metadata.name")?;
        let mut places: Vec<Address> = convoys.row_subject(row).and_then(|subject| subject.parse().ok()).into_iter().collect();
        places.extend(Address::convoy(&record).ok());
        let status = nested(convoys, row, "status");
        let entry = status.as_ref().and_then(|status| {
            let vessel = status.pointer("/workflow_snapshot/vessels/0")?;
            Some((vessel.get("name")?.as_str()?.to_owned(), vessel.pointer("/crew/0/role")?.as_str()?.to_owned()))
        });
        // Only an agent's work is tracked to its end: a tool entry is never held out for.
        let agent_entry = status
            .as_ref()
            .and_then(|status| status.pointer("/workflow_snapshot/vessels/0/crew/0"))
            .is_some_and(|crew| crew.get("command").is_none());
        let entry_due = agent_entry
            && entry.as_ref().is_some_and(|(vessel, role)| {
                let crew = status.as_ref().and_then(|status| status.pointer(&format!("/crew_work/{vessel}/{role}/phase")));
                let phase = crew.and_then(|phase| serde_json::from_value::<CrewWorkPhase>(phase.clone()).ok());
                !phase.is_some_and(CrewWorkPhase::is_terminal)
            });
        let phase_text = text(convoys, row, "status.phase").unwrap_or_default();
        Some(Convoy {
            entry_due,
            phase: serde_json::from_value(serde_json::Value::String(phase_text.clone())).ok(),
            phase_text,
            message: status.as_ref().and_then(|status| status.get("message")?.as_str().map(str::to_owned)),
            entry,
            places,
            record,
        })
    }

    fn ended(&self) -> bool {
        self.phase.is_some_and(ConvoyPhase::is_terminal)
    }
}

/// A terminal session's facet with what selects it.
#[derive(Clone, Debug)]
struct Candidate {
    facet: Facet,
    reachable: bool,
    reason: Option<String>,
    /// Whether it is not reachable yet: requested, or realised before its endpoint is observed.
    starting: bool,
    /// The names of its session: its record's, the launch it is of, its agent session's.
    names: Vec<String>,
    /// Whether an agent session holds it, and so names it.
    held: bool,
    role: String,
    vessel: Option<String>,
    convoy: Option<Convoy>,
}

impl Candidate {
    fn read(tables: &Tables, row: Key, convoys: &[Convoy]) -> Vec<Candidate> {
        let terminals = tables.terminals();
        let Some(name) = text(terminals, row, "resource.name") else { return Vec::new() };
        let convoy = terminals
            .row_parent(row)
            .and_then(|parent| parent.values.first()?.as_str().map(str::to_owned))
            .and_then(|record| convoys.iter().find(|convoy| convoy.record == record).cloned());
        // The work its vessel serves, as the convoy's workflow names it.
        let work = text(terminals, row, "vessel").map(|vessel| match &convoy {
            Some(convoy) => work_of(&convoy.record, launch_of(&vessel)).to_owned(),
            None => vessel,
        });
        let mut candidates = Vec::new();
        for offered in terminals.row_facets(row) {
            let Opening::Endpoint(fields) = &offered.opening else { continue };
            let endpoint: BTreeMap<String, serde_json::Value> =
                fields.iter().map(|(field, value)| ((*field).to_owned(), value.to_json())).collect();
            let agent = offered.of.as_ref().and_then(|of| {
                let key = tables.agents().row_key(&of.values.iter().map(|value| (*value).clone()).collect::<Vec<Wire>>())?;
                Some((tables.agents().row_subject(key)?.to_owned(), of.values.get(1)?.as_str()?.to_owned()))
            });
            let home = endpoint
                .get("host")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| text(terminals, row, "resource.home"));
            let address = match &agent {
                Some((address, _)) => address.clone(),
                None => {
                    match home.as_deref().map(|home| Address::root(Kind::Host, home).and_then(|host| host.child(Kind::Terminal, &name))) {
                        Some(Ok(address)) => address.to_string(),
                        _ => continue,
                    }
                }
            };
            let mut names = vec![name.clone()];
            names.extend(text(terminals, row, "launch_of"));
            let held = agent.is_some();
            names.extend(agent.map(|(_, session)| session));
            candidates.push(Candidate {
                facet: Facet {
                    address,
                    recipe: offered.facet.recipe.clone(),
                    endpoint,
                    terminal: terminals.row_identity(row).unwrap_or_default().to_vec(),
                },
                reachable: offered.reachable,
                starting: !offered.reachable && matches!(text(terminals, row, "state").as_deref(), Some("Requested" | "Realised")),
                reason: offered.reason.map(str::to_owned),
                names,
                held,
                role: text(terminals, row, "role").unwrap_or_default(),
                vessel: work.clone(),
                convoy: convoy.clone(),
            });
        }
        candidates
    }

    /// The places it lies under: its own address, and its convoy's, vessel's and role's.
    fn places(&self) -> Vec<Address> {
        let mut places: Vec<Address> = self.facet.address.parse().ok().into_iter().collect();
        for convoy in self.convoy.iter().flat_map(|convoy| &convoy.places) {
            places.push(convoy.clone());
            places.extend(self.vessel.as_ref().and_then(|vessel| convoy.child(Kind::Vessel, vessel).ok()));
            places.extend((!self.role.is_empty()).then(|| convoy.child(Kind::Role, &self.role).ok()).flatten());
        }
        places
    }

    fn matches(&self, named: &Named) -> bool {
        match named {
            Named::Address(address) => self.places().iter().any(|place| place.is_under(address)),
            Named::Plain(parts) => {
                let convoy = self.convoy.as_ref().map(|convoy| &convoy.record);
                match parts.as_slice() {
                    [one] => self.names.contains(one) || convoy == Some(one) || self.role == *one,
                    [convoy_name, role] => convoy == Some(convoy_name) && self.role == *role,
                    [convoy_name, vessel, role] => {
                        convoy == Some(convoy_name) && self.vessel.as_ref() == Some(vessel) && self.role == *role
                    }
                    _ => false,
                }
            }
        }
    }

    fn is_entry(&self) -> bool {
        let entry = self.convoy.as_ref().and_then(|convoy| convoy.entry.as_ref());
        entry.is_some_and(|(vessel, role)| self.vessel.as_ref() == Some(vessel) && self.role == *role)
    }

    fn listed(&self) -> Match {
        let reason = (!self.reachable).then(|| self.reason.clone().unwrap_or_else(|| "it is not running".to_owned()));
        Match { address: self.facet.address.clone(), recipe: self.facet.recipe.clone(), reason }
    }
}

/// A reference, and the convoys it has been seen to name, so one that goes is told apart from
/// one never there.
#[derive(Clone, Debug)]
pub struct Selection {
    reference: String,
    named: Named,
    seen: BTreeSet<String>,
}

impl Selection {
    pub fn new(reference: &str) -> Result<Selection, String> {
        Ok(Selection { reference: reference.to_owned(), named: Named::parse(reference)?, seen: BTreeSet::new() })
    }

    /// The one facet the reference selects in `tables` now: its one live match, or among several
    /// live matches in one convoy, the one at that convoy's entry. A convoy the reference names
    /// that has ended or gone, with nothing live, refuses for good.
    pub fn select(&mut self, tables: &Tables) -> Result<Facet, Refusal> {
        let convoys = convoys(tables);
        let candidates = candidates(tables, &convoys);
        let mut matched: Vec<&Candidate> = candidates.iter().filter(|candidate| candidate.matches(&self.named)).collect();
        let named: Vec<&Convoy> =
            convoys.iter().filter(|convoy| self.seen.contains(&convoy.record) || self.names(convoy, &matched)).collect();
        self.seen.extend(named.iter().map(|convoy| convoy.record.clone()));
        let reference = self.reference.clone();
        // A reference to one whole running convoy selects the session it enters at, whichever of
        // its sessions started first: until that one runs, it selects none. Once its entry's crew
        // has finished, it selects among the rest.
        let whole: Vec<&Convoy> = convoys.iter().filter(|convoy| self.is(convoy)).collect();
        if let [convoy] = whole.as_slice() {
            if let Some((_, role)) = convoy.entry.as_ref().filter(|_| convoy.entry_due && !convoy.ended()) {
                let entry: Vec<&Candidate> = matched.iter().copied().filter(|candidate| candidate.is_entry()).collect();
                if !entry.iter().any(|candidate| candidate.reachable) {
                    return Err(Refusal::EntryNotRunning { reference, convoy: convoy.record.clone(), role: role.clone() });
                }
                matched = entry;
            }
        }
        let live: Vec<&Candidate> = matched.iter().copied().filter(|candidate| candidate.reachable).collect();
        match live.as_slice() {
            [one] => return Ok(one.facet.clone()),
            [] => {}
            several => {
                let convoy = several[0].convoy.as_ref().map(|convoy| &convoy.record);
                let one_convoy =
                    convoy.is_some() && several.iter().all(|candidate| candidate.convoy.as_ref().map(|convoy| &convoy.record) == convoy);
                let entries: Vec<&&Candidate> = several.iter().filter(|candidate| candidate.is_entry()).collect();
                if let (true, [entry]) = (one_convoy, entries.as_slice()) {
                    return Ok(entry.facet.clone());
                }
                let mut matches: Vec<Match> = several.iter().map(|candidate| candidate.listed()).collect();
                matches.sort_by(|a, b| a.address.cmp(&b.address));
                return Err(Refusal::Ambiguous { reference, matches });
            }
        }
        if named.iter().all(|convoy| convoy.ended()) {
            if let Some(gone) = self.seen.iter().find(|record| !convoys.iter().any(|convoy| &convoy.record == *record)) {
                return Err(Refusal::ConvoyDeleted { reference, convoy: gone.clone() });
            }
            if let Some(ended) = named.first() {
                return Err(Refusal::ConvoyEnded {
                    reference,
                    convoy: ended.record.clone(),
                    phase: ended.phase_text.clone(),
                    message: ended.message.clone(),
                });
            }
        }
        if matched.is_empty() {
            return Err(Refusal::Unmatched { reference });
        }
        let matches = matched.iter().map(|candidate| candidate.listed()).collect();
        if matched.iter().any(|candidate| candidate.starting) {
            return Err(Refusal::Starting { reference, matches });
        }
        Err(Refusal::Ended { reference, matches })
    }

    /// Whether the reference is `convoy` itself: one of its addresses, or its record's name.
    fn is(&self, convoy: &Convoy) -> bool {
        match &self.named {
            Named::Address(address) => convoy.places.iter().any(|place| place == address),
            Named::Plain(parts) => matches!(parts.as_slice(), [one] if *one == convoy.record),
        }
    }

    /// Whether the reference names `convoy`: it, or a place in it, or a facet in it it matched.
    fn names(&self, convoy: &Convoy, matched: &[&Candidate]) -> bool {
        let direct = match &self.named {
            Named::Address(address) => convoy.places.iter().any(|place| place.is_under(address) || address.is_under(place)),
            Named::Plain(parts) => parts.first() == Some(&convoy.record),
        };
        direct || matched.iter().any(|candidate| candidate.convoy.as_ref().is_some_and(|of| of.record == convoy.record))
    }
}

/// Why `facet` is not open now in `tables`, or none while it is. An agent session's row can land
/// after its terminal's, so the facet takes the session's address once the tables have it.
pub fn ended(tables: &Tables, facet: &mut Facet) -> Option<String> {
    let convoys = convoys(tables);
    let candidates = candidates(tables, &convoys);
    let current = candidates.iter().find(|candidate| candidate.facet.terminal == facet.terminal && candidate.facet.recipe == facet.recipe);
    if let Some(candidate) = current.filter(|candidate| candidate.held) {
        facet.address.clone_from(&candidate.facet.address);
    }
    match current {
        None => Some(format!("{} ended: its terminal session is gone", facet.address)),
        Some(candidate) if !candidate.reachable => {
            Some(format!("{} ended: {}", facet.address, candidate.listed().reason.unwrap_or_default()))
        }
        Some(_) => None,
    }
}

fn convoys(tables: &Tables) -> Vec<Convoy> {
    tables.convoys().row_keys().iter().filter_map(|&row| Convoy::read(tables.convoys(), row)).collect()
}

fn candidates(tables: &Tables, convoys: &[Convoy]) -> Vec<Candidate> {
    tables.terminals().row_keys().iter().flat_map(|&row| Candidate::read(tables, row, convoys)).collect()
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

/// `field` of `row`, a nested document.
fn nested(source: &DescribedSource, row: Key, field: &str) -> Option<serde_json::Value> {
    match source.cell(row, source.column_key(field)?)? {
        Value::Nested(value) => Some(value.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        super::tables::{Tables, AGENTS, CONVOYS, TERMINALS},
        *,
    };

    /// The tables of a home whose terminal `t` runs, with no agent session's row yet: the columns
    /// selection reads, related as the daemon's schemas relate them.
    fn tables() -> Tables {
        let columns = |names: &[&str]| names.iter().map(|name| json!({"name": name, "type": "string"})).collect::<Vec<_>>();
        let mut tables = Tables::fed();
        let terminals = json!({
            "fields": columns(&["resource.home", "resource.name", "agent_session", "role", "state", "openable", "session"]),
            "primaryKey": ["resource.home", "resource.name"],
            "foreignKeys": [{
                "fields": ["resource.home", "agent_session"],
                "reference": {"resource": AGENTS, "fields": ["resource.home", "resource.name"]},
                "relation": "facet-of",
            }],
            "facets": [{
                "recipe": "cleat-session",
                "endpoint": {"session": "session", "host": "resource.home"},
                "state": "openable",
                "reachable": ["Realised"],
                "reason": "openable",
            }],
        });
        let agents = json!({
            "fields": columns(&["resource.home", "resource.name", "address"]),
            "primaryKey": ["resource.home", "resource.name"],
            "subject": {"kind": "agent_session", "field": "address"},
        });
        let convoys = json!({"fields": columns(&["metadata.name"]), "primaryKey": ["metadata.name"]});
        for (table, schema) in [(TERMINALS, terminals), (AGENTS, agents), (CONVOYS, convoys)] {
            tables.receive(table, json!({"type": "table", "schema": schema}));
        }
        terminal(&mut tables, "Realised");
        tables
    }

    fn terminal(tables: &mut Tables, state: &str) {
        let row = json!({
            "resource.home": "kiwi", "resource.name": "t", "agent_session": "s", "role": "coder",
            "state": state, "openable": state, "session": "cleat-7",
        });
        tables.receive(TERMINALS, json!({"type": "rows", "rows": [row]}));
    }

    // A terminal's row can land before its agent session's, on another watch. A facet selected
    // between the two ends under the session's address, not the terminal's it was selected by, and
    // keeps it should the session's row go first (#5171).
    #[test]
    fn a_facet_selected_before_its_agent_session_lands_ends_under_the_sessions_address() {
        let session = "host:kiwi/convoy:c/role:coder/session:s";
        let mut tables = tables();
        let mut facet = Selection::new("coder").expect("a reference").select(&tables).expect("one facet");
        assert_eq!(facet.address, "host:kiwi/terminal:t");
        assert_eq!(ended(&tables, &mut facet), None);

        let row = json!({"resource.home": "kiwi", "resource.name": "s", "address": session});
        tables.receive(AGENTS, json!({"type": "rows", "rows": [row]}));
        assert_eq!(ended(&tables, &mut facet), None);

        tables.receive(AGENTS, json!({"type": "delete", "key": ["kiwi", "s"]}));
        terminal(&mut tables, "Lost");
        assert_eq!(ended(&tables, &mut facet), Some(format!("{session} ended: Lost")));
    }
}
