//! Named-query result sets — the Aggregator's data plane.
//!
//! The Aggregator maintains incrementally-updated result sets for a small set
//! of named queries (e.g. [`QueryId::Convoys`]: Convoys, durable ∪
//! observed, fleet-merged, joined with TerminalSession materialization state). Clients
//! subscribe per query and receive a full [`ResultSet`] followed by
//! [`ResultDelta`]s. Rows are typed per query; presentation concerns
//! (columns, labels, tab composition) are consumer config and never appear
//! on the wire.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    host::HostName,
    provider_data::{ChangeRequestStatus, Issue},
    resource_ref::ResourceRef,
    snapshot::RepoKey,
    IssueRef, IssueSource, IssueState, LifecycleAuthority, PrincipalRef, RepositoryKey,
};

pub type Timestamp = DateTime<Utc>;

/// Identifier of a named query maintained by the Aggregator.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryId {
    /// Convoys — durable ∪ observed, fleet-merged, joined with TerminalSession
    /// attach state — fleet-wide (`None`) or in one Project.
    /// Rows are [`ConvoyRow`].
    Convoys { scope: Option<QueryScope> },
    /// TerminalSessions with no Convoy association. Rows are
    /// [`IndependentRow`].
    Independents { scope: Option<QueryScope> },
    /// Open issues in one Project scope. Rows are populated
    /// only while at least one client subscribes to this query.
    Issues {
        scope: QueryScope,
        /// An ephemeral source search. `None` is the maintained open-issues
        /// window for the Project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
        /// An optional provider-side label filter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Concrete observed checkouts fleet-wide (`None`) or in one Project.
    Checkouts { scope: Option<QueryScope> },
    /// Awareness-band enrichment tree, fleet-wide or in one Project.
    Awareness {
        scope: Option<QueryScope>,
        #[serde(default)]
        grouping: AwarenessGrouping,
        #[serde(default)]
        limit: AwarenessLimit,
    },
    /// Standing project roles declared by `ConvoyEnsure`, fleet-wide
    /// (`None`) or in one Project. Rows are [`StandingRoleRow`].
    StandingRoles { scope: Option<QueryScope> },
    /// Authoritative Project repository definitions, including known-empty projects.
    ProjectRepositories { scope: Option<QueryScope> },
    /// Contract-ready work maintained by the daemon.
    DispatchReady { scope: Option<QueryScope> },
}

/// The Project scope owned by a curated query family. Repository membership
/// expansion is an Aggregator implementation detail and never crosses the
/// client protocol.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct QueryScope {
    pub namespace: String,
    pub name: String,
}

impl QueryScope {
    pub fn new(namespace: impl Into<String>, name: impl Into<String>) -> Self {
        Self { namespace: namespace.into(), name: name.into() }
    }
}

impl QueryId {
    /// Finite query families that are always materialized. Parameterized
    /// demand-backed queries cannot appear in a static list.
    pub const ALWAYS_MATERIALIZED: &'static [QueryId] = &[
        QueryId::Convoys { scope: None },
        QueryId::Independents { scope: None },
        QueryId::Checkouts { scope: None },
        QueryId::StandingRoles { scope: None },
        QueryId::ProjectRepositories { scope: None },
        QueryId::DispatchReady { scope: None },
    ];

    /// The description of this query's rows.
    pub fn table_set(&self) -> flotilla_schema::TableSet {
        use flotilla_schema::Describe;
        match self {
            Self::Convoys { .. } => ConvoyRow::table_set(),
            Self::Independents { .. } => IndependentRow::table_set(),
            Self::Issues { .. } => IssueRow::table_set(),
            Self::Checkouts { .. } => CheckoutRow::table_set(),
            Self::Awareness { .. } => AwarenessNode::table_set(),
            Self::StandingRoles { .. } => StandingRoleRow::table_set(),
            Self::DispatchReady { .. } => crate::DispatchQueueRow::table_set(),
            Self::ProjectRepositories { .. } => ProjectRepositoriesRow::table_set(),
        }
    }

    pub fn family(&self) -> &'static str {
        match self {
            Self::Convoys { .. } => "convoys",
            Self::Independents { .. } => "independents",
            Self::Issues { .. } => "issues",
            Self::Checkouts { .. } => "checkouts",
            Self::Awareness { .. } => "awareness",
            Self::StandingRoles { .. } => "standing_roles",
            Self::ProjectRepositories { .. } => "project_repositories",
            Self::DispatchReady { .. } => "dispatch_ready",
        }
    }
}

impl fmt::Display for QueryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.family())
    }
}

/// Full state of one named query's result set.
///
/// The query identity derives from the typed [`Rows`] variant (see
/// [`ResultSet::query`]) — a mismatched query/rows pair is unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultSet {
    pub seq: u64,
    pub rows: Rows,
    #[serde(default, skip_serializing_if = "ResultSetState::is_empty")]
    pub state: ResultSetState,
}

impl ResultSet {
    pub fn query(&self) -> QueryId {
        self.rows.query()
    }
}

/// Incremental update to a named query's result set.
///
/// Sequence numbers are contiguous per query: a delta is applicable iff
/// `seq == last_seen + 1`; anything else is a gap and the client must
/// resubscribe to get a fresh [`ResultSet`]. A removal-only delta carries an
/// empty `changed` variant, which still tags the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultDelta {
    pub seq: u64,
    pub changes: QueryChanges,
    /// Complete replacement of set-level state. `None` leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ResultSetState>,
}

impl ResultDelta {
    pub fn query(&self) -> QueryId {
        self.changes.query()
    }
}

/// Query-typed changed and removed rows. Keeping both halves in one variant
/// makes mismatched key families unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryChanges {
    Convoys {
        scope: Option<QueryScope>,
        changed: Vec<ConvoyRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<ResourceRef>,
    },
    Independents {
        scope: Option<QueryScope>,
        changed: Vec<IndependentRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<ResourceRef>,
    },
    Issues {
        scope: QueryScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        changed: Vec<IssueRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<IssueRef>,
    },
    Checkouts {
        scope: Option<QueryScope>,
        changed: Vec<CheckoutRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<ResourceRef>,
    },
    Awareness {
        scope: Option<QueryScope>,
        grouping: AwarenessGrouping,
        limit: AwarenessLimit,
        changed: Vec<AwarenessNode>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<String>,
    },
    StandingRoles {
        scope: Option<QueryScope>,
        changed: Vec<StandingRoleRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<ResourceRef>,
    },
    DispatchReady {
        scope: Option<QueryScope>,
        changed: Vec<crate::DispatchQueueRow>,
        removed: Vec<crate::DispatchReadyKey>,
    },
    ProjectRepositories {
        scope: Option<QueryScope>,
        changed: Vec<ProjectRepositoriesRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<ResourceRef>,
    },
}

impl QueryChanges {
    pub fn query(&self) -> QueryId {
        match self {
            Self::Convoys { scope, .. } => QueryId::Convoys { scope: scope.clone() },
            Self::Independents { scope, .. } => QueryId::Independents { scope: scope.clone() },
            Self::Issues { scope, search, label, .. } => {
                QueryId::Issues { scope: scope.clone(), search: search.clone(), label: label.clone() }
            }
            Self::Checkouts { scope, .. } => QueryId::Checkouts { scope: scope.clone() },
            Self::Awareness { scope, grouping, limit, .. } => {
                QueryId::Awareness { scope: scope.clone(), grouping: *grouping, limit: *limit }
            }
            Self::StandingRoles { scope, .. } => QueryId::StandingRoles { scope: scope.clone() },
            Self::ProjectRepositories { scope, .. } => QueryId::ProjectRepositories { scope: scope.clone() },
            Self::DispatchReady { scope, .. } => QueryId::DispatchReady { scope: scope.clone() },
        }
    }

    pub fn changed_len(&self) -> usize {
        match self {
            Self::Convoys { changed, .. } => changed.len(),
            Self::Independents { changed, .. } => changed.len(),
            Self::Issues { changed, .. } => changed.len(),
            Self::Checkouts { changed, .. } => changed.len(),
            Self::Awareness { changed, .. } => changed.len(),
            Self::StandingRoles { changed, .. } => changed.len(),
            Self::ProjectRepositories { changed, .. } => changed.len(),
            Self::DispatchReady { changed, .. } => changed.len(),
        }
    }

    pub fn removed_len(&self) -> usize {
        match self {
            Self::Convoys { removed, .. }
            | Self::Independents { removed, .. }
            | Self::Checkouts { removed, .. }
            | Self::StandingRoles { removed, .. }
            | Self::ProjectRepositories { removed, .. } => removed.len(),
            Self::Issues { removed, .. } => removed.len(),
            Self::DispatchReady { removed, .. } => removed.len(),
            Self::Awareness { removed, .. } => removed.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.changed_len() == 0 && self.removed_len() == 0
    }

    pub fn as_convoys(&self) -> Option<&[ConvoyRow]> {
        match self {
            Self::Convoys { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_independents(&self) -> Option<&[IndependentRow]> {
        match self {
            Self::Independents { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_issues(&self) -> Option<&[IssueRow]> {
        match self {
            Self::Issues { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_checkouts(&self) -> Option<&[CheckoutRow]> {
        match self {
            Self::Checkouts { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_awareness(&self) -> Option<&[AwarenessNode]> {
        match self {
            Self::Awareness { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_standing_roles(&self) -> Option<&[StandingRoleRow]> {
        match self {
            Self::StandingRoles { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn as_project_repositories(&self) -> Option<&[ProjectRepositoriesRow]> {
        match self {
            Self::ProjectRepositories { changed, .. } => Some(changed),
            _ => None,
        }
    }

    pub fn removed_resources(&self) -> Option<&[ResourceRef]> {
        match self {
            Self::Convoys { removed, .. }
            | Self::Independents { removed, .. }
            | Self::Checkouts { removed, .. }
            | Self::StandingRoles { removed, .. }
            | Self::ProjectRepositories { removed, .. } => Some(removed),
            Self::Issues { .. } | Self::DispatchReady { .. } | Self::Awareness { .. } => None,
        }
    }

    pub fn removed_issues(&self) -> Option<&[IssueRef]> {
        match self {
            Self::Issues { removed, .. } => Some(removed),
            Self::DispatchReady { .. } => None,
            Self::Convoys { .. }
            | Self::Independents { .. }
            | Self::Checkouts { .. }
            | Self::Awareness { .. }
            | Self::StandingRoles { .. }
            | Self::ProjectRepositories { .. } => None,
        }
    }
}

/// Optional state carried beside a query's rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultSetState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand: Option<DemandBackedMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ResultSetCondition>,
    /// The query projection omitted rows after applying its own limit.
    ///
    /// This is independent of demand-backed [`DemandBackedMetadata::has_more`],
    /// which reports whether the underlying source window can be expanded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl ResultSetState {
    pub fn is_empty(&self) -> bool {
        self.demand.is_none() && self.conditions.is_empty() && !self.truncated
    }
}

/// Freshness and window state present only on demand-backed result sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemandBackedMetadata {
    pub as_of: Timestamp,
    pub has_more: bool,
}

/// Explicit conditions affecting a result set without conflating them with
/// a valid empty row window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResultSetCondition {
    IssueSourceUnavailable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<IssueSource>,
        message: String,
    },
    QueryScopeUnavailable {
        scope: QueryScope,
        message: String,
    },
}

/// Typed rows of a query result. The variant always matches the enclosing
/// `query` id; new named queries add a variant here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "rows", rename_all = "snake_case")]
pub enum Rows {
    Convoys {
        scope: Option<QueryScope>,
        rows: Vec<ConvoyRow>,
    },
    Independents {
        scope: Option<QueryScope>,
        rows: Vec<IndependentRow>,
    },
    Issues {
        scope: QueryScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        rows: Vec<IssueRow>,
    },
    Checkouts {
        scope: Option<QueryScope>,
        rows: Vec<CheckoutRow>,
    },
    Awareness {
        scope: Option<QueryScope>,
        grouping: AwarenessGrouping,
        limit: AwarenessLimit,
        rows: Vec<AwarenessNode>,
    },
    StandingRoles {
        scope: Option<QueryScope>,
        rows: Vec<StandingRoleRow>,
    },
    DispatchReady {
        scope: Option<QueryScope>,
        rows: Vec<crate::DispatchQueueRow>,
    },
    ProjectRepositories {
        scope: Option<QueryScope>,
        rows: Vec<ProjectRepositoriesRow>,
    },
}

impl Rows {
    /// This result's rows, shredded into the tables of [`Rows::table_set`] whose root is `root`.
    pub fn tables(&self, root: &str) -> BTreeMap<String, Vec<flotilla_schema::DescribedRow>> {
        use flotilla_schema::RowWriter;
        match self {
            Self::Convoys { rows, .. } => RowWriter::rows(root, rows),
            Self::Independents { rows, .. } => RowWriter::rows(root, rows),
            Self::Issues { rows, .. } => RowWriter::rows(root, rows),
            Self::Checkouts { rows, .. } => RowWriter::rows(root, rows),
            Self::Awareness { rows, .. } => RowWriter::rows(root, rows),
            Self::StandingRoles { rows, .. } => RowWriter::rows(root, rows),
            Self::DispatchReady { rows, .. } => RowWriter::rows(root, rows),
            Self::ProjectRepositories { rows, .. } => RowWriter::rows(root, rows),
        }
    }

    /// The description of this named query, independent of its current rows or scope.
    pub fn table_set(&self) -> flotilla_schema::TableSet {
        self.query().table_set()
    }

    pub fn query(&self) -> QueryId {
        match self {
            Self::Convoys { scope, .. } => QueryId::Convoys { scope: scope.clone() },
            Self::Independents { scope, .. } => QueryId::Independents { scope: scope.clone() },
            Self::Issues { scope, search, label, .. } => {
                QueryId::Issues { scope: scope.clone(), search: search.clone(), label: label.clone() }
            }
            Self::Checkouts { scope, .. } => QueryId::Checkouts { scope: scope.clone() },
            Self::Awareness { scope, grouping, limit, .. } => {
                QueryId::Awareness { scope: scope.clone(), grouping: *grouping, limit: *limit }
            }
            Self::StandingRoles { scope, .. } => QueryId::StandingRoles { scope: scope.clone() },
            Self::ProjectRepositories { scope, .. } => QueryId::ProjectRepositories { scope: scope.clone() },
            Self::DispatchReady { scope, .. } => QueryId::DispatchReady { scope: scope.clone() },
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Convoys { rows, .. } => rows.len(),
            Self::Independents { rows, .. } => rows.len(),
            Self::Issues { rows, .. } => rows.len(),
            Self::Checkouts { rows, .. } => rows.len(),
            Self::Awareness { rows, .. } => rows.len(),
            Self::StandingRoles { rows, .. } => rows.len(),
            Self::ProjectRepositories { rows, .. } => rows.len(),
            Self::DispatchReady { rows, .. } => rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn as_convoys(&self) -> Option<&[ConvoyRow]> {
        match self {
            Self::Convoys { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_independents(&self) -> Option<&[IndependentRow]> {
        match self {
            Self::Independents { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_issues(&self) -> Option<&[IssueRow]> {
        match self {
            Self::Issues { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_checkouts(&self) -> Option<&[CheckoutRow]> {
        match self {
            Self::Checkouts { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_awareness(&self) -> Option<&[AwarenessNode]> {
        match self {
            Self::Awareness { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_standing_roles(&self) -> Option<&[StandingRoleRow]> {
        match self {
            Self::StandingRoles { rows, .. } => Some(rows),
            _ => None,
        }
    }

    pub fn as_project_repositories(&self) -> Option<&[ProjectRepositoriesRow]> {
        match self {
            Self::ProjectRepositories { rows, .. } => Some(rows),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum AwarenessGrouping {
    #[default]
    Project,
    Convoy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct AwarenessLimit {
    pub groups: usize,
    pub entries: usize,
}

impl Default for AwarenessLimit {
    fn default() -> Self {
        Self::UNBOUNDED
    }
}

impl AwarenessLimit {
    pub const UNBOUNDED: Self = Self { groups: usize::MAX, entries: usize::MAX };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum AwarenessKind {
    Project,
    Convoy,
    Issue,
    Vessel,
    Independent,
}

/// Named-query family represented by one panel of a project awareness view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum AwarenessFamily {
    Convoys,
    Issues,
    Independents,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum AwarenessState {
    #[default]
    Unknown,
    Idle,
    Pending,
    Waiting,
    Active,
    Done,
    Failed,
    Cancelled,
}

/// Centrally-computed urgency of an awareness node or entry.
///
/// Surfaces render this value but must not derive it from the underlying
/// demand, regard, or attention facts themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum Salience {
    #[default]
    None,
    Info,
    Attention,
    Urgent,
}

/// Centrally aggregated salience and freshness for one awareness family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::Describe)]
pub struct AwarenessFamilySummary {
    pub family: AwarenessFamily,
    #[builder(default)]
    #[serde(default)]
    pub salience: Salience,
    pub as_of: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum AwarenessPhase {
    Convoy(ConvoyPhase),
    Work(WorkPhase),
    Session(SessionPhase),
    Issue(IssueState),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::Describe)]
pub struct AwarenessCounts {
    #[builder(default)]
    pub total: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub active: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub waiting: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub done: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub failed: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub issues: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub convoys: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub vessels: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub checkouts: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[builder(default)]
    pub independents: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct AwarenessLink {
    pub rel: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::Describe)]
pub struct AwarenessEntry {
    pub id: String,
    pub kind: AwarenessKind,
    pub label: String,
    pub state: AwarenessState,
    #[builder(default)]
    #[serde(default)]
    pub salience: Salience,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<AwarenessPhase>,
    pub as_of: Timestamp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub refs: Vec<ResourceRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub issue_refs: Vec<IssueRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub links: Vec<AwarenessLink>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub annotations: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::Describe)]
pub struct AwarenessNode {
    #[shape(key)]
    pub id: String,
    pub kind: AwarenessKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<QueryScope>,
    pub state: AwarenessState,
    #[builder(default)]
    #[serde(default)]
    pub salience: Salience,
    pub as_of: Timestamp,
    #[serde(default, skip_serializing_if = "AwarenessCounts::is_empty")]
    #[builder(default)]
    pub counts: AwarenessCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub refs: Vec<ResourceRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub issue_refs: Vec<IssueRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub links: Vec<AwarenessLink>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub annotations: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub entries: Vec<AwarenessEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub family_summaries: Vec<AwarenessFamilySummary>,
}

impl AwarenessNode {
    pub fn family_summary(&self, family: AwarenessFamily) -> Option<&AwarenessFamilySummary> {
        self.family_summaries.iter().find(|summary| summary.family == family)
    }
}

impl AwarenessCounts {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// One row in an `issues{scope}` result set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct IssueRow {
    #[shape(key)]
    pub reference: IssueRef,
    pub issue: Issue,
    /// The issue's page, under the forge root its source's Forge record declares; absent when no
    /// Forge is declared at the source.
    pub web_url: Option<String>,
}

/// One concrete checkout observation in a scoped result set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
#[derive(flotilla_schema::Describe)]
pub struct CheckoutRow {
    #[shape(key)]
    pub resource: ResourceRef,
    /// Canonical Repository identity used for joins.
    pub repo: RepositoryKey,
    /// Human-readable Repository presentation, never the opaque identity key.
    pub repo_label: String,
    /// Canonical cross-producer `vcs.repo` fact value. Kept separate from
    /// `repo_label`, which scoped projections may rewrite for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fact: Option<RepoKey>,
    pub path: String,
    pub branch: String,
    pub host: HostName,
    pub authority: LifecycleAuthority,
    /// Convoy this checkout serves, when it is part of convoy work rather
    /// than a standing checkout available for independent use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_convoy: Option<String>,
    /// The checkout references a convoy record that no longer exists.
    #[builder(default)]
    #[serde(default)]
    pub needs_attention: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
}

/// Lifecycle phase of an independent terminal session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum SessionPhase {
    #[default]
    Starting,
    Running,
    Stopped,
    Failed,
}

impl SessionPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for SessionPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the [`QueryId::Independents`] result set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
#[derive(flotilla_schema::Describe)]
pub struct IndependentRow {
    /// Row identity and merge key across hosts.
    #[shape(key)]
    pub resource: ResourceRef,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoKey>,
    /// Canonical cross-producer `vcs.repo` fact value. Kept separate from
    /// `repo`, which is a presentation label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fact: Option<RepoKey>,
    /// Canonical Repository membership fact used by the Aggregator to derive
    /// Project-scoped result sets. This is data on the row, not a query scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_key: Option<RepositoryKey>,
    /// Host whose daemon can act on this session.
    pub host: HostName,
    /// Session reference accepted by `flotilla attach`, while the session runs
    /// with an observed endpoint. Attaching says why when it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach: Option<String>,
    /// The session's facet address, `host:<home>/terminal:<launch>`, as `flotilla attach`
    /// selects it, while its launch is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
    /// Physical Cleat daemon endpoint for a live session, when observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleat_endpoint: Option<CleatEndpoint>,
    pub phase: SessionPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct CleatEndpoint {
    pub runtime_root: String,
    pub daemon: String,
    pub session: String,
}

/// The protocol label of a Cleat daemon's Tender publication.
pub const CLEAT_PUBLICATION_LABEL: &str = "cleat";

/// The protocol label of a vessel's Fearnought server's Tender publication: the Agent View
/// protocol its conversations are served over.
pub const AGENT_VIEW_PUBLICATION_LABEL: &str = "agent-view";

/// The name of a vessel's Fearnought server's publication, under the vessel's scope.
pub const FEARNOUGHT_PUBLICATION_NAME: &str = "agent-view/fearnought";

/// The protocol label of flotillad's HTTP front door publication.
pub const FRONT_DOOR_PUBLICATION_LABEL: &str = "http";

/// The start of the name of flotillad's HTTP front door publication, under its Tender instance's
/// own scope (`tender/<fingerprint>`). The name goes on with the fleet and then the home the door
/// serves, as [`front_door_publication_name`] makes it.
pub const FRONT_DOOR_PUBLICATION_NAME: &str = "flotilla/http";

/// The HTTP header a host's request at another host's front door names its fleet in (#4980). A
/// home refuses a caller that names another fleet than its own.
pub const FLEET_HEADER: &str = "flotilla-fleet";

/// The name of the front door publication of `home`, the node id of the daemon it serves, in
/// `fleet` (#4980): `flotilla/http/<fleet>/<home>`. The name is an identifier Tender carries to
/// every Binding of it, so another host finds the door of a home, and its fleet, from its Bindings
/// alone.
pub fn front_door_publication_name(fleet: &str, home: &str) -> String {
    format!("{FRONT_DOOR_PUBLICATION_NAME}/{fleet}/{home}")
}

/// The fleet and the home of the front door publication named `name`, if it is one. The bare
/// `flotilla/http` and the `flotilla/http/<home>` of before #4980 are not.
pub fn front_door(name: &str) -> Option<(&str, &str)> {
    let (fleet, home) = name.strip_prefix(FRONT_DOOR_PUBLICATION_NAME)?.strip_prefix('/')?.split_once('/')?;
    (!fleet.is_empty() && !home.is_empty()).then_some((fleet, home))
}

/// The home the front door publication named `name` serves, if it is a door of `fleet`.
pub fn front_door_home<'a>(fleet: &str, name: &'a str) -> Option<&'a str> {
    front_door(name).filter(|(door_fleet, _)| *door_fleet == fleet).map(|(_, home)| home)
}

/// The Tender identity a vessel's Cleat daemon is published under (#4401), and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleatPublication {
    pub scope: String,
    pub name: String,
    pub label: String,
}

impl CleatEndpoint {
    /// The daemon generation's socket, as cleat lays it out: `daemon` is the generation
    /// `cleat daemons` reports, never its alias.
    pub fn socket(&self) -> PathBuf {
        Path::new(&self.runtime_root).join(&self.daemon).join("socket")
    }

    /// The daemon's name without its generation (`default` for `default@3`).
    pub fn logical_daemon(&self) -> &str {
        self.daemon.split_once('@').map_or(self.daemon.as_str(), |(name, _)| name)
    }

    /// The publication of this daemon for the Vessel resource named `vessel`. It is named by the
    /// logical daemon, so a generation handover keeps the identity, and by the Vessel resource
    /// name as it is, so a vessel that moves host keeps it too.
    pub fn publication(&self, vessel: &str) -> CleatPublication {
        CleatPublication {
            scope: format!("vessel/{vessel}"),
            name: format!("cleat/{}", self.logical_daemon()),
            label: CLEAT_PUBLICATION_LABEL.to_owned(),
        }
    }

    /// The publication name of this daemon for sessions in no vessel at `home`, the node id of
    /// the daemon that runs them. They are published under that host's Tender instance scope
    /// (`tender/<fingerprint>`), which a viewer learns from its Binding of this name, so the name
    /// carries the home a session's record names.
    pub fn home_publication_name(&self, home: &str) -> String {
        format!("cleat/{home}/{}", self.logical_daemon())
    }
}

/// One authoritative Project definition. Presence of this row makes an empty
/// `repositories` list known-empty; absence means the definition is unavailable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ProjectRepositoriesRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ResourceRef>,
    #[shape(key)]
    pub resource: ResourceRef,
    pub display_name: String,
    #[shape(child)]
    pub repositories: Vec<ProjectRepositoryMembership>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ProjectRepositoryMembership {
    pub key: RepositoryKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// The member's subpaths when it has two or more (#4847); `subpath` holds a single one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[shape(child)]
    pub subpaths: Vec<String>,
}

/// One row of the [`QueryId::StandingRoles`] result set: a standing
/// project role as declared by its `ConvoyEnsure`. Attempts are related by
/// [`ConvoyRow::ensured_from`] naming `resource.name`, never by display names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
#[derive(flotilla_schema::Describe)]
pub struct StandingRoleRow {
    /// The `ConvoyEnsure`; row identity and merge key across hosts.
    #[shape(key)]
    pub resource: ResourceRef,
    pub project_ref: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presents_as: Option<String>,
    /// Why the role's state could not be read, when it could not: its hold, strikes, next attempt
    /// and failure are then unknown, never "not held".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_unknown: Option<String>,
    /// Its current generation: the newest live one, or the ended one it is held on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convoy_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<StandingRoleHold>,
    /// Consecutive failed generations in the current retry episode.
    #[builder(default)]
    #[serde(default)]
    pub strikes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
}

/// Why automatic admission of a standing role is suspended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum StandingRoleHold {
    BackingUnverified,
    RestartLimit,
}

impl StandingRoleHold {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BackingUnverified => "backing_unverified",
            Self::RestartLimit => "restart_limit",
        }
    }
}

/// Convoy lifecycle phase as reported on query rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum ConvoyPhase {
    #[default]
    Pending,
    Active,
    Interrupted,
    Landing,
    Landed,
    Failed,
    Abandoned,
    /// Ended, where how it ended is not held here.
    Ended,
}

impl ConvoyPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Landed | Self::Failed | Self::Abandoned | Self::Ended)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Interrupted => "interrupted",
            Self::Landing => "landing",
            Self::Landed => "landed",
            Self::Failed => "failed",
            Self::Abandoned => "abandoned",
            Self::Ended => "ended",
        }
    }
}

impl fmt::Display for ConvoyPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Work lifecycle phase for one vessel within a convoy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum WorkPhase {
    #[default]
    Pending,
    Ready,
    Launching,
    Running,
    Stalled,
    Interrupted,
    Complete,
    Failed,
    Cancelled,
    Abandoned,
}

impl WorkPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Launching => "launching",
            Self::Running => "running",
            Self::Stalled => "stalled",
            Self::Interrupted => "interrupted",
            Self::Complete => "complete",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Abandoned => "abandoned",
        }
    }
}

impl fmt::Display for WorkPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the [`QueryId::Convoys`] result set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum SurfaceState {
    #[default]
    Working,
    Available,
    StalledHandled {
        rung: HandledRung,
    },
    NeedsYou,
}

impl SurfaceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Available => "available",
            Self::StalledHandled { .. } => "stalled_handled",
            Self::NeedsYou => "needs_you",
        }
    }

    pub fn rung(self) -> Option<HandledRung> {
        match self {
            Self::StalledHandled { rung } => Some(rung),
            _ => None,
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::NeedsYou)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Available => "available",
            Self::StalledHandled { rung: HandledRung::Nudge } => "stalled (rung 0: nudge)",
            Self::StalledHandled { rung: HandledRung::Supervisor } => "stalled (rung 1: supervisor)",
            Self::StalledHandled { rung: HandledRung::Bosun } => "stalled (rung 1: bosun)",
            Self::StalledHandled { rung: HandledRung::Governor } => "stalled (rung 1: governor)",
            Self::NeedsYou => "needs you",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum HandledRung {
    Nudge,
    Supervisor,
    Bosun,
    Governor,
}

impl HandledRung {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nudge => "nudge",
            Self::Supervisor => "supervisor",
            Self::Bosun => "bosun",
            Self::Governor => "governor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
#[derive(flotilla_schema::Describe)]
pub struct ConvoyRow {
    /// Counts by vessel/role, then promise state.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[shape(child)]
    pub promise_counts: BTreeMap<String, BTreeMap<String, usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_reason: Option<String>,
    /// Controller-owned admission holds, including capacity waits before a
    /// workflow snapshot or concrete Vessel exists.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[shape(child)]
    pub admission_blockers: Vec<ReadinessBlocker>,
    /// Row identity and merge key across hosts.
    #[shape(key)]
    pub resource: ResourceRef,
    /// The host holding this convoy's record: the `host:` segment of every
    /// address the convoy and its vessels have. Required, so a row without a
    /// home cannot be built.
    pub home: HostName,
    /// Stable role identity when this record participates in role addressing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_role: Option<String>,
    pub name: String,
    /// Why this launch's record could not be read. Its state is then unknown: no message,
    /// phase or other state field of the row describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<String>,
    #[builder(default)]
    #[serde(default)]
    pub generation: u64,
    pub workflow_ref: String,
    /// Human principal that dispatched the convoy.
    #[builder(default)]
    #[serde(default)]
    pub dispatching_principal_ref: PrincipalRef,
    /// `None` exactly when the launch is `unreadable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<ConvoyPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_decision: Option<crate::PlacementDecision>,
    /// The convoy has no workflow snapshot yet and is not terminal.
    #[builder(default)]
    pub initializing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_workflow_ref: Option<String>,
    /// The Project this convoy belongs to, from `ConvoySpec.project_ref`.
    pub project_ref: String,
    /// Name of the `ConvoyEnsure` that admitted this attempt. `None` for task
    /// convoys, even when they carry a role address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ensured_from: Option<String>,
    /// Issues represented by this convoy, captured at admission time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub issues: Vec<ConvoyIssueRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub subjects: Vec<ConvoySubjectRow>,
    /// Vessels from the convoy's workflow snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub vessels: Vec<VesselRow>,
    #[builder(default)]
    pub surface_state: SurfaceState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ConvoyIssueRow {
    pub reference: IssueRef,
    pub title: String,
    pub state: IssueState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ConvoySubjectRow {
    pub subject: crate::Subject,
    pub relationship: crate::Relationship,
    pub declared: bool,
    pub short: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_key: Option<RepositoryKey>,
}

/// The external change request currently associated with a convoy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ConvoyChangeRequest {
    pub id: String,
    pub status: ChangeRequestStatus,
    pub repository_key: RepositoryKey,
}

/// Readiness is independent of workflow lifecycle and attachment capability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe)]
pub enum ReadinessState {
    Ready,
    #[default]
    Unknown,
    Provisioning,
    Blocked,
    Failed,
}

impl ReadinessState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Provisioning => "provisioning",
            Self::Unknown => "unknown",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
        }
    }
}

/// Current evidence explaining an unavailable vessel. Resource identities and
/// phases are retained so surfaces need not parse controller message prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct ReadinessBlocker {
    pub resource: ResourceRef,
    pub phase: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct Readiness {
    pub state: ReadinessState,
    #[shape(child)]
    pub blockers: Vec<ReadinessBlocker>,
}

impl Readiness {
    pub fn aggregate<'a>(values: impl IntoIterator<Item = &'a Self>) -> Self {
        let mut result = Self { state: ReadinessState::Ready, blockers: Vec::new() };
        let mut any = false;
        for value in values {
            any = true;
            result.state = result.state.max(value.state);
            for blocker in &value.blockers {
                if !result.blockers.contains(blocker) {
                    result.blockers.push(blocker.clone());
                }
            }
        }
        if !any {
            result.state = ReadinessState::Unknown;
        }
        result
    }

    pub fn explanation(&self) -> String {
        self.blockers
            .iter()
            .map(|blocker| format!("{} {} ({}): {}", blocker.resource.kind, blocker.resource.name, blocker.phase, blocker.reason))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl ConvoyRow {
    /// The launch has a known phase that is not terminal.
    pub fn is_live(&self) -> bool {
        self.phase.is_some_and(|phase| !phase.is_terminal())
    }

    /// The launch has a known terminal phase.
    pub fn is_ended(&self) -> bool {
        self.phase.is_some_and(ConvoyPhase::is_terminal)
    }

    pub fn readiness(&self) -> Readiness {
        if self.is_live() && !self.admission_blockers.is_empty() {
            let mut readiness = Readiness::aggregate(self.vessels.iter().map(|vessel| &vessel.readiness));
            readiness.state = readiness.state.max(ReadinessState::Blocked);
            for blocker in &self.admission_blockers {
                if !readiness.blockers.contains(blocker) {
                    readiness.blockers.push(blocker.clone());
                }
            }
            return readiness;
        }
        if self.initializing && self.is_live() {
            return Readiness {
                state: ReadinessState::Provisioning,
                blockers: vec![ReadinessBlocker {
                    resource: self.resource.clone(),
                    phase: "Admission".into(),
                    reason: self.message.clone().unwrap_or_else(|| "awaiting workflow admission".into()),
                }],
            };
        }
        Readiness::aggregate(self.vessels.iter().map(|vessel| &vessel.readiness))
    }
}

/// One vessel within a [`ConvoyRow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
#[derive(flotilla_schema::Describe)]
pub struct VesselRow {
    /// Execution kind resolved from this vessel's placement policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_kind: Option<crate::EnvironmentKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_limits: Option<crate::ConfiguredResourceLimits>,
    #[builder(default)]
    #[serde(default)]
    pub readiness: Readiness,
    /// `convoy_ref.subresource("vessels/{name}")`.
    pub resource: ResourceRef,
    /// Concrete Vessel resource realizing this workflow requirement, when it
    /// has been placed. Demand origins use this control-plane identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vessel_resource: Option<ResourceRef>,
    pub name: String,
    pub phase: WorkPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_decision: Option<crate::PlacementDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub crew: Vec<CrewMemberSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_stance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_stance: Option<String>,
    /// Placement image reference as named when this vessel was provisioned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ref: Option<String>,
    /// Immutable local Docker image ID actually run by this vessel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_digest: Option<String>,
    /// Names of sibling vessels this vessel depends on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    #[shape(child)]
    pub depends_on: Vec<String>,
    /// Host whose daemon can act on this vessel: attach, joins and work
    /// completion address it. For an SSH host this is its owning
    /// daemon, not the machine the vessel runs on.
    pub host: HostName,
    /// Machine the vessel runs on, as information only (#4021). Differs from
    /// `host` when an SSH host carries the vessel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_by: Option<HostName>,
    /// Terminal-session reference from which a presentation manager can
    /// materialize this vessel's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize: Option<String>,
    /// Endpoint of the terminal selected by `materialize`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleat_endpoint: Option<CleatEndpoint>,
    /// Capability fact: the daemon will accept completing this vessel's work.
    #[builder(default)]
    pub complete_work: bool,
    /// Presentation state derived from live evidence and the authority's stall condition.
    #[builder(default)]
    pub surface_state: SurfaceState,
}

/// Crew membership summary on a vessel row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct CrewMemberSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub role: String,
    pub command_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_stance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_stance: Option<String>,
    /// The member's AgentSession as its home's engine log holds it (#3108), joined by the
    /// TerminalSession's record name; absent while no such record is held here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<AgentSessionReading>,
}

/// An AgentSession's lifecycle and latest activity, as recorded at its home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct AgentSessionReading {
    /// How the session ended; absent while it is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<AgentSessionEnd>,
    /// The latest activity recorded; absent until one is observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentActivity>,
    /// When the recorded activity began: the record changes only when the activity does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_since: Option<Timestamp>,
    /// What reported it: a harness's native event, or `screen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_cause: Option<String>,
    /// The harness's own notice that it stopped the turn (#4906), when the activity was observed
    /// with one: a stopped turn, not work in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_notice: Option<String>,
    /// When the limit the notice names resets, where the notice states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_resets_at: Option<Timestamp>,
    /// Set by the reader: the session's home has not been heard from recently enough to trust
    /// the reading, so the agent is unobservable from here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionEnd {
    Completed,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivity {
    Working,
    NeedsInput,
    Idle,
    Interrupted,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use chrono::{TimeZone, Utc};

    use super::{
        AwarenessGrouping, AwarenessLimit, CheckoutRow, CleatEndpoint, DemandBackedMetadata, IndependentRow, IssueRow, QueryChanges,
        QueryId, QueryScope, ResultDelta, ResultSet, ResultSetState, Rows, SessionPhase,
    };
    use crate::{provider_data::Issue, HostName, IssueRef, IssueSource, IssueState, LifecycleAuthority, RepositoryKey, ResourceRef};

    // A daemon's publication is named by its logical name whichever generation holds it, and its
    // socket by that generation (#4401).
    #[test]
    fn a_cleat_daemon_publication_outlives_its_generation() {
        let endpoint = |daemon: &str| CleatEndpoint { runtime_root: "/run/cleat".into(), daemon: daemon.into(), session: "s".into() };
        for daemon in ["default", "default@1", "default@12"] {
            let publication = endpoint(daemon).publication("convoy-7-work#3");
            assert_eq!((publication.scope.as_str(), publication.name.as_str()), ("vessel/convoy-7-work#3", "cleat/default"), "{daemon}");
            assert_eq!(publication.label, "cleat");
        }
        assert_eq!(endpoint("default@12").socket(), Path::new("/run/cleat/default@12/socket"));
        assert_eq!(endpoint("default@12").home_publication_name("kiwi"), "cleat/kiwi/default");
    }

    #[test]
    fn fleet_checkout_result_set_round_trip_preserves_host_authority_and_convoy_relationship() {
        let set = ResultSet {
            seq: 7,
            rows: Rows::Checkouts {
                scope: None,
                rows: vec![CheckoutRow::builder()
                    .resource(ResourceRef::new("flotilla.work/v1", "Checkout", "flotilla", "checkout-a").on_host(HostName::new("kiwi")))
                    .repo(RepositoryKey("repo_abc123".into()))
                    .repo_label("flotilla")
                    .path("/work/flotilla")
                    .branch("feature/query")
                    .host(HostName::new("kiwi"))
                    .authority(LifecycleAuthority::Adopted)
                    .for_convoy("ship-it")
                    .build()],
            },
            state: ResultSetState::default(),
        };

        assert_eq!(set.query(), QueryId::Checkouts { scope: None });
        let json = serde_json::to_string(&set).expect("serialize checkout set");
        let decoded = serde_json::from_str::<ResultSet>(&json).expect("deserialize checkout set");
        assert_eq!(decoded, set);
    }

    #[test]
    fn project_independents_result_set_round_trip_preserves_scope_and_repository_membership() {
        let scope = QueryScope::new("flotilla", "roadmap");
        let row = IndependentRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "TerminalSession", "flotilla", "governor"))
            .name("governor")
            .maybe_repo(Some(crate::RepoKey("flotilla".into())))
            .maybe_repository_key(Some(RepositoryKey("repository-flotilla".into())))
            .host(HostName::new("feta"))
            .maybe_attach(Some("governor".to_string()))
            .phase(SessionPhase::Running)
            .build();
        let set = ResultSet {
            seq: 7,
            rows: Rows::Independents { scope: Some(scope.clone()), rows: vec![row.clone()] },
            state: ResultSetState::default(),
        };

        let encoded = serde_json::to_string(&set).expect("serialize scoped independents");
        let decoded: ResultSet = serde_json::from_str(&encoded).expect("deserialize scoped independents");

        assert_eq!(decoded, set);
        assert_eq!(decoded.query(), QueryId::Independents { scope: Some(scope) });
        assert_eq!(decoded.rows.as_independents(), Some([row].as_slice()));
    }

    #[test]
    fn checkout_delta_round_trip_preserves_scope_rows_and_removals() {
        let scope = QueryScope::new("flotilla", "dashboard");
        let removed = ResourceRef::new("flotilla.work/v1", "Checkout", "flotilla", "checkout-old").on_host(HostName::new("kiwi"));
        let delta = ResultDelta {
            seq: 8,
            changes: QueryChanges::Checkouts {
                scope: Some(scope.clone()),
                changed: vec![CheckoutRow::builder()
                    .resource(ResourceRef::new("flotilla.work/v1", "Checkout", "flotilla", "checkout-new").on_host(HostName::new("mango")))
                    .repo(RepositoryKey("repo_abc123".into()))
                    .repo_label("flotilla")
                    .path("/work/flotilla")
                    .branch("feature/query")
                    .host(HostName::new("mango"))
                    .authority(LifecycleAuthority::Observed)
                    .build()],
                removed: vec![removed.clone()],
            },
            state: Some(ResultSetState {
                demand: None,
                conditions: vec![super::ResultSetCondition::QueryScopeUnavailable {
                    scope: scope.clone(),
                    message: "repository definition is temporarily unavailable".into(),
                }],
                truncated: false,
            }),
        };

        assert_eq!(delta.query(), QueryId::Checkouts { scope: Some(scope) });
        let json = serde_json::to_string(&delta).expect("serialize checkout delta");
        let decoded = serde_json::from_str::<ResultDelta>(&json).expect("deserialize checkout delta");
        assert_eq!(decoded, delta);
        assert_eq!(decoded.changes.removed_resources().expect("checkout removals"), &[removed]);
    }

    #[test]
    fn issues_query_round_trips_with_owned_project_scope() {
        let query = QueryId::Issues { scope: QueryScope::new("flotilla", "dashboard"), search: None, label: None };

        let json = serde_json::to_string(&query).expect("serialize scoped query");
        assert_eq!(json, r#"{"issues":{"scope":{"namespace":"flotilla","name":"dashboard"}}}"#);
        assert_eq!(serde_json::from_str::<QueryId>(&json).expect("deserialize scoped query"), query);
    }

    #[test]
    fn ephemeral_issue_search_is_part_of_query_identity() {
        let query = QueryId::Issues { scope: QueryScope::new("flotilla", "dashboard"), search: Some("is:open crash".into()), label: None };

        let json = serde_json::to_string(&query).expect("serialize scoped query");
        assert_eq!(json, r#"{"issues":{"scope":{"namespace":"flotilla","name":"dashboard"},"search":"is:open crash"}}"#);
        assert_eq!(serde_json::from_str::<QueryId>(&json).expect("deserialize scoped query"), query);
    }

    #[test]
    fn issue_label_filter_is_part_of_query_identity() {
        let query = QueryId::Issues { scope: QueryScope::new("flotilla", "dashboard"), search: None, label: Some("ready".into()) };

        let json = serde_json::to_string(&query).expect("serialize scoped query");
        assert_eq!(json, r#"{"issues":{"scope":{"namespace":"flotilla","name":"dashboard"},"label":"ready"}}"#);
        assert_eq!(serde_json::from_str::<QueryId>(&json).expect("deserialize scoped query"), query);
    }

    #[test]
    fn issue_delta_round_trip_keeps_source_qualified_opaque_keys() {
        let scope = QueryScope::new("flotilla", "dashboard");
        let source = IssueSource { service: "https://linear.app".into(), scope: "WIDGET".into() };
        let reference = IssueRef { source: source.clone(), id: "WIDGET-123".into() };
        let delta = ResultDelta {
            seq: 4,
            changes: QueryChanges::Issues {
                scope: scope.clone(),
                search: None,
                label: None,
                changed: vec![IssueRow {
                    reference: reference.clone(),
                    issue: Issue {
                        reference: reference.clone(),
                        title: "Opaque identifiers survive".into(),
                        body: None,
                        state: IssueState::Open,
                        labels: vec!["protocol".into()],
                        assignees: vec![],
                        as_of: Utc.with_ymd_and_hms(2026, 7, 15, 9, 30, 0).unwrap(),
                        observed_at: None,
                        provider_name: "linear".into(),
                        provider_display_name: "Linear".into(),
                    },
                    web_url: None,
                }],
                removed: vec![IssueRef { source, id: "WIDGET-OLD".into() }],
            },
            state: None,
        };

        assert_eq!(delta.query(), QueryId::Issues { scope, search: None, label: None });
        let json = serde_json::to_string(&delta).expect("serialize issue delta");
        let decoded = serde_json::from_str::<ResultDelta>(&json).expect("deserialize issue delta");
        assert_eq!(decoded, delta);
        let QueryChanges::Issues { changed, removed, .. } = decoded.changes else {
            panic!("expected issue changes");
        };
        assert_eq!(changed[0].reference, reference);
        assert_eq!(removed[0].id, "WIDGET-OLD");
    }

    #[test]
    fn delta_can_replace_demand_backed_set_metadata_without_row_changes() {
        let scope = QueryScope::new("flotilla", "dashboard");
        let state = ResultSetState {
            demand: Some(DemandBackedMetadata {
                as_of: Utc.with_ymd_and_hms(2026, 7, 14, 19, 30, 0).single().expect("timestamp"),
                has_more: true,
            }),
            conditions: vec![],
            truncated: false,
        };
        let delta = ResultDelta {
            seq: 2,
            changes: QueryChanges::Issues { scope, search: None, label: None, changed: vec![], removed: vec![] },
            state: Some(state.clone()),
        };

        let json = serde_json::to_string(&delta).expect("serialize metadata delta");
        let decoded = serde_json::from_str::<ResultDelta>(&json).expect("deserialize metadata delta");
        assert_eq!(decoded.state, Some(state));
        assert!(decoded.changes.is_empty());
    }

    #[test]
    fn projection_truncation_round_trips_without_demand_metadata() {
        let state = ResultSetState { truncated: true, ..ResultSetState::default() };
        let set = ResultSet {
            seq: 1,
            rows: Rows::Awareness {
                scope: None,
                grouping: AwarenessGrouping::Project,
                limit: AwarenessLimit { groups: 1, entries: 1 },
                rows: vec![],
            },
            state: state.clone(),
        };

        let json = serde_json::to_string(&set).expect("serialize truncated projection");
        assert!(json.contains(r#""state":{"truncated":true}"#));
        assert_eq!(serde_json::from_str::<ResultSet>(&json).expect("deserialize truncated projection").state, state);
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;
    use flotilla_schema::{ColumnType, Describe, TableRole};

    // ADR 0067: named-query rows use the derive's flattening and typed child tables without
    // implementing any stored codec. These fixed descriptions need one exact mapping example.
    #[test]
    fn issue_and_project_rows_describe_enums_and_nested_lists() {
        let issue = IssueRow::table_set();
        assert_eq!(issue.tables[0].name, "issue_row");
        assert!(issue.tables[0].generated.is_empty());
        let state = issue.tables[0].columns.iter().find(|column| column.name == "issue_state").unwrap();
        assert_eq!(state.ty, ColumnType::Code(vec!["open".into(), "closed".into()]));
        assert_eq!(state.categories, [("open".into(), "Open".into()), ("closed".into(), "Closed".into())]);
        let names = |columns: &[flotilla_schema::ColumnDef]| columns.iter().map(|column| column.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&issue.tables[0].key), ["reference_source_service", "reference_source_scope", "reference_id"]);
        let labels = issue.tables.iter().find(|table| table.name == "issue_row_issue_labels").unwrap();
        assert_eq!((labels.role, labels.parent), (TableRole::Child, Some(0)));
        assert_eq!(
            names(&labels.key),
            ["issue_row_reference_source_service", "issue_row_reference_source_scope", "issue_row_reference_id", "pos"]
        );
        assert_eq!(labels.key[3].properties["roles"], serde_json::json!(["key"]));
        assert_eq!(
            issue.frictionless(labels)["foreignKeys"],
            serde_json::json!([{
                "fields": ["issue_row_reference_source_service", "issue_row_reference_source_scope", "issue_row_reference_id"],
                "reference": {"resource": "issue_row", "fields": ["reference_source_service", "reference_source_scope", "reference_id"]}
            }])
        );
        assert_eq!((labels.columns[0].name.as_str(), &labels.columns[0].ty), ("value", &ColumnType::Text));
        let projects = ProjectRepositoriesRow::table_set();
        let repositories = &projects.tables[1];
        assert_eq!(repositories.name, "project_repositories_row_repositories");
        assert_eq!(
            repositories.columns.iter().map(|column| (column.name.as_str(), column.nullable)).collect::<Vec<_>>(),
            [("key", false), ("slug", true), ("subpath", true)]
        );
    }

    fn flatten(prefix: &str, value: &serde_json::Value, out: &mut BTreeMap<String, serde_json::Value>) {
        match value {
            serde_json::Value::Object(fields) => {
                for (name, value) in fields {
                    flatten(&flotilla_schema::Layout::join(prefix, name), value, out);
                }
            }
            value => {
                out.insert(prefix.to_owned(), value.clone());
            }
        }
    }

    /// The key of each label row, read through the descriptor: the parent's key columns name the
    /// row's own serialized fields, and `pos` is the label's position.
    fn label_keys(row: &IssueRow) -> Vec<Vec<serde_json::Value>> {
        let set = IssueRow::table_set();
        let labels = set.tables.iter().find(|table| table.name == "issue_row_issue_labels").unwrap();
        let mut fields = BTreeMap::new();
        flatten("", &serde_json::to_value(row).unwrap(), &mut fields);
        let parent: Vec<_> = set.tables[0].key.iter().map(|column| fields[&column.name].clone()).collect();
        assert_eq!(labels.parent_key().len(), parent.len());
        row.issue.labels.iter().enumerate().map(|(pos, _)| parent.iter().cloned().chain([serde_json::json!(pos)]).collect()).collect()
    }

    #[hegel::test]
    fn label_rows_of_different_issues_have_different_keys(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let text = || gs::text().min_size(1).max_size(4);
        let reference = |tc: &hegel::TestCase| IssueRef {
            source: crate::IssueSource { service: tc.draw(text()), scope: tc.draw(text()) },
            id: tc.draw(text()),
        };
        let (first, second) = (reference(&tc), reference(&tc));
        tc.assume(first != second);
        let row = |reference: IssueRef, labels: Vec<String>| IssueRow {
            issue: crate::Issue {
                reference: reference.clone(),
                title: "t".into(),
                body: None,
                state: crate::IssueState::Open,
                labels,
                assignees: vec![],
                as_of: chrono::DateTime::UNIX_EPOCH,
                observed_at: None,
                provider_name: String::new(),
                provider_display_name: String::new(),
            },
            reference,
            web_url: None,
        };
        let labels = || gs::vecs(text()).min_size(1).max_size(3);
        let keys: Vec<_> =
            label_keys(&row(first, tc.draw(labels()))).into_iter().chain(label_keys(&row(second, tc.draw(labels())))).collect();
        let distinct: std::collections::BTreeSet<_> =
            keys.iter().map(|key| key.iter().map(ToString::to_string).collect::<Vec<_>>()).collect();
        assert_eq!(distinct.len(), keys.len());
    }

    // Every named-query root, including the Awareness nested lists, must produce a descriptor.
    // This exhausts the finite set of current query rows and includes optional all-null parts.
    #[test]
    fn all_named_queries_describe_their_existing_rows() {
        let sets = [
            IssueRow::table_set(),
            CheckoutRow::table_set(),
            IndependentRow::table_set(),
            ProjectRepositoriesRow::table_set(),
            StandingRoleRow::table_set(),
            AwarenessNode::table_set(),
            ConvoyRow::table_set(),
            crate::DispatchQueueRow::table_set(),
        ];
        for set in sets {
            set.validate().unwrap_or_else(|error| panic!("{}: {error}", set.kind));
            assert!(!set.tables[0].columns.is_empty(), "{}", set.kind);
            assert!(set.tables.iter().all(|table| table.generated.is_empty()));
        }
        let dispatch = crate::DispatchQueueRow::table_set();
        let weight = dispatch.tables[0].columns.iter().find(|column| column.name == "score_attributes_weight").unwrap();
        assert_eq!(weight.ty, ColumnType::Number);
        assert!(weight.nullable);
        assert_eq!(Rows::DispatchReady { scope: None, rows: vec![] }.table_set(), dispatch);
        let awareness = AwarenessNode::table_set();
        assert!(awareness
            .tables
            .iter()
            .any(|table| table.field == "links" && table.parent.is_some_and(|parent| awareness.tables[parent].field == "entries")));
    }
}

#[cfg(test)]
mod serde_category_tests {
    use super::*;
    use crate::{Priority, Relationship, SubjectKind};
    use flotilla_schema::Describe;

    fn serialized_code<T: Serialize>(value: &T, tag: Option<&str>) -> String {
        let value = serde_json::to_value(value).unwrap();
        let code = tag.map_or(&value, |tag| &value[tag]);
        code.as_str().unwrap().to_owned()
    }

    // An exhaustive match makes adding a variant require another real serialization example.
    macro_rules! categories {
        ($ty:ident, $tag:expr, $( $variant:ident => $value:expr ),+ $(,)?) => {{
            let _exhaustive = |value: $ty| match value { $( $ty::$variant { .. } => (), )+ };
            let expected = vec![$((serialized_code(&$value, $tag), stringify!($variant).to_owned())),+];
            let set = <$ty as Describe>::table_set();
            assert_eq!(set.tables[0].columns[0].categories, expected, stringify!($ty));
        }};
    }

    // Review #3592: every current query-row enum's categories agree with Serde's real output.
    // Enumerate the finite variant set, including both tagged data enums; no mirrored rename rules.
    #[test]
    fn every_query_row_enum_matches_its_serde_output() {
        categories!(AwarenessGrouping, None, Project => AwarenessGrouping::Project, Convoy => AwarenessGrouping::Convoy);
        categories!(AwarenessKind, None, Project => AwarenessKind::Project, Convoy => AwarenessKind::Convoy, Issue => AwarenessKind::Issue, Vessel => AwarenessKind::Vessel, Independent => AwarenessKind::Independent);
        categories!(AwarenessFamily, None, Convoys => AwarenessFamily::Convoys, Issues => AwarenessFamily::Issues, Independents => AwarenessFamily::Independents);
        categories!(AwarenessState, None, Unknown => AwarenessState::Unknown, Idle => AwarenessState::Idle, Pending => AwarenessState::Pending, Waiting => AwarenessState::Waiting, Active => AwarenessState::Active, Done => AwarenessState::Done, Failed => AwarenessState::Failed, Cancelled => AwarenessState::Cancelled);
        categories!(Salience, None, None => Salience::None, Info => Salience::Info, Attention => Salience::Attention, Urgent => Salience::Urgent);
        categories!(AwarenessPhase, Some("kind"), Convoy => AwarenessPhase::Convoy(ConvoyPhase::Pending), Work => AwarenessPhase::Work(WorkPhase::Pending), Session => AwarenessPhase::Session(SessionPhase::Starting), Issue => AwarenessPhase::Issue(IssueState::Open));
        categories!(SessionPhase, None, Starting => SessionPhase::Starting, Running => SessionPhase::Running, Stopped => SessionPhase::Stopped, Failed => SessionPhase::Failed);
        categories!(StandingRoleHold, None, BackingUnverified => StandingRoleHold::BackingUnverified, RestartLimit => StandingRoleHold::RestartLimit);
        categories!(ConvoyPhase, None, Pending => ConvoyPhase::Pending, Active => ConvoyPhase::Active, Interrupted => ConvoyPhase::Interrupted, Landing => ConvoyPhase::Landing, Landed => ConvoyPhase::Landed, Failed => ConvoyPhase::Failed, Abandoned => ConvoyPhase::Abandoned, Ended => ConvoyPhase::Ended);
        categories!(WorkPhase, None, Pending => WorkPhase::Pending, Ready => WorkPhase::Ready, Launching => WorkPhase::Launching, Running => WorkPhase::Running, Stalled => WorkPhase::Stalled, Interrupted => WorkPhase::Interrupted, Complete => WorkPhase::Complete, Failed => WorkPhase::Failed, Cancelled => WorkPhase::Cancelled, Abandoned => WorkPhase::Abandoned);
        categories!(SurfaceState, Some("state"), Working => SurfaceState::Working, Available => SurfaceState::Available, StalledHandled => SurfaceState::StalledHandled { rung: HandledRung::Nudge }, NeedsYou => SurfaceState::NeedsYou);
        categories!(HandledRung, None, Nudge => HandledRung::Nudge, Supervisor => HandledRung::Supervisor, Bosun => HandledRung::Bosun, Governor => HandledRung::Governor);
        categories!(ReadinessState, None, Ready => ReadinessState::Ready, Unknown => ReadinessState::Unknown, Provisioning => ReadinessState::Provisioning, Blocked => ReadinessState::Blocked, Failed => ReadinessState::Failed);
        categories!(LifecycleAuthority, None, Observed => LifecycleAuthority::Observed, Adopted => LifecycleAuthority::Adopted, Managed => LifecycleAuthority::Managed);
        categories!(ChangeRequestStatus, None, Open => ChangeRequestStatus::Open, Draft => ChangeRequestStatus::Draft, Merged => ChangeRequestStatus::Merged, Closed => ChangeRequestStatus::Closed);
        categories!(IssueState, None, Open => IssueState::Open, Closed => IssueState::Closed);
        categories!(Priority, None, Urgent => Priority::Urgent, High => Priority::High, Medium => Priority::Medium, Low => Priority::Low);
        categories!(SubjectKind, None, ChangeRequest => SubjectKind::ChangeRequest, Issue => SubjectKind::Issue);
        categories!(Relationship, None, WorksOn => Relationship::WorksOn, Produces => Relationship::Produces, Adopts => Relationship::Adopts, Supersedes => Relationship::Supersedes, References => Relationship::References);
    }
}

#[cfg(test)]
mod front_door_names {
    use hegel::generators as gs;

    use super::{front_door, front_door_home, front_door_publication_name, FRONT_DOOR_PUBLICATION_NAME};

    // Behaviour (#4980): a front door's name gives back the fleet and the home it was made from, and
    // names a home only to its own fleet. The names of before the fleet, bare or with a home alone,
    // are no door.
    #[hegel::test]
    fn a_door_names_its_fleet_and_home_and_serves_only_its_fleet(tc: hegel::TestCase) {
        let fleet: String = tc.draw(gs::text().min_size(1).max_size(8));
        let other: String = tc.draw(gs::text().min_size(1).max_size(8));
        let home: String = tc.draw(gs::text().min_size(1).max_size(12));
        tc.assume(!fleet.contains('/') && !other.contains('/'));
        let name = front_door_publication_name(&fleet, &home);
        assert_eq!(front_door(&name), Some((fleet.as_str(), home.as_str())));
        assert_eq!(front_door_home(&fleet, &name), Some(home.as_str()));
        if other != fleet {
            assert_eq!(front_door_home(&other, &name), None);
        }
        if !home.contains('/') {
            assert_eq!(front_door(&format!("{FRONT_DOOR_PUBLICATION_NAME}/{home}")), None);
        }
        assert_eq!(front_door(FRONT_DOOR_PUBLICATION_NAME), None);
    }
}
