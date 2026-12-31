//! The engine's Convoys, as the code that names a crew by `(vessel, role)` and a promise by its id
//! reaches them (#3587 layer 6).
//!
//! The engine Convoy decides (owner ruling, 2026-10-22, layer 6 question 1): crew verbs and
//! observers write it through [`EngineConvoys`] and return its refusals. The implementation owns
//! the mapping onto seats and labels. What a home observes of its convoys it [`note`]s.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use super::promises::{PromiseOperation, Promises};
use crate::{
    account_access::PendingBinding,
    convoy_notes::NotePatch,
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyNotes, ConvoyRecord},
};

/// Who makes a promise write, which the engine's authority rules read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// The owning crew, through its own verb: the owner seat.
    Crew,
    /// An observer recording what it saw: the kind's evidence, or branch
    /// discovery on the owner's behalf.
    Observer,
    /// An operator's attributed verdict.
    Operator { principal: String },
}

/// Which seats an operator's verdict covers: one crew, or every crew of a
/// vessel (the old `convoy … work … complete --force`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictScope {
    pub vessel: String,
    pub role: Option<String>,
}

/// What a landing's settlement read before it chose to deliver: each home's log sequence before
/// the first read, and the records and inboxes read after it. Delivery is written only if none of
/// them has been written since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettlementEvidence {
    /// Each home's log sequence before the reads ([`EngineConvoys::position`]).
    pub read_from: BTreeMap<String, u64>,
    /// The held checkouts' launches, whose readings and inspections were judged.
    pub checkouts: BTreeSet<String>,
    /// The change requests' record names.
    pub change_requests: BTreeSet<String>,
    /// The crews' inboxes.
    pub inboxes: BTreeSet<String>,
    /// The messages in them that no completion claim covers.
    pub uncovered: BTreeSet<String>,
}

impl SettlementEvidence {
    /// Evidence read after `position`, with nothing read yet.
    pub fn after(position: BTreeMap<String, u64>) -> Self {
        Self { read_from: position, ..Self::default() }
    }
}

/// What [`EngineConvoys::deliver`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// The convoy is delivered.
    Delivered,
    /// Nothing was written: no completion claim covers these messages.
    Uncovered(BTreeSet<String>),
    /// Nothing was written: what settlement read was written after it read it, as this says.
    Moved(String),
}

/// Why a standing convoy's crew was relaunched in place (#4957).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaunchCause {
    /// `flotilla convoy roll` applied a changed configuration, or started a failed crew
    /// again.
    Roll,
    /// Its current launch failed, and its backoff passed.
    Failure,
    /// A person resumed a role held at its failure limit by acknowledging its hold.
    Resume,
}

impl RelaunchCause {
    /// How `convoy explain` names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Roll => "roll",
            Self::Failure => "failure",
            Self::Resume => "relaunch",
        }
    }
}

/// One relaunch of a standing convoy's crew, as its log records it (#4957).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewRelaunch {
    pub at: chrono::DateTime<chrono::Utc>,
    pub cause: RelaunchCause,
    /// What changed for a roll, and the failure it started the crew again after; the failure for a
    /// failure's.
    pub reason: String,
    /// The crew launches it started: `<work>#<n>`.
    pub launches: Vec<String>,
}

/// The disposition a convoy ended by a person or by its own crew is delivered with (#4958).
pub const ENDED_DISPOSITION: &str = "ended";

/// Who ends a convoy as delivered (#4958), which decides the promises the end may retract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvoyEnder {
    /// An operator, or a supervisor acting with an operator's authority: every open promise is
    /// retracted.
    Operator { principal: String },
    /// The convoy's own crew member, by its vessel and role: only the promises its seat may
    /// retract as their owner.
    Crew { vessel: String, role: String },
}

/// A standing role's convoy to open before its crew starts (#5633).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStanding {
    pub project: String,
    pub declared: crate::DeclaredRole,
}

/// The engine-first Convoy writer, in the old shape.
#[async_trait]
pub trait EngineConvoys: Send + Sync {
    /// Whether this home holds this convoy.
    fn holds(&self, convoy: &ConvoyRecord) -> bool;

    /// Reserves the next launch number of `launch_of` at this home and returns the launch's name
    /// (`<launch_of>#<n>`), so admission keys what it writes by the launch before creating it.
    async fn reserve(&self, launch_of: &str) -> Result<String, String>;

    /// Admits `convoy`, named by a launch [`EngineConvoys::reserve`] returned, as admission froze
    /// it, its promises the ones it declares. The account `bindings` admission chose
    /// for its requesters open in the launch's own write (#5052), so no reader sees the launch
    /// without them; a requester already holding an open binding refuses the launch. The
    /// machine's refusal is the `Err`.
    async fn admit_reserved(&self, convoy: &ConvoyRecord, bindings: &[PendingBinding]) -> Result<(), String>;

    /// One promise operation by `(vessel, role)`'s seat, as the old patch
    /// would have carried it. Refusals come back as `Err`.
    async fn promise(
        &self,
        convoy: &ConvoyRecord,
        vessel: &str,
        role: &str,
        operation: &PromiseOperation,
        actor: Actor,
    ) -> Result<(), String>;

    /// Handoff from crew `from` to crew `to`, each `(vessel, role)`: the open promises of `from`
    /// named by their ids in `promises` move to `to`, and no other. A named promise that is not
    /// `from`'s, or not open, refuses the whole reassignment.
    async fn reassign(&self, convoy: &ConvoyRecord, from: (&str, &str), to: (&str, &str), promises: &[String]) -> Result<(), String>;

    /// An operator keeps every open promise in `scope` by verdict, with a
    /// reason; returns the labels kept.
    async fn keep_by_verdict(
        &self,
        convoy: &ConvoyRecord,
        scope: &VerdictScope,
        principal: &str,
        reason: &str,
    ) -> Result<Vec<String>, String>;

    /// An operator keeps or retracts one promise by its label, with a reason.
    async fn verdict(&self, convoy: &ConvoyRecord, label: &str, keep: bool, principal: &str, reason: &str) -> Result<(), String>;

    /// Each home's log sequence now: a settlement reads its evidence after it, so the delivery it
    /// chooses can be refused if any of it is written in between.
    fn position(&self) -> Result<BTreeMap<String, u64>, String>;

    /// Landing's delivery as `disposition`, the exit-table entry settlement chose (claim, merged,
    /// closed-unmerged or a workflow's declared name), on what settlement read: refused while
    /// anything is open, and not written if any of `evidence` was written after it was read.
    async fn deliver(&self, convoy: &ConvoyRecord, disposition: &str, evidence: &SettlementEvidence) -> Result<Delivery, String>;

    /// The disposition the engine delivered `convoy` with, once it has: the convoy's outcome is
    /// decided, and nothing the old path observes afterwards (a work failing as its vessels find
    /// the convoy ended) changes it. `None` while it is open, or not held here.
    fn delivered(&self, convoy: &ConvoyRecord) -> Option<String>;

    /// An operator's abandonment, with a reason. A convoy that has already ended refuses, saying how
    /// it ended.
    async fn abandon(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String>;

    /// Ends `convoy` as delivered, with disposition [`ENDED_DISPOSITION`] (#4958): an operator's
    /// end retracts every promise still open, with `reason`, and retires the duties holding
    /// delivery; a crew's end retracts only what its own seat may retract, and refuses, naming
    /// them, while anything else is open. A convoy already delivered is left as it is; an
    /// abandoned one refuses.
    async fn end_delivered(&self, convoy: &ConvoyRecord, ender: &ConvoyEnder, reason: &str) -> Result<(), String>;

    /// A reap: `convoy` is abandoned if it is open, and retired in this call when nothing holds
    /// it, so a read after the reap does not list it. One still held retires as its holds release;
    /// what still holds it is returned, empty once it retired.
    async fn delete(&self, convoy: &ConvoyRecord, principal: &str) -> Result<BTreeSet<String>, String>;

    /// Ends `convoy` as failed, as `principal` judged its work, with a reason. An ended convoy is
    /// left as it is.
    async fn fail(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String>;

    /// `(vessel, role)`'s seat failed, as `principal` ruled, with a reason.
    async fn fail_seat(&self, convoy: &ConvoyRecord, vessel: &str, role: &str, principal: &str, reason: &str) -> Result<(), String>;

    /// Links `subject`, as `source` found it, on behalf of `principal`; a subject linked now is
    /// left as it is.
    async fn link(
        &self,
        convoy: &ConvoyRecord,
        subject: &flotilla_protocol::Subject,
        source: super::SubjectDiscoverySource,
        principal: &str,
    ) -> Result<(), String>;

    /// Unlinks `subject` on behalf of `principal`; a subject not linked now is left as it is.
    async fn unlink(&self, convoy: &ConvoyRecord, subject: &flotilla_protocol::Subject, principal: &str) -> Result<(), String>;

    /// Renames the convoy in place, on behalf of `principal` (#4959): `title` is its new title,
    /// and an empty one removes it. Its name and address never change. A rename to the title it
    /// has changes nothing.
    async fn rename(&self, convoy: &ConvoyRecord, title: &str, principal: &str) -> Result<(), String>;

    /// `convoy`'s promises with what its log records beyond its record: each submission's time, the
    /// verdict that settled it and a retraction's reason (run 3 F7); `None` when its home's engine
    /// does not hold it. It reads the convoy's log entries, so it serves keyed reads of one convoy
    /// (explain), never listings. An engine that keeps no log gives the record's.
    fn recorded_promises(&self, convoy: &ConvoyRecord) -> Result<Option<Promises>, String> {
        Ok(Some(convoy.promises.clone()))
    }

    /// Relaunches standing convoy `convoy`'s crew in place (#4957): each live seat of `works` (its
    /// vessels' names) counts one more launch, its verdict cleared, and the vessel requester
    /// replaces the works' vessel launches. A roll passes `configured`, the convoy as admission
    /// froze it again under its own name: its workflow, kinds and admission replace the convoy's,
    /// its new seats are added fresh and the seats it no longer names retire, and the works it
    /// continues relaunch. The account `bindings` admission chose open in the relaunch's own
    /// write (#5052); a requester already holding an open binding keeps it. Returns each
    /// relaunched work's crew launch now (`<work>#<n>`).
    async fn relaunch(
        &self,
        convoy: &ConvoyRecord,
        works: &[String],
        cause: RelaunchCause,
        reason: &str,
        configured: Option<&ConvoyRecord>,
        bindings: &[PendingBinding],
    ) -> Result<Vec<String>, String> {
        let _ = (works, cause, reason, configured, bindings);
        Err(format!("convoy `{}`: this engine relaunches no crew in place", convoy.name))
    }

    /// Opens a standing role's convoy with no crew yet (#5633): it holds the role, its branch in
    /// each of its repositories and the configuration it waits to start with, and returns its
    /// name. Refused while another open convoy at this home holds the role.
    async fn open_standing(&self, open: &OpenStanding) -> Result<String, String> {
        Err(format!("{}@{}: this engine opens no standing convoy", open.declared.role, open.project))
    }

    /// Starts the crew of standing convoy `convoy`, which has none, as `configured`, the convoy as
    /// admission froze it under its own name (#5633): it gets its workflow, admission, kinds,
    /// seats and standing duty at once, with the account `bindings` admission chose, and wants
    /// nothing more.
    async fn start(&self, convoy: &ConvoyRecord, configured: &ConvoyRecord, bindings: &[PendingBinding]) -> Result<(), String> {
        let _ = (configured, bindings);
        Err(format!("convoy `{}`: this engine starts no standing convoy", convoy.name))
    }

    /// The configuration `convoy`'s role declares now and it does not run, or none when it runs
    /// what is declared (#5633).
    async fn want(&self, convoy: &ConvoyRecord, wanted: Option<&crate::StandingConfiguration>) -> Result<(), String> {
        let _ = wanted;
        Err(format!("convoy `{}`: this engine records no wanted configuration", convoy.name))
    }

    /// The failures in a row of standing convoy `convoy`'s crew, and when the last one ended.
    async fn count_failures(&self, convoy: &ConvoyRecord, failures: u32, last: DateTime<Utc>) -> Result<(), String> {
        let _ = (failures, last);
        Err(format!("convoy `{}`: this engine counts no failures", convoy.name))
    }

    /// Ends standing convoy `convoy`, whose project no longer declares its role, and retires it:
    /// one that had ended already is only retired. Its role holds it no longer; what still does is
    /// returned, empty once it retired (#5633).
    async fn withdraw(&self, convoy: &ConvoyRecord, reason: &str) -> Result<BTreeSet<String>, String> {
        let _ = reason;
        Err(format!("convoy `{}`: this engine withdraws no standing convoy", convoy.name))
    }

    /// Whether `convoy`, homed here, was withdrawn and has not retired yet: its role is not declared,
    /// whatever its own record last said.
    fn withdrawn(&self, _convoy: &ConvoyRecord) -> bool {
        false
    }

    /// The relaunches of `convoy`'s crew its log records, oldest first, at its home: keyed reads of one convoy (explain), never listings. An engine that keeps no log has
    /// none.
    fn relaunches(&self, convoy: &ConvoyRecord) -> Result<Vec<CrewRelaunch>, String> {
        let _ = convoy;
        Ok(Vec::new())
    }

    /// This home's notes on the launches it holds: what it observes of them, in memory.
    fn memory(&self) -> &crate::convoy_records::ConvoyMemory;
}

/// Writes `patch` to this home's notes on `convoy`, and returns `convoy` with the notes as they now
/// stand. A convoy held at another home is refused: its notes are that home's.
pub fn note(path: &EngineConvoyPath, convoy: &ConvoyRead, patch: &NotePatch) -> Result<ConvoyRead, String> {
    note_with(path, convoy, |notes| patch.apply(convoy, notes))
}

/// [`note`] for a change told from the notes as they stand, as one write.
pub fn note_with(path: &EngineConvoyPath, convoy: &ConvoyRead, change: impl FnOnce(&mut ConvoyNotes)) -> Result<ConvoyRead, String> {
    if !path.holds(&convoy.launch) {
        return Err(format!("convoy `{}` is not held at this home; its notes are its home's", convoy.name()));
    }
    let (notes, _) = path.memory().update(convoy.name(), |notes| {
        change(notes);
        notes.clone()
    });
    Ok(convoy.clone().noted(notes))
}

/// `convoy` with its promises as its home's log records them ([`EngineConvoys::recorded_promises`]).
pub fn recorded(path: &EngineConvoyPath, mut convoy: ConvoyRead) -> Result<ConvoyRead, String> {
    if let Some(promises) = path.recorded_promises(&convoy.launch)? {
        convoy.launch.promises = promises;
    }
    Ok(convoy)
}

/// The engine's Convoys, which every convoy reader and writer goes through.
pub type EngineConvoyPath = Arc<dyn EngineConvoys>;

/// The engine's Convoys for `convoy`, when the engine holds it.
pub fn deciding<'a>(path: &'a EngineConvoyPath, convoy: &ConvoyRead) -> Option<&'a Arc<dyn EngineConvoys>> {
    Some(path).filter(|engine| engine.holds(&convoy.launch))
}

/// The holder of `convoy`'s checkouts: its launch, never a predecessor's or successor's.
pub fn checkout_holder(convoy: &ConvoyRead) -> crate::checkout_records::CheckoutHolder {
    crate::checkout_records::CheckoutHolder::Convoy(convoy.name().to_owned())
}

/// Stable engine identity of a standing role; independent of its old generation record.
pub fn standing_name(project: &str, role: &str) -> Result<String, String> {
    flotilla_address::Address::project(project)
        .and_then(|project| project.child(flotilla_address::Kind::Convoy, role))
        .map(|address| address.to_string())
        .map_err(|error| error.to_string())
}

/// What launch `name` is a launch of, and its number; `None` for a name that is no launch.
pub fn split_launch(name: &str) -> Option<(&str, u64)> {
    crate::launch_name::LaunchName::parse(name).map(|launch| (launch.of, launch.number))
}

/// The standing role launch `launch` is of, as its project and role; `None` for a finite convoy's.
pub fn standing_role_of(launch: &str) -> Option<(String, String)> {
    let standing = launch_of(launch).parse::<flotilla_address::Address>().ok().filter(|of| of.kind() == flotilla_address::Kind::Convoy)?;
    Some((standing.get(flotilla_address::Kind::Project)?.to_owned(), standing.name().to_owned()))
}

/// What `name` is a launch of: the name less its `#<n>`, or the name itself when it is no launch.
pub fn launch_of(name: &str) -> &str {
    split_launch(name).map_or(name, |(of, _)| of)
}

/// Launch `launch`'s host-local, path-safe name, for worktree directories, terminal sessions and
/// other names on a host: `<launch_of, path-safe>-<n>`. Two launches at one home never share one,
/// because a home numbers its launches from one sequence. Records and addresses name the launch
/// itself; a name that is no launch is made path-safe as it is.
pub fn launch_slug(launch: &str) -> String {
    match split_launch(launch) {
        Some((of, n)) => format!("{}-{n}", crate::checkout_path::checkout_path_component(of)),
        None => crate::checkout_path::checkout_path_component(launch),
    }
}

/// The address of launch `launch` of a convoy in `project`. A standing role's launches are of its
/// address (`project:P/convoy:R`), so the launch is that role's segment with its number
/// (`project:P/convoy:R%234`); a finite convoy's is the launch under the project.
pub fn launch_address(project: &flotilla_address::Address, launch: &str) -> Result<flotilla_address::Address, String> {
    let (of, n) = split_launch(launch).ok_or_else(|| format!("`{launch}` names no launch"))?;
    let address = match of.parse::<flotilla_address::Address>() {
        Ok(standing) if standing.kind() == flotilla_address::Kind::Convoy => {
            let parent = standing.parent().ok_or_else(|| format!("standing convoy `{of}` has no project"))?;
            parent.child(flotilla_address::Kind::Convoy, &format!("{}#{n}", standing.name()))
        }
        _ => project.child(flotilla_address::Kind::Convoy, launch),
    };
    address.map_err(|error| error.to_string())
}

/// The inbox of `role` in convoy `convoy` of `project`: `project:P/convoy:C/role:R`, with a
/// launch's convoy as [`launch_address`] names it. A crew member's vessel takes no part.
pub fn seat_address(project: &flotilla_address::Address, convoy: &str, role: &str) -> Result<flotilla_address::Address, String> {
    convoy_address_in(project, convoy)?.child(flotilla_address::Kind::Role, role).map_err(|error| error.to_string())
}

/// Convoy record `convoy` under `project`: a launch at its [`launch_address`], any other name as
/// the project's child.
fn convoy_address_in(project: &flotilla_address::Address, convoy: &str) -> Result<flotilla_address::Address, String> {
    match split_launch(convoy) {
        Some(_) => launch_address(project, convoy),
        None => project.child(flotilla_address::Kind::Convoy, convoy).map_err(|error| error.to_string()),
    }
}

/// The inbox a crew role address names: `P/C/V/R` is the convoy role `project:P/convoy:C/role:R`
/// (the vessel dropped, the segment's escapes undone), and `P/R` the standing role
/// `project:P/role:R`.
pub fn role_inbox(receiver: &str) -> Result<flotilla_address::Address, String> {
    let project = |project: &str| flotilla_address::Address::project(project).map_err(|error| format!("`{receiver}`: {error}"));
    match receiver.split('/').collect::<Vec<_>>().as_slice() {
        [name, segment, _vessel, role] => {
            seat_address(&project(name)?, &crate::convoy_of_segment(segment), role).map_err(|error| format!("`{receiver}`: {error}"))
        }
        [name, role] => project(name)?.child(flotilla_address::Kind::Role, role).map_err(|error| format!("`{receiver}`: {error}")),
        _ => Err(format!("`{receiver}` is not a role address")),
    }
}

/// The convoy records the convoy an address names may be, by name: a standing role's launch
/// (`project:P/convoy:R#n`, named by its address) first, then the convoy its segment names.
pub fn convoy_records(address: &flotilla_address::Address) -> Vec<String> {
    let Some(segment) = address.get(flotilla_address::Kind::Convoy) else { return Vec::new() };
    let standing = split_launch(segment).and_then(|(of, n)| {
        let project = address.get(flotilla_address::Kind::Project)?;
        Some(format!("{}#{n}", standing_name(project, of).ok()?))
    });
    standing.into_iter().chain([segment.to_owned()]).collect()
}

/// The address a message refers to convoy record `name` by, under the project it belongs to: a
/// launch has one address, its [`launch_address`], which its seats are under (#3108 R4).
pub fn convoy_reference_address(name: &str, project: &str) -> Result<flotilla_address::Address, String> {
    flotilla_address::Address::project(project)
        .map_err(|error| error.to_string())
        .and_then(|project| convoy_address_in(&project, name))
        .map_err(|error| format!("convoy `{name}`: {error}"))
}

/// The address a message refers to `convoy` by: [`convoy_reference_address`] under its project,
/// as its seats are.
pub fn convoy_address(convoy: &ConvoyRead) -> Result<flotilla_address::Address, String> {
    convoy_reference_address(convoy.name(), &convoy.launch.project)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: two launches at one home have different numbers, so their slugs differ even
    // where their launch_of slugs coincide (`project:x-convoy/convoy:y` and
    // `project:x/convoy:convoy-y` both slug as `project-x-convoy-convoy-y`).
    #[test]
    fn launches_at_one_home_never_share_a_slug() {
        let launches =
            ["project:x-convoy/convoy:y#4", "project:x/convoy:convoy-y#5", "convoy-0f3a#6", "convoy-0f3a-6#7", "fix#8", "fix-8#9"];
        let slugs: std::collections::BTreeSet<_> = launches.iter().map(|launch| launch_slug(launch)).collect();
        assert_eq!(slugs.len(), launches.len(), "{slugs:?}");
        assert_eq!(launch_slug("project:p/convoy:coder#12"), "project-p-convoy-coder-12");
        for slug in &slugs {
            assert!(slug.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')), "{slug}");
        }
    }

    // Behaviour: a standing launch's address is its role's segment with the launch number; a
    // finite one's is the launch under the project. Neither is encoded twice.
    #[test]
    fn a_launch_address_names_the_launch_once() {
        let project = flotilla_address::Address::project("p").expect("project");
        let standing = standing_name("p", "coder").expect("standing");
        assert_eq!(launch_address(&project, &format!("{standing}#4")).expect("standing").as_str(), "project:p/convoy:coder%234");
        assert_eq!(launch_address(&project, "convoy-0f3a#6").expect("finite").as_str(), "project:p/convoy:convoy-0f3a%236");
        assert!(launch_address(&project, "convoy-0f3a").is_err(), "no launch");
    }

    // Behaviour: a seat's inbox names its convoy as its launch's address, and the convoy records
    // that inbox may be under include the launch it was built from.
    #[test]
    fn a_seat_inbox_leads_back_to_its_convoy_record() {
        let project = flotilla_address::Address::project("p").expect("project");
        let standing = format!("{}#4", standing_name("p", "coder").expect("standing"));
        for convoy in [standing.as_str(), "convoy-0f3a#6", "convoy-0f3a"] {
            let seat = seat_address(&project, convoy, "coder").expect("seat");
            assert_eq!(seat.name(), "coder");
            let parent = seat.parent().expect("convoy");
            assert!(convoy_records(&parent).iter().any(|record| record == convoy), "{convoy}: {:?}", convoy_records(&parent));
        }
        assert_eq!(seat_address(&project, &standing, "coder").expect("seat").as_str(), "project:p/convoy:coder%234/role:coder");
    }
}
