//! The picker `+` opens (flotilla#4962): its entries, the one it opens on,
//! the choices it remembers, and a workflow's Start. The rules are the
//! core's (wheelhouse_core::picker); the screen is native's.
use std::sync::OnceLock;

use super::*;
use wheelhouse_core::picker::{self, Choices, ConvoyStart, Kind};
use wheelhouse_core::sidebar::Intent;

/// An entry's kind: a local workspace, a terminal, or a workflow.
pub const WHEELHOUSE_PICKER_WORKSPACE: u32 = 0;
pub const WHEELHOUSE_PICKER_TERMINAL: u32 = 1;
pub const WHEELHOUSE_PICKER_WORKFLOW: u32 = 2;

/// One entry of the picker's dropdown.
#[repr(C)]
pub struct PickerEntryView {
    /// WHEELHOUSE_PICKER_*.
    pub kind: u32,
    pub label: Text,
    pub detail: Text,
}

fn entries() -> &'static [picker::Entry] {
    static ENTRIES: OnceLock<Vec<picker::Entry>> = OnceLock::new();
    ENTRIES.get_or_init(picker::entries)
}

fn entry(index: usize) -> Result<&'static picker::Entry, String> {
    entries().get(index).ok_or_else(|| format!("no picker entry {index}"))
}

/// How many entries the dropdown has.
#[no_mangle]
pub extern "C" fn wheelhouse_picker_entry_count() -> usize {
    entries().len()
}

/// Entry `index`, its texts static; 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_entry(index: usize, out: *mut PickerEntryView) -> u32 {
    let (Ok(entry), Some(out)) = (entry(index), out.as_mut()) else { return 0 };
    let kind = match &entry.kind {
        Kind::Workspace => WHEELHOUSE_PICKER_WORKSPACE,
        Kind::Terminal => WHEELHOUSE_PICKER_TERMINAL,
        Kind::Workflow(_) => WHEELHOUSE_PICKER_WORKFLOW,
    };
    *out = PickerEntryView { kind, label: Text::borrowed(entry.label), detail: Text::borrowed(entry.detail) };
    1
}

/// The entry the picker in `workspace` opens on: the kind last started
/// from its home, else its home's first-time kind. 0 on error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_opening_entry(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> usize {
    run(h, error_out, |h| {
        let origin = h.sidebar.picker_origin(workspace.into())?;
        let kind = h.sidebar.picker_memory().opening_kind(&origin);
        Ok(entries().iter().position(|entry| entry.kind == kind).unwrap_or(0))
    })
    .unwrap_or(0)
}

/// The project a start from the picker in `workspace` goes to: its home's,
/// else `fleet`. Borrowed until the next picker call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_project(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    out: *mut Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.picker_project = h.sidebar.picker_origin(workspace.into())?.project().to_owned();
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(&h.picker_project);
        }
        Ok(())
    })
    .is_some() as u32
}

/// A workflow start's choices; an empty text leaves one to the project's
/// dispatch.
#[repr(C)]
pub struct PickerChoicesView {
    pub agent: Text,
    pub placement: Text,
    pub surface: Text,
}

/// The choices workflow entry `entry` opens with in the picker in
/// `workspace`: its last ones in that project. Borrowed until the next
/// picker call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_choices(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    entry: usize,
    out: *mut PickerChoicesView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let Kind::Workflow(workflow) = &self::entry(entry)?.kind else { return Err("a local entry has no choices".into()) };
        let origin = h.sidebar.picker_origin(workspace.into())?;
        h.picker_choices = h.sidebar.picker_memory().choices(origin.project(), workflow.as_deref());
        let text = |value: &Option<String>| Text::borrowed(value.as_deref().unwrap_or(""));
        if let Some(out) = out.as_mut() {
            *out = PickerChoicesView {
                agent: text(&h.picker_choices.agent),
                placement: text(&h.picker_choices.placement),
                surface: text(&h.picker_choices.surface),
            };
        }
        Ok(())
    })
    .is_some() as u32
}

/// Remembers that the picker in `workspace` started local entry `entry`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_local(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    entry: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let kind = self::entry(entry)?.kind.clone();
        if matches!(kind, Kind::Workflow(_)) {
            return Err("a workflow starts with wheelhouse_picker_start_convoy".into());
        }
        h.sidebar.picker_started_local(workspace.into(), kind)
    })
    .is_some() as u32
}

/// A workflow's Start from the picker in `workspace_id`.
#[repr(C)]
pub struct PickerStartView {
    pub workspace_id: WorkspaceIdView,
    /// A workflow entry.
    pub entry: usize,
    /// The first message, the crew's brief.
    pub brief: Text,
    /// Empty: flotilla takes the brief cut short.
    pub title: Text,
    pub choices: PickerChoicesView,
    /// Called (if not NULL) from another thread when flotilla refuses the
    /// start, so the host asks again.
    pub wake: Option<extern "C" fn()>,
}

/// Start a convoy from the picker (Intent::StartConvoy), running `flotilla
/// convoy start`: WHEELHOUSE_INTENT_ACCEPTED, _REFUSED (no message, or not
/// a picker's workspace) or _INVALID.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_start_convoy(
    h: *mut WheelhouseCore,
    start: *const PickerStartView,
    request_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    let result = run(h, error_out, |h| {
        let start = start.as_ref().ok_or("null start")?;
        let Kind::Workflow(workflow) = &entry(start.entry)?.kind else { return Err("a local entry starts no convoy".into()) };
        let workspace = start.workspace_id.into();
        let optional = |text: Text| -> Result<Option<String>, String> { Ok(Some(text.read()?).filter(|text| !text.trim().is_empty())) };
        let intent = Intent::StartConvoy {
            workspace,
            start: ConvoyStart {
                project: h.sidebar.picker_origin(workspace)?.project().to_owned(),
                workflow: workflow.clone(),
                brief: start.brief.read()?,
                title: optional(start.title)?,
                choices: Choices {
                    agent: optional(start.choices.agent)?,
                    placement: optional(start.choices.placement)?,
                    surface: optional(start.choices.surface)?,
                },
            },
        };
        // Its command's failure comes back as the start's refusal.
        let (failures, wake) = (h.start_failures.clone(), start.wake);
        let report = move |reason: String| {
            // Its first line: the rest (usage hints) went to stderr.
            let reason = reason.lines().next().unwrap_or_default().to_owned();
            failures.lock().unwrap_or_else(|e| e.into_inner()).push((workspace, reason));
            if let Some(wake) = wake {
                wake();
            }
        };
        Ok(stream::apply_reporting(h, intent, request_out, report))
    });
    stream::receipt(result, error_out)
}

/// 1 once flotilla publishes the convoy the picker in `workspace` started,
/// so WHEELHOUSE_INTENT_ADOPT_STARTED_CONVOY would hand the workspace on.
/// Cheap enough to ask each frame the picker waits.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_published(h: *mut WheelhouseCore, workspace: WorkspaceIdView) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.started_convoy_published(workspace.into()))).unwrap_or(false) as u32
}

/// The address of the convoy the picker in `workspace` started, while it
/// waits for it; 0 for none. Borrowed until the core next changes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_convoy(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut Text) -> u32 {
    // Asked each frame a picker shows: none started allocates no error.
    run(h, ptr::null_mut(), |h| {
        take_start_failures(h);
        let Some(address) = h.sidebar.started_convoy(workspace.into()) else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(address);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// Hands the core each start whose command failed. With none, it allocates
/// nothing.
fn take_start_failures(h: &mut WheelhouseCore) {
    let failed = std::mem::take(&mut *h.start_failures.lock().unwrap_or_else(|e| e.into_inner()));
    for (workspace, reason) in failed {
        h.sidebar.convoy_start_refused(workspace, reason);
    }
}

/// Why flotilla refused the last start the picker in `workspace` made,
/// borrowed until the next call; 0 if it didn't. Asked each frame a picker
/// shows: it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_start_refusal(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut Text) -> u32 {
    run(h, ptr::null_mut(), |h| {
        take_start_failures(h);
        let Some(reason) = h.sidebar.start_refusal(workspace.into()) else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(reason);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}
