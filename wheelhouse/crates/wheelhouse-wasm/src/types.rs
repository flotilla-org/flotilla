//! What crosses to the browser: the change stream's deltas, intents and
//! their receipts, as plain objects with generated TypeScript types. They
//! project the core's types as the C ABI does, keeping what a page renders
//! and leaving out what it doesn't (effective KDL, chrome, facts).
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tsify::Tsify;
use wheelhouse_core::{
    lifecycle::{CloseKind as CoreCloseKind, Home as CoreHome, HomeEdit as CoreHomeEdit},
    presentation::{Content, PresentationState, Presented as CorePresented, Role as CoreRole},
    sidebar::{HostEffect, Intent as CoreIntent, IntentReceipt},
    stream::{ListOp as CoreListOp, NodeContent, Parent, SectionContent, SidebarDelta, SidebarOp, StreamView},
    template_config::{TemplateConfigFieldClass, TemplateControlKind},
    DisplayVariableValue, EntityRef, PlacementKey, WorkspaceId,
};

/// What a row's close control offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum CloseKind {
    Detach,
    Destroy,
    RemovePin,
    Remove,
}

impl From<CoreCloseKind> for CloseKind {
    fn from(kind: CoreCloseKind) -> Self {
        match kind {
            CoreCloseKind::Detach => Self::Detach,
            CoreCloseKind::Destroy => Self::Destroy,
            CoreCloseKind::RemovePin => Self::RemovePin,
            CoreCloseKind::Remove => Self::Remove,
        }
    }
}

/// How a node or section is drawn: the core decides, so the page draws by
/// role and doesn't test kinds or depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Row,
    Card,
    Chip,
    Section,
    Container,
    PassThrough,
}

impl From<CoreRole> for Role {
    fn from(role: CoreRole) -> Self {
        match role {
            CoreRole::Row => Self::Row,
            CoreRole::Card => Self::Card,
            CoreRole::Chip => Self::Chip,
            CoreRole::Section => Self::Section,
            CoreRole::Container => Self::Container,
            CoreRole::PassThrough => Self::PassThrough,
        }
    }
}

/// Where a local workspace lives: a local group's ID, and a project, which
/// wins over it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Home {
    pub group: Option<String>,
    pub project: Option<String>,
}

impl From<Home> for CoreHome {
    fn from(home: Home) -> Self {
        Self { group: home.group, project: home.project }
    }
}

/// A home edit: onto a group (clearing the project), or setting or clearing
/// the project (keeping the group).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "home", content = "id", rename_all = "kebab-case")]
pub enum HomeEdit {
    Group(String),
    Project(Option<String>),
}

impl From<HomeEdit> for CoreHomeEdit {
    fn from(edit: HomeEdit) -> Self {
        match edit {
            HomeEdit::Group(group) => Self::Group(group),
            HomeEdit::Project(project) => Self::Project(project),
        }
    }
}

/// An entity: its provider (the subscription its facts come from), kind
/// and ID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Tsify)]
pub struct Entity {
    pub provider: String,
    pub kind: String,
    pub id: String,
}

impl From<&EntityRef> for Entity {
    fn from(entity: &EntityRef) -> Self {
        Self { provider: entity.provider.clone(), kind: entity.kind.clone(), id: entity.id.clone() }
    }
}

impl From<&Entity> for EntityRef {
    fn from(entity: &Entity) -> Self {
        EntityRef::new(&entity.provider, &entity.kind, &entity.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum State {
    Catalog,
    Latent {
        openable: bool,
    },
    Opening,
    Live {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        selected: bool,
    },
}

impl From<&PresentationState> for State {
    fn from(state: &PresentationState) -> Self {
        match state {
            PresentationState::Catalog => Self::Catalog,
            PresentationState::Latent { openable } => Self::Latent { openable: *openable },
            PresentationState::Opening => Self::Opening,
            PresentationState::Live { workspace_id, selected } => {
                Self::Live { workspace_id: workspace_id.to_string(), selected: *selected }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum FieldClass {
    Required,
    Optional,
    Priority,
}

/// A rendered field: text to show, and how much it matters when room runs
/// out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Field {
    pub text: String,
    pub class: FieldClass,
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum ControlKind {
    OpenConfig,
    DisplayVariable,
    ScrollDown,
    ScrollUp,
    InspectRoot,
}

/// A control. A display-variable control's intent toggles its variable,
/// whose value comes with the display variables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Control {
    pub kind: ControlKind,
    pub variable: Option<String>,
    pub glyph: Option<String>,
}

/// Values a template presents by meaning: each frontend decides how they
/// look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Presented {
    pub status: Option<String>,
    pub attention: bool,
    /// A symbolic name or a glyph.
    pub icon: Option<String>,
    pub short_label: Option<String>,
    pub medium_label: Option<String>,
}

impl From<&CorePresented> for Presented {
    fn from(p: &CorePresented) -> Self {
        Self {
            status: p.status.clone(),
            attention: p.attention,
            icon: p.icon.clone(),
            short_label: p.short_label.clone(),
            medium_label: p.medium_label.clone(),
        }
    }
}

/// A section's or node's rendered content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Rendered {
    pub fields: Vec<Field>,
    pub controls: Vec<Control>,
    pub presented: Presented,
    pub error: Option<String>,
}

impl From<&Content> for Rendered {
    fn from(content: &Content) -> Self {
        Self {
            fields: content
                .fields
                .iter()
                .map(|f| Field {
                    text: f.value.clone(),
                    class: match f.class {
                        TemplateConfigFieldClass::Required => FieldClass::Required,
                        TemplateConfigFieldClass::Optional => FieldClass::Optional,
                        TemplateConfigFieldClass::Priority => FieldClass::Priority,
                    },
                    priority: f.priority,
                })
                .collect(),
            controls: content
                .controls
                .iter()
                .map(|c| Control {
                    kind: match c.kind {
                        TemplateControlKind::OpenConfig => ControlKind::OpenConfig,
                        TemplateControlKind::DisplayVariable => ControlKind::DisplayVariable,
                        TemplateControlKind::ScrollDown => ControlKind::ScrollDown,
                        TemplateControlKind::ScrollUp => ControlKind::ScrollUp,
                        TemplateControlKind::InspectRoot => ControlKind::InspectRoot,
                    },
                    variable: c.variable.clone(),
                    glyph: c.glyph.clone(),
                })
                .collect(),
            presented: (&content.presented).into(),
            error: content.error.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub name: String,
    pub default_host: Option<String>,
    pub order: Option<i64>,
    pub pinned: bool,
    pub role: Role,
    pub content: Rendered,
}

impl From<&SectionContent> for Section {
    fn from(s: &SectionContent) -> Self {
        Self {
            name: s.name.clone(),
            default_host: s.default_host.clone(),
            order: s.order,
            pinned: s.pinned,
            role: s.role.into(),
            content: (&s.content).into(),
        }
    }
}

/// A node's own content, without its children. `key` is opaque and unique
/// within its section: compare it, and give it back in intents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct SidebarNode {
    pub key: String,
    /// Opaque: siblings from one loop share it.
    pub loop_key: String,
    pub entity: Entity,
    pub label: String,
    pub layout: Option<String>,
    pub form: String,
    pub state: State,
    pub content: Rendered,
    pub detail: Rendered,
    pub collapsed: bool,
    pub stale: bool,
    /// Its subject has a URL: copy-subject-url of its entity copies it.
    pub has_url: bool,
    /// Its subject is a failed convoy: dismiss-convoy of its entity abandons it.
    pub dismissible: bool,
    /// How the crew it presents ended, or that it failed, as its row says it.
    pub outcome: Option<String>,
    /// Why the crew it presents failed, on one line.
    pub why: Option<String>,
    /// What its close control offers: close-workspace with `keep` for
    /// detach, without it for destroy; a pin's removes the pin.
    pub close: Option<CloseKind>,
    pub role: Role,
    /// Steps in from its section.
    pub depth: u32,
    /// How far in it is drawn, in half steps.
    pub indent: u32,
    /// It has children to show and hide.
    pub discloses: bool,
    /// It shows its subject away from the subject's home. The web client
    /// doesn't draw it yet (#835, part 2).
    pub reference: bool,
    /// It shows past a filter only because something inside it is open:
    /// drawn dimmed.
    pub revealed: bool,
    /// It is on the line down to an open subject: it shows even under a
    /// collapsed row, where its siblings don't.
    pub open_line: bool,
}

impl From<&NodeContent> for SidebarNode {
    fn from(n: &NodeContent) -> Self {
        Self {
            key: n.key.encode(),
            loop_key: n.loop_key.encode(),
            entity: (&n.entity).into(),
            label: n.label.clone(),
            layout: n.layout.clone(),
            form: n.form.clone(),
            state: (&n.state).into(),
            content: (&n.content).into(),
            detail: (&n.detail).into(),
            collapsed: n.collapsed,
            stale: n.stale,
            has_url: n.has_url,
            dismissible: n.dismissible,
            outcome: n.outcome.map(|outcome| outcome.label().to_owned()),
            why: n.why.clone(),
            close: n.close.map(Into::into),
            role: n.role.into(),
            depth: n.depth,
            indent: n.indent,
            discloses: n.discloses,
            reference: n.reference,
            revealed: n.revealed,
            open_line: n.open_line,
        }
    }
}

/// A positional change to a list: a move takes the item out at `from` and
/// puts it in at `to` in the list without it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ListOp {
    Insert { at: usize, key: String },
    Remove { at: usize },
    Move { from: usize, to: usize },
}

fn list_ops<K>(ops: &[CoreListOp<K>], key: impl Fn(&K) -> String) -> Vec<ListOp> {
    ops.iter()
        .map(|op| match op {
            CoreListOp::Insert { at, key: k } => ListOp::Insert { at: *at, key: key(k) },
            CoreListOp::Remove { at } => ListOp::Remove { at: *at },
            CoreListOp::Move { from, to } => ListOp::Move { from: *from, to: *to },
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Enum(String),
}

/// A display variable and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Variable {
    pub name: String,
    pub label: String,
    pub icon: String,
    pub persist: bool,
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct ActivationError {
    pub entity: Entity,
    pub message: String,
}

/// An operation of a delta, applied in order.
// It lives only on its way to a page as a plain object, so a node's size
// in the enum costs nothing worth a box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    /// A section's content, new or changed.
    Section {
        section: Section,
    },
    /// A section and its child list go; its nodes go by their own ops.
    RemoveSection {
        name: String,
    },
    /// The order of the sections (keys are names).
    Sections {
        ops: Vec<ListOp>,
    },
    /// A node's content, new or changed.
    Upsert {
        section: String,
        node: SidebarNode,
    },
    /// A node and its child list go; its descendants go by their own ops.
    Remove {
        section: String,
        key: String,
    },
    /// A child list changes: the node `parent`'s, or the section's own when
    /// `parent` is null.
    Children {
        section: String,
        parent: Option<String>,
        ops: Vec<ListOp>,
    },
    DisplayVariables {
        variables: Vec<Variable>,
    },
    Diagnostics {
        diagnostics: Vec<String>,
    },
    Errors {
        errors: Vec<ActivationError>,
    },
}

/// One poll's changes, applied whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Delta {
    /// The model's generation once this delta is applied.
    pub generation: u64,
    pub ops: Vec<Op>,
    /// Intents accepted since the last delta, in order: all they changed is
    /// in this delta or an earlier one.
    pub intents: Vec<u64>,
}

fn variables(
    variables: &[wheelhouse_core::template_config::TemplateVariableDefinition],
    values: &BTreeMap<String, DisplayVariableValue>,
) -> Vec<Variable> {
    variables
        .iter()
        .map(|v| Variable {
            name: v.name.clone(),
            label: v.label.clone(),
            icon: v.icon.clone(),
            persist: v.persist,
            value: values.get(&v.name).map(|value| match value {
                DisplayVariableValue::Bool(b) => Value::Bool(*b),
                DisplayVariableValue::Enum(e) => Value::Enum(e.clone()),
            }),
        })
        .collect()
}

impl From<&SidebarDelta> for Delta {
    fn from(delta: &SidebarDelta) -> Self {
        let ops = delta
            .ops
            .iter()
            .map(|op| match op {
                SidebarOp::Section(section) => Op::Section { section: (&**section).into() },
                SidebarOp::RemoveSection { name } => Op::RemoveSection { name: name.clone() },
                SidebarOp::Sections { ops } => Op::Sections { ops: list_ops(ops, Clone::clone) },
                SidebarOp::Upsert { section, node } => Op::Upsert { section: section.clone(), node: (&**node).into() },
                SidebarOp::Remove(id) => Op::Remove { section: id.section.clone(), key: id.key.encode() },
                SidebarOp::Children { parent, ops } => {
                    let (section, parent) = match parent {
                        Parent::Section { name } => (name.clone(), None),
                        Parent::Node(id) => (id.section.clone(), Some(id.key.encode())),
                    };
                    Op::Children { section, parent, ops: list_ops(ops, PlacementKey::encode) }
                }
                SidebarOp::DisplayVariables { variables: v, values } => Op::DisplayVariables { variables: variables(v, values) },
                SidebarOp::Diagnostics { diagnostics } => Op::Diagnostics { diagnostics: diagnostics.clone() },
                SidebarOp::Errors { errors } => Op::Errors {
                    errors: errors.iter().map(|e| ActivationError { entity: (&e.entity).into(), message: e.message.clone() }).collect(),
                },
            })
            .collect();
        Self { generation: delta.generation, ops, intents: delta.intents.clone() }
    }
}

/// One section of a [`View`]: its content, nodes by key, and child lists by
/// parent key (`""` for the section's own).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[tsify(hashmap_as_object)]
pub struct SectionView {
    pub section: Section,
    pub nodes: BTreeMap<String, SidebarNode>,
    pub children: BTreeMap<String, Vec<String>>,
}

/// A whole model, built directly: what following the deltas must give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[tsify(hashmap_as_object)]
pub struct View {
    pub generation: u64,
    pub sections: Vec<SectionView>,
    pub variables: Vec<Variable>,
    pub diagnostics: Vec<String>,
    pub errors: Vec<ActivationError>,
}

impl From<&StreamView> for View {
    fn from(view: &StreamView) -> Self {
        let sections = view
            .sections
            .iter()
            .map(|name| {
                let mut section = SectionView { section: (&view.section[name]).into(), nodes: BTreeMap::new(), children: BTreeMap::new() };
                for (parent, keys) in &view.children {
                    let parent = match parent {
                        Parent::Section { name: of } if of == name => String::new(),
                        Parent::Node(id) if &id.section == name => id.key.encode(),
                        _ => continue,
                    };
                    section.children.insert(parent, keys.iter().map(PlacementKey::encode).collect());
                }
                for (id, node) in &view.nodes {
                    if &id.section == name {
                        section.nodes.insert(id.key.encode(), node.into());
                    }
                }
                section
            })
            .collect();
        Self {
            generation: view.generation,
            sections,
            variables: variables(&view.display_variables, &view.display_values),
            diagnostics: view.diagnostics.clone(),
            errors: view.errors.iter().map(|e| ActivationError { entity: (&e.entity).into(), message: e.message.clone() }).collect(),
        }
    }
}

/// A request to change the sidebar's logical state, by its stable name.
/// Nodes are named by the keys deltas give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "intent", rename_all = "kebab-case")]
pub enum Intent {
    CopySubjectUrl {
        entity: Entity,
    },
    ActivatePlacement {
        key: String,
    },
    Activate {
        entity: Entity,
    },
    TogglePlacement {
        key: String,
    },
    SetVariable {
        key: String,
        name: String,
        value: Option<String>,
    },
    ToggleDisplayVariable {
        name: String,
    },
    /// A new subjectless workspace with the ID the page made.
    NewWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        name: Option<String>,
        #[serde(default)]
        home: Home,
    },
    /// Close an open workspace, keeping it when `keep` allows.
    CloseWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        keep: bool,
    },
    /// Re-home a local workspace.
    SetWorkspaceHome {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        edit: HomeEdit,
    },
    /// Name a workspace over its subject's; null clears the user's name.
    RenameWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Give a workspace a mood, a theme's code name; null clears it.
    SetWorkspaceMood {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        #[serde(default)]
        mood: Option<String>,
    },
    /// Remove an ended row: destroy the workspaces that keep it.
    RemoveEnded {
        entity: Entity,
    },
}

impl Intent {
    pub fn read(&self) -> Result<CoreIntent, String> {
        let key = |key: &str| PlacementKey::decode(key).ok_or_else(|| format!("malformed placement key {key:?}"));
        let workspace = |id: &str| id.parse::<WorkspaceId>().map_err(|e| e.to_string());
        Ok(match self {
            Self::CopySubjectUrl { entity } => CoreIntent::CopySubjectUrl { entity: entity.into() },
            Self::ActivatePlacement { key: k } => CoreIntent::ActivatePlacement { key: key(k)? },
            Self::Activate { entity } => CoreIntent::Activate { entity: entity.into() },
            Self::TogglePlacement { key: k } => CoreIntent::TogglePlacement { key: key(k)? },
            Self::SetVariable { key: k, name, value } => CoreIntent::SetVariable { key: key(k)?, name: name.clone(), value: value.clone() },
            Self::ToggleDisplayVariable { name } => CoreIntent::ToggleDisplayVariable { name: name.clone() },
            Self::NewWorkspace { workspace_id, name, home } => {
                CoreIntent::NewWorkspace { workspace: workspace(workspace_id)?, name: name.clone(), home: home.clone().into() }
            }
            Self::CloseWorkspace { workspace_id, keep } => CoreIntent::CloseWorkspace { workspace: workspace(workspace_id)?, keep: *keep },
            Self::SetWorkspaceHome { workspace_id, edit } => {
                CoreIntent::SetWorkspaceHome { workspace: workspace(workspace_id)?, edit: edit.clone().into() }
            }
            Self::RenameWorkspace { workspace_id, name } => {
                CoreIntent::RenameWorkspace { workspace: workspace(workspace_id)?, name: name.clone() }
            }
            Self::SetWorkspaceMood { workspace_id, mood } => {
                CoreIntent::SetWorkspaceMood { workspace: workspace(workspace_id)?, mood: mood.clone() }
            }
            Self::RemoveEnded { entity } => CoreIntent::RemoveEnded { entity: entity.into() },
        })
    }
}

/// One item of a level's view menu (sidebar-rules.md, decision 10): a Show
/// filter (check), or one of the level's orders (radio, the chosen one
/// checked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct LevelMenuItem {
    pub label: String,
    pub kind: LevelMenuKind,
    pub checked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum LevelMenuKind {
    Check,
    Radio,
}

impl From<&wheelhouse_core::sidebar::LevelMenuItem> for LevelMenuItem {
    fn from(item: &wheelhouse_core::sidebar::LevelMenuItem) -> Self {
        use wheelhouse_core::sidebar::LevelMenuKind as Core;
        let kind = match item.kind {
            Core::Check => LevelMenuKind::Check,
            Core::Radio => LevelMenuKind::Radio,
        };
        Self { label: item.label.clone(), kind, checked: item.checked }
    }
}

/// What the page carries out for an intent it sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "effect", rename_all = "kebab-case")]
pub enum Effect {
    /// Focus the workspace, then complete the request.
    Focus {
        request: u64,
        #[serde(rename = "workspaceId")]
        workspace_id: String,
    },
    /// Make a workspace for the entity, then complete the request with it.
    Materialize {
        request: u64,
        entity: Entity,
        name: String,
        recipe: Option<String>,
        cwd: Option<String>,
        /// The subject's Kept Workspace: reopen it, and complete with its ID.
        #[serde(rename = "keptWorkspaceId")]
        kept_workspace_id: Option<String>,
    },
    /// Make a workspace with this ID and name, and show it.
    OpenWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        name: String,
    },
    /// Close the workspace, keeping its layout when `kept`.
    CloseWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        kept: bool,
    },
    /// Show the workspace, after a close.
    ShowWorkspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
    },
    /// Open the entity's primary in a split of the workspace shown.
    OpenInSplit {
        entity: Entity,
        recipe: Option<String>,
        cwd: Option<String>,
    },
    /// Show the entity's inspector.
    Inspect {
        entity: Entity,
    },
    OpenUrl {
        url: String,
    },
    CopyUrl {
        url: String,
    },
    RunCommand {
        argv: Vec<String>,
    },
    /// Run the fleet's verb on the entity, then complete the request.
    InvokeVerb {
        request: u64,
        entity: Entity,
        verb: String,
        reason: String,
    },
    /// Say it where the person sees it.
    Say {
        text: String,
    },
    /// Read how the entity, a finished crew, ended.
    ReadOutcome {
        request: u64,
        entity: Entity,
    },
}

impl From<&HostEffect> for Effect {
    fn from(effect: &HostEffect) -> Self {
        match effect {
            HostEffect::Focus { request_id, workspace_id } => Self::Focus { request: *request_id, workspace_id: workspace_id.to_string() },
            HostEffect::Materialize { request_id, entity, name, recipe, cwd, kept, .. } => Self::Materialize {
                request: *request_id,
                entity: entity.into(),
                name: name.clone(),
                recipe: recipe.clone(),
                cwd: cwd.clone(),
                kept_workspace_id: kept.map(|id| id.to_string()),
            },
            HostEffect::OpenWorkspace { workspace, name } => {
                Self::OpenWorkspace { workspace_id: workspace.to_string(), name: name.clone() }
            }
            HostEffect::CloseWorkspace { workspace, kept } => Self::CloseWorkspace { workspace_id: workspace.to_string(), kept: *kept },
            HostEffect::ShowWorkspace { workspace } => Self::ShowWorkspace { workspace_id: workspace.to_string() },
            HostEffect::OpenInSplit { entity, recipe, cwd } => {
                Self::OpenInSplit { entity: entity.into(), recipe: recipe.clone(), cwd: cwd.clone() }
            }
            HostEffect::Inspect { entity } => Self::Inspect { entity: entity.into() },
            HostEffect::OpenUrl { url } => Self::OpenUrl { url: url.clone() },
            HostEffect::CopyUrl { url } => Self::CopyUrl { url: url.clone() },
            HostEffect::RunCommand { argv } => Self::RunCommand { argv: argv.clone() },
            HostEffect::InvokeVerb { request_id, entity, verb, reason } => {
                Self::InvokeVerb { request: *request_id, entity: entity.into(), verb: verb.clone(), reason: reason.clone() }
            }
            HostEffect::Say { text } => Self::Say { text: text.clone() },
            HostEffect::ReadOutcome { request_id, entity } => Self::ReadOutcome { request: *request_id, entity: entity.into() },
        }
    }
}

/// What became of an intent: accepted, with its request (a later delta lists
/// it) and the effects to carry out, or refused, and nothing changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
#[serde(tag = "receipt", rename_all = "kebab-case")]
pub enum Receipt {
    Accepted { request: u64, effects: Vec<Effect> },
    Refused { reason: String },
}

impl From<IntentReceipt> for Receipt {
    fn from(receipt: IntentReceipt) -> Self {
        match receipt {
            IntentReceipt::Accepted { request, effects } => Self::Accepted { request, effects: effects.iter().map(Into::into).collect() },
            IntentReceipt::Refused { reason } => Self::Refused { reason },
        }
    }
}

/// A command and the keys that run it, such as `ctrl+shift+p`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Tsify)]
pub struct Shortcut {
    pub command: String,
    pub keys: String,
}
