//! The core's C ABI: a typed, single-owner embedding interface.
//! include/wheelhouse.h is generated from this crate by cbindgen
//! (scripts/generate-header.sh); every doc comment here is the header's.
//! docs/core/sidebar-design/host-interface.md describes the interface as a whole.
#![allow(clippy::missing_safety_doc)] // The header specifies pointer safety for every call.
use binnacle_group::items::Version;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{c_char, CString},
    panic::{catch_unwind, AssertUnwindSafe},
    process::{Command, Stdio},
    ptr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use wheelhouse_core::item_actions::primary_action;
use wheelhouse_core::overview::{navigation::Navigation, spatial::SpatialInputs};
use wheelhouse_core::subject_source::subject_kind;
use wheelhouse_core::{
    detail::{DetailCard, DetailField},
    host::PaneObservation,
    presentation::{Content, PlacementNode, PresentationState},
    profile,
    sidebar::{Action, HostEffect, RunningIn, Workspace},
    suggested_layout::AgentOpensAs,
    template_config::{TemplateConfigFieldClass, TemplateConfigRenderedField, TemplateControlKind},
    DisplayVariableValue, EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, PaneTarget, PlacementKey, Sidebar,
    WorkspaceId,
};

pub mod acts;
pub mod agent_documents;
pub mod agent_input;
pub mod agent_tasks;
pub mod agent_watch;
pub mod arrange;
pub mod arrangement;
pub mod card;
pub mod composer;
pub mod dashboard;
pub mod dock;
pub mod documents;
pub mod following;
pub mod image;
/// cbindgen:ignore
pub mod jackstay;
pub mod lifecycle;
pub mod lists;
pub mod locals;
pub mod notices;
pub mod overview;
pub mod picker;
pub mod picture;
pub mod rich_text;
pub mod row_menu;
pub mod settings;
pub mod settings_page;
pub mod slots;
pub mod source;
pub mod stream;
pub mod strip;
pub mod suite;
pub mod table_page;
pub mod tables;
pub mod tables_provider;
pub mod text;
pub mod text_field;
pub mod touch;
pub use acts::*;
pub use agent_documents::*;
pub use agent_input::*;
pub use agent_tasks::*;
pub use agent_watch::*;
pub use arrange::*;
pub use arrangement::*;
pub use card::*;
pub use composer::*;
pub use dashboard::*;
pub use dock::*;
pub use documents::*;
pub use image::*;
pub use lifecycle::*;
pub use lists::*;
pub use notices::*;
pub use overview::*;
pub use picture::*;
pub use rich_text::*;
pub use settings::*;
pub use settings_page::*;
pub use slots::*;
pub use source::*;
pub use stream::*;
pub use strip::*;
pub use text::*;
pub use text_field::*;
pub use touch::*;

static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// WHEELHOUSE_NONE (SIZE_MAX): an index that names nothing.
const NONE: usize = usize::MAX;

/// UTF-8 text, length-delimited (it may contain NUL). Input text is
/// borrowed for the call only; output text is borrowed from the object that
/// returned it. Empty output text has a non-NULL pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    pub data: *const u8,
    pub len: usize,
}
impl Text {
    fn borrowed(s: &str) -> Self {
        Self { data: s.as_ptr(), len: s.len() }
    }
    unsafe fn read(self) -> Result<String, String> {
        Ok(self.borrow()?.to_owned())
    }
    /// The text, borrowed for the length of the call.
    unsafe fn borrow<'a>(self) -> Result<&'a str, String> {
        std::str::from_utf8(slice(self.data, self.len)?).map_err(|e| e.to_string())
    }
}
unsafe fn slice<'a, T>(data: *const T, len: usize) -> Result<&'a [T], String> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() {
        return Err("null input with nonzero length".into());
    }
    if len > isize::MAX as usize / std::mem::size_of::<T>().max(1) {
        return Err("input length overflow".into());
    }
    Ok(std::slice::from_raw_parts(data, len))
}
fn string(s: String) -> *mut c_char {
    CString::new(s.replace('\0', "\\u0000")).unwrap().into_raw()
}

/// Bytes the library allocated; free them with wheelhouse_bytes_free (a
/// zeroed WheelhouseBytes is harmless). Out-parameters are written only on
/// success.
#[repr(C)]
pub struct Bytes {
    pub data: *mut u8,
    pub len: usize,
}
fn owned_bytes(bytes: Vec<u8>) -> Bytes {
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    Bytes { data: Box::into_raw(boxed) as *mut u8, len }
}
unsafe fn write_bytes(out: *mut Bytes, bytes: Vec<u8>) -> Result<(), String> {
    let out = out.as_mut().ok_or("null output")?;
    *out = owned_bytes(bytes);
    Ok(())
}

/// A struct returned to the host and what it points into, in one
/// allocation the host frees with the struct's `_free` call. `value` may
/// borrow from `keep`'s heap buffers (a String's, a Vec's): moving them into
/// `keep` moves their handles, not the buffers, so keep only heap-owning
/// types there, never inline data `value` points at.
#[repr(C)]
struct Owned<T, K> {
    value: T,
    keep: K,
}
fn give<T, K>(value: T, keep: K) -> *mut T {
    Box::into_raw(Box::new(Owned { value, keep })).cast()
}
unsafe fn take<T, K>(value: *mut T) {
    if !value.is_null() {
        drop(Box::from_raw(value.cast::<Owned<T, K>>()));
    }
}

/// The workspace a start was made in, and why flotilla refused it if it did.
type StartAnswer = (WorkspaceId, Result<(), String>);

/// A sidebar: one presentation client's core. Calls on one are serialised
/// by the host.
pub struct WheelhouseCore {
    sidebar: Sidebar,
    poisoned: bool,
    client: u64,
    effects: Vec<HostEffect>,
    /// The window's overview, and the sidebar revision it last read.
    overview: wheelhouse_core::overview::OverviewWindow,
    navigation: Navigation,
    trace_picks: bool,
    spatial_inputs: SpatialInputs,
    resolved_presentation: overview::ResolvedPresentation,
    presentation_book: Option<wheelhouse_core::overview::document::Book>,
    overview_revision: Option<(u64, u64)>,
    /// The subjects' version the overview last read.
    overview_subjects: Option<Version>,
    /// The level menu wheelhouse_level_menu last read, and the key and
    /// sidebar revision it was read at: an open menu asks every frame.
    level_menu: Vec<wheelhouse_core::sidebar::LevelMenuItem>,
    level_menu_at: Option<(String, u64)>,
    pickers: picker::Pickers,
    /// What flotilla said of each start, until a picker next asks after it.
    start_answers: Arc<Mutex<Vec<StartAnswer>>>,
    /// What wheelhouse_locals_get last lent out.
    locals: Option<locals::LocalsCache>,
    /// What wheelhouse_strip_get last lent out.
    strip: Option<strip::StripCache>,
}
impl Handle for WheelhouseCore {
    const NAME: &'static str = "sidebar";
    fn poisoned(&mut self) -> &mut bool {
        &mut self.poisoned
    }
}

/// Every call is guarded here: a panic never unwinds into the host, and an
/// error, a panic's included, becomes a message in `error` if it isn't NULL.
pub(crate) unsafe fn pure<T>(error: *mut *mut c_char, f: impl FnOnce() -> Result<T, String>) -> Option<T> {
    if !error.is_null() {
        *error = ptr::null_mut();
    }
    match catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("core panicked".into())) {
        Ok(value) => Some(value),
        Err(message) => {
            if !error.is_null() {
                *error = string(message);
            }
            None
        }
    }
}

/// A handle whose state a panic may leave half-changed: after one, every
/// call on it fails.
pub(crate) trait Handle {
    const NAME: &'static str;
    fn poisoned(&mut self) -> &mut bool;
}

/// `pure`, on a handle.
pub(crate) unsafe fn run<H: Handle, T>(handle: *mut H, error: *mut *mut c_char, f: impl FnOnce(&mut H) -> Result<T, String>) -> Option<T> {
    pure(error, || {
        let h = handle.as_mut().ok_or_else(|| format!("null {} handle", H::NAME))?;
        if *h.poisoned() {
            return Err(format!("{} handle is poisoned; recreate it", H::NAME));
        }
        catch_unwind(AssertUnwindSafe(|| f(&mut *handle))).unwrap_or_else(|_| {
            *(*handle).poisoned() = true;
            Err(format!("core panicked; recreate the {}", H::NAME))
        })
    })
}

/// A compare-and-set's result: rejected with an error, and nothing changed.
pub const WHEELHOUSE_INVALID: u32 = 0;
/// A compare-and-set's result: stored (or already what was stored).
pub const WHEELHOUSE_COMMITTED: u32 = 1;
/// A compare-and-set's result: the expected generation was not the current
/// one, and nothing changed (no error). Read again and retry.
pub const WHEELHOUSE_STALE: u32 = 2;

/// A Workspace ID: 16 bytes the host supplies (UUIDv7 in practice).
/// The core never generates one, and only compares and prints them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WorkspaceIdView {
    pub bytes: [u8; 16],
}
impl From<WorkspaceIdView> for WorkspaceId {
    fn from(id: WorkspaceIdView) -> Self {
        WorkspaceId::from_bytes(id.bytes)
    }
}
impl From<WorkspaceId> for WorkspaceIdView {
    fn from(id: WorkspaceId) -> Self {
        Self { bytes: id.to_bytes() }
    }
}
/// A Workspace ID for output: zeroes for none.
fn workspace_view(id: Option<WorkspaceId>) -> WorkspaceIdView {
    id.map_or(WorkspaceIdView { bytes: [0; 16] }, WorkspaceIdView::from)
}

/// An entity: `{provider, kind, id}`. The provider is the Dashboard
/// subscription its facts come from ("local" for the core's own sections,
/// groups and refs); the same kind and ID under two providers are two
/// entities. An entity a host passes names its provider.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EntityView {
    pub provider: Text,
    pub kind: Text,
    pub id: Text,
}
impl EntityView {
    fn empty() -> Self {
        Self { provider: Text::borrowed(""), kind: Text::borrowed(""), id: Text::borrowed("") }
    }
    fn of(entity: &EntityRef) -> Self {
        Self { provider: Text::borrowed(&entity.provider), kind: Text::borrowed(&entity.kind), id: Text::borrowed(&entity.id) }
    }
    unsafe fn read(self) -> Result<EntityRef, String> {
        Ok(EntityRef::new(provider(self.provider)?, self.kind.read()?, self.id.read()?))
    }
}
/// A provider (subscription ID) a host passes: nonempty UTF-8.
unsafe fn provider(provider: Text) -> Result<String, String> {
    let provider = provider.read()?;
    if provider.is_empty() {
        return Err("a provider needs a name".into());
    }
    Ok(provider)
}

/// The ABI this library implements. A host requires exactly the version it
/// was built against.
#[no_mangle]
pub extern "C" fn wheelhouse_abi_version() -> u32 {
    31
}
/// A sidebar configured with a template catalog (KDL), or NULL with an
/// error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_create(config_kdl: *const u8, len: usize, error_out: *mut *mut c_char) -> *mut WheelhouseCore {
    if !error_out.is_null() {
        *error_out = ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| Sidebar::new(&Text { data: config_kdl, len }.read()?)))
        .unwrap_or_else(|_| Err("core panicked while creating sidebar".into()));
    match result {
        Ok(sidebar) => Box::into_raw(Box::new(WheelhouseCore {
            sidebar,
            poisoned: false,
            client: NEXT_CLIENT.fetch_add(1, Ordering::Relaxed),
            effects: vec![],
            overview: Default::default(),
            navigation: Default::default(),
            // Even an absent environment key can allocate on Windows. Keep it off the first gesture.
            trace_picks: std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some(),
            spatial_inputs: Default::default(),
            resolved_presentation: Default::default(),
            presentation_book: None,
            overview_revision: None,
            overview_subjects: None,
            level_menu: vec![],
            level_menu_at: None,
            pickers: Default::default(),
            start_answers: Default::default(),
            locals: None,
            strip: None,
        })),
        Err(message) => {
            if !error_out.is_null() {
                *error_out = string(message);
            }
            ptr::null_mut()
        }
    }
}
/// Replace the template catalog; an invalid one changes nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_configure(h: *mut WheelhouseCore, kdl: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| h.sidebar.configure(&kdl.read()?)).is_some() as u32
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_destroy(h: *mut WheelhouseCore) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}
/// Free an error string.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_bytes_free(bytes: Bytes) {
    if !bytes.data.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(bytes.data, bytes.len)));
    }
}

/// Apply one producer MetadataPatch, as JSON, from `provider` (a
/// subscription ID other than "local"), which is stamped over every entity
/// the patch names: its target, entity references among its values, and the
/// entity a workspace's entity.kind/entity.id or .host.kind/.host.id facts
/// name. A patch never names its own provider. Requires the default "json"
/// feature.
#[cfg(feature = "json")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_apply_patch_json(
    h: *mut WheelhouseCore,
    now_ms: u64,
    provider: Text,
    json: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let patch: MetadataPatch = serde_json::from_str(&json.read()?).map_err(|e| e.to_string())?;
        h.sidebar.apply(now_ms, &provider.read()?, [patch])
    })
    .is_some() as u32
}
/// Remove all of a provider's facts, as when its subscription is removed.
/// What open workspaces and refs showed of its entities is retained, as when
/// facts expire.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_provider_retract(h: *mut WheelhouseCore, provider: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.retract_provider(&self::provider(provider)?);
        Ok(())
    })
    .is_some() as u32
}
/// Mark a provider stale (nonzero), when its connection drops, or fresh
/// again (zero). A stale provider's facts are kept, and nodes and detail
/// fields presenting its entities report stale. Retracting a provider
/// removes its facts and clears its staleness.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_provider_set_stale(
    h: *mut WheelhouseCore,
    provider: Text,
    stale: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_provider_stale(&self::provider(provider)?, stale != 0);
        Ok(())
    })
    .is_some() as u32
}
/// Say that what keeps `provider` stale is that there is no route to `host`,
/// the one machine it is read through; or, with `host` empty, that it is
/// something else, or it is fresh again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_provider_set_unrouted(h: *mut WheelhouseCore, provider: Text, host: Text) {
    run(h, ptr::null_mut(), |h| {
        let host = host.borrow()?;
        h.sidebar.set_provider_unrouted(&self::provider(provider)?, Some(host).filter(|host| !host.is_empty()));
        Ok(())
    });
}
/// Prefer primaries' direct Cleat endpoints (nonzero, the default) or their
/// command recipes (zero), a user setting; a subject with only one way in
/// keeps it. Open primaries rebind to the other way in.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_set_direct_attach(h: *mut WheelhouseCore, enabled: u32, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_direct_attach(enabled != 0);
        Ok(())
    })
    .is_some() as u32
}

/// Which Facet of its own an entity's primary opens on, a user setting:
/// `automatic` (the default), `conversation` or `terminal`. One the entity
/// hasn't ready gives way to what `automatic` picks. Open primaries rebind.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_set_agent_opens_as(h: *mut WheelhouseCore, opens_as: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let text = opens_as.read()?;
        let opens_as =
            AgentOpensAs::parse(&text).ok_or_else(|| format!("agent opens as {text:?}: not automatic, conversation or terminal"))?;
        h.sidebar.set_agent_opens_as(opens_as);
        Ok(())
    })
    .is_some() as u32
}

/// An WheelhouseFact that unsets its key.
pub const WHEELHOUSE_FACT_UNSET: u32 = 0;
pub const WHEELHOUSE_FACT_TEXT: u32 = 1;
/// A boolean: integer 0 or 1.
pub const WHEELHOUSE_FACT_BOOL: u32 = 2;
pub const WHEELHOUSE_FACT_INTEGER: u32 = 3;
/// One entity reference (local facts only).
pub const WHEELHOUSE_FACT_ENTITY: u32 = 4;

/// A scalar fact (WHEELHOUSE_FACT_UNSET, _TEXT, _BOOL or _INTEGER), with
/// optional TTL, precedence and ordinal: a workspace's facts may carry
/// them; an entity's ignore them (wheelhouse_apply_entity). Keys
/// are unique within a call.
#[repr(C)]
pub struct Fact {
    pub key: Text,
    pub kind: u32,
    pub text: Text,
    pub integer: i64,
    pub has_ttl: u32,
    pub ttl_ms: u64,
    pub has_precedence: u32,
    pub precedence: i64,
    pub has_ordinal: u32,
    pub ordinal: i64,
}
/// Apply scalar facts to an entity, from `provider` as for
/// wheelhouse_apply_patch_json. The batch is validated before it applies.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_apply_entity(
    h: *mut WheelhouseCore,
    now_ms: u64,
    provider: Text,
    kind: Text,
    id: Text,
    source: Text,
    facts: *const Fact,
    count: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let target = MetadataTarget::Entity(EntityRef::new("", kind.read()?, id.read()?));
        let patch = scalar_patch(target, source, facts, count)?;
        h.sidebar.apply(now_ms, &provider.read()?, [patch])
    })
    .is_some() as u32
}
/// Apply scalar facts to a workspace (a tab target), such as the
/// .host.kind/.host.id naming its host entity, which is the provider's.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_apply_workspace(
    h: *mut WheelhouseCore,
    now_ms: u64,
    provider: Text,
    workspace: WorkspaceIdView,
    source: Text,
    facts: *const Fact,
    count: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let target = MetadataTarget::Tab(workspace.into());
        let patch = scalar_patch(target, source, facts, count)?;
        h.sidebar.apply(now_ms, &provider.read()?, [patch])
    })
    .is_some() as u32
}
unsafe fn scalar_patch(target: MetadataTarget, source: Text, facts: *const Fact, count: usize) -> Result<MetadataPatch, String> {
    let mut patch = MetadataPatch { target, source_id: source.read()?, set: Default::default(), unset: vec![] };
    let mut keys = BTreeSet::new();
    for f in slice(facts, count)? {
        let key = f.key.read()?;
        if !keys.insert(key.clone()) {
            return Err("duplicate fact key".into());
        }
        let value = match f.kind {
            WHEELHOUSE_FACT_UNSET => {
                patch.unset.push(key);
                continue;
            }
            kind => scalar(kind, f.text, f.integer)?,
        };
        patch.set.insert(
            key,
            MetadataValueUpdate {
                value,
                ttl_ms: (f.has_ttl != 0).then_some(f.ttl_ms),
                precedence: (f.has_precedence != 0).then_some(f.precedence),
                ordinal: (f.has_ordinal != 0).then_some(f.ordinal),
            },
        );
    }
    Ok(patch)
}
unsafe fn scalar(kind: u32, text: Text, integer: i64) -> Result<MetadataValue, String> {
    Ok(match kind {
        WHEELHOUSE_FACT_TEXT => MetadataValue::Text(text.read()?.into()),
        WHEELHOUSE_FACT_BOOL if integer == 0 || integer == 1 => MetadataValue::Bool(integer != 0),
        WHEELHOUSE_FACT_INTEGER => MetadataValue::Integer(integer),
        _ => return Err("invalid fact kind or boolean".into()),
    })
}
/// Advance time without facts. Time is monotonic milliseconds scoped to
/// this sidebar. Drain facts, topology and completions before acquiring a
/// snapshot.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tick(h: *mut WheelhouseCore, now_ms: u64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.tick(now_ms);
        Ok(())
    })
    .is_some() as u32
}

pub const WHEELHOUSE_PANE_TERMINAL: u32 = 0;
pub const WHEELHOUSE_PANE_PLUGIN: u32 = 1;

/// One open workspace in the host's topology.
#[repr(C)]
pub struct WorkspaceInput {
    pub id: WorkspaceIdView,
    pub position: usize,
    pub name: Text,
    pub selected: u32,
}
/// A pane in a workspace (Zellij's terminal/plugin u32 identity). Hosts
/// with other kinds of views pass no panes.
#[repr(C)]
pub struct PaneInput {
    pub workspace_id: WorkspaceIdView,
    pub pane_id: u32,
    /// WHEELHOUSE_PANE_TERMINAL or WHEELHOUSE_PANE_PLUGIN.
    pub kind: u32,
    pub selectable: u32,
    pub focused: u32,
    pub ordinal: i64,
}
/// Replace the whole topology: the open workspaces and their panes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_observe(
    h: *mut WheelhouseCore,
    workspaces: *const WorkspaceInput,
    count: usize,
    panes: *const PaneInput,
    pane_count: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let workspaces = slice(workspaces, count)?
            .iter()
            .map(|w| Ok(Workspace { id: w.id.into(), position: w.position, name: w.name.read()?, selected: w.selected != 0 }))
            .collect::<Result<Vec<_>, String>>()?;
        let panes = slice(panes, pane_count)?
            .iter()
            .map(|p| {
                Ok(PaneObservation {
                    workspace_id: p.workspace_id.into(),
                    pane_id: match p.kind {
                        WHEELHOUSE_PANE_TERMINAL => PaneTarget::Terminal(p.pane_id),
                        WHEELHOUSE_PANE_PLUGIN => PaneTarget::Plugin(p.pane_id),
                        _ => return Err("invalid pane kind".to_owned()),
                    },
                    is_selectable: p.selectable != 0,
                    is_focused: p.focused != 0,
                    ordinal: p.ordinal,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        h.sidebar.observe(workspaces, panes);
        Ok(())
    })
    .is_some() as u32
}
/// A workspace's working directory, normalised by the host.
#[repr(C)]
pub struct WorkdirInput {
    pub workspace_id: WorkspaceIdView,
    pub cwd: Text,
}
/// Replace the directory associations (supply topology first). Matching is
/// exact; empty paths and unknown workspaces are ignored, and a workspace's
/// explicit identity wins. Nothing is persisted.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_observe_workdirs(
    h: *mut WheelhouseCore,
    workdirs: *const WorkdirInput,
    count: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let workdirs =
            slice(workdirs, count)?.iter().map(|w| Ok((w.workspace_id.into(), w.cwd.read()?))).collect::<Result<Vec<_>, String>>()?;
        h.sidebar.observe_workdirs(workdirs);
        Ok(())
    })
    .is_some() as u32
}

/// A terminal a person opened in which something runs.
#[repr(C)]
pub struct RunningInput {
    pub workspace: WorkspaceIdView,
    /// Its tab's key among the workspace's slots.
    pub slot: Text,
    /// What runs, or empty where that isn't known.
    pub name: Text,
    /// Closing its workspace ends the program, rather than leave it running in
    /// a session somewhere else.
    pub stops: u32,
}

/// Replace the terminals a person opened in which something runs: no finished
/// crew's workspace closes by itself, or by CLOSE_FINISHED, while one is in
/// it, and its row says so. Told the same again, it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_observe_running(
    h: *mut WheelhouseCore,
    terminals: *const RunningInput,
    count: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let terminals = slice(terminals, count)?;
        for terminal in terminals {
            terminal.slot.borrow()?;
            terminal.name.borrow()?;
        }
        h.sidebar.observe_running(terminals.iter().map(|terminal| RunningIn {
            workspace: terminal.workspace.into(),
            slot: terminal.slot.borrow().unwrap_or_default(),
            name: terminal.name.borrow().unwrap_or_default(),
            stops: terminal.stops != 0,
        }));
        Ok(())
    })
    .is_some() as u32
}

/// Follow finished crews' workspaces up to `unix_ms`, the wall clock's time
/// in milliseconds: the effects close those due, and ask how crews ended
/// (READ_OUTCOME). Call it after each change and at the time it wrote to
/// `next_out` (0 for none), when the next one closes. Returns whether there
/// are effects to take; with nothing changed or due it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_follow_finished(
    h: *mut WheelhouseCore,
    unix_ms: u64,
    next_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.effects.extend(h.sidebar.follow_finished(unix_ms));
        if let Some(next) = next_out.as_mut() {
            *next = h.sidebar.next_finished_close().unwrap_or(0);
        }
        Ok(!h.effects.is_empty() as u32)
    })
    .unwrap_or(0)
}

/// Complete a READ_OUTCOME effect's request with the state read and why it is
/// in it, each empty where there was none; or, not `answered`, say that the
/// fleet couldn't be asked. Unknown or repeated request IDs are ignored.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_complete_outcome(
    h: *mut WheelhouseCore,
    request_id: u64,
    answered: u32,
    state: Text,
    why: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let said = |text: &'static str| Some(text).filter(|text| !text.is_empty());
        match answered {
            0 => h.sidebar.outcome_unasked(request_id),
            _ => h.sidebar.complete_outcome(request_id, said(state.borrow()?), said(why.borrow()?)),
        }
        Ok(())
    })
    .is_some() as u32
}

/// The host focused the workspace.
pub const WHEELHOUSE_COMPLETE_FOCUS: u32 = 0;
/// The host materialized a workspace: workspace_id is its new ID.
pub const WHEELHOUSE_COMPLETE_MATERIALIZE: u32 = 1;
/// The request failed, timed out or was cancelled: message says why.
pub const WHEELHOUSE_COMPLETE_ERROR: u32 = 2;
/// The fleet ran the verb.
pub const WHEELHOUSE_COMPLETE_VERB: u32 = 3;

/// Complete a FOCUS or MATERIALIZE effect's request, or a wheelhouse_row_menu_run's (every one, including
/// cancellation and timeout). Unknown or repeated request IDs are ignored.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_complete(
    h: *mut WheelhouseCore,
    request_id: u64,
    outcome: u32,
    workspace_id: WorkspaceIdView,
    message: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let result = match outcome {
            WHEELHOUSE_COMPLETE_FOCUS | WHEELHOUSE_COMPLETE_VERB => Ok(None),
            WHEELHOUSE_COMPLETE_MATERIALIZE => Ok(Some(workspace_id.into())),
            WHEELHOUSE_COMPLETE_ERROR => Err(message.read()?),
            _ => return Err("invalid completion outcome".into()),
        };
        h.sidebar.complete(request_id, result);
        Ok(())
    })
    .is_some() as u32
}

/// Forget the activation errors the last delta listed: the person has read
/// them.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_clear_errors(h: *mut WheelhouseCore) {
    run(h, ptr::null_mut(), |h| {
        h.sidebar.clear_errors();
        Ok(())
    });
}

/// Declare a workspace the host created itself (one that never went through
/// MATERIALIZE, whose completion registers it too). Registration gives it a
/// record and is independent of topology; registering twice is harmless.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_workspace_register(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.register_workspace(workspace.into());
        Ok(())
    })
    .is_some() as u32
}
/// The host deleted the workspace rather than closing it: its record goes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_workspace_forget(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.forget_workspace(workspace.into());
        Ok(())
    })
    .is_some() as u32
}
/// 1 if the workspace has a subject, such as the convoy started in it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_workspace_has_subject(h: *mut WheelhouseCore, id: WorkspaceIdView) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.workspace_subject(id.into()).is_some())).unwrap_or(false) as u32
}

/// 1 if the workspace is registered (or materialized) and not forgotten.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_workspace_registered(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| Ok(h.sidebar.registered_workspaces().contains(&workspace.into()))).unwrap_or(false) as u32
}

// Snapshots, dispatch and effects. A snapshot owns all the text it returns
// and survives sidebar mutation and destruction; release it after rendering.

pub const WHEELHOUSE_CATALOG: u32 = 0;
pub const WHEELHOUSE_LATENT: u32 = 1;
pub const WHEELHOUSE_OPENING: u32 = 2;
pub const WHEELHOUSE_LIVE: u32 = 3;

pub const WHEELHOUSE_FIELD_REQUIRED: u32 = 0;
pub const WHEELHOUSE_FIELD_OPTIONAL: u32 = 1;
pub const WHEELHOUSE_FIELD_PRIORITY: u32 = 2;

pub const WHEELHOUSE_CONTROL_OPEN_CONFIG: u32 = 0;
pub const WHEELHOUSE_CONTROL_DISPLAY_VARIABLE: u32 = 1;
pub const WHEELHOUSE_CONTROL_SCROLL_DOWN: u32 = 2;
pub const WHEELHOUSE_CONTROL_SCROLL_UP: u32 = 3;
pub const WHEELHOUSE_CONTROL_INSPECT_ROOT: u32 = 4;

/// A control's value: none, a boolean (checked) or an enum value.
pub const WHEELHOUSE_VALUE_NONE: u32 = 0;
pub const WHEELHOUSE_VALUE_BOOL: u32 = 1;
pub const WHEELHOUSE_VALUE_ENUM: u32 = 2;

pub const WHEELHOUSE_DETAIL_IDENTITY: u32 = 0;
pub const WHEELHOUSE_DETAIL_TITLE: u32 = 1;
pub const WHEELHOUSE_DETAIL_STATE: u32 = 2;
pub const WHEELHOUSE_DETAIL_FACT: u32 = 3;
pub const WHEELHOUSE_DETAIL_RELATION: u32 = 4;

/// Focus workspace_id, then complete request_id.
pub const WHEELHOUSE_EFFECT_FOCUS: u32 = 0;
/// Make a workspace for entity with recipe (named name, in cwd), then
/// complete request_id with its new ID. An empty recipe is a workspace
/// subject's whose provider hasn't said how to fill it yet: make the
/// workspace with its primary slot unfilled; it fills in when one arrives.
pub const WHEELHOUSE_EFFECT_MATERIALIZE: u32 = 1;
/// Show entity's inspector; needs no completion.
pub const WHEELHOUSE_EFFECT_INSPECT: u32 = 2;
/// Open the URL in recipe; needs no completion.
pub const WHEELHOUSE_EFFECT_OPEN_URL: u32 = 3;
/// Copy the URL in recipe; needs no completion.
pub const WHEELHOUSE_EFFECT_COPY_URL: u32 = 4;
/// Make a workspace with workspace_id, named name, and show it, with default
/// panels unless it is arranged; needs no completion.
pub const WHEELHOUSE_EFFECT_OPEN_WORKSPACE: u32 = 5;
/// Close workspace_id: keep its layout when kept (a Kept Workspace), else
/// discard it; needs no completion.
pub const WHEELHOUSE_EFFECT_CLOSE_WORKSPACE: u32 = 6;
/// Show workspace_id, after a close; needs no completion.
pub const WHEELHOUSE_EFFECT_SHOW_WORKSPACE: u32 = 7;
/// Open entity's primary in a split of the workspace shown: run recipe
/// (empty for none yet) in cwd when has_cwd; needs no completion.
pub const WHEELHOUSE_EFFECT_OPEN_IN_SPLIT: u32 = 8;
/// Say recipe where the person sees it; needs no completion.
pub const WHEELHOUSE_EFFECT_SAY: u32 = 10;
/// Read the state of entity, a finished crew, from its row
/// (wheelhouse_tables_provider_read_state of its provider), then
/// wheelhouse_complete_outcome with it.
pub const WHEELHOUSE_EFFECT_READ_OUTCOME: u32 = 11;
/// Reopen the Kept Workspace workspace_id and show it; needs no completion.
pub const WHEELHOUSE_EFFECT_REOPEN_WORKSPACE: u32 = 12;

/// A placement key as hosts see it ([`PlacementKey::encode`]).
pub(crate) fn encode_key(key: &PlacementKey) -> String {
    key.encode()
}

/// The placement key a host gave back.
pub(crate) fn decode_key(text: &str) -> Result<PlacementKey, String> {
    PlacementKey::decode(text).ok_or_else(|| "malformed placement key".into())
}

/// A presentation state as its tag, LIVE's workspace and selection, and
/// LATENT's openability.
pub(crate) fn state_view(state: &PresentationState) -> (u32, Option<WorkspaceId>, bool, bool) {
    match *state {
        PresentationState::Catalog => (WHEELHOUSE_CATALOG, None, false, false),
        PresentationState::Latent { openable } => (WHEELHOUSE_LATENT, None, false, openable),
        PresentationState::Opening => (WHEELHOUSE_OPENING, None, false, false),
        PresentationState::Live { workspace_id, selected } => (WHEELHOUSE_LIVE, Some(workspace_id), selected, false),
    }
}

pub(crate) fn field_of(f: &TemplateConfigRenderedField) -> Field {
    Field {
        text: f.value.clone(),
        class_: match f.class {
            TemplateConfigFieldClass::Required => WHEELHOUSE_FIELD_REQUIRED,
            TemplateConfigFieldClass::Optional => WHEELHOUSE_FIELD_OPTIONAL,
            TemplateConfigFieldClass::Priority => WHEELHOUSE_FIELD_PRIORITY,
        },
        priority: f.priority,
    }
}

pub(crate) fn control_kind(kind: TemplateControlKind) -> u32 {
    match kind {
        TemplateControlKind::OpenConfig => WHEELHOUSE_CONTROL_OPEN_CONFIG,
        TemplateControlKind::DisplayVariable => WHEELHOUSE_CONTROL_DISPLAY_VARIABLE,
        TemplateControlKind::ScrollDown => WHEELHOUSE_CONTROL_SCROLL_DOWN,
        TemplateControlKind::ScrollUp => WHEELHOUSE_CONTROL_SCROLL_UP,
        TemplateControlKind::InspectRoot => WHEELHOUSE_CONTROL_INSPECT_ROOT,
    }
}

pub(crate) struct Field {
    text: String,
    class_: u32,
    priority: Option<i64>,
}
impl Field {
    fn view(&self) -> FieldView {
        FieldView {
            text: Text::borrowed(&self.text),
            class_: self.class_,
            has_priority: self.priority.is_some() as u32,
            priority: self.priority.unwrap_or_default(),
        }
    }
}
impl Control {
    fn view(&self) -> ControlView {
        ControlView {
            kind: self.kind,
            label: Text::borrowed(&self.label),
            glyph: Text::borrowed(&self.glyph),
            action: self.action,
            value_kind: self.value_kind,
            checked: self.checked as u32,
            value: Text::borrowed(&self.value),
            variable: Text::borrowed(if self.kind == WHEELHOUSE_CONTROL_DISPLAY_VARIABLE { &self.variable } else { "" }),
            persist: (self.kind == WHEELHOUSE_CONTROL_DISPLAY_VARIABLE && self.persist) as u32,
        }
    }
}
pub(crate) struct Control {
    pub(crate) kind: u32,
    pub(crate) label: String,
    pub(crate) glyph: String,
    pub(crate) action: usize,
    pub(crate) value: String,
    pub(crate) value_kind: u32,
    pub(crate) checked: bool,
    pub(crate) variable: String,
    pub(crate) persist: bool,
}
pub(crate) struct Node {
    pub(crate) parent: usize,
    pub(crate) section: bool,
    pub(crate) default_host: String,
    pub(crate) order: Option<i64>,
    pub(crate) key: String,
    pub(crate) entity: EntityRef,
    pub(crate) label: String,
    pub(crate) layout: String,
    pub(crate) loop_key: String,
    pub(crate) form: String,
    pub(crate) state: u32,
    pub(crate) workspace: Option<WorkspaceId>,
    pub(crate) selected: bool,
    pub(crate) openable: bool,
    pub(crate) collapsed: bool,
    pub(crate) pinned: bool,
    pub(crate) stale: bool,
    pub(crate) fields: usize,
    pub(crate) field_count: usize,
    pub(crate) details: usize,
    pub(crate) detail_count: usize,
    pub(crate) controls: usize,
    pub(crate) control_count: usize,
    pub(crate) activate: usize,
    pub(crate) copy_url: usize,
    pub(crate) toggle: usize,
}
pub struct WheelhouseSnapshot {
    pub(crate) client: u64,
    pub(crate) generation: u64,
    pub(crate) nodes: Vec<Node>,
    pub(crate) fields: Vec<Field>,
    pub(crate) controls: Vec<Control>,
    pub(crate) actions: Vec<Action>,
    pub(crate) diagnostics: Vec<String>,
}
impl WheelhouseSnapshot {
    // Exported text borrows the String/Vec heap buffers the snapshot owns.
    fn action(&mut self, a: Action) -> usize {
        let id = self.actions.len();
        self.actions.push(a);
        id
    }
    fn content(&mut self, content: &Content) -> (usize, usize, usize, usize) {
        let start = self.fields.len();
        self.fields.extend(content.fields.iter().map(field_of));
        let controls = self.controls.len();
        for c in &content.controls {
            let kind = control_kind(c.kind);
            let action = if kind == WHEELHOUSE_CONTROL_DISPLAY_VARIABLE {
                c.variable.as_ref().map(|name| self.action(Action::ToggleDisplayVariable { name: name.clone() })).unwrap_or(NONE)
            } else {
                NONE
            };
            self.controls.push(Control {
                kind,
                label: c.variable.clone().unwrap_or_default(),
                glyph: c.glyph.clone().unwrap_or_default(),
                action,
                value: String::new(),
                value_kind: WHEELHOUSE_VALUE_NONE,
                checked: false,
                variable: c.variable.clone().unwrap_or_default(),
                persist: false,
            });
        }
        if let Some(error) = &content.error {
            self.diagnostics.push(error.clone());
        }
        (start, content.fields.len(), controls, content.controls.len())
    }
    fn node(&mut self, n: &PlacementNode, parent: usize) {
        let (fields, field_count, controls, control_count) = self.content(&n.content);
        let (details, detail_count, _, _) = self.content(&n.detail);
        // A row's click is its subject's primary action; its menu's are built
        // when it opens.
        let primary = primary_action(subject_kind(&n.entity));
        let activate = self.action(Sidebar::placement_intent(&n.key, primary, &n.entity));
        let has_url = n.has_url;
        let copy_url = if has_url { self.action(Action::CopySubjectUrl { entity: n.entity.clone() }) } else { NONE };
        let toggle = self.action(Action::TogglePlacement { key: n.key.clone() });
        let key = encode_key(&n.key);
        let (state, workspace, selected, openable) = state_view(&n.state);
        let index = self.nodes.len();
        self.nodes.push(Node {
            parent,
            section: false,
            default_host: String::new(),
            order: None,
            key,
            entity: n.entity.clone(),
            label: n.label.clone(),
            layout: n.layout.clone().unwrap_or_default(),
            loop_key: n.loop_key.encode(),
            form: n.form.clone(),
            state,
            workspace,
            selected,
            openable: openable || has_url,
            collapsed: n.collapsed,
            pinned: false,
            stale: n.stale,
            fields,
            field_count,
            details,
            detail_count,
            controls,
            control_count,
            activate,
            copy_url,
            toggle,
        });
        for child in &n.children {
            self.node(child, index);
        }
    }
}
/// 1 if the snapshot still matches this sidebar; 0 for a stale, NULL or
/// other sidebar's snapshot (no error), or an invalid or poisoned sidebar
/// (error). Unchanged heartbeats and ticks keep it current; recipe changes
/// don't, even when nothing visible changed. It builds nothing: check after
/// draining a batch, and acquire only when stale.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_is_current(
    h: *mut WheelhouseCore,
    snapshot: *const WheelhouseSnapshot,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| Ok(snapshot.as_ref().is_some_and(|s| s.client == h.client && s.generation == h.sidebar.revision())))
        .unwrap_or(false) as u32
}

/// The sidebar as nodes in preorder: sections have parent WHEELHOUSE_NONE,
/// and every other node's parent is an earlier node. Collapsed children
/// are included.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_acquire(h: *mut WheelhouseCore, error_out: *mut *mut c_char) -> *mut WheelhouseSnapshot {
    acquire_snapshot(h, error_out)
}
unsafe fn acquire_snapshot(h: *mut WheelhouseCore, error_out: *mut *mut c_char) -> *mut WheelhouseSnapshot {
    run(h, error_out, |h| {
        let _phase = profile::span("abi-acquire");
        let snapshot = h.sidebar.snapshot();
        let _flatten = profile::span("abi-flatten");
        let mut out = WheelhouseSnapshot {
            client: h.client,
            generation: h.sidebar.revision(),
            nodes: vec![],
            fields: vec![],
            controls: vec![],
            actions: vec![],
            diagnostics: snapshot.surface.diagnostics,
        };
        for e in snapshot.errors {
            out.diagnostics.push(format!("{}:{}: {}", e.entity.kind, e.entity.id, e.message));
        }
        for section in snapshot.surface.sections {
            let (fields, field_count, controls, control_count) = out.content(&section.content);
            let index = out.nodes.len();
            out.nodes.push(Node {
                parent: NONE,
                section: true,
                default_host: section.default_host.unwrap_or_default(),
                order: section.order,
                key: section.name.clone(),
                entity: EntityRef::new("", "", ""),
                stale: false,
                label: section.name,
                layout: String::new(),
                loop_key: String::new(),
                form: String::new(),
                state: 0,
                workspace: None,
                selected: false,
                openable: false,
                collapsed: false,
                pinned: section.pinned,
                fields,
                field_count,
                details: 0,
                detail_count: 0,
                controls,
                control_count,
                activate: NONE,
                copy_url: NONE,
                toggle: NONE,
            });
            for n in section.nodes {
                out.node(&n, index);
            }
        }
        for control in &mut out.controls {
            if control.kind != WHEELHOUSE_CONTROL_DISPLAY_VARIABLE {
                continue;
            }
            if let Some(value) = snapshot.surface.display_values.get(&control.variable) {
                match value {
                    DisplayVariableValue::Bool(value) => {
                        control.value_kind = WHEELHOUSE_VALUE_BOOL;
                        control.checked = *value;
                    }
                    DisplayVariableValue::Enum(value) => {
                        control.value_kind = WHEELHOUSE_VALUE_ENUM;
                        control.value = value.clone();
                    }
                }
            }
            if let Some(definition) = snapshot.surface.display_variables.iter().find(|d| d.name == control.variable) {
                control.persist = definition.persist;
                if control.glyph.is_empty() {
                    control.glyph = definition.icon.clone();
                }
                control.label = if definition.label.is_empty() { definition.name.clone() } else { definition.label.clone() };
            }
        }
        Ok(Box::into_raw(Box::new(out)))
    })
    .unwrap_or(ptr::null_mut())
}
/// A card's field (wheelhouse_card_field). Observations use host monotonic
/// milliseconds: observed_at_ms is the winning fact's receipt time, and
/// source_id gives its producer.
#[repr(C)]
pub struct DetailFieldView {
    pub name: Text,
    pub section: Text,
    pub role: u32,
    pub label: Text,
    pub has_value: u32,
    pub text: Text,
    pub source_key: Text,
    pub source_id: Text,
    pub has_observation: u32,
    pub observed_at_ms: u64,
    /// Observed from a provider that is stale (its connection dropped).
    pub stale: u32,
    pub relation_count: usize,
}
/// A card field's view; `stale` is whether its entity's provider was.
pub(crate) fn detail_field_view(f: &DetailField, stale: bool) -> DetailFieldView {
    DetailFieldView {
        name: Text::borrowed(&f.name),
        section: Text::borrowed(&f.section),
        role: f.role as u32,
        label: Text::borrowed(&f.label),
        has_value: f.text.is_some() as u32,
        text: Text::borrowed(f.text.as_deref().unwrap_or("")),
        source_key: Text::borrowed(&f.source_key),
        source_id: Text::borrowed(f.source_id.as_deref().unwrap_or("")),
        has_observation: f.observation.is_some() as u32,
        observed_at_ms: f.observation.as_ref().map_or(0, |o| o.updated_at),
        stale: (f.observation.is_some() && stale) as u32,
        relation_count: f.relations.len(),
    }
}
/// Whether `entity` is on a navigation path (or the path can't be read).
pub(crate) unsafe fn on_path(entity: &EntityRef, path: &[EntityView]) -> bool {
    path.iter().any(|item| item.read().map_or(true, |item| item == *entity))
}

/// A snapshot node. Keys are opaque and stable for a placement across
/// snapshots; qualify a section's with is_section.
#[repr(C)]
pub struct NodeView {
    pub parent: usize,
    pub is_section: u32,
    pub key: Text,
    /// Empty for a section.
    pub entity: EntityView,
    /// The provider of the entity the node presents (a ref's target) is stale.
    pub stale: u32,
    pub label: Text,
    pub layout: Text,
    pub form: Text,
    /// Opaque loop invocation key: compare for equality, don't parse. Empty
    /// for a section.
    pub loop_key: Text,
    /// WHEELHOUSE_CATALOG, _LATENT, _OPENING or _LIVE.
    pub state: u32,
    /// A LIVE node's workspace; zeroes otherwise.
    pub workspace_id: WorkspaceIdView,
    pub selected: u32,
    pub openable: u32,
    pub collapsed: u32,
    pub pinned: u32,
    /// A section's placement defaults: its region's default host (empty when
    /// absent) and order (when has_order).
    pub default_host: Text,
    pub has_order: u32,
    pub order: i64,
    pub first_field: usize,
    pub field_count: usize,
    pub first_detail: usize,
    pub detail_count: usize,
    pub first_control: usize,
    pub control_count: usize,
    pub activate: usize,
    pub toggle: usize,
    /// Copy the subject's URL; NONE when it has none.
    pub copy_url: usize,
}
/// A rendered field: WHEELHOUSE_FIELD_REQUIRED, _OPTIONAL or _PRIORITY.
#[repr(C)]
pub struct FieldView {
    pub text: Text,
    pub class_: u32,
    pub has_priority: u32,
    pub priority: i64,
}
/// A control (WHEELHOUSE_CONTROL_*). One without a core action has action
/// WHEELHOUSE_NONE: its intent (such as scrolling) is the host's.
#[repr(C)]
pub struct ControlView {
    pub kind: u32,
    pub label: Text,
    pub glyph: Text,
    pub action: usize,
    /// WHEELHOUSE_VALUE_NONE, _BOOL (checked) or _ENUM (value).
    pub value_kind: u32,
    pub checked: u32,
    pub value: Text,
    /// A display-variable control's variable name (empty otherwise), and
    /// whether its declaration persists it.
    pub variable: Text,
    pub persist: u32,
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_node_count(s: *const WheelhouseSnapshot) -> usize {
    s.as_ref().map_or(0, |s| s.nodes.len())
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_node(s: *const WheelhouseSnapshot, index: usize, out: *mut NodeView) -> u32 {
    let (Some(n), Some(out)) = (s.as_ref().and_then(|s| s.nodes.get(index)), out.as_mut()) else {
        return 0;
    };
    *out = NodeView {
        parent: n.parent,
        is_section: n.section as u32,
        key: Text::borrowed(&n.key),
        entity: EntityView::of(&n.entity),
        stale: n.stale as u32,
        label: Text::borrowed(&n.label),
        layout: Text::borrowed(&n.layout),
        form: Text::borrowed(&n.form),
        loop_key: Text::borrowed(&n.loop_key),
        state: n.state,
        workspace_id: workspace_view(n.workspace),
        selected: n.selected as u32,
        openable: n.openable as u32,
        collapsed: n.collapsed as u32,
        pinned: n.pinned as u32,
        default_host: Text::borrowed(&n.default_host),
        has_order: n.order.is_some() as u32,
        order: n.order.unwrap_or_default(),
        first_field: n.fields,
        field_count: n.field_count,
        first_detail: n.details,
        detail_count: n.detail_count,
        first_control: n.controls,
        control_count: n.control_count,
        activate: n.activate,
        toggle: n.toggle,
        copy_url: n.copy_url,
    };
    1
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_field(s: *const WheelhouseSnapshot, index: usize, out: *mut FieldView) -> u32 {
    let (Some(f), Some(out)) = (s.as_ref().and_then(|s| s.fields.get(index)), out.as_mut()) else {
        return 0;
    };
    *out = f.view();
    1
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_control(s: *const WheelhouseSnapshot, index: usize, out: *mut ControlView) -> u32 {
    let (Some(c), Some(out)) = (s.as_ref().and_then(|s| s.controls.get(index)), out.as_mut()) else {
        return 0;
    };
    *out = c.view();
    1
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_diagnostic_count(s: *const WheelhouseSnapshot) -> usize {
    s.as_ref().map_or(0, |s| s.diagnostics.len())
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_diagnostic(s: *const WheelhouseSnapshot, index: usize, out: *mut Text) -> u32 {
    let (Some(message), Some(out)) = (s.as_ref().and_then(|s| s.diagnostics.get(index)), out.as_mut()) else {
        return 0;
    };
    *out = Text::borrowed(message);
    1
}
/// Dispatch a snapshot's action. Actions belong to one snapshot: another
/// sidebar's, or one from before a revision-changing mutation, is rejected.
/// Dispatch a click against the snapshot it was drawn from before draining
/// queued facts; if an update intervened, discard it and redraw. Dispatch
/// queues effects; it runs nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_dispatch(
    h: *mut WheelhouseCore,
    s: *const WheelhouseSnapshot,
    action: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let s = s.as_ref().ok_or("null snapshot")?;
        if s.client != h.client {
            return Err("snapshot belongs to another sidebar".into());
        }
        if s.generation != h.sidebar.revision() {
            return Err("stale snapshot action; acquire a new snapshot".into());
        }
        let action = s.actions.get(action).ok_or("invalid action reference")?.clone();
        h.effects.extend(h.sidebar.dispatch(action)?);
        Ok(())
    })
    .is_some() as u32
}

/// A batch of effects, taken once. It owns its text and survives the
/// sidebar; releasing it does not complete its requests.
pub struct WheelhouseEffects {
    effects: Vec<HostEffect>,
}
#[repr(C)]
pub struct EffectView {
    /// WHEELHOUSE_EFFECT_*.
    pub kind: u32,
    pub request_id: u64,
    /// A FOCUS, OPEN_WORKSPACE, REOPEN_WORKSPACE, CLOSE_WORKSPACE or
    /// SHOW_WORKSPACE effect's workspace, or a MATERIALIZE effect's Kept Workspace when `kept`;
    /// zeroes otherwise.
    pub workspace_id: WorkspaceIdView,
    /// CLOSE_WORKSPACE: the workspace is kept. MATERIALIZE: its subject has a
    /// Kept Workspace, workspace_id, which the host reopens and completes
    /// with rather than making a new one.
    pub kept: u32,
    /// OPEN_WORKSPACE: its slots and arrangement are the core's already.
    pub arranged: u32,
    /// A MATERIALIZE, INSPECT, OPEN_IN_SPLIT or READ_OUTCOME effect's entity; empty otherwise.
    pub entity: EntityView,
    /// The workspace's name.
    pub name: Text,
    /// A MATERIALIZE effect's recipe, an OPEN_URL or COPY_URL effect's URL,
    /// or what a SAY effect says.
    pub recipe: Text,
    pub has_cwd: u32,
    pub cwd: Text,
    /// The managed-content target a MATERIALIZE effect's recipe resolves.
    /// Record it as the applied target, so the first plan of the primary
    /// slot sees the new content as current.
    pub has_primary_target: u32,
    pub primary_target: Text,
}
/// Drain the effect queue; an empty queue returns an empty batch.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_effects_take(h: *mut WheelhouseCore, error_out: *mut *mut c_char) -> *mut WheelhouseEffects {
    run(h, error_out, |h| Ok(Box::into_raw(Box::new(WheelhouseEffects { effects: std::mem::take(&mut h.effects) }))))
        .unwrap_or(ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_effects_count(e: *const WheelhouseEffects) -> usize {
    e.as_ref().map_or(0, |e| e.effects.len())
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_effects_get(e: *const WheelhouseEffects, index: usize, out: *mut EffectView) -> u32 {
    let (Some(e), Some(out)) = (e.as_ref().and_then(|e| e.effects.get(index)), out.as_mut()) else {
        return 0;
    };
    let mut v = EffectView {
        kind: WHEELHOUSE_EFFECT_FOCUS,
        request_id: 0,
        workspace_id: workspace_view(None),
        kept: 0,
        arranged: 0,
        entity: EntityView::empty(),
        name: Text::borrowed(""),
        recipe: Text::borrowed(""),
        has_cwd: 0,
        cwd: Text::borrowed(""),
        has_primary_target: 0,
        primary_target: Text::borrowed(""),
    };
    match e {
        HostEffect::Focus { request_id, workspace_id } => {
            v.request_id = *request_id;
            v.workspace_id = (*workspace_id).into();
        }
        HostEffect::Materialize { request_id, entity, name, recipe, cwd, primary_target, kept } => {
            v.kind = WHEELHOUSE_EFFECT_MATERIALIZE;
            v.request_id = *request_id;
            v.entity = EntityView::of(entity);
            v.name = Text::borrowed(name);
            // Empty means none: the core never materializes an empty recipe.
            debug_assert_ne!(recipe.as_deref(), Some(""), "an empty recipe is none");
            v.recipe = Text::borrowed(recipe.as_deref().unwrap_or(""));
            v.has_cwd = cwd.is_some() as u32;
            v.cwd = Text::borrowed(cwd.as_deref().unwrap_or_default());
            v.has_primary_target = primary_target.is_some() as u32;
            v.primary_target = Text::borrowed(primary_target.as_deref().unwrap_or_default());
            v.workspace_id = workspace_view(*kept);
            v.kept = kept.is_some() as u32;
        }
        HostEffect::ReopenWorkspace { workspace } => {
            v.kind = WHEELHOUSE_EFFECT_REOPEN_WORKSPACE;
            v.workspace_id = (*workspace).into();
        }
        HostEffect::OpenWorkspace { workspace, name, arranged } => {
            v.kind = WHEELHOUSE_EFFECT_OPEN_WORKSPACE;
            v.workspace_id = (*workspace).into();
            v.arranged = *arranged as u32;
            v.name = Text::borrowed(name);
        }
        HostEffect::CloseWorkspace { workspace, kept } => {
            v.kind = WHEELHOUSE_EFFECT_CLOSE_WORKSPACE;
            v.workspace_id = (*workspace).into();
            v.kept = *kept as u32;
        }
        HostEffect::ShowWorkspace { workspace } => {
            v.kind = WHEELHOUSE_EFFECT_SHOW_WORKSPACE;
            v.workspace_id = (*workspace).into();
        }
        HostEffect::OpenInSplit { entity, recipe, cwd } => {
            v.kind = WHEELHOUSE_EFFECT_OPEN_IN_SPLIT;
            v.entity = EntityView::of(entity);
            v.recipe = Text::borrowed(recipe.as_deref().unwrap_or(""));
            v.has_cwd = cwd.is_some() as u32;
            v.cwd = Text::borrowed(cwd.as_deref().unwrap_or_default());
        }
        HostEffect::OpenUrl { url } | HostEffect::CopyUrl { url } => {
            v.kind = if matches!(e, HostEffect::OpenUrl { .. }) { WHEELHOUSE_EFFECT_OPEN_URL } else { WHEELHOUSE_EFFECT_COPY_URL };
            v.recipe = Text::borrowed(url);
        }
        HostEffect::Inspect { entity } => {
            v.kind = WHEELHOUSE_EFFECT_INSPECT;
            v.entity = EntityView::of(entity);
        }
        HostEffect::Say { text } => {
            v.kind = WHEELHOUSE_EFFECT_SAY;
            v.recipe = Text::borrowed(text);
        }
        HostEffect::ReadOutcome { request_id, entity } => {
            v.kind = WHEELHOUSE_EFFECT_READ_OUTCOME;
            v.request_id = *request_id;
            v.entity = EntityView::of(entity);
        }
        // Run when the intent is applied, and never queued for the host.
        HostEffect::RunCommand { .. } => return 0,
    }
    *out = v;
    1
}
/// Queue a COPY_URL effect for a subject's current forge URL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_copy_subject_url(h: *mut WheelhouseCore, entity: EntityView, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let effects = h.sidebar.dispatch(Action::CopySubjectUrl { entity: entity.read()? })?;
        h.effects.extend(effects);
        Ok(())
    })
    .is_some() as u32
}
/// Start `argv` and leave it to finish. What came of it, a failure's reason
/// being what the command said on stderr, is handed to `done`, on the thread
/// that waits for it; a failure is reported on stderr too.
pub(crate) fn spawn_reporting(argv: &[String], done: impl FnOnce(Result<(), String>) + Send + 'static) -> Result<(), String> {
    let line = argv.join(" ");
    spawn_answering(argv, Stdio::null(), move |answer| {
        if let Err(reason) = &answer {
            eprintln!("wheelhouse: `{line}` failed: {reason}");
        }
        done(answer.map(drop));
    })
}
/// Start `argv` and hand what it printed (with `stdout` piped), or why it
/// failed, to `done`, on the thread that waits for it.
pub(crate) fn spawn_answering(
    argv: &[String],
    stdout: Stdio,
    done: impl FnOnce(Result<String, String>) + Send + 'static,
) -> Result<(), String> {
    let (program, args) = argv.split_first().ok_or("empty command")?;
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    std::thread::spawn(move || {
        done(match child.wait_with_output() {
            Ok(output) if output.status.success() => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
            Ok(output) => Err(match String::from_utf8_lossy(&output.stderr).trim() {
                "" => format!("exited with {}", output.status),
                said => said.to_owned(),
            }),
            Err(e) => Err(format!("could not be waited on: {e}")),
        })
    });
    Ok(())
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_snapshot_release(s: *mut WheelhouseSnapshot) {
    if !s.is_null() {
        drop(Box::from_raw(s));
    }
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_effects_release(e: *mut WheelhouseEffects) {
    if !e.is_null() {
        drop(Box::from_raw(e));
    }
}

#[cfg(test)]
mod tests;

/// Keep a workspace open: when a close or a removal leaves none open, its
/// receipt also opens `spare` (OPEN_WORKSPACE), a new subjectless workspace
/// in the default group. Once used, none is opened until another is set.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_set_spare_workspace(
    h: *mut WheelhouseCore,
    spare: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_spare_workspace(spare.into());
        Ok(())
    })
    .is_some() as u32
}
