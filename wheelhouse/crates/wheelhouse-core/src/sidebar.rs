//! One presentation client's runtime. Hosts supply time and observations and
//! execute returned effects. Transport and rendering do not run inside it.
#[cfg(test)]
use crate::census::Census;
use crate::workspace_sync::keeping_argv;
use std::rc::Rc;
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet},
};

use serde::{Deserialize, Serialize};

use crate::card::Cards;
use crate::item_actions::{Best, Offers, Opening};
use crate::picker::{self, ConvoyStart};
use crate::wait::{SlotWait, WaitReason};

use crate::{
    automation::{workspace_node, Node},
    detail::DetailCard,
    following::{FollowState, Following, Selected, Selection, Showing},
    host::PaneObservation,
    lifecycle::{self, Closed, EffectiveHome, Groups, Home, HomeEdit, Life},
    local_workspaces::{self, Published, Publisher},
    locals::{Edit, Locals},
    managed::{ManagedContent, SlotPlan, SlotSource},
    metadata::EntityId,
    presentation::{
        system, PlacementNode, PresentationState, SurfaceSnapshot, VerbRun, FINISHED_KIND, KEY_CONVOY_MESSAGE, SUMMARY_KIND,
        UNPLACED_WORKSPACES_SECTION,
    },
    profile,
    records::{recordable, DashboardRecord, DashboardState, RecordName, SubjectRecord},
    row_drop::{self, RowPlace},
    sidebar_arrangement::{self, Declared, LocalSection, Report, SidebarArrangement, SidebarDoc, SidebarView},
    slots::{ArrangementCommit, ArrangementDoc, ArrangementView, Baseline, OverlayView, Resolve, SlotInfo, USER_PREFIX},
    state::{ControllerState, ControllerTab, EntityActivation, LevelOffers, RevisionEvaluation, KEY_SUBJECT_STATE},
    stream::{self, SidebarDelta, SubscriptionId, UnknownSubscription},
    suggested_layout::{
        AgentOpensAs, Content, Facet, PrimarySlot, RebindPolicy, Slot, SlotResolution, SuggestedLayout, ViewSpec, PRIMARY_SLOT,
    },
    target_resolution::{PortableResolution, SavedResolution},
    template_config::{parse_template_config_kdl, TemplateConfigCatalog},
    variables::{set_from, unused_name, Variable},
    versioned::{commit_over_stale, Clock, CommitError, Versioned},
    view_kinds::view_kind,
    workspace::{Started, Subject, WorkspaceRecord},
    workspace_layout::{LayoutPlan, Planner},
    DisplayVariableValue, EntityRef, MaterializeLatentRequest, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, NodeKey,
    PlacementKey, PlacementLoopKey, RailUiAction, WorkspaceId, LOCAL_PROVIDER,
};

mod finished;
mod started;
mod strip;
use finished::Finished;
pub use finished::{Hold, Holder, Running, RunningIn};
pub use started::StartShown;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub position: usize,
    pub name: String,
    pub selected: bool,
}

/// A frontend's request to change the sidebar's logical state, the one way
/// it changes it (docs/design/change-stream.md). Each has a stable name (its
/// serialized tag), which commands such as the Automation Endpoint's map onto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Intent {
    CopySubjectUrl {
        entity: EntityRef,
    },
    /// Activate this appearance, focusing its exact workspace when already live.
    ActivatePlacement {
        key: PlacementKey,
    },
    /// Open the subject in its best workspace (item_actions::best_workspace):
    /// focus one that can focus it, else open its own.
    Activate {
        entity: EntityRef,
    },
    /// Open the subject in a workspace of its own: focus the one whose
    /// subject it is, else open one.
    OpenOwnWorkspace {
        entity: EntityRef,
    },
    /// Open the subject's primary in a split of the current workspace.
    OpenInSplit {
        entity: EntityRef,
    },
    TogglePlacement {
        key: PlacementKey,
    },
    SetVariable {
        key: PlacementKey,
        name: String,
        value: Option<String>,
    },
    ToggleDisplayVariable {
        name: String,
    },
    /// Open a new subjectless workspace with the Workspace ID the host made,
    /// named `name`, else the lowest "Workspace N" not in use, living in
    /// `home`. A group that is the default group is no home of its own: the
    /// workspace lives in whichever group is the default, so it follows a
    /// new default.
    NewWorkspace {
        workspace: WorkspaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        home: Home,
    },
    /// Open the workspace template `template`, with what it is opened on as
    /// `id` if it is on something: the one workspace of it, open or kept,
    /// else a new one with the Workspace ID the host made. `name` is a new
    /// one's, over the template's.
    OpenTemplate {
        workspace: WorkspaceId,
        template: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Close an open workspace: keep it when `keep`, it has a subject and the
    /// subject hasn't ended (lifecycle::close_outcome), else destroy it.
    /// Open is as last observed: a workspace the host hasn't observed open
    /// (or a kept one) is refused, and nothing changes, so a host observes
    /// before it closes.
    CloseWorkspace {
        workspace: WorkspaceId,
        keep: bool,
    },
    /// Re-home a local workspace, as a row's drop does. Only its record
    /// changes: the host places its row, publishing the home it reads
    /// (wheelhouse_workspace_life) when `life_generation` moves.
    SetWorkspaceHome {
        workspace: WorkspaceId,
        edit: HomeEdit,
    },
    /// Name a workspace: the user's name over its subject's. None (or an
    /// empty name) drops the user's, so its subject's shows again; refused
    /// for a workspace without a subject, which would have no name. Only its
    /// record changes; the host reads the name back from
    /// [`overlay`](Sidebar::overlay).
    RenameWorkspace {
        workspace: WorkspaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Give a workspace a mood, a theme's code name, over its provider's.
    /// None (or an empty mood) drops the user's. The host resolves it to
    /// colours, reading it back as for a rename.
    SetWorkspaceMood {
        workspace: WorkspaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mood: Option<String>,
    },
    /// Start a convoy from the picker in `workspace`, an open one: run
    /// `flotilla convoy start` with the name Wheelhouse gives the convoy.
    /// A workspace that is only
    /// its picker becomes the convoy's; one that `stays` is left as it is.
    StartConvoy {
        workspace: WorkspaceId,
        start: ConvoyStart,
        #[serde(default)]
        stays: bool,
    },
    /// Open the workspace of the convoy started by a picker that stays, once
    /// flotilla publishes it. Refused while it isn't published yet.
    OpenStartedConvoy {
        workspace: WorkspaceId,
    },
    /// Start again what was started in `workspace` and failed.
    RetryStart {
        workspace: WorkspaceId,
    },
    /// Remove an ended row (lifecycle::CloseKind::Remove): destroy every
    /// workspace on its path, open or kept, so nothing keeps it. Refused
    /// for a subject that hasn't ended, or one no workspace keeps.
    RemoveEnded {
        entity: EntityRef,
    },
    /// Turn one of the Show filters of the level under `key` on or off
    /// (sidebar-rules.md, decision 12). The top level is the default key.
    SetLevelShow {
        key: PlacementKey,
        name: String,
        show: bool,
    },
    /// Sort the level under `key` by one of the sorts its rule offers, or
    /// (None) in the person's own order: the one they last dragged, else as
    /// it is shown now (decision 10).
    SetLevelSort {
        key: PlacementKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<String>,
    },
    /// Close every workspace of the group of finished crews `key`, for good,
    /// but those pinned or something a person started still runs in: a
    /// [`HostEffect::Say`] names these (decision 15).
    CloseFinished {
        key: PlacementKey,
    },
    /// Place a dropped row in its sibling run (the run `loop_key` names,
    /// in shown order) and save the run's order: beside a sibling, or at an
    /// index. The row may be new to the run, as a ghost or workspace just
    /// dropped on a group is.
    PlaceRow {
        loop_key: PlacementLoopKey,
        entity: EntityRef,
        #[serde(flatten)]
        place: RowPlace,
    },
    /// Edit the local sections, groups and pins (locals.rs), by the edit's
    /// own name (`add-group`, `move-pin`, ...).
    #[serde(untagged)]
    EditLocals(Edit),
}

/// One item of a level's view menu: what it says, how it shows, and the
/// intent choosing it sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LevelMenuItem {
    pub label: String,
    pub kind: LevelMenuKind,
    pub checked: bool,
    pub intent: Intent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LevelMenuKind {
    /// A Show filter: on or off.
    Check,
    /// One of the level's orders: the chosen one is checked.
    Radio,
}

/// The name [`Sidebar::dispatch`]'s callers use; it goes with `dispatch`.
pub type Action = Intent;

impl Intent {
    /// Its stable name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::CopySubjectUrl { .. } => "copy-subject-url",
            Self::ActivatePlacement { .. } => "activate-placement",
            Self::Activate { .. } => "activate",
            Self::OpenOwnWorkspace { .. } => "open-own-workspace",
            Self::OpenInSplit { .. } => "open-in-split",
            Self::TogglePlacement { .. } => "toggle-placement",
            Self::SetVariable { .. } => "set-variable",
            Self::ToggleDisplayVariable { .. } => "toggle-display-variable",
            Self::NewWorkspace { .. } => "new-workspace",
            Self::OpenTemplate { .. } => "open-template",
            Self::CloseWorkspace { .. } => "close-workspace",
            Self::SetWorkspaceHome { .. } => "set-workspace-home",
            Self::RenameWorkspace { .. } => "rename-workspace",
            Self::SetWorkspaceMood { .. } => "set-workspace-mood",
            Self::StartConvoy { .. } => "start-convoy",
            Self::OpenStartedConvoy { .. } => "open-started-convoy",
            Self::RetryStart { .. } => "retry-start",
            Self::RemoveEnded { .. } => "remove-ended",
            Self::SetLevelShow { .. } => "set-level-show",
            Self::SetLevelSort { .. } => "set-level-sort",
            Self::CloseFinished { .. } => "close-finished",
            Self::PlaceRow { .. } => "place-row",
            Self::EditLocals(edit) => edit.name(),
        }
    }
}

/// What became of an intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "receipt", rename_all = "kebab-case")]
pub enum IntentReceipt {
    /// Applied. Its changes arrive in deltas, the first delta that lists
    /// `request` holding the last of them; the effects are the platform's
    /// to carry out for the frontend that sent it.
    Accepted { request: u64, effects: Vec<HostEffect> },
    /// Not applied, and nothing changed.
    Refused { reason: String },
}

/// In-process/FFI messages for a presentation client. This is separate from
/// the producer metadata-patch protocol and its HTTP/UDS transport.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "kebab-case")]
pub enum Request {
    Configure {
        kdl: String,
    },
    /// Apply patches from `provider` (a subscription ID).
    Apply {
        now_ms: u64,
        provider: String,
        patches: Vec<MetadataPatch>,
    },
    Tick {
        now_ms: u64,
    },
    RetractProvider {
        provider: String,
    },
    SetProviderStale {
        provider: String,
        stale: bool,
    },
    Observe {
        workspaces: Vec<Workspace>,
        panes: Vec<PaneObservation>,
    },
    Dispatch {
        action: Action,
    },
    Complete {
        request_id: u64,
        workspace_id: Option<WorkspaceId>,
        error: Option<String>,
    },
    RegisterWorkspace {
        workspace_id: WorkspaceId,
    },
    ForgetWorkspace {
        workspace_id: WorkspaceId,
    },
    SetDisplayVariable {
        name: String,
        value: Option<DisplayVariableValue>,
    },
    SetLocal {
        entity: EntityRef,
        facts: BTreeMap<String, MetadataValue>,
    },
    RemoveLocal {
        entity: EntityRef,
    },
    ImportRecord {
        name: String,
        record: String,
    },
    Snapshot,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub snapshot: Snapshot,
    pub effects: Vec<HostEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "kebab-case")]
pub enum HostEffect {
    OpenUrl {
        url: String,
    },
    CopyUrl {
        url: String,
    },
    /// Run this command (program first) and let it finish on its own.
    RunCommand {
        argv: Vec<String>,
    },
    Focus {
        request_id: u64,
        workspace_id: WorkspaceId,
    },
    Materialize {
        request_id: u64,
        entity: EntityRef,
        name: String,
        /// What to run; none for a workspace subject whose provider hasn't
        /// said yet: the host opens the workspace with its primary slot
        /// unfilled, and it fills in once the recipe arrives. Also none while
        /// the primary resolves to a direct Cleat session, which the first
        /// plan of the primary slot fills.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipe: Option<String>,
        cwd: Option<String>,
        /// Managed-content target this recipe resolves, when the entity opts
        /// into managed primary content and is ready. Hosts record it as the
        /// applied target so the first reconciliation sees current content.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        primary_target: Option<String>,
        /// The subject's Kept Workspace, which the host reopens (and
        /// completes with) rather than making a new one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<WorkspaceId>,
    },
    /// Make a workspace with this ID and name, and show it: with default
    /// panels, or, when `arranged`, those the core has for it.
    OpenWorkspace {
        workspace: WorkspaceId,
        name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        arranged: bool,
    },
    /// Open a Kept Workspace again, as it was, and show it.
    ReopenWorkspace {
        workspace: WorkspaceId,
    },
    /// Close a workspace: keep its layout when `kept` (the host's
    /// `detached_workspace`), else discard it.
    CloseWorkspace {
        workspace: WorkspaceId,
        kept: bool,
    },
    /// Show this workspace, after a close.
    ShowWorkspace {
        workspace: WorkspaceId,
    },
    /// Open the subject's primary in a split of the workspace shown: run
    /// `recipe` in `cwd`, or, with no recipe, wait for its provider's.
    OpenInSplit {
        entity: EntityRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipe: Option<String>,
        cwd: Option<String>,
    },
    /// Say this where the person sees it: what became of what they asked.
    Say {
        text: String,
    },
    /// Read the row of `entity`, a finished crew, by its address, over the
    /// connection its provider's tables are read on, then
    /// [`Sidebar::complete_outcome`] the request with its state.
    ReadOutcome {
        request_id: u64,
        entity: EntityRef,
    },
    /// No materialization is available; the frontend can show its inspector.
    Inspect {
        entity: EntityRef,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationError {
    pub entity: EntityRef,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: u64,
    pub surface: SurfaceSnapshot,
    pub errors: Vec<ActivationError>,
}

enum Pending {
    Focus(EntityRef),
    Materialize(EntityRef, MaterializeLatentRequest),
    /// A verb of its owner's, and the drafts that go once it is done.
    Verb {
        entity: EntityRef,
        drafts: Vec<String>,
    },
    Outcome(EntityRef),
}

/// The picker's origin for a workspace's home. A project row's home is its entity's ID, its address.
fn origin_of(home: EffectiveHome) -> picker::Origin {
    match home {
        EffectiveHome::Project(project) => picker::Origin::Project(project.strip_prefix("project:").unwrap_or(&project).to_owned()),
        EffectiveHome::Group(group) => picker::Origin::Group(group),
    }
}

/// A convoy started by a picker that stays: its address, and the start to
/// remember once flotilla publishes it.
#[derive(Debug, Clone)]
struct Starting {
    address: String,
    provider: Option<String>,
    start: ConvoyStart,
}

/// What a workspace was before the start whose command runs, to go back to if
/// flotilla refuses it.
#[derive(Debug, Clone)]
struct Launching {
    before: Subject,
    started: Option<Started>,
    user_name: Option<String>,
}

#[derive(Default)]
pub struct Sidebar {
    state: ControllerState,
    revision: u64,
    snapshot: OnceCell<Rc<Snapshot>>,
    evaluation: OnceCell<RevisionEvaluation>,
    details: RefCell<BTreeMap<EntityRef, Option<DetailCard>>>,
    next_request: u64,
    pending: BTreeMap<u64, Pending>,
    /// The newest first, at most one for each entity.
    errors: Vec<ActivationError>,
    retained_paths: BTreeMap<WorkspaceId, BTreeSet<EntityRef>>,
    retained_paths_revision: Option<u64>,
    /// Each registered workspace's record (`workspace/<id>`).
    workspaces: BTreeMap<WorkspaceId, WorkspaceEntry>,
    /// Local sections, groups and refs, with their facts.
    local: BTreeMap<EntityRef, BTreeMap<String, MetadataValue>>,
    /// `local` read as sections, groups and pins, and when that last changed.
    locals: Locals,
    locals_generation: u64,
    /// The host wants a default group kept (see [`Locals::ensure_default`]).
    keeps_default_group: bool,
    /// Local workspaces published as the host's entities, once it asks
    /// ([`publish_local_workspaces`](Self::publish_local_workspaces)).
    publisher: Option<Publisher>,
    /// When the observed tabs last changed.
    tabs_generation: u64,
    /// The Workspace ID the next close leaving none open opens
    /// ([`set_spare_workspace`](Self::set_spare_workspace)).
    spare_workspace: Option<WorkspaceId>,
    /// When a workspace was last registered or forgotten, for
    /// [`record_names_generation`](Self::record_names_generation).
    records_changed: u64,
    /// Every revision and generation comes from this clock.
    clock: Clock,
    /// The Dashboard's state as of the last change (see
    /// [`invalidate`](Self::invalidate)), for the dashboard record.
    dashboard: Versioned<DashboardState>,
    /// Fact keys the configured placement reads, kept in subject records.
    placement_keys: BTreeSet<String>,
    pub managed: ManagedContent,
    following: Following,
    /// When workspace content outside the records last changed: managed
    /// content's resolutions, or a workspace forgotten.
    content_changed: u64,
    /// When a workspace was last forgotten, for [`life_generation`](Self::life_generation).
    lives_changed: u64,
    /// When a registered workspace's subject's label last changed, for
    /// [`overlay_revision`](Self::overlay_revision).
    names_changed: u64,
    /// The Dashboard's sidebar arrangement, and what its last
    /// reconciliation did.
    sidebar_arrangement: Versioned<SidebarArrangement>,
    sidebar_report: Report,
    /// Each subscription's last delivered snapshot and the revision it saw.
    subscriptions: BTreeMap<SubscriptionId, Subscription>,
    next_subscription: u64,
    next_intent: u64,
    /// Each picker that stays and started a convoy, until flotilla publishes
    /// the convoy or refuses the start.
    starting: BTreeMap<WorkspaceId, Starting>,
    /// The workspaces whose start flotilla is being asked for.
    launching: BTreeMap<WorkspaceId, Launching>,
    /// Those whose failed start is being changed.
    changing: BTreeSet<WorkspaceId>,
    /// The provider of the row each picker was opened from, where it was one.
    picker_providers: BTreeMap<WorkspaceId, String>,
    /// The machine each stale provider is read through, where there is no route to it.
    unrouted: BTreeMap<String, String>,
    /// Why flotilla refused a picker's last start, until it starts again.
    start_refusals: BTreeMap<WorkspaceId, String>,
    /// What the picker remembers, kept in the dashboard record.
    picker: picker::Memory,
    pub(crate) cards: Cards,
    finished: Finished,
}

#[derive(Default)]
struct Subscription {
    delivered: Option<Rc<Snapshot>>,
    seen: Option<u64>,
    /// Intents accepted since the last delta, for the next one to list. They
    /// accumulate until a poll, as the delivered snapshot is held until one.
    intents: Vec<u64>,
}

#[derive(Default)]
struct WorkspaceEntry {
    record: WorkspaceRecord,
    /// Retained subjects a producer published at the last refresh.
    observed: BTreeSet<EntityRef>,
    /// Its subject's label at the last refresh that saw the subject change.
    subject_name: Option<String>,
    /// The variables its template's slots set, read from the template while
    /// it is open and never saved.
    template_variables: BTreeMap<String, Variable>,
}

impl WorkspaceEntry {
    /// The Slots that set variable `name`, each with the output it sets it
    /// from.
    fn setters<'a>(&'a self, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> + Clone {
        let variables = [self.template_variables.get(name), self.record.slots.get().variables.get(name)];
        variables.into_iter().flatten().flat_map(|variable| &variable.set_by).map(|(slot, from)| (slot.as_str(), from.as_str()))
    }

    fn has_variable(&self, name: &str) -> bool {
        self.template_variables.contains_key(name) || self.record.slots.get().variables.contains_key(name)
    }
}

/// The kinds of local entities: sections, groups and refs people make, which
/// the core owns and keeps in the dashboard record.
pub const LOCAL_KINDS: [&str; 3] = [system::SECTION, system::GROUP, system::REF];
const SOURCE_LOCAL: &str = "andamento-local";

impl Sidebar {
    pub fn handle(&mut self, request: Request) -> Result<Response, String> {
        let effects = match request {
            Request::Configure { kdl } => {
                self.configure(&kdl)?;
                vec![]
            }
            Request::Apply { now_ms, provider, patches } => {
                self.apply(now_ms, &provider, patches)?;
                vec![]
            }
            Request::Tick { now_ms } => {
                self.tick(now_ms);
                vec![]
            }
            Request::RetractProvider { provider } => {
                self.retract_provider(&provider);
                vec![]
            }
            Request::SetProviderStale { provider, stale } => {
                self.set_provider_stale(&provider, stale);
                vec![]
            }
            Request::Observe { workspaces, panes } => {
                self.observe(workspaces, panes);
                vec![]
            }
            Request::Dispatch { action } => self.dispatch(action)?,
            Request::Complete { request_id, workspace_id, error } => {
                self.complete(
                    request_id,
                    match error {
                        Some(error) => Err(error),
                        None => Ok(workspace_id),
                    },
                );
                vec![]
            }
            Request::RegisterWorkspace { workspace_id } => {
                self.register_workspace(workspace_id);
                vec![]
            }
            Request::ForgetWorkspace { workspace_id } => {
                self.forget_workspace(workspace_id);
                vec![]
            }
            Request::SetDisplayVariable { name, value } => {
                self.set_display_variable(&name, value)?;
                vec![]
            }
            Request::SetLocal { entity, facts } => {
                self.set_local(entity, facts)?;
                vec![]
            }
            Request::RemoveLocal { entity } => {
                self.remove_local(&entity);
                vec![]
            }
            Request::ImportRecord { name, record } => {
                self.import_record(&name, &record)?;
                vec![]
            }
            Request::Snapshot => vec![],
        };
        Ok(Response { snapshot: self.snapshot(), effects })
    }

    pub fn new(config_kdl: &str) -> Result<Self, String> {
        let mut sidebar = Self::default();
        sidebar.configure(config_kdl)?;
        Ok(sidebar)
    }

    /// Validate the template catalog before replacing the active configuration.
    pub fn configure(&mut self, config_kdl: &str) -> Result<(), String> {
        let templates = parse_template_config_kdl(config_kdl).map_err(|e| e.to_string())?;
        let catalog = TemplateConfigCatalog::with_bundled_defaults(templates);
        catalog.check_opens().map_err(|e| e.to_string())?;
        self.state.set_template_catalog(Some(catalog));
        self.placement_keys = self.state.placement_fact_keys();
        // How a finished crew ended, and why one failed, which its row says
        // after a restart.
        self.placement_keys.extend([KEY_SUBJECT_STATE, KEY_CONVOY_MESSAGE].map(str::to_owned));
        self.invalidate();
        self.follow_sidebar_declarations();
        // Workspace templates may have changed every workspace's slots and
        // layout.
        self.refresh_all_content(true, None);
        Ok(())
    }

    /// Prefer primaries' direct Cleat endpoints (the default), or their
    /// command recipes, a user setting while direct attach is new; a subject
    /// with only one way in keeps it. Open primaries rebind to the other way
    /// in, as when an endpoint comes or goes.
    pub fn set_direct_attach(&mut self, enabled: bool) {
        if self.state.set_direct_attach(enabled) {
            self.refresh_all_content(true, None);
        }
    }

    /// Open primaries on this Facet of their entity's own when it has it
    /// ready, else as [`AgentOpensAs::Automatic`] picks: a user setting.
    /// Open primaries rebind to the Facet it picks now.
    pub fn set_agent_opens_as(&mut self, opens_as: AgentOpensAs) {
        if self.state.set_agent_opens_as(opens_as) {
            self.refresh_all_content(true, None);
        }
    }

    /// Apply a drained batch from `provider`, the subscription ID the host
    /// received it on, before requesting a snapshot. The provider is stamped
    /// over every entity the patches name; a patch never names its own. Time
    /// is monotonic milliseconds in this instance, supplied by the host.
    pub fn apply(&mut self, now_ms: u64, provider: &str, patches: impl IntoIterator<Item = MetadataPatch>) -> Result<(), String> {
        if provider.is_empty() || provider == LOCAL_PROVIDER {
            return Err(format!("a provider needs a name other than {:?}", LOCAL_PROVIDER));
        }
        self.apply_patches(now_ms, Some(provider), patches);
        Ok(())
    }

    /// Advance time without facts, expiring what has lapsed.
    pub fn tick(&mut self, now_ms: u64) {
        // With this revision's upkeep done, only a lapse gives it more to do.
        if self.retained_paths_revision == Some(self.revision) && !self.state.lapses_by(now_ms) {
            self.state.advance_time(now_ms);
            return;
        }
        self.apply_patches(now_ms, None, []);
    }

    /// Remove all of a provider's facts at once, as when its subscription is
    /// removed. What open workspaces and refs showed of its entities is
    /// retained, as when facts expire: a workspace keeps its subject and its
    /// row stays where it was, and a ref keeps presenting its target.
    /// Returns whether anything changed.
    pub fn retract_provider(&mut self, provider: &str) -> bool {
        let subjects = self.state.workspace_subjects();
        if !subjects.is_empty() {
            // Paths come from the current snapshot; make sure there is one.
            self.snapshot_shared();
        }
        let mut changed = self.retain_workspace_paths(&subjects);
        // A workspace bound to its subject by the provider's own facts keeps
        // the binding.
        for (id, subject) in &subjects {
            if subject.provider == provider {
                changed |= self.state.bind_workspace_subject(*id, Some(subject));
            }
        }
        changed |= self.state.retract_provider(provider);
        self.maintain(changed);
        changed
    }

    /// Mark a provider stale, when its connection drops, or fresh again when
    /// it returns. A stale provider's facts are kept, and snapshot nodes and
    /// detail fields presenting its entities are flagged stale. Its leased
    /// non-entity facts don't expire while it is stale; fresh again, each
    /// renews its lease from now, so one it doesn't reassert expires a TTL
    /// later. Returns whether the provider's state changed.
    pub fn set_provider_stale(&mut self, provider: &str, stale: bool) -> bool {
        let changed = self.state.set_provider_stale(provider, stale);
        if changed {
            self.maintain(true);
            if !stale {
                self.ask_again(provider);
                self.heard_from(provider);
            }
        }
        changed
    }

    /// Says that what keeps `provider` stale is that there is no route to `host`, the one machine
    /// it is read through; or, with none, that it is something else.
    pub fn set_provider_unrouted(&mut self, provider: &str, host: Option<&str>) {
        if self.unrouted.get(provider).map(String::as_str) == host {
            return;
        }
        match host {
            Some(host) => drop(self.unrouted.insert(provider.to_owned(), host.to_owned())),
            None => drop(self.unrouted.remove(provider)),
        }
        self.invalidate();
    }

    /// That `provider` is out of reach, in words, while it is.
    fn out_of_reach(&self, provider: &str) -> Option<String> {
        self.state.provider_is_stale(provider).then(|| {
            let what = self.unrouted.get(provider).map_or("the fleet", String::as_str);
            format!("Can't reach {what}. Still trying.")
        })
    }

    pub fn provider_is_stale(&self, provider: &str) -> bool {
        self.state.provider_is_stale(provider)
    }

    fn apply_patches(&mut self, now_ms: u64, provider: Option<&str>, patches: impl IntoIterator<Item = MetadataPatch>) {
        let _phase = profile::span("apply");
        let maintenance = profile::span("workspace-maintenance");
        let subjects = self.state.workspace_subjects();
        let mut changed = self.retain_workspace_paths(&subjects);
        drop(maintenance);
        changed |= self.state.advance_time(now_ms);
        let patch_phase = profile::span("patch-application");
        if let Some(provider) = provider {
            for patch in patches {
                changed |= self.state.apply_provider_patch(provider, patch);
            }
        }
        drop(patch_phase);
        let maintenance = profile::span("workspace-maintenance");
        changed |= self.state.refresh_retained_subjects();
        changed |= self.state.mark_ended_workspace_paths(&self.retained_paths, &subjects);
        changed |= self.follow_shown_crew(&subjects);
        drop(maintenance);
        if changed {
            self.invalidate();
            self.tell_refusals_without_a_row();
        }
        self.refresh_workspace_records();
        if changed {
            self.refresh_content();
        }
        self.follow_started();
        if let Some(provider) = provider.filter(|_| changed) {
            self.heard_from(provider);
        }
    }

    fn retain_workspace_paths(&mut self, subjects: &BTreeMap<WorkspaceId, EntityRef>) -> bool {
        fn collect(nodes: &[Rc<PlacementNode>], ancestors: &mut Vec<EntityRef>, paths: &mut BTreeMap<WorkspaceId, BTreeSet<EntityRef>>) {
            for node in nodes {
                // The core's own kinds (`.`-prefixed: workspaces, sections,
                // groups, refs) are never retained: the host retracts them, and
                // a ghost must not outlive its removal because its target is
                // open.
                let subject = !system::is_system(&node.entity.kind);
                if subject {
                    ancestors.push(node.entity.clone());
                }
                if let PresentationState::Live { workspace_id, .. } = node.state {
                    paths.entry(workspace_id).or_default().extend(ancestors.iter().cloned());
                }
                collect(&node.children, ancestors, paths);
                if subject {
                    ancestors.pop();
                }
            }
        }
        if self.retained_paths_revision != Some(self.revision) && !subjects.is_empty() {
            if let Some(snapshot) = self.snapshot.get() {
                let mut paths = BTreeMap::new();
                for section in &snapshot.surface.sections {
                    collect(&section.nodes, &mut Vec::new(), &mut paths);
                }
                self.retained_paths
                    .extend(paths.into_iter().filter(|(id, path)| subjects.get(id).is_some_and(|subject| path.contains(subject))));
                self.retained_paths_revision = Some(self.revision);
            }
        }
        // A workspace with no path yet, still open for the subject its record
        // names, takes its recorded path: so a restored row is drawn where it
        // was before any producer publishes it. A path from a snapshot
        // replaces it.
        for (id, entry) in &self.workspaces {
            let subject = entry.record.subject.get();
            if subject.entity.is_some()
                && subjects.get(id) == subject.entity.as_ref()
                && !subject.retained.is_empty()
                && !self.retained_paths.contains_key(id)
            {
                self.retained_paths.insert(*id, subject.retained.keys().cloned().collect());
            }
        }
        self.retained_paths.retain(|id, _| subjects.contains_key(id));
        let saved = self.saved_subjects();
        let mut retained: BTreeSet<EntityRef> = self.retained_paths.values().flatten().cloned().collect();
        let workspaces = self.state.set_workspace_retained(retained.clone());
        retained.extend(self.ref_targets());
        self.state.retain_workspace_paths(retained, &saved) | workspaces
    }

    /// The entities local refs (pins) present. They are retained like the
    /// subjects on open workspace paths, so a ref keeps presenting its target
    /// when the target's facts go away.
    fn ref_targets(&self) -> impl Iterator<Item = EntityRef> + '_ {
        self.local
            .iter()
            .filter(|(entity, _)| entity.kind == system::REF)
            .filter_map(|(_, facts)| match facts.get(system::TARGET) {
                Some(MetadataValue::EntityRefs(refs)) if refs.len() == 1 => Some(refs[0].clone()),
                _ => None,
            })
            .filter(|target| !system::is_system(&target.kind))
    }

    /// Subjects recorded by every workspace record. Where records disagree, an
    /// end wins, then the latest sighting.
    fn saved_subjects(&self) -> BTreeMap<EntityRef, SubjectRecord> {
        let mut saved = BTreeMap::<EntityRef, SubjectRecord>::new();
        for entry in self.workspaces.values() {
            for (entity, record) in &entry.record.subject.get().retained {
                let newer =
                    saved.get(entity).is_none_or(|current| (record.ended, record.last_seen_ms) > (current.ended, current.last_seen_ms));
                if newer {
                    saved.insert(entity.clone(), record.clone());
                }
            }
        }
        saved
    }

    /// Full host topology, including selected workspace. Closing a workspace
    /// removes its local presentation, not the separately published entity.
    pub fn observe(&mut self, workspaces: Vec<Workspace>, panes: Vec<PaneObservation>) {
        let open: Vec<_> = workspaces.iter().map(|w| w.id).collect();
        self.managed.retain_workspaces(&open);
        self.following.retain_workspaces(|id| open.contains(id));
        let mut changed = self.state.observe_workspaces(
            workspaces
                .into_iter()
                .map(|w| ControllerTab { tab_id: w.id, position: w.position, name: w.name, active: w.selected })
                .collect(),
        );
        if changed {
            self.tabs_generation = self.clock.tick();
        }
        changed |= self.state.observe_panes(panes);
        let subjects = self.state.workspace_subjects();
        if changed {
            // The first host topology observation establishes an open workspace
            // and captures its subject before any later producer-removal drain.
            // Rebuild paths from the new topology before publishing one revision.
            self.snapshot.take();
            self.evaluation.take();
            self.details.get_mut().clear();
            self.retained_paths_revision = None;
            if !subjects.is_empty() {
                self.snapshot_shared();
            }
        }
        changed |= self.retain_workspace_paths(&subjects);
        changed |= self.state.mark_ended_workspace_paths(&self.retained_paths, &subjects);
        changed |= self.follow_shown_crew(&subjects);
        if changed {
            self.invalidate();
        }
        self.refresh_workspace_records();
        if changed {
            self.refresh_content();
        }
        self.publish_workspaces();
    }

    /// Replace terminal directory observations after supplying workspace topology.
    /// Matching is exact and host-normalized; explicit workspace identity wins.
    /// Several terminal directories may belong to one workspace. Associations
    /// only affect focus/presentation and never enroll content for replacement.
    pub fn observe_workdirs(&mut self, workdirs: Vec<(WorkspaceId, String)>) {
        if self.state.observe_workdirs(workdirs) {
            self.invalidate();
        }
    }

    /// Declare a workspace the host created itself, such as one the user made,
    /// that never went through a materialize effect. A successful materialize
    /// completion registers its workspace too. The host supplies the ID;
    /// The core never generates one. Registration is independent of topology:
    /// either may come first, and closing a workspace does not forget it.
    /// It does not change the snapshot or its revision. The workspace gets a
    /// record, `workspace/<id>`. Returns whether the ID was new.
    pub fn register_workspace(&mut self, id: WorkspaceId) -> bool {
        let new = self.ensure_workspace(id);
        self.refresh_workspace_records();
        self.refresh_content();
        self.publish_workspaces();
        new
    }

    /// Give a workspace a record if it has none. Returns whether it was new.
    fn ensure_workspace(&mut self, id: WorkspaceId) -> bool {
        if self.workspaces.contains_key(&id) {
            return false;
        }
        let mut entry = WorkspaceEntry::default();
        // A record's generation is nonzero from the start.
        entry.record.subject.restamp(&mut self.clock);
        self.workspaces.insert(id, entry);
        self.records_changed = self.clock.tick();
        // Which workspaces are registered is part of every Life's generation.
        self.lives_changed = self.records_changed;
        true
    }

    /// The host deleted the workspace rather than keeping it. Returns whether
    /// it was registered.
    pub fn forget_workspace(&mut self, id: WorkspaceId) -> bool {
        let forgotten = self.workspaces.remove(&id).is_some();
        if forgotten {
            self.picker_providers.remove(&id);
            self.launching.remove(&id);
            self.changing.remove(&id);
            self.start_refusals.remove(&id);
            self.following.retain_workspaces(|live| *live != id);
            self.content_changed = self.clock.tick();
            self.lives_changed = self.content_changed;
            self.records_changed = self.content_changed;
            self.publish_workspaces();
        }
        forgotten
    }

    /// The generation of every workspace's [`Life`], and of which are
    /// registered: it changes whenever any does. Cheap enough to read every
    /// frame. A home's effective group also follows the local groups.
    pub fn life_generation(&self) -> u64 {
        self.workspaces.values().map(|entry| entry.record.life.generation()).fold(self.lives_changed, u64::max)
    }

    /// A registered workspace's [`Life`], and its one home (none for a
    /// subject workspace).
    pub fn workspace_life(&self, workspace: WorkspaceId) -> Result<(Life, Option<EffectiveHome>), String> {
        let record = self.workspace(workspace)?;
        Ok((record.life.get().clone(), lifecycle::effective_home(record, &Groups::of(&self.locals))))
    }

    /// Seed the lifecycle part of a record that has none (`kept` unknown:
    /// written before it existed, or registered by the host), from what the
    /// host has. Returns whether it was seeded; a seeded part is the core's.
    pub fn seed_life(&mut self, workspace: WorkspaceId, kept: bool, home: Home) -> Result<bool, String> {
        let home = home.normalized();
        let seeded = self.with_workspace(workspace, |record, clock, _, _| {
            Ok::<_, String>(record.life.get().kept.is_none() && record.life.follow(clock, |life| *life = Life { kept: Some(kept), home }))
        });
        self.publish_workspaces();
        seeded
    }

    /// The name the core resolves for a registered workspace: the user's,
    /// else its subject's, else the one the host observed.
    fn resolved_name(&self, id: WorkspaceId) -> Option<String> {
        let overlay = self.overlay(id).ok()?;
        overlay
            .name
            .or(overlay.subject_name)
            .or_else(|| self.state.workspaces().iter().find(|tab| tab.tab_id == id).map(|tab| tab.name.clone()))
    }

    /// The open workspaces in the order the host last observed, and the one
    /// it shows.
    fn observed_order(&self) -> (Vec<WorkspaceId>, Option<WorkspaceId>) {
        let mut tabs: Vec<_> = self.state.workspaces().iter().collect();
        tabs.sort_by_key(|tab| tab.position);
        (tabs.iter().map(|tab| tab.tab_id).collect(), tabs.iter().find(|tab| tab.active).map(|tab| tab.tab_id))
    }

    fn new_workspace(&mut self, id: WorkspaceId, name: Option<String>, home: Home) -> Result<Vec<HostEffect>, String> {
        if self.workspaces.contains_key(&id) {
            return Err(format!("workspace {id} is already registered"));
        }
        let mut home = home.normalized();
        let groups = Groups::of(&self.locals);
        // A new workspace in the default group has no group of its own.
        if home.group.as_deref() == Some(groups.default_group()) {
            home.group = None;
        }
        let name = name.filter(|name| !name.is_empty()).unwrap_or_else(|| self.unused_name());
        self.ensure_workspace(id);
        let entry = self.workspaces.get_mut(&id).expect("just registered");
        entry.record.life.follow(&mut self.clock, |life| *life = Life { kept: Some(false), home });
        entry.record.set_name(&mut self.clock, Some(name.clone()));
        Ok(vec![HostEffect::OpenWorkspace { workspace: id, name, arranged: false }])
    }

    fn open_template(
        &mut self,
        id: WorkspaceId,
        template: &str,
        on: Option<String>,
        name: Option<String>,
    ) -> Result<Vec<HostEffect>, String> {
        // A template on nothing in particular is on itself: an entity has an ID.
        let subject = EntityRef::local(template, on.as_deref().filter(|on| !on.is_empty()).unwrap_or(template));
        if self.state.workspace_template(template, &self.state.entity_facts(&subject)).is_none() {
            return Err(format!("no workspace template is for {template:?}"));
        }
        let (open, _) = self.observed_order();
        if let Some((&workspace, entry)) = self.workspaces.iter_mut().find(|(_, entry)| entry.record.subject() == Some(&subject)) {
            if open.contains(&workspace) {
                return Ok(vec![HostEffect::ShowWorkspace { workspace }]);
            }
            entry.record.life.follow(&mut self.clock, |life| life.kept = Some(false));
            self.refresh_all_content(false, Some(workspace));
            return Ok(vec![HostEffect::ReopenWorkspace { workspace }]);
        }
        if self.workspaces.contains_key(&id) {
            return Err(format!("workspace {id} is already registered"));
        }
        let name = name.filter(|name| !name.is_empty());
        self.ensure_workspace(id);
        let entry = self.workspaces.get_mut(&id).expect("just registered");
        entry.record.life.follow(&mut self.clock, |life| life.kept = Some(false));
        entry.record.follow_subject(&mut self.clock, Subject { entity: Some(subject.clone()), retained: BTreeMap::new() });
        entry.record.set_name(&mut self.clock, name.clone());
        self.state.bind_workspace_subject(id, Some(&subject));
        self.refresh_all_content(false, Some(id));
        let name = name.or_else(|| self.state.subject_label(&subject)).unwrap_or_else(|| template.to_owned());
        Ok(vec![HostEffect::OpenWorkspace { workspace: id, name, arranged: true }])
    }

    /// What a new workspace is called when nothing names it.
    pub fn unused_name(&self) -> String {
        let names: Vec<String> = self.workspaces.keys().filter_map(|id| self.resolved_name(*id)).collect();
        lifecycle::default_name(names.iter().map(String::as_str))
    }

    fn close_workspace(&mut self, id: WorkspaceId, keep: bool) -> Result<Vec<HostEffect>, String> {
        let record = self.workspace(id)?;
        if record.life.get().kept == Some(true) {
            return Err(format!("workspace {id} is kept, not open"));
        }
        let (order, shown) = self.observed_order();
        if !order.contains(&id) {
            return Err(format!("workspace {id} is not open"));
        }
        let ended = record.subject().is_some_and(|subject| self.state.subject_ended(subject));
        let closed = lifecycle::close_outcome(record, keep, ended);
        let next = lifecycle::next_shown(&order, shown, id);
        match closed {
            Closed::Kept => {
                let entry = self.workspaces.get_mut(&id).expect("registered");
                entry.record.life.follow(&mut self.clock, |life| life.kept = Some(true));
            }
            Closed::Destroyed => {
                self.forget_workspace(id);
            }
        }
        let mut effects = vec![HostEffect::CloseWorkspace { workspace: id, kept: closed == Closed::Kept }];
        effects.extend(next.map(|workspace| HostEffect::ShowWorkspace { workspace }));
        Ok(effects)
    }

    /// Whether removing `entity` as ended would act: it has ended, and a
    /// workspace keeps it.
    pub(crate) fn removable_ended(&self, entity: &EntityRef) -> bool {
        self.state.subject_ended(entity) && self.retained_paths.values().any(|path| path.contains(entity))
    }

    fn remove_ended(&mut self, entity: &EntityRef) -> Result<Vec<HostEffect>, String> {
        if !self.state.subject_ended(entity) {
            return Err(format!("{} has not ended", entity.id));
        }
        let keeping: Vec<WorkspaceId> = self.retained_paths.iter().filter(|(_, path)| path.contains(entity)).map(|(id, _)| *id).collect();
        if keeping.is_empty() {
            return Err(format!("no workspace keeps {}", entity.id));
        }
        // Each is closable before any is closed, so a refusal changes nothing.
        let (order, _) = self.observed_order();
        for id in &keeping {
            let kept = self.workspace(*id)?.life.get().kept == Some(true);
            if !kept && !order.contains(id) {
                return Err(format!("workspace {id} is not open"));
            }
        }
        let mut effects = Vec::new();
        for id in keeping {
            let kept = self.workspaces.get(&id).is_some_and(|entry| entry.record.life.get().kept == Some(true));
            if kept {
                // Not open: its layout goes, and nothing is shown instead.
                self.forget_workspace(id);
                effects.push(HostEffect::CloseWorkspace { workspace: id, kept: false });
            } else {
                // Open: closed as its row's close would, ended so destroyed.
                effects.extend(self.close_workspace(id, false)?);
            }
            // Neither close drops its path; the next observe would, so the
            // row goes now rather than after it.
            self.retained_paths.remove(&id);
        }
        Ok(effects)
    }

    fn set_workspace_home(&mut self, id: WorkspaceId, edit: HomeEdit) -> Result<Vec<HostEffect>, String> {
        let record = self.workspace(id)?;
        if !record.is_local() {
            return Err(format!("workspace {id} has a subject, so no home"));
        }
        let edit = match edit {
            HomeEdit::Group(group) if group.is_empty() => return Err("a group needs an ID".into()),
            HomeEdit::Project(project) => HomeEdit::Project(project.filter(|project| !project.is_empty())),
            edit => edit,
        };
        let entry = self.workspaces.get_mut(&id).expect("registered");
        entry.record.life.follow(&mut self.clock, |life| life.home.edit(edit));
        Ok(vec![])
    }

    /// A convoy's workspace is renamed by renaming its convoy (flotilla
    /// `convoy.rename`, #4959): the title shows on its row once flotilla
    /// publishes it, and the user's own name goes so that it does.
    fn rename_workspace(&mut self, id: WorkspaceId, name: Option<String>) -> Result<Vec<HostEffect>, String> {
        let subject = self.workspace(id)?.subject().cloned();
        // A convoy's name is its title, renamed at its home; clearing a name,
        // or a convoy whose home isn't known yet, stays a name of the user's.
        let title = name.as_deref().filter(|name| !name.trim().is_empty());
        if let Some(argv) = subject.as_ref().zip(title).and_then(|(subject, title)| self.state.convoy_rename(subject, title)) {
            self.with_workspace(id, |record, clock, _, _| Ok::<_, String>(record.set_name(clock, None)))?;
            return Ok(vec![HostEffect::RunCommand { argv }]);
        }
        if name.is_none() && subject.is_none() {
            return Err(format!("workspace {id} has no subject to name it"));
        }
        self.with_workspace(id, |record, clock, _, _| Ok::<_, String>(record.set_name(clock, name)))?;
        // A row can say that this is what keeps its crew open, by name.
        if !self.held_crews().is_empty() {
            self.invalidate();
        }
        Ok(vec![])
    }

    fn start_convoy(&mut self, id: WorkspaceId, start: ConvoyStart, stays: bool) -> Result<Vec<HostEffect>, String> {
        start.validate()?;
        if self.starting.contains_key(&id) {
            return Err(format!("workspace {id} has started a convoy already"));
        }
        let (order, _) = self.observed_order();
        if !order.contains(&id) {
            return Err(format!("workspace {id} is not open"));
        }
        if !stays {
            return self.start_in_place(id, start);
        }
        let daemon = self.picker_daemon(id)?;
        let name = start.name(&id.to_bytes());
        // Remembered only once flotilla publishes it: a refused start's
        // choices would refuse the next one too.
        let argv = start.argv(&daemon, &name);
        let provider = self.state.start_provider(self.picker_providers.get(&id).map(String::as_str), &start.project).ok();
        self.starting.insert(id, Starting { address: start.address(&name), provider, start });
        self.start_refusals.remove(&id);
        self.invalidate();
        Ok(vec![HostEffect::RunCommand { argv }])
    }

    /// Why flotilla refused the last start the picker in `workspace` made.
    /// A host asks each frame the picker shows; it allocates nothing.
    pub fn start_refusal(&self, workspace: WorkspaceId) -> Option<&str> {
        self.start_refusals.get(&workspace).map(String::as_str)
    }

    /// What a registered workspace is of, if it has a subject.
    pub fn workspace_subject(&self, workspace: WorkspaceId) -> Option<EntityRef> {
        self.workspaces.get(&workspace)?.record.subject().cloned()
    }

    /// Where the picker in `workspace` was opened: its Workspace Home.
    pub fn picker_origin(&self, workspace: WorkspaceId) -> Result<picker::Origin, String> {
        let record = self.workspace(workspace)?;
        if let Some(started) = record.started.get() {
            return Ok(picker::Origin::Project(started.start.project.clone()));
        }
        Ok(match lifecycle::effective_home(record, &Groups::of(&self.locals)) {
            Some(home) => origin_of(home),
            None => picker::Origin::Outside,
        })
    }

    /// Remembers `start`, which flotilla took, for where its `+` was pressed.
    fn remember_start(&mut self, id: WorkspaceId, start: &ConvoyStart) {
        let home = self.workspaces.get(&id).map(|entry| lifecycle::kept_home(&entry.record, &Groups::of(&self.locals)));
        self.picker.started(&home.map_or(picker::Origin::Outside, origin_of), start);
    }

    /// The picker in `workspace` was opened from a row of `provider`'s, so
    /// its commands go to that row's fleet: a project of the same name in
    /// another is a different one.
    pub fn picker_opened_from(&mut self, workspace: WorkspaceId, provider: String) {
        self.picker_providers.insert(workspace, provider);
    }

    /// The daemon the picker in `workspace` asks and starts at, as
    /// `flotilla`'s arguments ([`AppState::picker_daemon`]).
    pub fn picker_daemon(&self, workspace: WorkspaceId) -> Result<Vec<String>, String> {
        let origin = self.picker_origin(workspace)?;
        let project = match &origin {
            picker::Origin::Project(project) => Some(project.as_str()),
            picker::Origin::Group(_) | picker::Origin::Outside => None,
        };
        let convoy = self.workspace(workspace)?.subject().filter(|_| self.has_start(workspace));
        let provider = convoy.map(|convoy| &convoy.provider).or(self.picker_providers.get(&workspace));
        self.state.picker_daemon(provider.map(String::as_str), project)
    }

    /// What the picker remembers.
    pub fn picker_memory(&self) -> &picker::Memory {
        &self.picker
    }

    /// The address of the convoy the picker in `workspace`, which stays,
    /// started, while it waits for it.
    pub fn started_convoy(&self, workspace: WorkspaceId) -> Option<&str> {
        self.starting.get(&workspace).map(|starting| starting.address.as_str())
    }

    /// That the fleet of the convoy [`started_convoy`](Self::started_convoy) gives is out of reach.
    pub fn started_out_of_reach(&self, workspace: WorkspaceId) -> Option<String> {
        self.out_of_reach(self.starting.get(&workspace)?.provider.as_deref()?)
    }

    /// Whether the convoy the picker in `workspace` started is published,
    /// so [`Intent::OpenStartedConvoy`] would open it. A host asks each
    /// frame the picker waits; it allocates nothing.
    pub fn started_convoy_published(&self, workspace: WorkspaceId) -> bool {
        self.starting.get(&workspace).is_some_and(|starting| self.state.published_entity("convoy", &starting.address).is_some())
    }

    fn open_started_convoy(&mut self, id: WorkspaceId) -> Result<Vec<HostEffect>, String> {
        let address = &self.starting.get(&id).ok_or_else(|| format!("workspace {id} started no convoy"))?.address;
        let convoy = self.state.published_entity("convoy", address).ok_or_else(|| format!("{address} isn't published yet"))?;
        if let Some(starting) = self.starting.remove(&id) {
            self.remember_start(id, &starting.start);
        }
        self.start_refusals.remove(&id);
        self.open(convoy, Opening::OwnWorkspace)
    }

    fn set_workspace_mood(&mut self, id: WorkspaceId, mood: Option<String>) -> Result<Vec<HostEffect>, String> {
        self.with_workspace(id, |record, clock, _, _| Ok::<_, String>(record.set_mood(clock, mood)))?;
        Ok(vec![])
    }

    /// The subject's Kept Workspace, if it has one.
    fn kept_workspace(&self, subject: &EntityRef) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|(_, entry)| entry.record.life.get().kept == Some(true) && entry.record.subject() == Some(subject))
            .map(|(id, _)| *id)
    }

    /// Workspaces the host registered or materialized and has not forgotten.
    pub fn registered_workspaces(&self) -> BTreeSet<WorkspaceId> {
        self.workspaces.keys().copied().collect()
    }

    /// Set the host-owned order of one sibling run, identified by the loop key
    /// every node in it carries. An empty order returns the run to data order.
    pub fn set_sibling_order(&mut self, loop_key: PlacementLoopKey, order: Vec<EntityRef>) -> Result<(), String> {
        for entity in &order {
            entity.check_provider()?;
        }
        self.state.apply_rail_ui_action(RailUiAction::SetSiblingOrder { loop_key, order });
        self.invalidate();
        Ok(())
    }

    /// Whether the level under `key` has an order dragged by hand.
    fn has_own_order(&self, key: &PlacementKey) -> bool {
        self.state.sibling_orders().keys().any(|loop_key| loop_key.parent == *key)
    }

    /// The level under `key`'s runs, each in shown order. The core's own
    /// rows, such as the finished group, end the level whatever its order.
    fn runs_under(&self, key: &PlacementKey) -> BTreeMap<PlacementLoopKey, Vec<EntityRef>> {
        fn walk(nodes: &[Rc<PlacementNode>], key: &PlacementKey, runs: &mut BTreeMap<PlacementLoopKey, Vec<EntityRef>>) {
            for node in nodes {
                if node.loop_key.parent == *key && ![SUMMARY_KIND, FINISHED_KIND].contains(&node.entity.kind.as_str()) {
                    runs.entry(node.loop_key.clone()).or_default().push(node.entity.clone());
                }
                walk(&node.children, key, runs);
            }
        }
        let mut runs = BTreeMap::new();
        for section in &self.snapshot_shared().surface.sections {
            walk(&section.nodes, key, &mut runs);
        }
        runs
    }

    /// The entities of the run `loop_key` names, in shown order.
    fn sibling_run(&mut self, loop_key: &PlacementLoopKey) -> Vec<EntityRef> {
        fn walk(nodes: &[Rc<PlacementNode>], loop_key: &PlacementLoopKey, run: &mut Vec<EntityRef>) {
            for node in nodes {
                if node.loop_key == *loop_key {
                    run.push(node.entity.clone());
                }
                walk(&node.children, loop_key, run);
            }
        }
        let snapshot = self.snapshot_shared();
        let mut run = Vec::new();
        for section in &snapshot.surface.sections {
            walk(&section.nodes, loop_key, &mut run);
        }
        run
    }

    /// Set a declared display variable, or return it to its default with
    /// None, without a snapshot action. Unknown variables and values the
    /// declaration doesn't allow are rejected.
    pub fn set_display_variable(&mut self, name: &str, value: Option<DisplayVariableValue>) -> Result<(), String> {
        if self.state.set_display_variable(name, value)? {
            self.invalidate();
        }
        Ok(())
    }

    /// Set a local section, group or ref (see [`LOCAL_KINDS`]), replacing all
    /// its facts. The core owns local entities and keeps them in the
    /// dashboard record; their provider is [`LOCAL_PROVIDER`](crate::LOCAL_PROVIDER).
    /// Lists of text and group paths are not allowed; entity references name
    /// their providers.
    pub fn set_local(&mut self, entity: EntityRef, facts: BTreeMap<String, MetadataValue>) -> Result<(), String> {
        if entity.provider != LOCAL_PROVIDER {
            return Err(format!("local entities have the {:?} provider, not {:?}", LOCAL_PROVIDER, entity.provider));
        }
        for value in facts.values() {
            value.check_providers()?;
        }
        if !LOCAL_KINDS.contains(&entity.kind.as_str()) {
            return Err(format!("local entities are {}, not {:?}", LOCAL_KINDS.join(", "), entity.kind));
        }
        if entity.id.is_empty() {
            return Err("a local entity needs an ID".into());
        }
        if facts.keys().any(String::is_empty) {
            return Err("a fact needs a key".into());
        }
        if !facts.values().all(recordable) {
            return Err("local facts are text, booleans, integers or entity references".into());
        }
        let patch = self.local_patch(&entity, Some(&facts));
        let changed = self.local.get(&entity) != Some(&facts);
        self.local.insert(entity, facts);
        self.apply_local([patch], changed);
        self.locals_changed();
        Ok(())
    }

    /// Remove a local entity. Returns whether there was one.
    pub fn remove_local(&mut self, entity: &EntityRef) -> bool {
        if !self.local.contains_key(entity) {
            return false;
        }
        let patch = self.local_patch(entity, None);
        self.local.remove(entity);
        if entity.kind == system::GROUP {
            // Its workspaces, open or kept, move to the default group.
            for entry in self.workspaces.values_mut() {
                entry.record.life.follow(&mut self.clock, |life| {
                    if life.home.group.as_deref() == Some(entity.id.as_str()) {
                        life.home.group = None;
                    }
                });
            }
        }
        self.apply_local([patch], true);
        self.locals_changed();
        true
    }

    /// The local sections, groups and pins.
    pub fn locals(&self) -> &Locals {
        &self.locals
    }

    /// Changes whenever [`locals`](Self::locals) does; cheap enough to read
    /// every frame.
    pub fn locals_generation(&self) -> u64 {
        self.locals_generation
    }

    /// Keep a default group (native's sidebar hosts New workspace in it):
    /// whenever the local groups change and none is the default, the core
    /// makes the default section and group.
    pub fn set_keeps_default_group(&mut self, keep: bool) {
        self.keeps_default_group = keep;
        self.locals_changed();
    }

    /// Edit the local sections, groups and pins as one change: one
    /// generation, whatever it renumbers or retitles.
    fn edit_locals(&mut self, edit: Edit) -> Result<Vec<HostEffect>, String> {
        let next = self.locals.edited(edit, self.keeps_default_group)?;
        self.commit_locals(next);
        Ok(vec![])
    }

    /// Store `next` in place of the local entities [`locals`](Self::locals)
    /// reads; entities it never read (a group whose section is gone) stay.
    fn commit_locals(&mut self, next: Locals) {
        let mut local = self.local.clone();
        for entity in self.locals.entities().keys() {
            local.remove(entity);
        }
        local.extend(next.entities());
        let mut patches = vec![];
        for entity in self.local.keys().filter(|entity| !local.contains_key(*entity)) {
            patches.push(self.local_patch(entity, None));
        }
        for (entity, facts) in &local {
            if self.local.get(entity) != Some(facts) {
                patches.push(self.local_patch(entity, Some(facts)));
            }
        }
        if patches.is_empty() {
            return;
        }
        // Workspaces living in a group that went move to the default group.
        let gone: BTreeSet<String> = self
            .local
            .keys()
            .filter(|entity| entity.kind == system::GROUP && !local.contains_key(*entity))
            .map(|entity| entity.id.clone())
            .collect();
        for entry in self.workspaces.values_mut() {
            entry.record.life.follow(&mut self.clock, |life| {
                if life.home.group.as_ref().is_some_and(|group| gone.contains(group)) {
                    life.home.group = None;
                }
            });
        }
        self.local = local;
        self.apply_local(patches, true);
        self.read_locals();
    }

    /// Read the local entities again after they changed, making the
    /// default group if it is kept and none is.
    fn locals_changed(&mut self) {
        self.read_locals();
        if self.keeps_default_group {
            let mut next = self.locals.clone();
            if next.ensure_default() {
                self.commit_locals(next);
            }
        }
    }

    /// Sections and groups are declared to the sidebar arrangement, which
    /// follows them.
    fn read_locals(&mut self) {
        let locals = Locals::of(&self.local);
        if locals != self.locals {
            self.locals = locals;
            self.locals_generation = self.clock.tick();
            self.follow_sidebar_declarations();
            self.publish_workspaces();
        }
    }

    /// Publish each open local workspace as `provider`'s entity
    /// (`.workspace`, its ID the Workspace ID), placed by its one home and
    /// ordered as its tabs are, and name it on its tab; retract it once it
    /// closes or gains a subject. Republished whenever the tabs, the Lives
    /// or the local groups change.
    pub fn publish_local_workspaces(&mut self, provider: &str) -> Result<(), String> {
        if provider.is_empty() || provider == LOCAL_PROVIDER {
            return Err(format!("a provider needs a name other than {:?}", LOCAL_PROVIDER));
        }
        self.publisher = Some(Publisher { provider: provider.to_owned(), ..Default::default() });
        self.publish_workspaces();
        Ok(())
    }

    /// Keep a workspace open: when a close or a removal leaves none open,
    /// the same receipt opens `spare` as a new subjectless workspace in the
    /// default group. The host supplies the ID, as it does every Workspace
    /// ID; once used, none is opened until the host sets another.
    pub fn set_spare_workspace(&mut self, spare: WorkspaceId) {
        self.spare_workspace = Some(spare);
    }

    /// `effects` (a close's or a removal's), and then, if they leave no
    /// workspace open, the spare's opening. The close stands whatever the
    /// spare does: one the host already used opens nothing.
    fn keep_one_open(&mut self, mut effects: Vec<HostEffect>) -> Vec<HostEffect> {
        let closed = effects
            .iter()
            .filter_map(|effect| match effect {
                HostEffect::CloseWorkspace { workspace, .. } => Some(*workspace),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if self.state.workspaces().iter().any(|tab| !closed.contains(&tab.tab_id)) {
            return effects;
        }
        if let Some(opened) = self.spare_workspace.take().and_then(|spare| self.new_workspace(spare, None, Home::default()).ok()) {
            effects.extend(opened);
        }
        effects
    }

    fn publish_workspaces(&mut self) {
        let key = (self.tabs_generation, self.life_generation(), self.locals_generation);
        let Some(publisher) = &self.publisher else { return };
        if publisher.key == Some(key) {
            return;
        }
        let groups = Groups::of(&self.locals);
        let mut next = BTreeMap::new();
        for tab in self.state.workspaces() {
            let Some(home) = self.workspaces.get(&tab.tab_id).and_then(|entry| lifecycle::effective_home(&entry.record, &groups)) else {
                continue;
            };
            next.insert(tab.tab_id, Published { name: tab.name.clone(), position: next.len() as u64, home });
        }
        let patches = local_workspaces::patches(&publisher.sent, &next);
        let provider = publisher.provider.clone();
        self.publisher = Some(Publisher { provider: provider.clone(), key: Some(key), sent: next });
        if !patches.is_empty() {
            let now = self.now_ms();
            self.apply_patches(now, Some(&provider), patches);
        }
    }

    /// Saved sibling orders, by the loop key of the run each orders.
    pub fn sibling_orders(&self) -> &BTreeMap<PlacementLoopKey, Vec<EntityRef>> {
        self.state.sibling_orders()
    }

    /// Local entities, with their facts.
    pub fn local_entities(&self) -> &BTreeMap<EntityRef, BTreeMap<String, MetadataValue>> {
        &self.local
    }

    /// The patch that makes the catalog hold `facts` for a local entity,
    /// unsetting the keys it held before.
    fn local_patch(&self, entity: &EntityRef, facts: Option<&BTreeMap<String, MetadataValue>>) -> MetadataPatch {
        let empty = BTreeMap::new();
        let facts = facts.unwrap_or(&empty);
        MetadataPatch {
            target: MetadataTarget::Entity(entity.clone()),
            source_id: SOURCE_LOCAL.into(),
            set: facts
                .iter()
                .map(|(key, value)| {
                    (key.clone(), MetadataValueUpdate { value: value.clone(), ttl_ms: None, precedence: None, ordinal: None })
                })
                .collect(),
            unset: self.local.get(entity).into_iter().flat_map(BTreeMap::keys).filter(|key| !facts.contains_key(*key)).cloned().collect(),
        }
    }

    /// Apply local patches at the current time, without advancing it.
    /// `changed`: the local entities changed, whatever their facts did.
    fn apply_local(&mut self, patches: impl IntoIterator<Item = MetadataPatch>, mut changed: bool) {
        for patch in patches {
            changed |= self.state.apply_metadata_patch(patch);
        }
        self.maintain(changed);
    }

    /// The upkeep `apply` does after its patches, for changes that come from
    /// elsewhere (local entities, imported records). It never advances time.
    fn maintain(&mut self, mut changed: bool) {
        let subjects = self.state.workspace_subjects();
        changed |= self.retain_workspace_paths(&subjects);
        changed |= self.state.refresh_retained_subjects();
        changed |= self.state.mark_ended_workspace_paths(&self.retained_paths, &subjects);
        changed |= self.follow_shown_crew(&subjects);
        if changed {
            self.invalidate();
            self.tell_refusals_without_a_row();
        }
        self.refresh_workspace_records();
        if changed {
            self.refresh_content();
        }
        self.follow_started();
    }

    /// Bring the records of open, registered workspaces up to date: their
    /// subject and its path, as retained now. A closed workspace keeps the
    /// record it had when it closed.
    fn refresh_workspace_records(&mut self) {
        let open = self.state.workspaces().iter().map(|tab| tab.tab_id).filter(|id| self.workspaces.contains_key(id)).collect::<Vec<_>>();
        if open.is_empty() {
            return;
        }
        let subjects = self.state.workspace_subjects();
        let keys = &self.placement_keys;
        let now = self.state.evaluation_time();
        for id in open {
            let path = self.retained_paths.get(&id).cloned().unwrap_or_default();
            let entry = self.workspaces.get_mut(&id).expect("open IDs are registered");
            let mut retained = BTreeMap::new();
            let mut observed = BTreeSet::new();
            for entity in path {
                let Some((mut record, seen)) = self.state.retained_subject_record(&entity, keys) else {
                    if let Some(old) = entry.record.subject.get().retained.get(&entity) {
                        retained.insert(entity, old.clone());
                    }
                    continue;
                };
                let old = entry.record.subject.get().retained.get(&entity);
                // Last seen moves when the subject appears, changes or goes
                // away, not on every heartbeat.
                record.last_seen_ms = match old {
                    Some(old)
                        if (&old.label, old.ended, &old.facts) == (&record.label, record.ended, &record.facts)
                            && entry.observed.contains(&entity) == seen =>
                    {
                        old.last_seen_ms
                    }
                    _ => Some(now),
                };
                if seen {
                    observed.insert(entity.clone());
                }
                retained.insert(entity, record);
            }
            let opened_on = entry.record.subject().filter(|_| entry.record.is_local());
            let subject = Subject { entity: subjects.get(&id).or(opened_on).cloned(), retained };
            entry.record.follow_subject(&mut self.clock, subject);
            entry.observed = observed;
        }
    }

    /// Names of the records the core holds: `dashboard`, and
    /// `workspace/<id>` for each registered workspace.
    pub fn record_names(&self) -> Vec<String> {
        std::iter::once(RecordName::Dashboard)
            .chain(self.workspaces.keys().copied().map(RecordName::Workspace))
            .map(|name| name.to_string())
            .collect()
    }

    /// Changes whenever [`record_names`](Self::record_names) does; cheap
    /// enough to read every frame.
    pub fn record_names_generation(&self) -> u64 {
        self.records_changed
    }

    /// A record as text to store. Its format is private: only this
    /// the core reads it.
    pub fn export_record(&self, name: &str) -> Result<String, String> {
        match RecordName::parse(name)? {
            RecordName::Dashboard => Ok(DashboardRecord {
                state: self.dashboard.get().clone(),
                sidebar: (self.sidebar_arrangement.generation() != 0).then(|| self.sidebar_arrangement.get().clone()),
            }
            .encode()),
            RecordName::Workspace(id) => Ok(self.workspace(id)?.encode()),
        }
    }

    /// A record's generation, nonzero. It changes whenever the record does,
    /// and is never reused. Store the record when it differs from the one
    /// last stored.
    pub fn record_generation(&self, name: &str) -> Result<u64, String> {
        match RecordName::parse(name)? {
            RecordName::Dashboard => Ok(self.dashboard.generation().max(self.sidebar_arrangement.generation())),
            RecordName::Workspace(id) => Ok(self.workspace(id)?.generation()),
        }
    }

    /// The Dashboard's state other than its sidebar arrangement, as it is
    /// now.
    fn dashboard_state(&self) -> DashboardState {
        DashboardState {
            display: self.state.recorded_display_variables(),
            collapsed: self.state.collapsed_placements().clone(),
            orders: self.state.sibling_orders().clone(),
            variables: self.state.placement_variables(),
            views: self.state.level_views().clone(),
            local: self.local.clone(),
            picker: self.picker.clone(),
        }
    }

    /// Import a record exported by this core. It may come before the
    /// first observation and needs no facts. A record that doesn't read, or
    /// names another record, is rejected without changing anything.
    /// Importing `workspace/<id>` registers the workspace and binds it to
    /// its recorded subject.
    pub fn import_record(&mut self, name: &str, text: &str) -> Result<(), String> {
        match RecordName::parse(name)? {
            RecordName::Dashboard => {
                let DashboardRecord { state, sidebar } = DashboardRecord::decode(text)?;
                if let Some(entity) = state.local.keys().find(|entity| !LOCAL_KINDS.contains(&entity.kind.as_str())) {
                    return Err(format!("{:?} is not a local entity kind", entity.kind));
                }
                if let Some(entity) = state.local.keys().find(|entity| entity.provider != LOCAL_PROVIDER) {
                    return Err(format!("local entity {:?} has provider {:?}", entity.id, entity.provider));
                }
                self.state.restore_dashboard(&state);
                self.picker = state.picker.clone();
                let mut patches = Vec::new();
                for entity in self.local.keys() {
                    if !state.local.contains_key(entity) {
                        patches.push(self.local_patch(entity, None));
                    }
                }
                for (entity, facts) in &state.local {
                    if self.local.get(entity) != Some(facts) {
                        patches.push(self.local_patch(entity, Some(facts)));
                    }
                }
                self.local = state.local;
                for patch in patches {
                    self.state.apply_metadata_patch(patch);
                }
                self.maintain(true);
                self.read_locals();
                self.import_sidebar_arrangement(sidebar.unwrap_or_default());
                self.locals_changed();
            }
            RecordName::Workspace(id) => {
                let record = WorkspaceRecord::decode(text, &mut self.clock)?;
                self.state.bind_workspace_subject(id, record.subject());
                // A path from this session is no longer the recorded one.
                self.retained_paths.remove(&id);
                self.workspaces.insert(id, WorkspaceEntry { record, ..Default::default() });
                self.records_changed = self.clock.tick();
                self.maintain(true);
            }
        }
        Ok(())
    }

    /// Publish slot resolutions to managed content, and bring open
    /// workspaces' baselines and arrangements up to date with their
    /// subjects' Suggested Layouts. A layout that is malformed or gone keeps
    /// the cached baseline: expiry is silence, not removal. This never
    /// invalidates the sidebar's snapshot; it moves the content revision.
    fn refresh_content(&mut self) {
        self.refresh_all_content(false, None);
    }

    /// [`refresh_content`](Self::refresh_content), for every entity when
    /// `all`, as after a configuration change, and with `opening` open, which
    /// the host is yet to be told of.
    fn refresh_all_content(&mut self, all: bool, opening: Option<WorkspaceId>) {
        // Only the entities whose facts changed resolve differently.
        let changed = self.state.take_metadata_changes();
        let open: BTreeSet<WorkspaceId> = self.state.workspaces().iter().map(|tab| tab.tab_id).chain(opening).collect();
        let mut entities: BTreeSet<EntityRef> = if changed.all || all {
            self.state.metadata_entities().into_iter().chain(self.managed.published().cloned()).collect()
        } else {
            changed
                .targets
                .into_iter()
                .filter_map(|target| match target {
                    EntityId::Entity(entity) => Some(entity),
                    _ => None,
                })
                .collect()
        };
        // No provider publishes what a template workspace was opened on. A
        // host restarting builds its Views before it says which are open.
        for entry in self.workspaces.values().filter(|entry| entry.record.life.get().kept != Some(true)) {
            let unpublished = |subject: &&EntityRef| subject.provider == LOCAL_PROVIDER && !self.managed.has_published(subject);
            entities.extend(entry.record.subject().filter(unpublished).cloned());
        }
        let mut published = false;
        for entity in &entities {
            published |= self.managed.publish(entity, self.state.entity_slot_resolutions(entity));
        }
        if published {
            self.content_changed = self.clock.tick();
        }
        // A workspace's overlay names it by its subject's label, open or not.
        let mut renamed = false;
        for entry in self.workspaces.values_mut() {
            let Some(subject) = entry.record.subject() else { continue };
            if !entities.contains(subject) {
                continue;
            }
            let name = self.state.subject_label(subject);
            if entry.subject_name != name {
                entry.subject_name = name;
                renamed = true;
            }
        }
        if renamed {
            self.names_changed = self.clock.tick();
        }
        for (id, entry) in self.workspaces.iter_mut() {
            let record = &mut entry.record;
            // Its picker shows how the start goes, in place of its content.
            if record.started.get().is_some() {
                continue;
            }
            if open.contains(id) {
                entry.template_variables = record.subject().map_or_else(BTreeMap::new, |subject| self.state.template_variables(subject));
                // A workspace subject's primary slot is its provider's, unless
                // the workspace keeps a primary of its own: one opened before
                // its kind was a subject, whose terminal is the user's slot.
                // The Facets it publishes of itself are what that primary
                // switches among, not Slots beside it.
                // A fleet's subject that is published no more leaves its open
                // workspace as it was: someone may be reading what a slot of it shows.
                let gone = |subject: &&EntityRef| {
                    subject.provider != LOCAL_PROVIDER && record.slots.get().baseline.is_some() && !self.state.published(subject)
                };
                let baseline = record.subject().filter(|subject| !gone(subject)).and_then(|subject| {
                    let primary = match record.has_user_slot("u:primary") {
                        true => PrimarySlot::IfPublished,
                        false => self.state.primary_slot(subject),
                    };
                    let mut layout = self.state.suggested_layout(subject, primary).ok().flatten()?;
                    if layout.slot(PRIMARY_SLOT).is_some() {
                        let own: Vec<String> = layout.own_facets(subject).map(|slot| slot.key.clone()).collect();
                        layout.slots.retain(|slot| !own.contains(&slot.key));
                    }
                    Some(Baseline::from_layout(&layout))
                });
                let planner = planner(&self.state, record);
                record.follow_baseline(&mut self.clock, baseline, &planner);
            }
            record.invalidate_resolutions(&mut self.clock, &self.managed);
        }
    }

    /// Revision of workspace content: slots, their resolutions and plans,
    /// and arrangements. It changes when any of them may have; the
    /// sidebar's [`revision`](Self::revision) does not change with them.
    pub fn content_revision(&self) -> u64 {
        self.workspaces.values().map(|entry| entry.record.content_generation()).fold(self.content_changed, u64::max)
    }

    /// Revision of what a workspace's [`overlay`](Self::overlay) reads beyond
    /// its content: which workspaces are registered, their subjects, and their
    /// subjects' labels. With [`content_revision`](Self::content_revision) it
    /// moves whenever an overlay may read differently, and not for facts no
    /// workspace's overlay reads. Cheap enough to read every frame.
    pub fn overlay_revision(&self) -> u64 {
        self.workspaces.values().map(|entry| entry.record.subject.generation()).fold(self.names_changed.max(self.lives_changed), u64::max)
    }

    /// Moves whenever any registered workspace's name or mood may read
    /// differently: the user's (with its other overlay edits), its subject's
    /// label, or which workspaces are registered. Cheap, and allocation-free,
    /// to read every frame; a host copying names reads overlays only when it
    /// moves. Registering a workspace restamps its record and forgetting one
    /// ticks `lives_changed`, both in `overlay_revision`, so the fold still
    /// moves when the record that held the maximum goes.
    pub fn name_generation(&self) -> u64 {
        self.workspaces.values().map(|entry| entry.record.slots.generation()).fold(self.overlay_revision(), u64::max)
    }

    fn workspace(&self, id: WorkspaceId) -> Result<&WorkspaceRecord, String> {
        self.workspaces.get(&id).map(|entry| &entry.record).ok_or_else(|| format!("workspace {id} is not registered"))
    }

    /// Edit a registered workspace's record, with the clock its parts take
    /// their generations from and the planner of the layout it shows.
    fn with_workspace<R, E: From<String>>(
        &mut self,
        id: WorkspaceId,
        edit: impl FnOnce(&mut WorkspaceRecord, &mut Clock, &ManagedContent, &Planner<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        let entry = self.workspaces.get_mut(&id).ok_or_else(|| E::from(format!("workspace {id} is not registered")))?;
        let planner = planner(&self.state, &entry.record);
        edit(&mut entry.record, &mut self.clock, &self.managed, &planner)
    }

    /// A workspace's Workspace Layouts, in the template's order: empty when
    /// its subject's kind has no template.
    pub fn layouts(&self, workspace: WorkspaceId) -> Result<Vec<LayoutInfo>, String> {
        let record = self.workspace(workspace)?;
        let Some(subject) = record.subject() else {
            return Ok(Vec::new());
        };
        let facts = self.state.entity_facts(subject);
        let Some(template) = self.state.workspace_template(&subject.kind, &facts) else {
            return Ok(Vec::new());
        };
        let default = template.default_layout(&facts).map(|layout| layout.name.as_str());
        let current = template.current_layout(record.chosen_layout(), &facts).map(|layout| layout.name.as_str());
        Ok(template
            .layouts
            .iter()
            .map(|layout| LayoutInfo {
                name: layout.name.clone(),
                glyph: layout.glyph.clone(),
                default: Some(layout.name.as_str()) == default,
                current: Some(layout.name.as_str()) == current,
            })
            .collect())
    }

    /// Show the layout `name` in a workspace, or follow its default layout
    /// with `None`. The user's edits of the layout it showed are kept for
    /// when it shows that one again. Returns whether the choice changed.
    pub fn choose_layout(&mut self, workspace: WorkspaceId, name: Option<&str>) -> Result<bool, String> {
        if let Some(name) = name {
            if !self.layouts(workspace)?.iter().any(|layout| layout.name == name) {
                return Err(format!("no layout {name:?} for this workspace"));
            }
        }
        let chosen =
            self.with_workspace(workspace, |record, clock, _, _| Ok::<_, String>(record.choose_layout(clock, name.map(str::to_owned))))?;
        if chosen {
            self.with_workspace(workspace, |record, clock, _, planner| Ok::<_, String>(record.follow_baseline(clock, None, planner)))?;
        }
        Ok(chosen)
    }

    /// Every registered workspace's Semantic Tree (automation.rs): its name,
    /// mood, Workspace Subject or Workspace Home, panel tree as shown, and the
    /// current Views of its Slots.
    pub fn semantic_workspaces(&self) -> Vec<Node> {
        let groups = Groups::of(&self.locals);
        self.workspaces
            .iter()
            .map(|(&id, entry)| {
                let record = &entry.record;
                let overlay = self.overlay(id).expect("a registered workspace");
                let arrangement = record.arrangement_view(&planner(&self.state, record));
                let mood = overlay.mood;
                let name = overlay.name.or(overlay.subject_name);
                let mut node = workspace_node(id, name, record.subject(), &arrangement.doc, &record.slots.get().slots());
                node.props.home = lifecycle::effective_home(record, &groups);
                node.props.mood = mood;
                node
            })
            .collect()
    }

    /// Moves whenever [`semantic_workspaces`](Self::semantic_workspaces) may
    /// give another tree, and may move when it gives the same one. Its
    /// inputs: which workspaces are registered, each record's parts (slots,
    /// arrangement, layout choice, resolutions, subject, life), the subject
    /// labels names fall back to, managed content's resolutions, and the
    /// facts, templates and local groups the layout plans and homes read.
    /// Each of those moves the [`revision`](Self::revision) or a generation,
    /// all taken from the one clock, which only moves forward: so their
    /// greatest moves on any change. Allocates nothing; read it every frame.
    /// `overlay_revision` overlaps the others today, but registering a
    /// workspace restamps a subject without moving them, so it stays.
    pub fn semantic_stamp(&self) -> u64 {
        self.revision.max(self.content_revision()).max(self.overlay_revision()).max(self.life_generation())
    }

    /// A registered workspace's slots, in default placement order.
    pub fn slots(&self, workspace: WorkspaceId) -> Result<Vec<SlotInfo>, String> {
        Ok(self.workspace(workspace)?.slots.get().slots())
    }

    /// Add the user's own slot (`u:<id>`), or edit a baseline slot: other
    /// content overrides it, detaching it, and another policy is a rebind
    /// edit (see [`WorkspaceSlots::set`](crate::slots::WorkspaceSlots::set)).
    /// The host gives a new slot a tab in its next commit, which otherwise
    /// places it. A facet's entity names its provider.
    /// A command whose line is still that of the slot's argv keeps the argv
    /// (a View holds only the line it runs).
    pub fn set_slot(&mut self, workspace: WorkspaceId, key: &str, spec: ViewSpec, rebind: RebindPolicy) -> Result<bool, String> {
        let spec = match self.slots(workspace)?.into_iter().find(|slot| slot.key == key) {
            Some(slot) => keeping_argv(spec, &slot.spec),
            None => spec,
        };
        if let Content::Variable { name, .. } = &spec.content {
            if self.workspaces.get(&workspace).is_some_and(|entry| entry.setters(name).any(|(slot, _)| slot == key)) {
                return Err(format!("slot {key:?} can't show the variable {name:?}, which it sets"));
            }
        }
        self.with_workspace(workspace, |record, clock, _, planner| record.set_slot(clock, key, spec, rebind, planner))
    }

    /// Add the user's own slot showing state document `key` of the agent
    /// session host slot `host` shows, following the host (#706); the host
    /// places it in the host's View Dock. Its key is `u:<n>`, past every
    /// numbered user slot and no lower than `at_least`, so the host can keep
    /// it clear of keys it holds elsewhere. Returns the key.
    pub fn add_host_document_slot(&mut self, workspace: WorkspaceId, host: &str, key: &str, at_least: u64) -> Result<String, String> {
        let slot = self.next_user_slot(workspace, host, at_least)?;
        let content = Content::HostDocument { relative_to: host.to_owned(), key: key.to_owned() };
        self.set_slot(workspace, &slot, ViewSpec { content, presentation: None, role: None }, RebindPolicy::Replace)?;
        Ok(slot)
    }

    /// Add the user's own slot showing what the View in slot `of`, a View of
    /// kind `view`, sets first of what it can
    /// ([`following`](crate::following)), keyed as
    /// [`add_host_document_slot`](Self::add_host_document_slot)'s is.
    pub fn add_following_slot(&mut self, workspace: WorkspaceId, of: &str, view: &str, at_least: u64) -> Result<String, String> {
        let slot = self.next_user_slot(workspace, of, at_least)?;
        let output = view_kind(view).and_then(|kind| kind.sets.first()).ok_or_else(|| format!("a {view} sets nothing to follow"))?;
        let entry = self.workspaces.get_mut(&workspace).expect("it has a slot");
        let set = [&entry.template_variables, &entry.record.slots.get().variables]
            .into_iter()
            .find_map(|variables| set_from(variables, of, &output.name));
        let name = match set {
            Some(name) => name.to_owned(),
            None => {
                let name = unused_name(|name| entry.has_variable(name));
                let variable = Variable { holds: output.holds, set_by: BTreeMap::from([(of.to_owned(), output.name.clone())]) };
                entry.record.add_variable(&mut self.clock, &name, variable);
                name
            }
        };
        let content = Content::Variable { name, prefer: None };
        self.set_slot(workspace, &slot, ViewSpec { content, presentation: None, role: None }, RebindPolicy::Replace)?;
        Ok(slot)
    }

    /// A key for a new slot of the user's, relative to the slot `beside`.
    fn next_user_slot(&self, workspace: WorkspaceId, beside: &str, at_least: u64) -> Result<String, String> {
        let record = self.workspace(workspace)?;
        record.slot(beside)?;
        let taken = record.slots.get().keys().iter().filter_map(|k| k.strip_prefix(USER_PREFIX)?.parse::<u64>().ok()).max();
        Ok(format!("{USER_PREFIX}{}", taken.map_or(0, |n| n.saturating_add(1)).max(at_least)))
    }

    /// The View in `slot` sets the variables that take its `output`, once each
    /// time what that is changes. A View that closes reports nothing, so its
    /// follower keeps the item it showed. Returns whether it changed.
    pub fn select(&mut self, workspace: WorkspaceId, slot: &str, output: &str, selection: Option<&Selection<'_>>) -> bool {
        let changed = self.following.select(workspace, slot, output, selection);
        if changed {
            self.content_changed = self.clock.tick();
        }
        changed
    }

    /// Whether `slot`'s View has reported something for `output`: one that
    /// outlived the core it told tells the next.
    pub fn has_selection(&self, workspace: WorkspaceId, slot: &str, output: &str) -> bool {
        self.following.selected(workspace, slot, output).is_some()
    }

    /// The slot that last set variable `name`, or the first that could, and
    /// what the variable holds. Allocates nothing.
    fn variable_set<'a>(
        &'a self,
        workspace: WorkspaceId,
        entry: &'a WorkspaceEntry,
        name: &str,
    ) -> Option<(&'a str, Option<&'a Selected>)> {
        let mut last: Option<(u64, &str, &str)> = None;
        for (slot, output) in entry.setters(name) {
            let at = self.following.set_at(workspace, slot, output).unwrap_or(0);
            if last.is_none_or(|(latest, ..)| at > latest) {
                last = Some((at, slot, output));
            }
        }
        let (_, slot, output) = last?;
        Some((slot, self.following.selected(workspace, slot, output).map(|(_, selected)| selected)))
    }

    /// What variable `name` of a workspace holds, if anything. Allocates
    /// nothing.
    pub fn variable(&self, workspace: WorkspaceId, name: &str) -> Option<&Selected> {
        self.variable_set(workspace, self.workspaces.get(&workspace)?, name)?.1
    }

    /// The first slot of a workspace that sets a variable: where what it
    /// shows is chosen.
    pub fn choosing_slot(&self, workspace: WorkspaceId) -> Option<String> {
        let entry = self.workspaces.get(&workspace)?;
        let slots = entry.record.slots.get();
        let sets = |key: &str| {
            [&entry.template_variables, &slots.variables].into_iter().any(|set| set.values().any(|v| v.set_by.contains_key(key)))
        };
        slots.slots().into_iter().map(|slot| slot.key).find(|key| sets(key))
    }

    /// The item a following slot shows, how it stands, and which slot set
    /// it; None for a slot that shows no variable. Allocates nothing.
    pub fn followed(&self, workspace: WorkspaceId, key: &str) -> Option<(FollowState, &str, Option<&Selected>)> {
        let entry = self.workspaces.get(&workspace)?;
        let slots = entry.record.slots.get();
        let (name, _) = slots.shown_variable(key)?;
        let (of, selected) = self.variable_set(workspace, entry, name)?;
        let state = match selected {
            _ if !entry.setters(name).any(|(slot, _)| slots.has(slot)) => FollowState::Closed,
            Some(_) => FollowState::Showing,
            None => FollowState::Nothing,
        };
        Some((state, of, selected))
    }

    /// What following slot `key` shows of what its item is about.
    pub fn followed_opens(&self, workspace: WorkspaceId, key: &str) -> Option<&EntityRef> {
        let entry = self.workspaces.get(&workspace)?;
        let (name, prefer) = entry.record.slots.get().shown_variable(key)?;
        self.variable_set(workspace, entry, name)?.1?.opens(&self.managed, prefer).map(|(entity, _)| entity)
    }

    /// Say whether the follower of slot `of` has something of its own to show
    /// with nothing selected, so that it can be entered then too.
    pub fn stand_selection(&mut self, workspace: WorkspaceId, of: &str, stands: bool) -> bool {
        self.following.stand(workspace, of, stands)
    }

    /// Bring the follower of slot `of` in front, or the followed View again,
    /// where only one fits.
    pub fn enter_selection(&mut self, workspace: WorkspaceId, of: &str, entered: bool) -> bool {
        self.following.enter(workspace, of, entered)
    }

    /// Which of slot `of` and its follower show in `room`, when side by side
    /// they need `least`.
    pub fn following_shows(&self, workspace: WorkspaceId, of: &str, room: f32, least: f32) -> Showing {
        self.following.showing(workspace, of, room, least)
    }

    /// The text typed for `item` and not sent.
    pub fn draft(&self, item: &str) -> &str {
        self.following.draft(item)
    }

    pub fn set_draft(&mut self, item: &str, text: &str) {
        self.following.set_draft(item, text);
    }

    /// Where a slot's content comes from: what its variable holds, for one
    /// that shows a variable.
    fn slot_source(&self, workspace: WorkspaceId, record: &WorkspaceRecord, slot: &SlotInfo) -> SlotSource {
        match &slot.spec.content {
            Content::Variable { name, prefer } => {
                self.variable(workspace, name).map_or(SlotSource::Held, |selected| selected.source(&self.managed, prefer.as_deref()))
            }
            _ => record.slot_source(slot, &self.managed),
        }
    }

    /// Pin a host-relative document slot to the agent session its host shows
    /// now, as when it is dragged out of the dock (#700 D2): it stops
    /// following the host. Fails while the host has no session. Returns the
    /// slot's new spec.
    pub fn pin_slot(&mut self, workspace: WorkspaceId, key: &str) -> Result<ViewSpec, String> {
        let record = self.workspace(workspace)?;
        let slot = record.slot(key)?;
        if !matches!(slot.spec.content, Content::HostDocument { .. }) {
            return Err(format!("slot {key:?} shows no host's document"));
        }
        let SlotSource::Local(document) = record.slot_source(&slot, &self.managed) else {
            return Err(format!("slot {key:?}'s host shows no agent session to pin it to"));
        };
        let spec = ViewSpec { content: Content::Local(document), ..slot.spec };
        self.set_slot(workspace, key, spec.clone(), slot.rebind)?;
        Ok(spec)
    }

    /// Show another Facet of the entity a slot shows, one its layout lists
    /// (see [`WorkspaceSlots::set_facet`](crate::slots::WorkspaceSlots::set_facet)):
    /// a baseline slot keeps following its provider. The Facet a primary
    /// opens on is its provider's: choosing it drops the edit, so the primary
    /// follows Agent Opens As again, whichever Facet that picks later. So
    /// does a slot showing another entity's primary, as a convoy's member.
    pub fn set_slot_facet(&mut self, workspace: WorkspaceId, key: &str, facet: &str) -> Result<bool, String> {
        if !self.slot_facets(workspace, key)?.iter().any(|f| f.name == facet) {
            return Err(format!("slot {key:?}'s entity has no Facet {facet:?}"));
        }
        let opens = self
            .shown_layout(workspace, key)?
            .and_then(|(entity, _, layout)| layout.default_facet(&entity, self.state.agent_opens_as()).map(str::to_owned));
        let follows_primary = key == PRIMARY_SLOT || self.workspace(workspace)?.baseline_facet(key) == Some(PRIMARY_SLOT);
        let facet = if follows_primary && opens.as_deref() == Some(facet) { PRIMARY_SLOT } else { facet };
        self.with_workspace(workspace, |record, clock, _, _| record.set_slot_facet(clock, key, facet))
    }

    /// The Facets of the entity a slot shows, in its provider's order: the
    /// slots of that entity's own Suggested Layout, or, when it publishes
    /// Facets of its own, those, its primary showing the one it opens on.
    /// Empty for a local slot, or an entity that publishes no layout.
    pub fn slot_facets(&self, workspace: WorkspaceId, key: &str) -> Result<Vec<Facet>, String> {
        let Some((entity, shown, layout)) = self.shown_layout(workspace, key)? else {
            return Ok(Vec::new());
        };
        let facet = |slot: &Slot, current: bool| Facet {
            current,
            ready: matches!(slot.resolution, SlotResolution::Ready { .. }),
            name: slot.key.clone(),
        };
        if layout.own_facets(&entity).next().is_none() {
            return Ok(layout.slots.iter().map(|slot| facet(slot, slot.key == shown)).collect());
        }
        let shown = match shown.as_str() {
            PRIMARY_SLOT => layout.default_facet(&entity, self.state.agent_opens_as()),
            shown => Some(shown),
        };
        Ok(layout.own_facets(&entity).map(|slot| facet(slot, Some(slot.key.as_str()) == shown)).collect())
    }

    /// The entity a slot shows a Facet of, that Facet, and the entity's
    /// Suggested Layout, if it publishes one.
    fn shown_layout(&self, workspace: WorkspaceId, key: &str) -> Result<Option<(EntityRef, String, SuggestedLayout)>, String> {
        let Content::ProviderFacet { entity, facet } = self.workspace(workspace)?.slot(key)?.spec.content else {
            return Ok(None);
        };
        let layout = self.state.suggested_layout(&entity, self.state.primary_slot(&entity)).ok().flatten();
        Ok(layout.map(|layout| (entity, facet, layout)))
    }

    /// The name of the entity a slot shows a Facet of (its `display.label`).
    pub fn slot_label(&self, workspace: WorkspaceId, key: &str) -> Result<Option<String>, String> {
        Ok(match self.workspace(workspace)?.slot(key)?.spec.content {
            Content::ProviderFacet { entity, .. } => self.state.subject_label(&entity),
            Content::Local(_) | Content::HostDocument { .. } | Content::Variable { .. } => None,
        })
    }

    /// Remove a slot: the user's own slot or a detached slot its baseline
    /// dropped goes; a baseline slot gets a tombstone (see
    /// [`WorkspaceSlots::remove`](crate::slots::WorkspaceSlots::remove)).
    pub fn remove_slot(&mut self, workspace: WorkspaceId, key: &str) -> Result<bool, String> {
        let removed = self.with_workspace(workspace, |record, clock, _, planner| record.remove_slot(clock, key, planner))?;
        if removed {
            self.managed.forget_slot(workspace, key);
        }
        Ok(removed)
    }

    /// Drop a baseline slot's override or tombstone, so it follows the
    /// provider again.
    pub fn reattach_slot(&mut self, workspace: WorkspaceId, key: &str) -> Result<bool, String> {
        self.with_workspace(workspace, |record, clock, _, planner| Ok(record.reattach_slot(clock, key, planner)))
    }

    /// The host has dealt with the live instance a rebind replaced: a
    /// `keep-previous` slot's previous instance, or the instance of a slot
    /// the provider removed. Returns whether there was one.
    pub fn release_slot_previous(&mut self, workspace: WorkspaceId, key: &str) -> Result<bool, String> {
        let released = self.with_workspace(workspace, |record, clock, _, _| Ok::<_, String>(record.release_departed(clock, key)))?;
        Ok(self.managed.release_previous(workspace, key) || released)
    }

    /// A workspace's overlay: its baseline version, names and mood, and what
    /// the host should know about it (removed slots, departed instances).
    pub fn overlay(&self, workspace: WorkspaceId) -> Result<OverlayView, String> {
        let record = self.workspace(workspace)?;
        // The subject's label now, else as the record kept it: the record
        // follows the label while the workspace is open, so it is the one
        // fallback, after a restart before the provider publishes, or once
        // the subject ends.
        let saved = |subject: &EntityRef| record.subject.get().retained.get(subject).and_then(|saved| saved.label.clone());
        let subject_name = record.subject().and_then(|subject| self.state.subject_label(subject).or_else(|| saved(subject)));
        Ok(record.overlay(subject_name))
    }

    /// Plan one slot, given the identity of the resolution the host applied
    /// to it (empty for none). See [`crate::managed`].
    pub fn plan_slot(&mut self, workspace: WorkspaceId, key: &str, applied: &str) -> Result<SlotPlan, String> {
        let record = self.workspace(workspace)?;
        let slot = record.slot(key)?;
        let source = self.slot_source(workspace, record, &slot);
        let saved = record.resolutions.get().get(key).cloned();
        let mut plan = self.managed.plan_slot(workspace, key, source, slot.rebind, applied);
        plan.saved = saved;
        Ok(plan)
    }

    /// Why a slot waits for a resolution, and for which host.
    pub fn slot_wait(&self, workspace: WorkspaceId, key: &str) -> Result<SlotWait, String> {
        let record = self.workspace(workspace)?;
        let slot = record.slot(key)?;
        Ok(match self.slot_source(workspace, record, &slot) {
            SlotSource::Provider { entity, slot } => self.state.slot_wait(&entity, &slot),
            _ => SlotWait { reason: WaitReason::NoRoute, host: None },
        })
    }

    /// The portable Target Resolution saved for a slot, if any (see
    /// [`crate::target_resolution`]).
    pub fn slot_resolution(&self, workspace: WorkspaceId, key: &str) -> Result<Option<SavedResolution>, String> {
        self.workspace(workspace)?.resolution(key)
    }

    /// Save a slot's portable Target Resolution in the workspace record, if
    /// `expected` is the slot's saved generation (0 for none). `applied` is
    /// the identity of the slot resolution it resolves, as the host passes
    /// it to plan: when the slot's resolution is known to be another, the
    /// save is invalid. Returns the generation after; saving what is saved
    /// keeps it. Only the record and the content revision change.
    pub fn set_slot_resolution(
        &mut self,
        workspace: WorkspaceId,
        key: &str,
        resolution: PortableResolution,
        applied: &str,
        expected: u64,
    ) -> Result<u64, CommitError> {
        self.with_workspace(workspace, |record, clock, managed, _| {
            record.set_resolution(clock, managed, key, resolution, applied, expected)
        })
    }

    /// Clear a slot's saved portable Target Resolution, if `expected` is its
    /// saved generation. Returns whether there was one.
    pub fn clear_slot_resolution(&mut self, workspace: WorkspaceId, key: &str, expected: u64) -> Result<bool, CommitError> {
        self.with_workspace(workspace, |record, clock, _, _| record.clear_resolution(clock, key, expected))
    }

    /// Commit a workspace's whole arrangement, if `expected` is its current
    /// generation (0 before any). It is validated against the slot set: a
    /// tab names a slot, or a slot the stored arrangement already tabbed
    /// that has since gone. Slots with no tab are then placed by the default
    /// rule. A stale or invalid commit changes nothing. This never
    /// invalidates the sidebar's snapshot.
    pub fn set_arrangement(
        &mut self,
        workspace: WorkspaceId,
        doc: ArrangementDoc,
        expected: u64,
    ) -> Result<ArrangementCommit, CommitError> {
        self.with_workspace(workspace, |record, clock, _, planner| record.commit_arrangement(clock, doc, expected, planner))
    }

    /// [`Sidebar::set_arrangement`], made once more at the generation that
    /// made it stale, keeping the core's change and the host's.
    pub fn set_arrangement_over_stale(
        &mut self,
        workspace: WorkspaceId,
        doc: ArrangementDoc,
        expected: u64,
    ) -> Result<ArrangementCommit, CommitError> {
        let commit = |sidebar: &mut Self, expected| sidebar.set_arrangement(workspace, doc.clone(), expected);
        commit_over_stale(self, expected, commit, |_| {})
    }

    /// Settle a provider change to an arrangement the user owns: keep the
    /// user's, or follow the provider's again (which also drops soft
    /// overrides). Returns the generation after the call.
    pub fn resolve_arrangement(&mut self, workspace: WorkspaceId, choice: Resolve, expected: u64) -> Result<u64, CommitError> {
        self.with_workspace(workspace, |record, clock, _, planner| record.resolve_arrangement(clock, choice, expected, planner))
    }

    /// A registered workspace's arrangement. Before anything is stored it is
    /// empty, at generation 0.
    pub fn arrangement(&self, workspace: WorkspaceId) -> Result<ArrangementView, String> {
        let record = self.workspace(workspace)?;
        Ok(record.arrangement_view(&planner(&self.state, record)))
    }

    /// What the template and local sections declare, for the sidebar
    /// arrangement.
    fn sidebar_declared(&self) -> Declared {
        let local: Vec<LocalSection> = self
            .locals
            .sections
            .iter()
            .map(|section| LocalSection {
                id: section.id.clone(),
                position: section.position.and_then(|position| i64::try_from(position).ok()),
                default: section.groups.iter().any(|group| group.default),
            })
            .collect();
        Declared::new(&self.state.sidebar_regions(), &local)
    }

    /// Reconcile the sidebar arrangement after the declarations may have
    /// changed: on configure, and when local sections or groups change.
    fn follow_sidebar_declarations(&mut self) {
        let declared = self.sidebar_declared();
        let mut report = Report::default();
        self.sidebar_arrangement.follow(&mut self.clock, |stored| report = stored.follow(&declared));
        self.sidebar_report = report;
    }

    /// Adopt an imported arrangement, reconciled, at a new generation.
    fn import_sidebar_arrangement(&mut self, imported: SidebarArrangement) {
        let (next, report) = sidebar_arrangement::reconcile(&self.sidebar_declared(), &imported);
        self.sidebar_arrangement.follow(&mut self.clock, |stored| *stored = next);
        self.sidebar_report = report;
    }

    /// The Dashboard's sidebar arrangement: the dock, closed sections, flags,
    /// and what its last reconciliation did. Its unresolved keys include
    /// saved dashboard keys the template no longer resolves.
    pub fn sidebar_arrangement(&self) -> (SidebarView, &Report) {
        let declared = self.sidebar_declared();
        let mut view = self.sidebar_arrangement.get().view(self.sidebar_arrangement.generation(), &declared);
        view.unresolved.extend(self.unresolved_dashboard_keys(&declared));
        (view, &self.sidebar_report)
    }

    /// Saved dashboard keys the template no longer resolves, as
    /// `display:<name>`, `collapse:<key>`, `order:<loop key>` and
    /// `variable:<key>`. They are kept, never dropped, and resolve again if
    /// the template brings their names back.
    fn unresolved_dashboard_keys(&self, declared: &Declared) -> Vec<String> {
        let (loops, display) = self.state.template_names();
        let loop_resolves = |name: &str| loops.contains(name) || name == UNPLACED_WORKSPACES_SECTION;
        // A subject's key names no loop: only a loop's path can stop
        // resolving.
        let key_resolves = |key: &PlacementKey| match key {
            PlacementKey::Path(segments) => segments.iter().all(|s| loop_resolves(&s.loop_name)),
            PlacementKey::Subject(_) | PlacementKey::Reference { .. } | PlacementKey::Summary { .. } | PlacementKey::Finished { .. } => {
                true
            }
        };
        let key_text = |key: &PlacementKey| match key {
            PlacementKey::Path(segments) => {
                segments.iter().map(|s| format!("{}={}", s.loop_name, s.entity.action_target())).collect::<Vec<_>>().join("/")
            }
            PlacementKey::Subject(subject) => subject.action_target(),
            PlacementKey::Reference { parent, subject } => format!("{}>{}", parent.action_target(), subject.action_target()),
            PlacementKey::Summary { parent, name } => format!("{}>{name}", parent.action_target()),
            PlacementKey::Finished { parent } => format!("{}>{FINISHED_KIND}", parent.action_target()),
        };
        let mut unresolved = Vec::new();
        for name in self.state.recorded_display_variables().keys() {
            if !display.contains(name) {
                unresolved.push(format!("display:{name}"));
            }
        }
        for key in self.state.collapsed_placements() {
            if !key_resolves(key) {
                unresolved.push(format!("collapse:{}", key_text(key)));
            }
        }
        for key in self.state.sibling_orders().keys() {
            if !(declared.resolves(&key.region) && loop_resolves(&key.binding) && key_resolves(&key.parent)) {
                unresolved.push(format!("order:{}", key.encode()));
            }
        }
        for key in self.state.placement_variables().keys() {
            if !key_resolves(key) {
                unresolved.push(format!("variable:{}", key_text(key)));
            }
        }
        unresolved
    }

    /// The sidebar arrangement's generation: 0 before anything is stored,
    /// and changed whenever it is. Cheap enough to poll.
    pub fn sidebar_arrangement_generation(&self) -> u64 {
        self.sidebar_arrangement.generation()
    }

    /// Commit the host's whole sidebar arrangement, if `expected` is its
    /// generation. Declared sections it leaves out are closed. A stale or
    /// invalid commit changes nothing; neither invalidates the snapshot.
    pub fn set_sidebar_arrangement(&mut self, doc: SidebarDoc, expected: u64) -> Result<Report, CommitError> {
        self.edit_sidebar_arrangement(expected, |stored, declared| stored.commit(declared, doc))
    }

    /// [`Sidebar::set_sidebar_arrangement`], made once more at the generation
    /// that made it stale. Also returns the sections the core had placed by
    /// then (flotilla-org/wheelhouse#372) that `doc`, not having them,
    /// closed: the host restores what it didn't mean to close.
    pub fn set_sidebar_arrangement_over_stale(
        &mut self,
        doc: SidebarDoc,
        expected: u64,
    ) -> Result<(Report, BTreeSet<String>), CommitError> {
        let mut placed = BTreeSet::new();
        let tabs: BTreeSet<String> = doc.tabs().into_iter().map(str::to_owned).collect();
        let commit = |sidebar: &mut Self, expected| sidebar.set_sidebar_arrangement(doc.clone(), expected);
        let report = commit_over_stale(self, expected, commit, |sidebar| placed = sidebar.sidebar_arrangement().0.placed)?;
        placed.retain(|key| !tabs.contains(key));
        Ok((report, placed))
    }

    /// Reopen a closed section by its hints, with an equal share of its host.
    pub fn restore_sidebar_section(&mut self, key: &str, expected: u64) -> Result<Report, CommitError> {
        self.edit_sidebar_arrangement(expected, |stored, declared| stored.restore(declared, key))
    }

    /// Return the sidebar to its default arrangement: every declared section
    /// placed by its hints, nothing closed.
    pub fn reset_sidebar_arrangement(&mut self, expected: u64) -> Result<Report, CommitError> {
        self.edit_sidebar_arrangement(expected, |stored, declared| Ok(stored.reset(declared)))
    }

    /// A host's edit of the sidebar arrangement at `expected`, reconciled
    /// against what is declared.
    fn edit_sidebar_arrangement(
        &mut self,
        expected: u64,
        edit: impl FnOnce(&mut SidebarArrangement, &Declared) -> Result<Report, String>,
    ) -> Result<Report, CommitError> {
        let declared = self.sidebar_declared();
        let (_, report) = self.sidebar_arrangement.update(Some(expected), &mut self.clock, |stored| Ok(edit(stored, &declared)?))?;
        self.sidebar_report = report.clone();
        Ok(report)
    }

    /// Conservative revision of presentation and action dependencies. Unchanged
    /// heartbeats and ticks preserve it; recipe changes invalidate it even when
    /// the rendered content is unchanged.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Every change to what the sidebar presents comes through here, the
    /// Dashboard's state among it, so this is also where the dashboard
    /// record takes a new generation when its state changed.
    fn invalidate(&mut self) {
        self.revision = self.clock.tick();
        self.snapshot.take();
        self.evaluation.take();
        self.details.get_mut().clear();
        let state = self.dashboard_state();
        self.dashboard.follow(&mut self.clock, |current| *current = state);
    }

    fn evaluation(&self) -> &RevisionEvaluation {
        self.evaluation.get_or_init(|| self.state.evaluate_revision())
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_shared().clone()
    }

    /// The view menu of the level under `key` (sidebar-rules.md, decision
    /// 10): a check per Show filter, then the orders it offers as radio
    /// items, the person's own last. Until they choose one, or drag a row,
    /// the first is what they have. Empty for a level offering nothing, or
    /// no level. The top level is the default key.
    pub fn level_menu(&self, key: &PlacementKey) -> Vec<LevelMenuItem> {
        self.snapshot_shared();
        let Some(LevelOffers { hides, sorts }) = self.state.level_offers(key) else {
            return vec![];
        };
        let view = self.state.level_views().get(key);
        let mut items = vec![];
        for name in hides {
            let checked = view.and_then(|view| view.show.get(&name)).copied().unwrap_or(true);
            items.push(LevelMenuItem {
                label: format!("Show {name}"),
                kind: LevelMenuKind::Check,
                checked,
                intent: Intent::SetLevelShow { key: key.clone(), name, show: !checked },
            });
        }
        if !sorts.is_empty() {
            let chosen = self.state.chosen_sort(key);
            let own = chosen.is_none() && self.has_own_order(key);
            for (at, choice) in sorts.into_iter().enumerate() {
                items.push(LevelMenuItem {
                    label: format!("Sort by {}", choice.label),
                    kind: LevelMenuKind::Radio,
                    checked: chosen.as_ref().map_or(!own && at == 0, |chosen| *chosen == choice.key),
                    intent: Intent::SetLevelSort { key: key.clone(), sort: Some(choice.key) },
                });
            }
            items.push(LevelMenuItem {
                label: "My own order".into(),
                kind: LevelMenuKind::Radio,
                checked: own,
                intent: Intent::SetLevelSort { key: key.clone(), sort: None },
            });
        }
        items
    }

    /// Borrow the retained immutable snapshot, rebuilding only after a change.
    pub fn snapshot_shared(&self) -> &Snapshot {
        self.snapshot_rc()
    }

    fn snapshot_rc(&self) -> &Rc<Snapshot> {
        self.snapshot.get_or_init(|| {
            Rc::new(Snapshot {
                revision: self.revision,
                surface: self.state.presentation_in(self.evaluation(), &self.held_crews()),
                errors: self.errors.clone(),
            })
        })
    }

    /// Follow the sidebar's changes: the first [`poll`](Self::poll) gives
    /// everything, and each after it what changed since the one before. A
    /// subscription holds the surface it last delivered until
    /// [`unsubscribe`](Self::unsubscribe), so a frontend that stops following
    /// unsubscribes.
    pub fn subscribe(&mut self) -> SubscriptionId {
        let id = SubscriptionId(self.next_subscription);
        self.next_subscription += 1;
        self.subscriptions.insert(id, Subscription::default());
        id
    }

    /// Stop following; returns whether the subscription existed.
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> bool {
        self.subscriptions.remove(&id).is_some()
    }

    /// Whether a poll might have something to deliver. It builds nothing:
    /// check after draining a batch, and poll only when it is true. A change
    /// that turns out to present nothing new still makes it true once.
    /// `Ok(false)` means only that there is nothing to deliver; an unknown
    /// subscription is an error, and changes nothing.
    pub fn changed_since(&self, id: SubscriptionId) -> Result<bool, UnknownSubscription> {
        let subscription = self.subscriptions.get(&id).ok_or(UnknownSubscription(id))?;
        Ok(subscription.seen != Some(self.revision) || !subscription.intents.is_empty())
    }

    /// What changed since this subscription's last delta, or everything for
    /// its first, with the intents accepted since; `Ok(None)` when nothing it
    /// presents changed and no intent was accepted. An unknown subscription
    /// is an error, and changes nothing: no subscription, and not the
    /// revision.
    pub fn poll(&mut self, id: SubscriptionId) -> Result<Option<SidebarDelta>, UnknownSubscription> {
        if !self.changed_since(id)? {
            return Ok(None);
        }
        let current = self.snapshot_rc().clone();
        let subscription = self.subscriptions.get_mut(&id).ok_or(UnknownSubscription(id))?;
        let ops = stream::delta(subscription.delivered.as_deref(), &current);
        let first = subscription.delivered.is_none();
        subscription.seen = Some(current.revision);
        // Keep the current snapshot even when nothing changed, so the next
        // walk shares its nodes.
        subscription.delivered = Some(current.clone());
        let intents = std::mem::take(&mut subscription.intents);
        Ok((first || !ops.is_empty() || !intents.is_empty()).then_some(SidebarDelta { generation: current.revision, ops, intents }))
    }

    /// The surface a first evaluation of the current state presents, with
    /// nothing kept from earlier evaluations. Kept state must not change it.
    #[cfg(test)]
    pub(crate) fn cold_surface(&self) -> SurfaceSnapshot {
        let held = self.held_crews();
        self.state.cold(|state| state.presentation_in(&state.evaluate_revision(), &held))
    }

    pub fn detail_cards(&self) -> (u64, Vec<DetailCard>) {
        (self.state.evaluation_time(), self.state.detail_cards_in(self.evaluation(), None))
    }

    /// Exact catalog identity, including hidden and retained ended subjects.
    /// Cache at most 64 cards (including misses), and discard on revision change.
    pub fn detail_card(&self, entity: &EntityRef) -> Option<DetailCard> {
        if let Some(card) = self.details.borrow().get(entity) {
            return card.clone();
        }
        let card = self.state.detail_cards_in(self.evaluation(), Some(entity)).pop();
        let mut cache = self.details.borrow_mut();
        // Whole-cache eviction is intentional: snapshot-owned cards survive it,
        // and a miss reuses the shared evaluation. Keep policy simple until a
        // measured working set warrants LRU bookkeeping.
        if cache.len() == 64 {
            cache.clear();
        }
        cache.insert(entity.clone(), card.clone());
        card
    }

    pub(crate) fn controller_state(&self) -> &ControllerState {
        &self.state
    }

    pub fn now_ms(&self) -> u64 {
        self.state.evaluation_time()
    }

    pub fn subject_text(&self, entity: &EntityRef, key: &str) -> Option<String> {
        self.state.subject_text(entity, key)
    }

    pub fn subject_url(&self, entity: &EntityRef) -> Option<String> {
        self.state.subject_url(entity)
    }

    /// What the Core can do with `entity`, beside its owner's verbs. Opening
    /// one with a link opens the link, wherever it was to open.
    pub fn offers(&self, entity: &EntityRef) -> Offers {
        let has_link = self.state.subject_url(entity).is_some();
        let opens = || matches!(self.state.best_workspace(entity), Best::Focus(_)) || self.state.activation_for_entity(entity).is_some();
        Offers {
            opens: !has_link && opens(),
            splits: !has_link && self.state.split_opening(entity).is_some(),
            has_link,
            // One held open has its own ways out, which ask first.
            removable: self.removable_ended(entity) && self.holds_on(entity).is_empty(),
        }
    }

    /// The key of a row presenting `entity`, itself or as a reference's
    /// target: any the Core places, whether or not a frontend has built it
    /// (scrolled out of its region, or under a collapsed row).
    pub fn row_for_entity(&self, entity: &EntityRef) -> Option<PlacementKey> {
        self.snapshot_shared()
            .surface
            .find_node(|node| {
                node.entity == *entity || (node.entity.kind == system::REF && self.state.presented_entity(&node.entity) == *entity)
            })
            .map(|node| node.key.clone())
    }

    /// Apply an intent. An accepted one is listed in every subscription's
    /// next delta, which holds all it changed.
    pub fn apply_intent(&mut self, intent: Intent) -> IntentReceipt {
        let performed = self.perform(intent);
        self.publish_workspaces();
        match performed {
            Ok(effects) => {
                self.next_intent += 1;
                let request = self.next_intent;
                for subscription in self.subscriptions.values_mut() {
                    subscription.intents.push(request);
                }
                IntentReceipt::Accepted { request, effects }
            }
            Err(reason) => IntentReceipt::Refused { reason },
        }
    }

    /// [`apply_intent`](Self::apply_intent) for callers that predate it.
    pub fn dispatch(&mut self, action: Action) -> Result<Vec<HostEffect>, String> {
        match self.apply_intent(action) {
            IntentReceipt::Accepted { effects, .. } => Ok(effects),
            IntentReceipt::Refused { reason } => Err(reason),
        }
    }

    /// Open `entity` as `opening` says: its URL if it has one, else in its
    /// best workspace, its own, or a split (wheelhouse#974).
    fn open(&mut self, entity: EntityRef, opening: Opening) -> Result<Vec<HostEffect>, String> {
        if let Some(url) = self.state.subject_url(&entity) {
            return Ok(vec![HostEffect::OpenUrl { url }]);
        }
        if self.entity_is_pending(&entity) {
            return Ok(vec![]);
        }
        if opening == Opening::InSplit {
            let (recipe, cwd) = self.state.split_opening(&entity).ok_or("nothing to open in a split")?;
            let recipe = recipe.filter(|_| !self.state.primary_is_direct(&entity));
            return Ok(vec![HostEffect::OpenInSplit { entity, recipe, cwd }]);
        }
        let best = match opening {
            Opening::Best => self.state.best_workspace(&entity),
            _ => Best::Home,
        };
        let activation = match best {
            Best::Focus(_) => None,
            Best::Home => self.state.activation_for_entity(&entity),
        };
        // Refusal comes before any change, so a refused intent leaves
        // the error badge and the revision as they were.
        let focus = match (best, &activation) {
            (Best::Focus(workspace_id), _) => Some(workspace_id),
            (_, Some(EntityActivation::FocusTab { position })) => {
                Some(self.state.workspaces().iter().find(|w| w.position == *position).ok_or("workspace disappeared")?.tab_id)
            }
            _ => None,
        };
        if self.clear_error(&entity) {
            self.invalidate();
        }
        let effect = match (focus, activation) {
            (Some(workspace_id), _) => {
                let request_id = self.request_id();
                self.pending.insert(request_id, Pending::Focus(entity));
                HostEffect::Focus { request_id, workspace_id }
            }
            (None, Some(EntityActivation::Materialize(request))) => {
                if !self.state.begin_latent_materialization(&request) {
                    return Ok(vec![]);
                }
                let request_id = self.request_id();
                // A primary that opens no command, such as a direct
                // Cleat session or a conversation, is no shell recipe:
                // the host opens the workspace with its primary waiting,
                // and the first plan of that slot fills it.
                let recipe = request.recipe.clone().filter(|_| !self.state.primary_is_direct(&entity));
                let primary_target = recipe
                    .as_deref()
                    .and_then(|recipe| self.state.managed_primary_target(&entity, recipe, request.checkout_path.as_deref()));
                let effect = HostEffect::Materialize {
                    request_id,
                    entity: entity.clone(),
                    name: request.name.clone(),
                    recipe,
                    cwd: request.checkout_path.clone(),
                    primary_target,
                    kept: self.kept_workspace(&entity),
                };
                self.pending.insert(request_id, Pending::Materialize(entity, request));
                effect
            }
            (None, _) => {
                // An opening presentation may be awaiting its first observation.
                if self.state.entity_is_opening(&entity) {
                    return Ok(vec![]);
                }
                match self.state.no_page(&entity) {
                    Some(text) => HostEffect::Say { text },
                    None => HostEffect::Inspect { entity },
                }
            }
        };
        self.invalidate();
        Ok(vec![effect])
    }

    fn perform(&mut self, intent: Intent) -> Result<Vec<HostEffect>, String> {
        match intent {
            Intent::CopySubjectUrl { entity } => {
                let url = self.state.subject_url(&entity);
                let url = url.ok_or_else(|| self.state.no_page(&entity).unwrap_or_else(|| "subject URL unavailable".into()))?;
                Ok(vec![HostEffect::CopyUrl { url }])
            }
            // A summary shows what its filter hides (sidebar-rules.md,
            // decision 12).
            Intent::ActivatePlacement { key: PlacementKey::Summary { parent, name } } => {
                self.snapshot_shared()
                    .surface
                    .node(&PlacementKey::Summary { parent: parent.clone(), name: name.clone() })
                    .ok_or("unknown placement")?;
                self.perform(Intent::SetLevelShow { key: PlacementKey::Subject(parent), name, show: true })
            }
            Intent::ActivatePlacement { key: key @ PlacementKey::Finished { .. } } => self.perform(Intent::TogglePlacement { key }),
            Intent::ActivatePlacement { key } => {
                let node = self.snapshot_shared().surface.node(&key).ok_or("unknown placement")?;
                // A reference activates what it presents.
                let entity = self.state.presented_entity(&node.entity);
                if let Some(url) = self.state.subject_url(&entity) {
                    return Ok(vec![HostEffect::OpenUrl { url }]);
                }
                if self.entity_is_pending(&entity) {
                    return Ok(vec![]);
                }
                if let PresentationState::Live { workspace_id, .. } = node.state {
                    if !self.state.workspaces().iter().any(|w| w.tab_id == workspace_id) {
                        return Err("workspace disappeared".into());
                    }
                    self.clear_error(&entity);
                    let request_id = self.request_id();
                    self.pending.insert(request_id, Pending::Focus(entity));
                    self.invalidate();
                    Ok(vec![HostEffect::Focus { request_id, workspace_id }])
                } else {
                    self.perform(Intent::Activate { entity })
                }
            }
            Intent::Activate { entity } => self.open(entity, Opening::Best),
            Intent::OpenOwnWorkspace { entity } => self.open(entity, Opening::OwnWorkspace),
            Intent::OpenInSplit { entity } => self.open(entity, Opening::InSplit),
            Intent::TogglePlacement { key } => {
                if self.snapshot_shared().surface.node(&key).is_none() {
                    return Err("unknown placement".into());
                }
                self.state.apply_rail_ui_action(RailUiAction::TogglePlacement { key });
                self.invalidate();
                Ok(vec![])
            }
            Intent::SetVariable { key, name, value } => {
                let snapshot = self.snapshot_shared();
                let node = snapshot.surface.node(&key).ok_or("unknown placement")?;
                let definition =
                    node.variables.as_ref().and_then(|v| v.declarations.iter().find(|d| d.name == name)).ok_or("unknown variable")?;
                if value.as_ref().is_some_and(|value| !definition.accepts(value)) {
                    return Err("value is not allowed by the variable declaration".into());
                }
                self.state.set_node_variable(NodeKey::Placement(key), name, value);
                self.invalidate();
                Ok(vec![])
            }
            Intent::ToggleDisplayVariable { name } => {
                if !self.state.apply_rail_ui_action(RailUiAction::ToggleVariable { name }) {
                    return Err("unknown display variable".into());
                }
                self.invalidate();
                Ok(vec![])
            }
            Intent::NewWorkspace { workspace, name, home } => self.new_workspace(workspace, name, home),
            Intent::OpenTemplate { workspace, template, id, name } => self.open_template(workspace, &template, id, name),
            Intent::CloseWorkspace { workspace, keep } => {
                let effects = self.close_workspace(workspace, keep)?;
                Ok(self.keep_one_open(effects))
            }
            Intent::SetWorkspaceHome { workspace, edit } => self.set_workspace_home(workspace, edit),
            Intent::RenameWorkspace { workspace, name } => self.rename_workspace(workspace, name.filter(|name| !name.is_empty())),
            Intent::SetWorkspaceMood { workspace, mood } => self.set_workspace_mood(workspace, mood.filter(|mood| !mood.is_empty())),
            Intent::StartConvoy { workspace, start, stays } => self.start_convoy(workspace, start, stays),
            Intent::OpenStartedConvoy { workspace } => self.open_started_convoy(workspace),
            Intent::RetryStart { workspace } => self.retry_start(workspace),
            Intent::RemoveEnded { entity } => {
                let effects = self.remove_ended(&entity)?;
                Ok(self.keep_one_open(effects))
            }
            Intent::SetLevelShow { key, name, show } => {
                // What the level offers is read from the evaluation.
                self.snapshot_shared();
                let offers = self.state.level_offers(&key).ok_or("not a level")?;
                if !offers.hides.contains(&name) {
                    return Err("the level has no such Show filter".into());
                }
                self.state.apply_rail_ui_action(RailUiAction::SetLevelShow { key, name, show });
                self.invalidate();
                Ok(vec![])
            }
            Intent::SetLevelSort { key, sort } => {
                // What the level offers is read from the evaluation.
                self.snapshot_shared();
                let offers = self.state.level_offers(&key).ok_or("not a level")?;
                if sort.as_ref().is_some_and(|sort| !offers.sorts.iter().any(|choice| choice.key == *sort)) {
                    return Err("the level offers no such sort".into());
                }
                if sort.is_none() && !self.has_own_order(&key) {
                    for (loop_key, order) in self.runs_under(&key) {
                        self.state.apply_rail_ui_action(RailUiAction::SetSiblingOrder { loop_key, order });
                    }
                }
                self.state.apply_rail_ui_action(RailUiAction::SetLevelSort { key, sort });
                self.invalidate();
                Ok(vec![])
            }
            Intent::EditLocals(edit) => self.edit_locals(edit),
            Intent::PlaceRow { loop_key, entity, place } => {
                let run = self.sibling_run(&loop_key);
                self.set_sibling_order(loop_key, row_drop::place(&run, &entity, &place))?;
                Ok(vec![])
            }
            Intent::CloseFinished { key } => {
                let effects = self.close_finished_group(&key)?;
                Ok(self.keep_one_open(effects))
            }
        }
    }

    /// Materialize success supplies the newly created workspace ID. Focus
    /// and verb success supply None. Duplicate/stale results are ignored. The host
    /// must eventually complete each effect, including timeout or cancellation.
    pub fn complete(&mut self, request_id: u64, result: Result<Option<WorkspaceId>, String>) -> bool {
        let Some(pending) = self.pending.remove(&request_id) else {
            return false;
        };
        let opened = result.as_ref().ok().copied().flatten().filter(|_| matches!(pending, Pending::Materialize(..)));
        match pending {
            // Not read: its row goes on saying only that it finished.
            Pending::Outcome(_) => return true,
            Pending::Focus(entity) => {
                if let Err(error) = result {
                    self.fail(entity, error);
                }
            }
            Pending::Verb { entity, drafts } => match result {
                Ok(_) => {
                    self.state.set_verb_run(&entity, None);
                    drafts.iter().for_each(|draft| self.following.set_draft(draft, ""));
                }
                Err(why) => {
                    self.state.set_verb_run(&entity, Some(VerbRun::Refused { why }));
                }
            },
            Pending::Materialize(entity, request) => match result {
                Ok(Some(id)) => {
                    // A Dashboard has one workspace per subject: the one it
                    // opened, reopened if it was the Kept Workspace.
                    if let Some(kept) = self.kept_workspace(&entity).filter(|kept| *kept != id) {
                        self.forget_workspace(kept);
                    }
                    self.ensure_workspace(id);
                    let entry = self.workspaces.get_mut(&id).expect("just registered");
                    entry.record.life.follow(&mut self.clock, |life| life.kept = Some(false));
                    // The host may lay the workspace out before it says it is
                    // open. With no subject there is no primary slot yet, and
                    // its terminal would become one of the person's.
                    if entry.record.subject().is_none() {
                        let retained = entry.record.subject.get().retained.clone();
                        entry.record.follow_subject(&mut self.clock, Subject { entity: Some(entity.clone()), retained });
                    }
                    self.state.bind_materializing_subject(&request, id, entity.clone());
                    // If observation arrived before acknowledgement, claim now.
                    let current = self.state.workspaces().to_vec();
                    self.state.observe_workspaces(current);
                }
                // Shown without one, by a host that has no workspaces.
                Ok(None) => {
                    self.state.abort_latent_materialization(&request);
                }
                Err(error) => {
                    self.state.abort_latent_materialization(&request);
                    self.fail(entity, error);
                }
            },
        }
        self.invalidate();
        self.tell_refusals_without_a_row();
        self.refresh_workspace_records();
        self.refresh_all_content(false, opened);
        self.publish_workspaces();
        true
    }

    fn entity_is_pending(&self, entity: &EntityRef) -> bool {
        self.pending.values().any(|pending| match pending {
            Pending::Focus(e) | Pending::Materialize(e, _) => e == entity,
            // It can still be opened.
            Pending::Verb { .. } | Pending::Outcome(_) => false,
        })
    }

    fn fail(&mut self, entity: EntityRef, message: String) {
        self.clear_error(&entity);
        self.errors.insert(0, ActivationError { entity, message });
    }

    /// Returns whether there was one.
    fn clear_error(&mut self, entity: &EntityRef) -> bool {
        let before = self.errors.len();
        self.errors.retain(|error| error.entity != *entity);
        self.errors.len() != before
    }

    /// What a row that has gone was told goes on being said, as an error of
    /// its own.
    fn tell_refusals_without_a_row(&mut self) {
        for entity in self.state.refused_verbs() {
            if self.row_for_entity(&entity).is_some() {
                continue;
            }
            if let Some(VerbRun::Refused { why }) = self.state.set_verb_run(&entity, None) {
                self.fail(entity, why);
                self.invalidate();
            }
        }
    }

    /// A run on what `entity` names was refused with `why`, and no row is left
    /// to say so: said as an error of its own.
    pub fn tell_refusal(&mut self, entity: EntityRef, why: String) {
        self.fail(entity, why);
        self.invalidate();
    }

    /// A verb of its owner's is about to run on `entity`: its row says so
    /// until the request returned is [completed](Self::complete), and then why
    /// it was refused, if it was. `drafts` are what was typed for it, dropped
    /// once it is done. Refused while another has no answer yet.
    pub fn begin_verb(&mut self, entity: EntityRef, drafts: Vec<String>) -> Result<u64, String> {
        if self.state.verb_run(&entity) == Some(&VerbRun::Pending) {
            return Err("the last one has no answer yet".to_owned());
        }
        self.state.set_verb_run(&entity, Some(VerbRun::Pending));
        let request = self.request_id();
        self.pending.insert(request, Pending::Verb { entity, drafts });
        self.invalidate();
        Ok(request)
    }

    /// What a row for `entity` stands for: a pin's stands for what it pins.
    pub fn presented_entity(&self, entity: &EntityRef) -> EntityRef {
        self.state.presented_entity(entity)
    }

    /// The person has read why the last verb on `entity` was refused.
    pub fn clear_refusal(&mut self, entity: &EntityRef) {
        if matches!(self.state.verb_run(entity), Some(VerbRun::Refused { .. })) {
            self.state.set_verb_run(entity, None);
            self.invalidate();
        }
    }

    /// Forget every error the snapshot lists: the person has read them.
    pub fn clear_errors(&mut self) {
        if !self.errors.is_empty() {
            self.errors.clear();
            self.invalidate();
        }
    }

    fn request_id(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }
}

/// Plans the layout `record`'s workspace shows, as its subject's facts and
/// the user's choice are now; it holds no borrow of the record.
fn planner<'a>(state: &'a ControllerState, record: &WorkspaceRecord) -> impl Fn(&[SlotInfo]) -> Option<LayoutPlan> + 'a {
    let subject = record.subject().cloned();
    let chosen = record.chosen_layout().map(str::to_owned);
    move |slots| state.layout_plan(subject.as_ref()?, chosen.as_deref(), slots)
}

/// One of a workspace's Workspace Layouts, as the host lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutInfo {
    pub name: String,
    /// The template's `glyph` for it, if any.
    pub glyph: Option<String>,
    /// The layout the workspace shows when the user chose none.
    pub default: bool,
    /// The layout the workspace shows now.
    pub current: bool,
}

#[cfg(test)]
impl Sidebar {
    /// Count what the sidebar holds: its snapshot's nodes first, then its
    /// state and what that keeps (counting only what the snapshot doesn't
    /// share).
    pub(crate) fn census(&self, census: &mut Census) {
        for section in &self.snapshot_shared().surface.sections {
            for node in &section.nodes {
                if census.first(node) {
                    node.census(census, "snapshot nodes");
                }
            }
        }
        self.state.census(census);
    }
}

#[cfg(test)]
mod evaluation_tests {
    const PROVIDER: &str = "test";
    use super::*;
    use crate::{tab_workspace_id, SortMode};

    const CONFIG: &str = include_str!("../tests/fixtures/sidebar.kdl");
    fn entity() -> EntityRef {
        EntityRef::new(PROVIDER, "vessel", "v")
    }
    fn patch(source: &str, label: &str) -> MetadataPatch {
        MetadataPatch {
            target: MetadataTarget::Entity(entity()),
            source_id: source.into(),
            unset: vec![],
            set: [
                ("display.label", label),
                ("flotilla.project", "p"),
                ("flotilla.vessel", "v"),
                ("action.primary.recipe", "true"),
                ("status.state", "waiting"),
            ]
            .into_iter()
            .map(|(key, value)| {
                (
                    key.into(),
                    MetadataValueUpdate { value: MetadataValue::Text(value.into()), ttl_ms: None, precedence: None, ordinal: None },
                )
            })
            .collect(),
        }
    }
    fn add_project(sidebar: &mut Sidebar) {
        sidebar
            .apply(
                100,
                PROVIDER,
                [MetadataPatch {
                    target: MetadataTarget::Entity(EntityRef::new(PROVIDER, "project", "p")),
                    source_id: "base".into(),
                    unset: vec![],
                    set: [(
                        "flotilla.project".into(),
                        MetadataValueUpdate { value: MetadataValue::Text("p".into()), ttl_ms: None, precedence: None, ordinal: None },
                    )]
                    .into(),
                }],
            )
            .unwrap();
    }
    fn check(sidebar: &Sidebar) {
        // Issue #96: cached presentation and exact details must equal an uncached
        // controller evaluation after every mutation, including identities without rows.
        assert_eq!(sidebar.snapshot_shared().surface, sidebar.state.view_model().presentation.unwrap());
        let (_, all) = sidebar.state.detail_cards();
        for card in &all {
            assert_eq!(sidebar.detail_card(&card.entity).as_ref(), Some(card));
        }
        assert_eq!(sidebar.detail_cards().1, all);
    }

    #[test]
    fn revision_queries_share_evaluation_and_validation() {
        let mut sidebar = Sidebar::new(CONFIG).unwrap();
        sidebar.apply(100, PROVIDER, [patch("a", "first")]).unwrap();
        add_project(&mut sidebar);
        profile::start();
        let snapshot = sidebar.snapshot();
        let key = snapshot.surface.sections[0].nodes[0].children[0].key.clone();
        sidebar.detail_card(&entity()).unwrap();
        sidebar.detail_cards();
        sidebar.detail_card(&entity()).unwrap();
        assert_eq!(profile::take()["catalog"].calls, 1);
        sidebar.dispatch(Action::TogglePlacement { key }).unwrap();
        // Validation used the rendered snapshot; only the new output evaluates.
        assert!(!profile::take().contains_key("catalog"));
        assert_ne!(sidebar.snapshot().revision, snapshot.revision);
        assert_eq!(profile::take()["catalog"].calls, 1);
        check(&sidebar);
    }

    #[test]
    fn generated_revision_lifecycles_match_uncached_output() {
        // Deterministic operation generator spans duplicate observations, two
        // sources' writes, ticks, unsets, config variables, topology,
        // dispatch and completions. Real controller/store/template collaborators.
        for seed in 0..24u64 {
            let mut sidebar = Sidebar::new(CONFIG).unwrap();
            sidebar.apply(100, PROVIDER, [patch("base", "original")]).unwrap();
            add_project(&mut sidebar);
            let held = sidebar.snapshot();
            let mut now = 100;
            for step in 0..18 {
                match (seed + step * 7) % 9 {
                    0 => sidebar.apply(now, PROVIDER, [patch("update", &format!("{seed}/{step}"))]).unwrap(),
                    1 => {
                        now += 5;
                        sidebar.tick(now);
                    }
                    2 => {
                        now += 1;
                        sidebar.tick(now);
                    }
                    3 => {
                        let mut p = patch("update", "");
                        p.set.clear();
                        p.unset = vec!["display.label".into()];
                        sidebar.apply(now, PROVIDER, [p]).unwrap();
                    }
                    4 => sidebar.configure(&CONFIG.replace("default=\"roomy\"", "default=\"compact\"")).unwrap(),
                    5 => sidebar.observe(
                        vec![Workspace { id: tab_workspace_id(1), position: 0, name: "vessel:v".into(), selected: step % 2 == 0 }],
                        vec![],
                    ),
                    6 => sidebar.observe(vec![], vec![]),
                    7 => {
                        if let Some(key) = sidebar
                            .snapshot()
                            .surface
                            .sections
                            .iter()
                            .flat_map(|s| &s.nodes)
                            .flat_map(|n| &n.children)
                            .find(|n| n.entity == entity())
                            .map(|n| n.key.clone())
                        {
                            sidebar.dispatch(Action::SetVariable { key, name: "density".into(), value: Some("compact".into()) }).unwrap();
                        }
                    }
                    _ => {
                        for effect in sidebar.dispatch(Action::Activate { entity: entity() }).unwrap() {
                            match effect {
                                HostEffect::Materialize { request_id, .. } | HostEffect::Focus { request_id, .. } => {
                                    sidebar.complete(request_id, Err("test refusal".into()));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                check(&sidebar);
            }
            // Old snapshots are owned immutable values through every revision.
            assert_eq!(held.surface.sections[0].nodes[0].children[0].label, "original");
        }
    }

    // Semantic output must not depend on whether tab metadata was resolved in
    // inventory or controller sort order, including a pin-driven reorder.
    #[test]
    fn presentation_matches_controller_for_every_sort_mode() {
        for mode in [SortMode::Controller, SortMode::Position, SortMode::PinnedFirst, SortMode::LatestStatus] {
            let mut sidebar = Sidebar::new(CONFIG).unwrap();
            sidebar.apply(100, PROVIDER, [patch("base", "original")]).unwrap();
            add_project(&mut sidebar);
            sidebar.observe(
                vec![
                    Workspace { id: tab_workspace_id(1), position: 1, name: "vessel:v".into(), selected: true },
                    Workspace { id: tab_workspace_id(2), position: 0, name: "Other".into(), selected: false },
                ],
                vec![],
            );
            sidebar.state.set_sort_mode(mode);
            sidebar.state.toggle_pin(tab_workspace_id(1));
            sidebar.invalidate();
            check(&sidebar);
            let tabs = sidebar.state.view_model().tabs;
            assert_eq!(tabs[0].tab_id, tab_workspace_id(if mode == SortMode::PinnedFirst { 1 } else { 2 }));
        }
    }

    #[test]
    fn exact_detail_cache_is_bounded_and_invalidates_misses() {
        let mut sidebar = Sidebar::new(CONFIG).unwrap();
        // Missing, empty and invalid identities are cached without growing forever.
        for i in 0..200 {
            assert!(sidebar.detail_card(&EntityRef::new(PROVIDER, "missing", i.to_string())).is_none());
            assert!(sidebar.details.borrow().len() <= 64);
        }
        assert!(sidebar.detail_card(&entity()).is_none());
        sidebar.apply(100, PROVIDER, [patch("base", "appeared")]).unwrap();
        assert_eq!(sidebar.detail_card(&entity()).unwrap().label, "appeared");
    }
}
