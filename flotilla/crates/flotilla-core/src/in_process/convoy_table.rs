//! The `convoys` table: each launch that has not retired as [`convoy_reads`] reads it, at every
//! home. Its rows are read from the engine's records as they are asked for, and nothing is kept.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_address::Address;
use flotilla_protocol::{result_set::ReadinessState, table::Row, versions::CONVOY_ENSURE_GONE};
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead, ConvoyReads},
    convoy_records::UnreadableLaunch,
    lifecycle_reads::LifecycleReads,
    standing::next_start,
    ConvoyPhase, CrewSource, CrewWorkPhase, Project, Resource, WorkPhase,
};
use flotilla_schema::{shape::Was, ColumnType, Describe, Described, TableSet};
use flotilla_store::{ConvoyIdentity, ConvoyName, CONVOYS};
use serde_json::json;
use tokio::sync::watch;

use super::{
    convoy_standing::{change_requests, progress, Attention, Crews},
    crew_changes_count::CrewChangesCount,
    memory_tables::{layout, Column, MemoryTable},
};

const NAME: &str = "metadata.name";
const ADDRESS: &str = "address";
const PROJECT: &str = "spec.project_ref";
const ROLE: &str = "spec.role";
const TITLE: &str = "spec.title";
const PHASE: &str = "status.phase";
const MESSAGE: &str = "status.message";
const READINESS: &str = "readiness";
const ATTENTION: &str = "attention";

const COLUMNS: &[Column] = &[
    (ADDRESS, ColumnType::Text, true, "Address"),
    ("metadata.namespace", ColumnType::Text, true, "Namespace"),
    ("metadata.creationTimestamp", ColumnType::Timestamp, true, "Created"),
    (PROJECT, ColumnType::Text, true, "Project"),
    // Before the role: a card's caption is the first of its columns with a value (#4962).
    (TITLE, ColumnType::Text, false, "Title"),
    (ROLE, ColumnType::Text, false, "Role"),
    ("spec.workflow_ref", ColumnType::Text, false, "Workflow"),
    ("spec.ref", ColumnType::Text, false, "Branch"),
    ("spec.issues", ColumnType::Cbor, false, "Issues"),
    (PHASE, ColumnType::Text, false, "Phase"),
    (MESSAGE, ColumnType::Text, false, "Message"),
    (READINESS, ColumnType::Text, false, "Readiness"),
    ("vessels.progress", ColumnType::Text, false, "Vessels"),
    ("change_requests", ColumnType::Text, false, "Change requests"),
    // Whether it needs a person, and why. Read with the row; nothing stores them.
    (ATTENTION, ColumnType::Text, false, "Attention"),
    ("attention.reason", ColumnType::Text, false, "Why"),
    ("status.disposition", ColumnType::Text, false, "Disposition"),
    ("status.finished_at", ColumnType::Timestamp, false, "Finished"),
    ("home", ColumnType::Text, true, "Home"),
    ("host", ColumnType::Text, false, "Host"),
    ("entry.vessel", ColumnType::Text, false, "Entry vessel"),
    ("entry.role", ColumnType::Text, false, "Entry role"),
    ("entry.due", ColumnType::Bool, false, "Entry due"),
    // What a person may have to deal with. Read with the row; nothing stores them.
    ("crew.stalled", ColumnType::Bool, false, "Crew stalled"),
    ("promises.open", ColumnType::Integer, false, "Open promises"),
    ("launch", ColumnType::Integer, true, "Launch"),
    // A standing convoy's alone (#5633).
    ("standing.started", ColumnType::Bool, false, "Crew started"),
    ("standing.changes", ColumnType::Cbor, false, "Changed since it started"),
    ("standing.failures", ColumnType::Integer, false, "Failures in a row"),
    ("standing.held", ColumnType::Bool, false, "Held for a person"),
    ("standing.next_start", ColumnType::Timestamp, false, "Starts again"),
    ("unreadable", ColumnType::Text, false, "Unreadable"),
];

/// The convoys `reads` hold, as a table of the daemon's namespace.
pub(super) struct ConvoyTable {
    namespace: &'static str,
    reads: Arc<dyn LifecycleReads>,
    changes: Arc<CrewChangesCount>,
}

impl MemoryTable for ConvoyTable {
    fn description(&self) -> TableSet {
        let mut layout = layout(
            CONVOYS,
            NAME,
            COLUMNS,
            &[ADDRESS],
            &[
                (PHASE, <ConvoyPhase as Describe>::describe),
                (READINESS, <ReadinessState as Describe>::describe),
                (ATTENTION, <Attention as Describe>::describe),
            ],
        );
        layout.subject(flotilla_address::Kind::Convoy, ADDRESS);
        let mut set = layout.finish();
        set.kind = "Convoy".into();
        set.tables[0].described.extend([
            Described::Titled { title: "Convoys", holds: "Every convoy: its project, what it works on, and how far it has got." },
            Described::Link { table: "convoy", fields: &[("home", "resource.home"), ("metadata.name", "resource.name")] },
            Described::Link { table: "workflow_template", fields: &[("spec.workflow_ref", "resource.name")] },
            Described::Role { column: PHASE, role: "state" },
            Described::Role { column: "home", role: "identity" },
            Described::Role { column: TITLE, role: "caption" },
            Described::Role { column: ROLE, role: "caption" },
            Described::Role { column: MESSAGE, role: "badge" },
            Described::Removed(Was { name: "ensured_from", since: CONVOY_ENSURE_GONE }),
            Described::Removed(Was { name: "ensure_admission", since: CONVOY_ENSURE_GONE }),
            Described::Parent { column: PROJECT, table: Project::API_PATHS.plural, key: NAME },
        ]);
        set
    }

    /// A launch that cannot be read is a row saying why, where no home's launch of its name reads.
    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        // Counted before the read, so a change during it is counted after these rows.
        let counted = self.changes.now();
        let reads = self.reads.as_ref();
        let ConvoyReads { convoys, unreadable } = convoy_reads::listed(reads)?;
        let convoys = convoy_reads::one_of_each(convoys);
        let read: BTreeSet<&str> = convoys.iter().map(ConvoyRead::name).collect();
        let here = reads.convoys()?.home();
        let mut unread: Vec<_> = unreadable.iter().filter(|launch| !read.contains(launch.name.as_str())).collect();
        unread.sort_by_key(|launch| (&launch.name, launch.home != here, &launch.home));
        unread.dedup_by_key(|launch| &launch.name);
        let crews = Crews::listed(reads, &convoys)?;
        let rows =
            convoys.iter().map(|convoy| self.row(convoy, &crews)).chain(unread.into_iter().map(|launch| self.unreadable_row(launch)));
        Ok((rows.collect(), counted))
    }

    /// The convoy an address answers with, as every command finds it: a retired one's too, which
    /// no listing holds.
    fn subject(&self, address: &Address) -> Result<Option<Row>, String> {
        let reads = self.reads.as_ref();
        let Some(convoy) = ConvoyName::of(address).lookup(reads)? else { return Ok(None) };
        Ok(Some(self.row(&convoy, &Crews::of(reads, &convoy)?)))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

impl ConvoyTable {
    pub(super) fn new(namespace: &'static str, reads: Arc<dyn LifecycleReads>, changes: Arc<CrewChangesCount>) -> Self {
        Self { namespace, reads, changes }
    }

    fn row(&self, convoy: &ConvoyRead, crews: &Crews) -> Row {
        let launch = &convoy.launch;
        let identity =
            ConvoyIdentity { record: &launch.name, role: Some(convoy.role()), project: Some(&launch.project), terminal: convoy.is_over() };
        let issues: Vec<_> = launch
            .issues()
            .map(|issue| {
                let (source, id) = (&issue.reference.source, &issue.reference.id);
                json!({ "service": source.service, "scope": source.scope, "id": id })
            })
            .collect();
        let entry = convoy.workflow().vessels.first().and_then(|vessel| Some((vessel.name.as_str(), vessel.crew.first()?)));
        // Only an agent's work is tracked to its end: a tool entry is never held out for.
        let due = entry.map(|(vessel, member)| {
            let ended = convoy.seat(vessel, &member.role).is_some_and(|seat| seat.phase.is_terminal());
            matches!(member.source, CrewSource::Agent { .. }) && !ended
        });
        // This home's stalls are noted; another home's show only as what its seats read.
        let stalled = convoy.stalls().any(|stall| stall.seat().is_some())
            || (!convoy.is_over() && convoy.crew.values().flat_map(BTreeMap::values).any(|seat| seat.phase == CrewWorkPhase::Stalled));
        let host = launch.placement().map(|decision| &decision.target_host.display_name);
        let attention = crews.attention(self.reads.as_ref(), convoy);
        let mut row = self.launched(&identity, &launch.home, launch.launch, launch.admitted_at, launch.workflow_ref.as_deref());
        row.extend([
            (ROLE.into(), json!(convoy.role())),
            (TITLE.into(), json!(launch.title)),
            ("spec.ref".into(), json!(launch.branch())),
            ("spec.issues".into(), json!(issues)),
            (PHASE.into(), json!(convoy.phase)),
            (MESSAGE.into(), json!(convoy.message())),
            (READINESS.into(), json!(crews.readiness(self.reads.as_ref(), convoy))),
            ("vessels.progress".into(), json!(progress(convoy))),
            ("change_requests".into(), json!(change_requests(convoy))),
            (ATTENTION.into(), json!(attention.is_some().then_some(Attention::NeedsYou))),
            ("attention.reason".into(), json!(attention)),
            ("status.disposition".into(), json!(convoy.disposition())),
            ("status.finished_at".into(), json!(convoy.finished_at())),
            ("host".into(), json!(host)),
            ("entry.vessel".into(), json!(entry.map(|(vessel, _)| vessel))),
            ("entry.role".into(), json!(entry.map(|(_, member)| &member.role))),
            ("entry.due".into(), json!(due)),
            ("crew.stalled".into(), json!(stalled)),
            ("promises.open".into(), json!(convoy.promises().filter(|promise| !promise.state.terminal()).count())),
        ]);
        if launch.standing() && !convoy.is_over() {
            // Its count outlives the restart that answers it, as the start of a run of failures.
            let failing = convoy.work.values().any(|work| work.phase == WorkPhase::Failed);
            let failed = launch.last_failure_at.filter(|_| launch.failures > 0 && failing);
            let next = failed.map(|last| next_start(launch.failures, last));
            row.extend([
                ("standing.started".into(), json!(launch.started())),
                ("standing.changes".into(), json!(launch.changes())),
                ("standing.failures".into(), json!(launch.failures)),
                ("standing.held".into(), json!(next.is_some_and(|next| next.is_none()))),
                ("standing.next_start".into(), json!(next.flatten())),
            ]);
        }
        row
    }

    fn unreadable_row(&self, launch: &UnreadableLaunch) -> Row {
        let identity =
            ConvoyIdentity { record: &launch.name, role: launch.role.as_deref(), project: Some(&launch.project), terminal: false };
        let mut row = self.launched(&identity, &launch.home, launch.launch, launch.created_at, launch.workflow_ref.as_deref());
        row.insert(ROLE.into(), json!(launch.role));
        row.insert("unreadable".into(), json!(launch.reason));
        row
    }

    /// What every launch's row says, read or not; every other column holds nothing.
    fn launched(&self, identity: &ConvoyIdentity<'_>, home: &str, launch: u64, at: DateTime<Utc>, workflow: Option<&str>) -> Row {
        let mut row: Row = COLUMNS.iter().map(|(name, ..)| ((*name).to_owned(), json!(null))).collect();
        row.extend([
            (NAME.into(), json!(identity.record)),
            (ADDRESS.into(), json!(identity.address().as_ref().map(Address::as_str))),
            ("metadata.namespace".into(), json!(self.namespace)),
            ("metadata.creationTimestamp".into(), json!(at)),
            (PROJECT.into(), json!(identity.project)),
            ("spec.workflow_ref".into(), json!(workflow)),
            ("home".into(), json!(home)),
            ("launch".into(), json!(launch)),
        ]);
        row
    }
}
