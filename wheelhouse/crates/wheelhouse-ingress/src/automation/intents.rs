//! The Automation Endpoint's intents (ADR 0014's amendment; #643):
//! `POST /v1/intents/apply` applies one of the Core's intents by its stable
//! name, with Automation IDs for its owner, panels and Views, and answers
//! with the receipt: accepted with its request and the cursor of the frame
//! it shows in, or refused with why. The UI applies it at a frame's end; the
//! answer waits for the next frame's end, by when it is committed.
use std::sync::Arc;

use axum::{
    extract::{rejection::JsonRejection, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use wheelhouse_core::{
    arrangement::{Dir, Owner, OwnerKind},
    automation::{PanelAddress, ViewAddress, ViewOwner},
    lifecycle::{self, HomeEdit},
    EntityRef, WorkspaceId,
};

use super::{
    cbor_wanted,
    commands::{queue, Refusal, Work},
    encode, reply, Automation,
};

/// A side, as an intent's `dir` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Up,
    Right,
    Down,
}

impl From<Side> for Dir {
    fn from(side: Side) -> Dir {
        match side {
            Side::Left => Dir::Left,
            Side::Up => Dir::Up,
            Side::Right => Dir::Right,
            Side::Down => Dir::Down,
        }
    }
}

impl From<Dir> for Side {
    fn from(dir: Dir) -> Side {
        match dir {
            Dir::Left => Side::Left,
            Dir::Up => Side::Up,
            Dir::Right => Side::Right,
            Dir::Down => Side::Down,
        }
    }
}

/// A Workspace Home as a lifecycle intent names it, the Core's [`HomeEdit`]:
/// a local group, or a project (`null` for none).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "home", content = "id", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Home {
    Group(String),
    Project(Option<String>),
}

impl From<Home> for HomeEdit {
    fn from(home: Home) -> HomeEdit {
        match home {
            Home::Group(group) => HomeEdit::Group(group),
            Home::Project(project) => HomeEdit::Project(project),
        }
    }
}

impl From<HomeEdit> for Home {
    fn from(edit: HomeEdit) -> Home {
        match edit {
            HomeEdit::Group(group) => Home::Group(group),
            HomeEdit::Project(project) => Home::Project(project),
        }
    }
}

/// `POST /v1/intents/apply`'s body: the intent's stable name, its owner, and
/// its fields, every panel, tab and row by its Automation ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Body {
    SelectTab {
        owner: String,
        panel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
    },
    MoveTab {
        owner: String,
        tab: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    CloseTab {
        owner: String,
        tab: String,
    },
    DropTab {
        owner: String,
        /// Any arrangement's: a drop may bring it from another.
        tab: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<Side>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    SplitPanel {
        owner: String,
        panel: String,
        dir: Side,
    },
    ClosePanel {
        owner: String,
        panel: String,
    },
    ReorderPanel {
        owner: String,
        panel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    ResizePanel {
        owner: String,
        panel: String,
        delta: f32,
        #[serde(default)]
        floor: f32,
    },
    EqualizePanel {
        owner: String,
        panel: String,
    },
    CopySubjectUrl {
        owner: String,
        entity: EntityRef,
    },
    ActivatePlacement {
        owner: String,
        key: String,
    },
    Activate {
        owner: String,
        entity: EntityRef,
    },
    TogglePlacement {
        owner: String,
        key: String,
    },
    SetVariable {
        owner: String,
        key: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    ToggleDisplayVariable {
        owner: String,
        name: String,
    },
    NewWorkspace {
        owner: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home: Option<Home>,
    },
    CloseWorkspace {
        owner: String,
        workspace: String,
        #[serde(default)]
        keep: bool,
    },
    SetWorkspaceHome {
        owner: String,
        workspace: String,
        home: Home,
    },
    /// Absent or null `name` clears the user's.
    RenameWorkspace {
        owner: String,
        workspace: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// `mood` is a theme's code name; absent or null clears it.
    SetWorkspaceMood {
        owner: String,
        workspace: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mood: Option<String>,
    },
    RemoveEnded {
        owner: String,
        entity: EntityRef,
    },
}

/// An arrangement intent (`arrangement::Intent`), its panels by their ID in
/// the owner's arrangement as the Semantic Tree gives them: a number, or the
/// word a provider's document named it by, which only the UI can resolve.
#[derive(Clone, Debug, PartialEq)]
pub enum Arrangement {
    SelectTab { panel: String, tab: Option<ViewAddress> },
    MoveTab { tab: ViewAddress, to: String, after: Option<ViewAddress> },
    CloseTab { tab: ViewAddress },
    DropTab { tab: ViewAddress, to: String, dir: Option<Dir>, after: Option<ViewAddress> },
    SplitPanel { panel: String, dir: Dir },
    ClosePanel { panel: String },
    ReorderPanel { panel: String, after: Option<String> },
    ResizePanel { panel: String, delta: f32, floor: f32 },
    EqualizePanel { panel: String },
}

/// A sidebar row, `section/<region-key>/row/<node-key>`, or as the
/// Placement Tree names it, under the window that draws it: the core keys
/// intents by the node key (a placement's encoded key), whichever window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub region: String,
    pub key: String,
}

impl Row {
    pub fn from_automation_id(id: &str) -> Option<Row> {
        let id = match id.strip_prefix("window/").and_then(|rest| rest.split_once('/')) {
            Some((window, rest)) if window.parse::<WorkspaceId>().is_ok() => rest,
            _ => id,
        };
        let (region, key) = id.strip_prefix("section/")?.split_once("/row/")?;
        (!region.is_empty() && !key.is_empty()).then(|| Row { region: region.to_owned(), key: key.to_owned() })
    }

    pub fn automation_id(&self) -> String {
        format!("section/{}/row/{}", self.region, self.key)
    }
}

/// A sidebar intent (`sidebar::Intent`), its rows by Automation ID.
#[derive(Clone, Debug, PartialEq)]
pub enum Sidebar {
    CopySubjectUrl { entity: EntityRef },
    ActivatePlacement { row: Row },
    Activate { entity: EntityRef },
    TogglePlacement { row: Row },
    SetVariable { row: Row, name: String, value: Option<String> },
    ToggleDisplayVariable { name: String },
}

/// A workspace lifecycle intent (`sidebar::Intent`'s, #631), or one that
/// names a workspace or gives it a mood (#676), its workspace by Workspace
/// ID. A new workspace's ID is the host's to make.
#[derive(Clone, Debug, PartialEq)]
pub enum Lifecycle {
    NewWorkspace { name: Option<String>, home: lifecycle::Home },
    CloseWorkspace { workspace: WorkspaceId, keep: bool },
    SetWorkspaceHome { workspace: WorkspaceId, edit: HomeEdit },
    RenameWorkspace { workspace: WorkspaceId, name: Option<String> },
    SetWorkspaceMood { workspace: WorkspaceId, mood: Option<String> },
    RemoveEnded { entity: EntityRef },
}

/// An intent and the owner it is for: an arrangement's, or a window's
/// sidebar or workspaces (named by the window or by a workspace it shows).
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Arrangement { owner: Owner, intent: Arrangement },
    Sidebar { owner: ViewOwner, intent: Sidebar },
    Lifecycle { owner: ViewOwner, intent: Lifecycle },
}

impl Arrangement {
    /// Its stable name, the Core's (`arrangement::Intent::name`).
    pub fn name(&self) -> &'static str {
        match self {
            Arrangement::SelectTab { .. } => "select-tab",
            Arrangement::MoveTab { .. } => "move-tab",
            Arrangement::CloseTab { .. } => "close-tab",
            Arrangement::DropTab { .. } => "drop-tab",
            Arrangement::SplitPanel { .. } => "split-panel",
            Arrangement::ClosePanel { .. } => "close-panel",
            Arrangement::ReorderPanel { .. } => "reorder-panel",
            Arrangement::ResizePanel { .. } => "resize-panel",
            Arrangement::EqualizePanel { .. } => "equalize-panel",
        }
    }
}

impl Sidebar {
    /// Its stable name, the Core's (`sidebar::Intent::name`).
    pub fn name(&self) -> &'static str {
        match self {
            Sidebar::CopySubjectUrl { .. } => "copy-subject-url",
            Sidebar::ActivatePlacement { .. } => "activate-placement",
            Sidebar::Activate { .. } => "activate",
            Sidebar::TogglePlacement { .. } => "toggle-placement",
            Sidebar::SetVariable { .. } => "set-variable",
            Sidebar::ToggleDisplayVariable { .. } => "toggle-display-variable",
        }
    }
}

impl Lifecycle {
    /// Its stable name, the Core's (`sidebar::Intent::name`).
    pub fn name(&self) -> &'static str {
        match self {
            Lifecycle::NewWorkspace { .. } => "new-workspace",
            Lifecycle::CloseWorkspace { .. } => "close-workspace",
            Lifecycle::SetWorkspaceHome { .. } => "set-workspace-home",
            Lifecycle::RenameWorkspace { .. } => "rename-workspace",
            Lifecycle::SetWorkspaceMood { .. } => "set-workspace-mood",
            Lifecycle::RemoveEnded { .. } => "remove-ended",
        }
    }
}

/// A home's IDs are never empty: none is `null`, or no home at all.
fn home(home: &Home) -> Result<Home, String> {
    match home {
        Home::Group(group) if group.is_empty() => Err("a group's ID can't be empty".into()),
        Home::Project(Some(project)) if project.is_empty() => Err("a project's ID can't be empty; null is none".into()),
        home => Ok(home.clone()),
    }
}

/// A new workspace's home: in a group, or with a project.
fn new_home(home: Option<Home>) -> lifecycle::Home {
    match home {
        None => lifecycle::Home::default(),
        Some(Home::Group(group)) => lifecycle::Home { group: Some(group), project: None },
        Some(Home::Project(project)) => lifecycle::Home { group: None, project },
    }
}

/// The home a new workspace's body names; a project wins, as in the Core.
fn new_home_body(home: &lifecycle::Home) -> Option<Home> {
    match home {
        lifecycle::Home { project: Some(project), .. } => Some(Home::Project(Some(project.clone()))),
        lifecycle::Home { group: Some(group), .. } => Some(Home::Group(group.clone())),
        lifecycle::Home { group: None, project: None } => None,
    }
}

/// An arrangement's owner from its Automation ID: a workspace's, or for
/// `window/<uuid>` its sidebar's dock.
fn arrangement_owner(id: &str) -> Result<Owner, String> {
    match ViewOwner::from_automation_id(id) {
        Some(ViewOwner::Workspace(id)) => Ok(Owner { kind: OwnerKind::Workspace, id }),
        Some(ViewOwner::Window(id)) => Ok(Owner { kind: OwnerKind::Sidebar, id }),
        None => Err(format!("{id} is no workspace or window")),
    }
}

fn view_owner(owner: Owner) -> ViewOwner {
    match owner.kind {
        OwnerKind::Workspace | OwnerKind::Dock => ViewOwner::Workspace(owner.id),
        OwnerKind::Sidebar => ViewOwner::Window(owner.id),
    }
}

impl Intent {
    /// The intent `body` names, its Automation IDs mapped to the Core's
    /// types; or why it names none. A panel must be its owner's, as must a
    /// tab, but a dropped one, which may come from another arrangement.
    pub fn from_body(body: &Body) -> Result<Intent, String> {
        let panel = |owner: Owner, id: &str| match PanelAddress::from_automation_id(id) {
            Some(panel) if panel.owner == view_owner(owner) => Ok(panel.id),
            Some(_) => Err(format!("{id} isn't {}'s", view_owner(owner).automation_id())),
            None => Err(format!("{id} is no panel")),
        };
        let view = |id: &str| ViewAddress::from_automation_id(id).ok_or_else(|| format!("{id} is no view"));
        let tab = |owner: Owner, id: &str| match view(id)? {
            tab if tab.owner == view_owner(owner) => Ok(tab),
            _ => Err(format!("{id} isn't {}'s", view_owner(owner).automation_id())),
        };
        let row = |id: &str| Row::from_automation_id(id).ok_or_else(|| format!("{id} is no sidebar row"));
        let sidebar = |id: &str| ViewOwner::from_automation_id(id).ok_or_else(|| format!("{id} is no workspace or window"));
        let workspace = |id: &str| match ViewOwner::from_automation_id(id) {
            Some(ViewOwner::Workspace(workspace)) => Ok(workspace),
            _ => Err(format!("{id} is no workspace")),
        };
        let lived = |owner: &str, intent: Lifecycle| Ok(Intent::Lifecycle { owner: sidebar(owner)?, intent });
        let arranged = |owner: &str, intent: &dyn Fn(Owner) -> Result<Arrangement, String>| {
            let owner = arrangement_owner(owner)?;
            Ok(Intent::Arrangement { owner, intent: intent(owner)? })
        };
        match body {
            Body::SelectTab { owner, panel: p, tab: t } => {
                arranged(owner, &|o| Ok(Arrangement::SelectTab { panel: panel(o, p)?, tab: t.as_deref().map(|t| tab(o, t)).transpose()? }))
            }
            Body::MoveTab { owner, tab: t, to, after } => arranged(owner, &|o| {
                let after = after.as_deref().map(|a| tab(o, a)).transpose()?;
                Ok(Arrangement::MoveTab { tab: tab(o, t)?, to: panel(o, to)?, after })
            }),
            Body::CloseTab { owner, tab: t } => arranged(owner, &|o| Ok(Arrangement::CloseTab { tab: tab(o, t)? })),
            Body::DropTab { owner, tab: t, to, dir, after } => arranged(owner, &|o| {
                let after = after.as_deref().map(|a| tab(o, a)).transpose()?;
                Ok(Arrangement::DropTab { tab: view(t)?, to: panel(o, to)?, dir: dir.map(Dir::from), after })
            }),
            Body::SplitPanel { owner, panel: p, dir } => {
                arranged(owner, &|o| Ok(Arrangement::SplitPanel { panel: panel(o, p)?, dir: (*dir).into() }))
            }
            Body::ClosePanel { owner, panel: p } => arranged(owner, &|o| Ok(Arrangement::ClosePanel { panel: panel(o, p)? })),
            Body::ReorderPanel { owner, panel: p, after } => arranged(owner, &|o| {
                Ok(Arrangement::ReorderPanel { panel: panel(o, p)?, after: after.as_deref().map(|a| panel(o, a)).transpose()? })
            }),
            Body::ResizePanel { owner, panel: p, delta, floor } => {
                // The Core clamps delta to keep both sides at the floor, but a
                // floor below 0 or past half would let a side go negative.
                if !delta.is_finite() || !(0.0..=0.5).contains(floor) {
                    return Err("delta must be finite, and floor between 0 and 0.5".into());
                }
                arranged(owner, &|o| Ok(Arrangement::ResizePanel { panel: panel(o, p)?, delta: *delta, floor: *floor }))
            }
            Body::EqualizePanel { owner, panel: p } => arranged(owner, &|o| Ok(Arrangement::EqualizePanel { panel: panel(o, p)? })),
            Body::CopySubjectUrl { owner, entity } => {
                Ok(Intent::Sidebar { owner: sidebar(owner)?, intent: Sidebar::CopySubjectUrl { entity: entity.clone() } })
            }
            Body::ActivatePlacement { owner, key } => {
                Ok(Intent::Sidebar { owner: sidebar(owner)?, intent: Sidebar::ActivatePlacement { row: row(key)? } })
            }
            Body::Activate { owner, entity } => {
                Ok(Intent::Sidebar { owner: sidebar(owner)?, intent: Sidebar::Activate { entity: entity.clone() } })
            }
            Body::TogglePlacement { owner, key } => {
                Ok(Intent::Sidebar { owner: sidebar(owner)?, intent: Sidebar::TogglePlacement { row: row(key)? } })
            }
            Body::SetVariable { owner, key, name, value } => Ok(Intent::Sidebar {
                owner: sidebar(owner)?,
                intent: Sidebar::SetVariable { row: row(key)?, name: name.clone(), value: value.clone() },
            }),
            Body::ToggleDisplayVariable { owner, name } => {
                Ok(Intent::Sidebar { owner: sidebar(owner)?, intent: Sidebar::ToggleDisplayVariable { name: name.clone() } })
            }
            Body::NewWorkspace { owner, name, home: h } => {
                let home = new_home(h.as_ref().map(home).transpose()?);
                lived(owner, Lifecycle::NewWorkspace { name: name.clone(), home })
            }
            Body::CloseWorkspace { owner, workspace: w, keep } => {
                lived(owner, Lifecycle::CloseWorkspace { workspace: workspace(w)?, keep: *keep })
            }
            Body::SetWorkspaceHome { owner, workspace: w, home: h } => {
                lived(owner, Lifecycle::SetWorkspaceHome { workspace: workspace(w)?, edit: home(h)?.into() })
            }
            Body::RenameWorkspace { owner, workspace: w, name } => {
                lived(owner, Lifecycle::RenameWorkspace { workspace: workspace(w)?, name: name.clone() })
            }
            Body::SetWorkspaceMood { owner, workspace: w, mood } => {
                lived(owner, Lifecycle::SetWorkspaceMood { workspace: workspace(w)?, mood: mood.clone() })
            }
            Body::RemoveEnded { owner, entity } => lived(owner, Lifecycle::RemoveEnded { entity: entity.clone() }),
        }
    }

    /// The body that names this intent, its IDs as Automation IDs.
    pub fn body(&self) -> Body {
        match self {
            Intent::Arrangement { owner, intent } => {
                let o = view_owner(*owner);
                let owner = o.automation_id();
                let panel = |id: &String| PanelAddress { owner: o, id: id.clone() }.automation_id();
                let view = |view: &ViewAddress| view.automation_id();
                match intent {
                    Arrangement::SelectTab { panel: p, tab } => Body::SelectTab { owner, panel: panel(p), tab: tab.as_ref().map(view) },
                    Arrangement::MoveTab { tab, to, after } => {
                        Body::MoveTab { owner, tab: view(tab), to: panel(to), after: after.as_ref().map(view) }
                    }
                    Arrangement::CloseTab { tab } => Body::CloseTab { owner, tab: view(tab) },
                    Arrangement::DropTab { tab, to, dir, after } => {
                        Body::DropTab { owner, tab: view(tab), to: panel(to), dir: dir.map(Side::from), after: after.as_ref().map(view) }
                    }
                    Arrangement::SplitPanel { panel: p, dir } => Body::SplitPanel { owner, panel: panel(p), dir: (*dir).into() },
                    Arrangement::ClosePanel { panel: p } => Body::ClosePanel { owner, panel: panel(p) },
                    Arrangement::ReorderPanel { panel: p, after } => {
                        Body::ReorderPanel { owner, panel: panel(p), after: after.as_ref().map(panel) }
                    }
                    Arrangement::ResizePanel { panel: p, delta, floor } => {
                        Body::ResizePanel { owner, panel: panel(p), delta: *delta, floor: *floor }
                    }
                    Arrangement::EqualizePanel { panel: p } => Body::EqualizePanel { owner, panel: panel(p) },
                }
            }
            Intent::Sidebar { owner, intent } => {
                let owner = owner.automation_id();
                match intent {
                    Sidebar::CopySubjectUrl { entity } => Body::CopySubjectUrl { owner, entity: entity.clone() },
                    Sidebar::ActivatePlacement { row } => Body::ActivatePlacement { owner, key: row.automation_id() },
                    Sidebar::Activate { entity } => Body::Activate { owner, entity: entity.clone() },
                    Sidebar::TogglePlacement { row } => Body::TogglePlacement { owner, key: row.automation_id() },
                    Sidebar::SetVariable { row, name, value } => {
                        Body::SetVariable { owner, key: row.automation_id(), name: name.clone(), value: value.clone() }
                    }
                    Sidebar::ToggleDisplayVariable { name } => Body::ToggleDisplayVariable { owner, name: name.clone() },
                }
            }
            Intent::Lifecycle { owner, intent } => {
                let owner = owner.automation_id();
                let workspace = |id: &WorkspaceId| ViewOwner::Workspace(*id).automation_id();
                match intent {
                    Lifecycle::NewWorkspace { name, home } => Body::NewWorkspace { owner, name: name.clone(), home: new_home_body(home) },
                    Lifecycle::CloseWorkspace { workspace: w, keep } => {
                        Body::CloseWorkspace { owner, workspace: workspace(w), keep: *keep }
                    }
                    Lifecycle::SetWorkspaceHome { workspace: w, edit } => {
                        Body::SetWorkspaceHome { owner, workspace: workspace(w), home: edit.clone().into() }
                    }
                    Lifecycle::RenameWorkspace { workspace: w, name } => {
                        Body::RenameWorkspace { owner, workspace: workspace(w), name: name.clone() }
                    }
                    Lifecycle::SetWorkspaceMood { workspace: w, mood } => {
                        Body::SetWorkspaceMood { owner, workspace: workspace(w), mood: mood.clone() }
                    }
                    Lifecycle::RemoveEnded { entity } => Body::RemoveEnded { owner, entity: entity.clone() },
                }
            }
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Intent::Arrangement { intent, .. } => intent.name(),
            Intent::Sidebar { intent, .. } => intent.name(),
            Intent::Lifecycle { intent, .. } => intent.name(),
        }
    }
}

/// What the host's application of an intent gave: its request, and for
/// `new-workspace` the Workspace ID it made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    pub request: u64,
    pub workspace: Option<WorkspaceId>,
}

/// The Core's receipt, with the cursor of the frame an accepted intent
/// shows in, and the Automation ID of a workspace it made.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

pub async fn apply(State(automation): State<Arc<Automation>>, headers: HeaderMap, body: Result<Json<Body>, JsonRejection>) -> Response {
    let cbor = cbor_wanted(&headers);
    let refused = |reason: String| {
        let receipt = Receipt { accepted: false, request: None, cursor: None, reason: Some(reason), workspace: None };
        (StatusCode::UNPROCESSABLE_ENTITY, reply(cbor, encode(&receipt, cbor))).into_response()
    };
    if let Err(refusal) = automation.acting().await {
        return refusal.into_response();
    }
    let body = match body {
        Ok(Json(body)) => body,
        Err(rejection) if rejection.status() == StatusCode::UNPROCESSABLE_ENTITY => return refused(rejection.body_text()),
        Err(rejection) => return Refusal::new(rejection.status(), rejection.body_text()).into_response(),
    };
    let intent = match Intent::from_body(&body) {
        Ok(intent) => intent,
        Err(reason) => return refused(reason),
    };
    match queue(&automation, Work::Apply(intent)).await {
        Ok(done) => {
            let receipt = Receipt {
                accepted: true,
                request: done.applied.map(|applied| applied.request),
                cursor: Some(done.cursor),
                reason: None,
                workspace: done.applied.and_then(|applied| applied.workspace).map(|id| ViewOwner::Workspace(id).automation_id()),
            };
            reply(cbor, encode(&receipt, cbor))
        }
        Err(Refusal(StatusCode::UNPROCESSABLE_ENTITY, reason)) => refused(reason),
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
mod tests;
