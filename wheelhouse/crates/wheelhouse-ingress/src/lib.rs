//! Wheelhouse's HTTP ingress. UI state stays on the C host's main thread.
use std::ffi::c_void;
use std::slice::from_raw_parts;

#[cfg(any(unix, windows))]
mod address;
#[cfg(any(unix, windows))]
mod automation;
#[cfg(any(unix, windows))]
mod connector;
#[cfg(unix)]
mod quit;
#[cfg(any(unix, windows))]
mod recording;
#[cfg(unix)]
mod sweep;

#[cfg(any(unix, windows))]
use std::{ptr, slice, sync::atomic::Ordering::SeqCst};

#[cfg(any(unix, windows))]
use automation::capture::{self, Route, Taken};
#[cfg(any(unix, windows))]
use automation::placement::nodes as placement_nodes;

#[cfg(any(unix, windows))]
use automation::commands::{self, Arg, ArgKind, ArgValue, Host, Invocation as Planned, Refusal, Target as Named};
#[cfg(any(unix, windows))]
use automation::intents::{self, Applied};
#[cfg(any(unix, windows))]
use axum::http::StatusCode;
#[cfg(any(unix, windows))]
use wheelhouse_core::{
    arrangement::{Dir, OwnerKind},
    automation::{Bounds, ViewAddress, ViewOwner},
    lifecycle::HomeEdit,
    EntityRef, WorkspaceId,
};

#[cfg(all(test, unix))]
use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

pub type Wake = extern "C" fn();

/// A fresh directory path for a test's socket: short, as macOS's temporary
/// directory leaves no room for one. The test makes and removes it.
#[cfg(all(test, unix))]
fn socket_test_dir() -> std::path::PathBuf {
    format!("/tmp/wh-{}", &uuid::Uuid::new_v4().to_string()[..8]).into()
}

/// What a test's threads publish, and a test waits on.
#[cfg(all(test, unix))]
#[derive(Default)]
struct Seen<T>(Mutex<T>, Condvar);

#[cfg(all(test, unix))]
impl<T: Copy + std::fmt::Debug> Seen<T> {
    const fn new(value: T) -> Self {
        Seen(Mutex::new(value), Condvar::new())
    }

    fn get(&self) -> T {
        *self.0.lock().unwrap()
    }

    fn publish(&self, change: impl FnOnce(&mut T)) {
        change(&mut self.0.lock().unwrap());
        self.1.notify_all();
    }

    fn until(&self, what: &str, done: impl Fn(T) -> bool) {
        let within = Duration::from_secs(10);
        let (value, late) = self.1.wait_timeout_while(self.0.lock().unwrap(), within, |value| !done(*value)).unwrap();
        assert!(!late.timed_out(), "no {what}: {:?}", *value);
    }
}
#[repr(C)]
pub struct Text {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
pub struct Workdir {
    pub workspace_id: u64,
    pub view_id: u64,
    pub entity_kind: Text,
    pub entity_id: Text,
    pub cwd: Text,
    pub live_cwd: Text,
    /// The View, which the workdirs name by Automation ID.
    pub view: View,
}
/// A View, by its View Address: its owner, the owner's ID, its key and
/// whether it is a kept previous instance. Rust formats its Automation ID.
#[repr(C)]
pub struct View {
    /// An `AUTOMATION_OWNER_*`; none for a View the address can't name.
    pub owner: u32,
    pub id: [u8; 16],
    pub key: Text,
    pub previous: u32,
}
pub const AUTOMATION_OWNER_NONE: u32 = 0;
pub const AUTOMATION_OWNER_WORKSPACE: u32 = 1;
pub const AUTOMATION_OWNER_WINDOW: u32 = 2;
/// What the UI knows of a terminal View.
#[repr(C)]
pub struct Terminal {
    pub view: View,
    /// The Cleat session it shows; empty when it has no ID.
    pub session: Text,
    /// Its size; 0 before it is drawn.
    pub cols: u32,
    pub rows: u32,
    /// Its visible rows, trailing blanks trimmed: `screen_rows` of them, or
    /// NULL when the screen isn't to be read.
    pub screen: *const Text,
    pub screen_rows: usize,
    pub cursor_row: u32,
    pub cursor_col: u32,
    pub cursor_visible: u32,
}
pub const SLOT_WAIT_NONE: u32 = 0;
pub const SLOT_WAIT_UNAVAILABLE: u32 = 1;
pub const SLOT_WAIT_HELD: u32 = 2;
pub const SLOT_WAIT_FAILED: u32 = 3;
/// A Slot's View's wait: its `SLOT_WAIT_*` state, and the placeholder's
/// words while one shows (empty otherwise).
#[repr(C)]
pub struct Wait {
    pub view: View,
    pub state: u32,
    pub title: Text,
    pub detail: Text,
}
/// What a placed node has beyond its ID, kind and name: whether its ID is
/// durable, a row's role (the Core's index for it), depth and subject, the
/// workspace of a row or tile, an overlay's query and visible items (their
/// keys, which Rust puts under the overlay's Automation ID), a window's
/// place on its screen and scale, and a sensitive node's placeholder label
/// and colour (0xRRGGBBAA), which only the native capture walk reads. A
/// `has_` field of 0 leaves its value out, as does empty text.
#[repr(C)]
pub struct PlacementProps {
    pub durable: u32,
    pub has_role: u32,
    pub role: u32,
    pub has_depth: u32,
    pub depth: u32,
    pub entity_provider: Text,
    pub entity_kind: Text,
    pub entity_id: Text,
    pub has_workspace: u32,
    pub workspace: [u8; 16],
    pub has_query: u32,
    pub query: Text,
    pub items: *const Text,
    pub item_count: usize,
    pub has_screen: u32,
    pub screen_x: f32,
    pub screen_y: f32,
    pub scale: f32,
    pub placeholder: Text,
    pub placeholder_color: u32,
    /// What only AccessKit reads (wheelhouse-accesskit), never this crate.
    pub has_expanded: u32,
    pub expanded: u32,
    pub item_names: *const Text,
    pub item_highlighted: usize,
}
/// One annotated box of a window's walk, parents first: its kind
/// (`PLACEMENT_*` of automation::placement), the parts of its Automation ID
/// and its name, its nearest annotated ancestor's index ([`PLACEMENT_ROOT`]
/// for none), its rect in logical pixels in window coordinates, its
/// `PLACEMENT_*` state flags, and its props (NULL: none, and its ID durable).
#[repr(C)]
pub struct PlacementNode {
    pub kind: u32,
    pub id: AutomationIdParts,
    pub name: Text,
    pub parent: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub state: u32,
    pub props: *const PlacementProps,
}
pub const PLACEMENT_ROOT: usize = usize::MAX;
pub const PLACEMENT_VISIBLE: u32 = 1;
pub const PLACEMENT_ACTIVE: u32 = 2;
pub const PLACEMENT_FOCUSED: u32 = 4;
pub const PLACEMENT_SELECTED: u32 = 8;
/// An image blanks it (#882).
pub const PLACEMENT_SENSITIVE: u32 = 16;
/// An Automation ID's parts, by the kind of node it names
/// (automation::placement::IdParts): a window's or workspace's ID in
/// `view.id`; a panel's owner in `view`, its key (or, when that is empty,
/// `number`); a View as `view`; a section's region key in `view.key`, and a
/// row's node key in `row`, beside their window's ID; a card's key or an
/// overlay's name in `view.key` beside its window's ID; a tile's workspace
/// in `other`.
#[repr(C)]
pub struct AutomationIdParts {
    pub view: View,
    pub number: u64,
    pub row: Text,
    pub other: [u8; 16],
}
pub type Emit = unsafe extern "C" fn(*mut c_void, *const Workdir);
pub type Observe = unsafe extern "C" fn(*mut c_void, Emit, *mut c_void) -> u32;
pub type Apply = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> u32;
/// Drop every fact the endpoint's provider published, before a snapshot
/// replaces them: 1 when done, 2 when some window kept its facts (the request
/// is unavailable), 0 when the endpoint has no provider of its own (a snapshot
/// there is refused).
pub type Retract = unsafe extern "C" fn(*mut c_void) -> u32;

/// Builds the trees on the UI thread, giving them to `out`: the Semantic
/// Tree when `semantic` is 1, through `wheelhouse_ingress_automation_workspaces`,
/// `_selected` and `_terminal`, with terminals' screens only when `screens`
/// is 1 (a client asked); the Placement Tree while a client wants it,
/// through `_placement`. Returns 1, or 0 when they aren't available now.
pub type AutomationObserve = unsafe extern "C" fn(context: *mut c_void, out: *mut AutomationBuild, screens: u32, semantic: u32) -> u32;
/// The UI's input stamp: it moves whenever anything the Semantic Tree is
/// built from may have changed. Called once a frame while a stream is open
/// or a read waits, so it must not allocate.
pub type AutomationStamp = unsafe extern "C" fn(context: *mut c_void) -> u64;
#[cfg(any(unix, windows))]
pub use automation::Build as AutomationBuild;
#[cfg(not(any(unix, windows)))]
pub enum AutomationBuild {}
/// What one window's Semantic Tree is built from beyond the frame-wide
/// inputs: its config ID, its Core's `wheelhouse_core_identity` and
/// `wheelhouse_semantic_stamp` (when `has_core`), and the config ID of the
/// workspace it shows. The identity keeps a recreated Core's clock, which
/// starts again, from reaching the old one's stamp unseen.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AutomationWindowInputs {
    pub window: u64,
    pub has_core: u32,
    pub core_identity: u64,
    pub core: u64,
    pub shown: u64,
}

/// Everything the Semantic Tree is built from, as counters the UI keeps:
/// `config` moves with any change to its config tree (windows opened or
/// closed, Views' settings, the focused panel, the `automation` setting),
/// `arrangements` with any live arrangement set, `terminals` with any
/// terminal's session or size; and each window's own. The windows borrow
/// the caller's memory for the call.
#[repr(C)]
pub struct AutomationInputs {
    pub config: u64,
    pub arrangements: u64,
    pub terminals: u64,
    pub windows: *const AutomationWindowInputs,
    pub window_count: usize,
}

/// The `automation` setting: off serves none of the routes, nor does any
/// value but these.
pub const AUTOMATION_OFF: u32 = 0;
pub const AUTOMATION_OBSERVE: u32 = 1;
pub const AUTOMATION_FULL: u32 = 2;

/// The host's side of the Automation Endpoint, at a frame's end.
#[repr(C)]
pub struct AutomationHost {
    /// An `AUTOMATION_*` setting.
    pub mode: u32,
    pub observe: Option<AutomationObserve>,
    pub context: *mut c_void,
    /// Without one, the Semantic Tree is built every frame a client wants it.
    pub stamp: Option<AutomationStamp>,
    pub commands: Option<AutomationCommands>,
    pub invoke: Option<AutomationInvoke>,
    pub settle: Option<AutomationSettle>,
    pub apply: Option<AutomationApply>,
    pub capture: Option<AutomationCapture>,
}

/// Rows packed, top first, in `READBACK_*` order.
#[repr(C)]
pub struct Readback {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub data: *const u8,
    pub len: usize,
    /// Each a root: its parent is unread.
    pub blanked: *const PlacementNode,
    pub blanked_count: usize,
    pub covers: *const CaptureRect,
    pub cover_count: usize,
    pub overflowed: u32,
}
/// A rect in the walk's logical pixels.
#[repr(C)]
pub struct CaptureRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}
pub const READBACK_RGBA8: u32 = 1;
pub const READBACK_BGRA8: u32 = 2;
pub const CAPTURE_WINDOW: u32 = 1;
pub const CAPTURE_WORKSPACE: u32 = 2;
/// `out`'s bytes need last only until the host's next call.
pub type AutomationCapture = unsafe extern "C" fn(context: *mut c_void, out: *mut Readback) -> u32;
pub const CAPTURE_NOT_NOW: u32 = 0;
pub const CAPTURED: u32 = 1;
/// The crop in the walk's logical pixels, and the image's size.
#[repr(C)]
#[derive(Default)]
pub struct CaptureCrop {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub width: u32,
    pub height: u32,
}

/// Gives `out` every command table entry, through
/// `wheelhouse_ingress_automation_command`; called once.
pub type AutomationCommands = unsafe extern "C" fn(context: *mut c_void, out: *mut AutomationCommandTable);
#[cfg(any(unix, windows))]
pub use automation::commands::Table as AutomationCommandTable;
#[cfg(not(any(unix, windows)))]
pub enum AutomationCommandTable {}
/// Queues an invocation to run in the next frame: 0, or the HTTP status
/// that refuses it with why in `reason`, which need only last the call.
pub type AutomationInvoke = unsafe extern "C" fn(context: *mut c_void, invocation: *const Invocation, reason: *mut Text) -> u32;
/// After the frame an invocation ran in: 0 when it ran, or the HTTP status
/// of what refused it with why in `reason`, which need only last the call.
pub type AutomationSettle = unsafe extern "C" fn(context: *mut c_void, ticket: u64, reason: *mut Text) -> u32;

/// Applies an intent now: 0 with what it gave in `applied`, or the HTTP
/// status that refuses it (422 for the Core's refusal) with why in
/// `reason`, which need only last the call.
pub type AutomationApply =
    unsafe extern "C" fn(context: *mut c_void, intent: *const Intent, applied: *mut IntentApplied, reason: *mut Text) -> u32;

/// What applying an intent gave: its request, and the Workspace ID a
/// `new-workspace` made when `has_workspace`.
#[repr(C)]
#[derive(Default)]
pub struct IntentApplied {
    pub request: u64,
    pub has_workspace: u32,
    pub workspace: [u8; 16],
}

/// An intent, by its stable name, for its owner, with its fields: an
/// arrangement's panels by their ID as the Semantic Tree gives them (`to`
/// is `panel`), its tabs by View; a sidebar's row by its node key and its
/// entity by parts; a lifecycle intent's workspace by Workspace ID, and its
/// home's group and project, empty for none. Fields the intent doesn't read
/// are empty.
#[repr(C)]
pub struct Intent {
    pub ticket: u64,
    /// An `INTENT_*`.
    pub family: u32,
    pub name: Text,
    /// An `AUTOMATION_OWNER_*`, and the owner's ID.
    pub owner: u32,
    pub owner_id: [u8; 16],
    pub panel: Text,
    pub after_panel: Text,
    pub has_tab: u32,
    pub tab: View,
    pub has_after: u32,
    pub after: View,
    /// An `INTENT_DIR_*`.
    pub dir: u32,
    pub delta: f32,
    pub floor: f32,
    pub key: Text,
    pub entity_provider: Text,
    pub entity_kind: Text,
    pub entity_id: Text,
    /// A variable's name.
    pub variable: Text,
    pub has_value: u32,
    pub value: Text,
    pub workspace: [u8; 16],
    /// A new workspace's name; empty for the Core's default.
    pub workspace_name: Text,
    pub keep: u32,
    /// `set-workspace-home` onto `group` rather than with `project`.
    pub has_group: u32,
    pub group: Text,
    pub project: Text,
}
pub const INTENT_ARRANGEMENT: u32 = 1;
pub const INTENT_SIDEBAR: u32 = 2;
pub const INTENT_LIFECYCLE: u32 = 3;
pub const INTENT_DIR_NONE: u32 = 0;
pub const INTENT_DIR_LEFT: u32 = 1;
pub const INTENT_DIR_UP: u32 = 2;
pub const INTENT_DIR_RIGHT: u32 = 3;
pub const INTENT_DIR_DOWN: u32 = 4;

/// A command table entry (uishell_commands.h, shell_commands.h); Rust
/// decides which are listed and formats them.
#[repr(C)]
pub struct Command {
    pub name: Text,
    pub display_name: Text,
    pub description: Text,
    /// Comma-separated.
    pub tags: Text,
    /// Its context filter: `workspace`, `panel`, `view` or empty.
    pub context: Text,
    /// Its `UIShell_CmdFlags`.
    pub flags: u32,
    /// What its query slot takes, a `COMMAND_ARG_*`.
    pub arg: u32,
    pub required: u32,
}
pub const COMMAND_ARG_NONE: u32 = 0;
pub const COMMAND_ARG_FILE_PATH: u32 = 1;
pub const COMMAND_ARG_STRING: u32 = 2;
pub const COMMAND_ARG_CURSOR: u32 = 3;
pub const COMMAND_ARG_CFG: u32 = 4;
pub const COMMAND_ARG_ADDRESS: u32 = 5;
pub const COMMAND_ARG_COMMAND: u32 = 6;

/// What an invocation's target's Automation ID names: its owner (and the
/// owner's ID) in `view`, and for a panel its ID, or for a View its key, as
/// `view.key`.
#[repr(C)]
pub struct Target {
    /// A `TARGET_*`.
    pub kind: u32,
    pub view: View,
}
pub const TARGET_NONE: u32 = 0;
pub const TARGET_OWNER: u32 = 1;
pub const TARGET_PANEL: u32 = 2;
pub const TARGET_VIEW: u32 = 3;

/// A command to run, by name, on its target, with its argument.
#[repr(C)]
pub struct Invocation {
    pub ticket: u64,
    pub command: Text,
    pub target: Target,
    /// A `COMMAND_ARG_*`: the one given, or none.
    pub arg: u32,
    /// A file path, string, cfg's name or command's name.
    pub text: Text,
    pub line: u64,
    pub column: u64,
    pub address: u64,
}

#[cfg(any(unix, windows))]
mod transport {
    use super::*;
    use axum::{
        body::Bytes,
        extract::{DefaultBodyLimit, State},
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::{get, post},
        Router,
    };
    use std::{
        path::PathBuf,
        sync::{mpsc, Arc},
        thread,
        time::Duration,
    };
    use tokio::{
        select,
        sync::{oneshot, watch, Notify},
        time::sleep,
    };

    use crate::{
        address::sweep_before_listening,
        automation::{self, commands::Running, Automation, Generation},
    };

    pub enum Pending {
        /// One request's patches, applied in one drain so no frame shows part
        /// of them; `replace` retracts the provider's facts first.
        Patch {
            bodies: Vec<Bytes>,
            replace: bool,
            reply: oneshot::Sender<u32>,
        },
        Workdirs {
            reply: oneshot::Sender<Option<Arc<serde_json::Value>>>,
        },
    }
    pub struct Ingress {
        pub queue: mpsc::Receiver<Pending>,
        pub automation: Arc<Automation>,
        pub generation: Generation,
        pub running: Running,
        /// The observer's last tree was malformed; said once, not each frame.
        pub malformed: bool,
        /// Frames ended, the stamp of a host that gives none.
        pub frames: u64,
        /// Whether the UI has drained the queue yet.
        pub draining: watch::Sender<bool>,
        shutdown: Option<oneshot::Sender<()>>,
        thread: Option<thread::JoinHandle<()>>,
    }
    #[derive(Clone)]
    struct Shared {
        queue: mpsc::SyncSender<Pending>,
        wake: Wake,
        /// Told when a patch first arrives; see [`ticks`].
        published: Arc<Notify>,
        draining: watch::Receiver<bool>,
    }

    /// How long the UI, once it drains the queue, may take to answer.
    const ANSWER_WAIT: Duration = Duration::from_secs(5);

    impl Shared {
        /// The UI's answer, or none when it takes too long or has gone. The
        /// endpoint listens before the first window opens, however long that
        /// takes: a UI still starting is waited for, not late.
        async fn answer<T>(&mut self, response: oneshot::Receiver<T>) -> Option<T> {
            let late = async {
                if self.draining.wait_for(|draining| *draining).await.is_ok() {
                    sleep(ANSWER_WAIT).await;
                }
            };
            select! {
                biased;
                answer = response => answer.ok(),
                () = late => None,
            }
        }
    }

    // Request outcomes from the UI thread's drain.
    pub const APPLIED: u32 = 1;
    pub const REJECTED: u32 = 0;
    pub const UNAVAILABLE: u32 = 2;
    pub const UNSUPPORTED: u32 = 3;

    async fn patch(State(state): State<Shared>, headers: HeaderMap, body: Bytes) -> StatusCode {
        catalog(state, headers, body, false).await
    }

    async fn snapshot(State(state): State<Shared>, headers: HeaderMap, body: Bytes) -> StatusCode {
        catalog(state, headers, body, true).await
    }

    // A replacing snapshot carries the provider's whole catalog. Select its
    // larger bound before recording so capture and delivery enforce the same
    // limit; ordinary patches and the other routes retain their 1 MiB bound.
    async fn limit_body(mut request: axum::extract::Request, next: axum::middleware::Next) -> Response {
        let limit = if request.uri().path() == "/v1/metadata/snapshot" { 16 * 1024 * 1024 } else { 1024 * 1024 };
        DefaultBodyLimit::max(limit).apply(&mut request);
        next.run(request).await
    }

    // A metadata patch, or an array of them applied together. A snapshot is
    // an array that replaces everything the endpoint's provider published.
    async fn catalog(mut state: Shared, headers: HeaderMap, body: Bytes, replace: bool) -> StatusCode {
        if headers.get("content-type").and_then(|v| v.to_str().ok()).and_then(|v| v.split(';').next()).map(str::trim)
            != Some("application/json")
        {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return StatusCode::BAD_REQUEST;
        };
        let is_patch = |v: &serde_json::Value| v.get("type").and_then(|t| t.as_str()) == Some("metadata-patch");
        let patches = match value {
            serde_json::Value::Array(items) if items.iter().all(is_patch) => items,
            single if !replace && is_patch(&single) => vec![single],
            _ => return StatusCode::BAD_REQUEST,
        };
        // A single patch keeps its original bytes.
        let bodies = if patches.len() == 1 && !replace && body.first() == Some(&b'{') {
            vec![body]
        } else {
            patches.iter().map(|patch| Bytes::from(serde_json::to_vec(patch).expect("JSON value serializes"))).collect()
        };
        let (reply, response) = oneshot::channel();
        if state.queue.try_send(Pending::Patch { bodies, replace, reply }).is_err() {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        state.published.notify_one();
        (state.wake)();
        match state.answer(response).await {
            Some(APPLIED) => StatusCode::NO_CONTENT,
            Some(REJECTED) => StatusCode::UNPROCESSABLE_ENTITY,
            Some(UNSUPPORTED) => StatusCode::NOT_FOUND,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    async fn workdirs(State(mut state): State<Shared>) -> Response {
        let (reply, response) = oneshot::channel();
        if state.queue.try_send(Pending::Workdirs { reply }).is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        (state.wake)();
        match state.answer(response).await {
            Some(Some(value)) => ([("cache-control", "no-store"), ("content-type", "application/json")], value.to_string()).into_response(),
            _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }

    #[cfg(windows)]
    mod windows;

    /// Who is calling, as the kernel says. Stated, not verified (ADR 0014):
    /// no route admits or attributes by it.
    #[cfg(unix)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Peer {
        pub uid: u32,
        pub gid: u32,
        pub pid: Option<i32>,
    }
    #[cfg(unix)]
    pub type Caller = rigging_http_serve::Caller<Peer>;
    #[cfg(unix)]
    fn identify(peer: rigging_http_serve::PeerCredentials) -> Caller {
        Caller::Custom(Peer { uid: peer.uid, gid: peer.gid, pid: peer.pid })
    }
    /// The caller's PID; named pipes don't say it yet.
    #[cfg(unix)]
    pub fn caller_pid(extensions: &axum::http::Extensions) -> Option<i32> {
        extensions.get::<Caller>().and_then(|caller| if let Caller::Custom(peer) = caller { peer.pid } else { None })
    }
    #[cfg(windows)]
    pub fn caller_pid(_: &axum::http::Extensions) -> Option<i32> {
        None
    }
    const TICK: Duration = Duration::from_millis(250);

    /// Facts expire on the UI's ticks. Every instance listens, so an endpoint
    /// nobody has published to stays idle.
    async fn ticks(published: &Notify, wake: Wake) {
        published.notified().await;
        loop {
            sleep(TICK).await;
            wake();
        }
    }

    impl Ingress {
        pub fn start(path: PathBuf, wake: Wake, recording: Option<(PathBuf, u64, usize)>) -> Result<Self, String> {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            sweep_before_listening(&path);
            // Unix: a private parent, mode 0600, `<path>.lock` held while it
            // serves, live endpoints refused, stale ones reclaimed.
            #[cfg(unix)]
            let listener = runtime.block_on(rigging_http_serve::UnixServer::bind(&path, 0o600));
            #[cfg(windows)]
            let listener = runtime.block_on(async { windows::Listener::bind(&path) });
            let listener = listener.map_err(|e| e.to_string())?;
            // Reads and writes deliberately share one bounded admission queue:
            // a burst of either may make the other receive 503 and retry. This
            // preserves request ordering and bounds total pending UI work.
            let (queue, receiver) = mpsc::sync_channel(64);
            let automation = Arc::new(Automation::new(wake));
            let routes = automation::router(automation.clone());
            let (shutdown, stop) = oneshot::channel();
            let (draining, drained) = watch::channel(false);
            let thread = thread::Builder::new()
                .name("wheelhouse-ingress".into())
                .spawn(move || {
                    runtime.block_on(async move {
                        let published = Arc::new(Notify::new());
                        let mut app = Router::new()
                            .route("/v1/health", get(|| async { StatusCode::NO_CONTENT }))
                            .route("/v1/metadata/patch", post(patch))
                            .route("/v1/metadata/snapshot", post(snapshot))
                            .route("/v1/observed/workdirs", get(workdirs))
                            .with_state(Shared { queue, wake, published: published.clone(), draining: drained })
                            .merge(routes);
                        if let Some((path, bytes, files)) = recording {
                            let recorder = crate::recording::Recorder::start(path, bytes, files);
                            app = app.layer(axum::middleware::from_fn_with_state(recorder, crate::recording::capture));
                        }
                        let app = app.layer(axum::middleware::from_fn(limit_body));
                        // Stop drops, not drains: event streams don't end, and requests wait on the UI.
                        #[cfg(unix)]
                        let server = listener.serve(app, identify, std::future::pending());
                        #[cfg(windows)]
                        let server = axum::serve(listener, app);
                        tokio::select! { _ = server => {}, _ = stop => {}, _ = ticks(&published, wake) => {} }
                    });
                })
                .map_err(|e| e.to_string())?;
            Ok(Self {
                queue: receiver,
                automation,
                generation: Generation::default(),
                running: Running::default(),
                malformed: false,
                frames: 0,
                draining,
                shutdown: Some(shutdown),
                thread: Some(thread),
            })
        }
    }
    impl Drop for Ingress {
        fn drop(&mut self) {
            if let Some(stop) = self.shutdown.take() {
                let _ = stop.send(());
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[cfg(unix)]
        use crate::Seen;
        #[tokio::test]
        async fn a_patch_reaches_the_host_as_sent_before_http_acknowledgement() {
            extern "C" fn wake() {}
            let request: &'static [u8] = br#"{ "type":"metadata-patch", "source_id":"provider", "target":{"kind":"entity","value":{"kind":"vessel","id":"a"}}, "set":{"label":{"value":{"type":"text","value":"A"}}}, "unset":["removed"] }"#;
            let (queue, receiver) = mpsc::sync_channel(1);
            let host = thread::spawn(move || {
                let Pending::Patch { bodies, replace, reply } = receiver.recv().unwrap() else { panic!("expected patch") };
                assert!(!replace);
                assert_eq!(bodies, [Bytes::from_static(request)]);
                reply.send(1).unwrap();
            });
            let mut headers = HeaderMap::new();
            headers.insert("content-type", "application/json".parse().unwrap());
            let response = patch(
                State(Shared { queue, wake, published: Default::default(), draining: watch::channel(true).1 }),
                headers,
                Bytes::from_static(request),
            )
            .await;
            assert_eq!(response, StatusCode::NO_CONTENT);
            host.join().unwrap();
        }

        // The endpoint listens before the UI drains its queue: a patch that
        // comes then waits for it, and only a UI that drains can be late.
        #[tokio::test(start_paused = true)]
        async fn a_patch_waits_for_a_ui_that_is_starting_and_not_for_one_that_stalls() {
            use tokio::time::Instant;
            extern "C" fn wake() {}
            const STARTING: Duration = Duration::from_secs(3600);
            for (stalls, expected) in [(false, StatusCode::NO_CONTENT), (true, StatusCode::SERVICE_UNAVAILABLE)] {
                let (queue, receiver) = mpsc::sync_channel(1);
                let (draining, drained) = watch::channel(false);
                let shared = Shared { queue, wake, published: Default::default(), draining: drained };
                let headers = [("content-type".parse().unwrap(), "application/json".parse().unwrap())].into_iter().collect();
                let request = tokio::spawn(patch(State(shared), headers, Bytes::from_static(br#"{"type":"metadata-patch"}"#)));
                sleep(STARTING).await;
                assert!(!request.is_finished(), "a UI still starting was taken as late");
                draining.send_replace(true);
                let Ok(Pending::Patch { reply, .. }) = receiver.try_recv() else { panic!("expected a patch") };
                if !stalls {
                    reply.send(APPLIED).unwrap();
                }
                let drained = Instant::now();
                assert_eq!(request.await.unwrap(), expected);
                assert_eq!(drained.elapsed(), if stalls { ANSWER_WAIT } else { Duration::ZERO });
            }
        }

        // What a request's handler queues, with its HTTP status once the
        // host replies `outcome`.
        async fn queued(body: &'static [u8], replace: bool, outcome: u32) -> (Option<(Vec<Bytes>, bool)>, StatusCode) {
            extern "C" fn wake() {}
            let (queue, receiver) = mpsc::sync_channel(1);
            let host = thread::spawn(move || {
                let Ok(Pending::Patch { bodies, replace, reply }) = receiver.recv() else {
                    return None;
                };
                reply.send(outcome).unwrap();
                Some((bodies, replace))
            });
            let mut headers = HeaderMap::new();
            headers.insert("content-type", "application/json".parse().unwrap());
            let status = catalog(
                Shared { queue, wake, published: Default::default(), draining: watch::channel(true).1 },
                headers,
                Bytes::from_static(body),
                replace,
            )
            .await;
            (host.join().unwrap(), status)
        }
        #[tokio::test]
        async fn an_array_is_one_request_and_a_snapshot_must_be_one() {
            let a = r#"{"type":"metadata-patch","target":{"kind":"entity","value":{"kind":"vessel","id":"a"}},"set":{},"unset":[]}"#;
            let array = format!("[{a},{a}]");
            let array: &'static [u8] = Box::leak(array.into_bytes().into_boxed_slice());
            let (request, status) = queued(array, false, APPLIED).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            let (bodies, replace) = request.unwrap();
            assert_eq!((bodies.len(), replace), (2, false));
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bodies[1]).unwrap()["target"]["value"]["id"], "a");
            let (request, status) = queued(array, true, APPLIED).await;
            assert_eq!((status, request.map(|(b, r)| (b.len(), r))), (StatusCode::NO_CONTENT, Some((2, true))));
            // A snapshot of nothing retracts everything.
            let (request, status) = queued(b"[]", true, APPLIED).await;
            assert_eq!((status, request.map(|(b, _)| b.len())), (StatusCode::NO_CONTENT, Some(0)));
            assert_eq!(queued(array, true, UNSUPPORTED).await.1, StatusCode::NOT_FOUND);
            assert_eq!(queued(array, false, REJECTED).await.1, StatusCode::UNPROCESSABLE_ENTITY);
            // Every element must be a patch, and a snapshot must be an array.
            let mixed: &'static [u8] = Box::leak(format!("[{a},{{\"type\":\"other\"}}]").into_bytes().into_boxed_slice());
            assert_eq!(queued(mixed, false, APPLIED).await, (None, StatusCode::BAD_REQUEST));
            let single: &'static [u8] = Box::leak(a.as_bytes().to_vec().into_boxed_slice());
            assert_eq!(queued(single, true, APPLIED).await, (None, StatusCode::BAD_REQUEST));
        }
        #[test]
        fn a_request_applies_in_one_drain_and_a_snapshot_retracts_first() {
            #[derive(Default)]
            struct Calls(Vec<&'static str>, u32);
            unsafe extern "C" fn record_apply(context: *mut c_void, _: *const u8, _: usize) -> u32 {
                (*(context as *mut Calls)).0.push("apply");
                APPLIED
            }
            unsafe extern "C" fn record_retract(context: *mut c_void) -> u32 {
                let calls = &mut *(context as *mut Calls);
                calls.0.push("retract");
                calls.1
            }
            for (replace, retract, retracted, outcome, calls) in [
                (false, None, 0, APPLIED, &["apply", "apply"][..]),
                (true, Some(record_retract as Retract), 1, APPLIED, &["retract", "apply", "apply"][..]),
                (true, Some(record_retract as Retract), 0, UNSUPPORTED, &["retract"][..]),
                (true, Some(record_retract as Retract), UNAVAILABLE, UNAVAILABLE, &["retract", "apply", "apply"][..]),
                (true, None, 1, UNSUPPORTED, &[][..]),
            ] {
                let (queue, receiver) = mpsc::sync_channel(4);
                let mut server = ingress(receiver);
                let (reply, ack) = oneshot::channel();
                queue.send(Pending::Patch { bodies: vec![Bytes::new(), Bytes::new()], replace, reply }).unwrap();
                let mut host = Calls(Vec::new(), retracted);
                unsafe { wheelhouse_ingress_poll_observed(&mut server, record_apply, retract, None, &mut host as *mut _ as *mut c_void) };
                assert_eq!(ack.blocking_recv().unwrap(), outcome);
                assert_eq!(host.0, calls);
            }
        }
        // Every instance listens now, so one nobody publishes to must not
        // wake the UI; facts expire on the ticks once a producer has published.
        #[tokio::test(start_paused = true)]
        async fn the_ticks_begin_once_a_producer_publishes() {
            use std::sync::atomic::{AtomicU32, Ordering};
            static WAKES: AtomicU32 = AtomicU32::new(0);
            extern "C" fn wake() {
                WAKES.fetch_add(1, Ordering::SeqCst);
            }
            let published = Arc::new(Notify::new());
            let notified = published.clone();
            let ticking = tokio::spawn(async move { ticks(&notified, wake).await });
            sleep(Duration::from_secs(3600)).await;
            assert_eq!(WAKES.load(Ordering::SeqCst), 0, "an idle endpoint woke the UI");
            published.notify_one();
            sleep(TICK * 3 + TICK / 2).await;
            assert_eq!(WAKES.load(Ordering::SeqCst), 3);
            ticking.abort();
        }
        #[cfg(unix)]
        #[test]
        fn the_ui_is_woken_only_once_a_producer_publishes() {
            use std::{
                fs,
                io::Write,
                os::unix::{fs::DirBuilderExt, net::UnixStream},
            };
            static WAKES: Seen<u32> = Seen::new(0);
            extern "C" fn wake() {
                WAKES.publish(|wakes| *wakes += 1);
            }
            let dir = crate::socket_test_dir();
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let path = dir.join("socket");
            let server = Ingress::start(path.clone(), wake, None).unwrap();
            assert!(healthy(&path));
            assert_eq!(WAKES.get(), 0, "an endpoint nobody publishes to woke the UI");
            let mut stream = UnixStream::connect(&path).unwrap();
            let body = br#"{"type":"metadata-patch"}"#;
            write!(stream, "POST /v1/metadata/patch HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
            // Nothing polls, so the request waits; its wake and then the ticks follow.
            WAKES.until("ticks", |wakes| wakes >= 3);
            drop(stream);
            drop(server);
            fs::remove_dir_all(&dir).unwrap();
        }
        // The default address's directory is only created private: a shared
        // one, a link to one, or a file in its place is refused here.
        #[cfg(unix)]
        #[test]
        fn a_socket_is_refused_a_parent_that_isnt_private() {
            use std::os::unix::fs::{symlink, PermissionsExt};
            extern "C" fn wake() {}
            let root = crate::socket_test_dir();
            let shared = root.join("shared");
            std::fs::create_dir_all(&shared).unwrap();
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink(&shared, root.join("link")).unwrap();
            std::fs::write(root.join("file"), "").unwrap();
            for parent in ["shared", "link", "file"] {
                let refused = Ingress::start(root.join(parent).join("socket"), wake, None).err();
                assert!(refused.is_some_and(|why| why.contains("private")), "{parent}");
            }
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o700)).unwrap();
            drop(Ingress::start(shared.join("socket"), wake, None).unwrap());
            std::fs::remove_dir_all(&root).unwrap();
        }
        /// A socket path in a fresh private (0700) directory.
        #[cfg(unix)]
        fn private_socket() -> (PathBuf, PathBuf) {
            use std::os::unix::fs::DirBuilderExt;
            let dir = crate::socket_test_dir();
            std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let path = dir.join("socket");
            (dir, path)
        }
        /// Whether the endpoint at `path` answers its health check.
        #[cfg(unix)]
        fn healthy(path: &std::path::Path) -> bool {
            use std::io::{Read, Write};
            let mut stream = std::os::unix::net::UnixStream::connect(path).unwrap();
            stream.write_all(b"GET /v1/health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response.starts_with("HTTP/1.1 204")
        }
        // pm-connect.md: startup fails if a live endpoint already serves the
        // path, which keeps serving; clean shutdown removes its own socket.
        #[cfg(unix)]
        #[test]
        fn a_second_start_on_a_live_socket_fails() {
            let (dir, path) = private_socket();
            let first = Ingress::start(path.clone(), noop, None).unwrap();
            assert!(Ingress::start(path.clone(), noop, None).is_err());
            assert!(healthy(&path));
            drop(first);
            assert!(!path.exists(), "clean shutdown left the socket");
            // The listener's lock file stays, by design (rigging-http-serve).
            assert!(dir.join("socket.lock").exists());
            std::fs::remove_dir_all(&dir).unwrap();
        }
        // pm-connect.md: a socket nothing serves, as a killed process leaves
        // one, is reclaimed at startup rather than refused.
        #[cfg(unix)]
        #[test]
        fn a_stale_socket_is_reclaimed() {
            let (dir, path) = private_socket();
            // Its file stays, as a killed process leaves it. It never listens:
            // a child forked elsewhere in the suite holds it until its exec,
            // and would keep one that did live.
            let socket = tokio::net::UnixSocket::new_stream().unwrap();
            socket.bind(&path).unwrap();
            drop(socket);
            let refused = std::os::unix::net::UnixStream::connect(&path).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
            let server = Ingress::start(path.clone(), noop, None).unwrap();
            assert!(healthy(&path));
            drop(server);
            std::fs::remove_dir_all(&dir).unwrap();
        }
        // pm-connect.md: in its private (0700) directory the socket is mode 0600.
        #[cfg(unix)]
        #[test]
        fn the_socket_is_mode_0600() {
            use std::os::unix::fs::PermissionsExt;
            let (dir, path) = private_socket();
            let server = Ingress::start(path.clone(), noop, None).unwrap();
            assert_eq!(std::fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            drop(server);
            std::fs::remove_dir_all(&dir).unwrap();
        }
        // #601: routes see the caller's PID as the kernel gives it, and an
        // `--ingress_record` capture records it.
        #[cfg(unix)]
        #[test]
        fn a_route_sees_the_callers_pid_and_a_capture_records_it() {
            let (dir, path) = private_socket();
            let capture = dir.join("ingress.jsonl");
            let server = Ingress::start(path.clone(), noop, Some((capture.clone(), 1 << 20, 1))).unwrap();
            assert!(healthy(&path));
            drop(server); // and the recorder, which writes what it holds
            let line = std::fs::read_to_string(&capture).unwrap();
            let entry: serde_json::Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
            assert_eq!(entry["pid"], serde_json::json!(std::process::id()));
            std::fs::remove_dir_all(&dir).unwrap();
        }
        extern "C" fn noop() {}
        /// An ingress with no listener, drained by hand.
        fn ingress(queue: mpsc::Receiver<Pending>) -> Ingress {
            let automation = Arc::new(Automation::new(noop));
            Ingress {
                queue,
                automation,
                generation: Generation::default(),
                running: Running::default(),
                malformed: false,
                frames: 0,
                draining: watch::Sender::default(),
                shutdown: None,
                thread: None,
            }
        }
        #[derive(Default)]
        struct Host {
            reads: u32,
            generation: u64,
            fail: bool,
        }
        unsafe extern "C" fn apply(context: *mut c_void, _: *const u8, _: usize) -> u32 {
            (*(context as *mut Host)).generation += 1;
            1
        }
        unsafe extern "C" fn observe(context: *mut c_void, emit: Emit, output: *mut c_void) -> u32 {
            let host = &mut *(context as *mut Host);
            host.reads += 1;
            if host.fail {
                return 0;
            }
            let empty = || Text { data: std::ptr::null(), len: 0 };
            emit(
                output,
                &Workdir {
                    workspace_id: host.generation,
                    view_id: 9,
                    entity_kind: empty(),
                    entity_id: empty(),
                    live_cwd: empty(),
                    cwd: Text { data: b"/repo".as_ptr(), len: 5 },
                    view: View { owner: AUTOMATION_OWNER_NONE, id: [0; 16], key: empty(), previous: 0 },
                },
            );
            1
        }
        fn read(queue: &mpsc::SyncSender<Pending>) -> oneshot::Receiver<Option<Arc<serde_json::Value>>> {
            let (reply, response) = oneshot::channel();
            assert!(queue.send(Pending::Workdirs { reply }).is_ok());
            response
        }
        // An observer that gives part of the tree and then fails publishes
        // none of it.
        #[test]
        fn a_failed_automation_observer_publishes_nothing() {
            unsafe extern "C" fn observe(context: *mut c_void, out: *mut AutomationBuild, _: u32, _: u32) -> u32 {
                let json = br#"[{"id":"workspace/w","kind":"workspace","durable":true}]"#;
                wheelhouse_ingress_automation_workspaces(out, Text { data: json.as_ptr(), len: json.len() });
                *(context as *const u32)
            }
            let (_queue, receiver) = mpsc::sync_channel(1);
            let mut server = ingress(receiver);
            server.automation.streams.store(1, std::sync::atomic::Ordering::SeqCst);
            for (result, published) in [(0u32, false), (1, true)] {
                let host = AutomationHost {
                    mode: AUTOMATION_FULL,
                    observe: Some(observe),
                    context: &result as *const u32 as *mut c_void,
                    stamp: None,
                    commands: None,
                    invoke: None,
                    settle: None,
                    apply: None,
                    capture: None,
                };
                unsafe { wheelhouse_ingress_automation(&mut server, &host) };
                assert_eq!(server.automation.published.borrow().tree.is_some(), published);
            }
        }
        // A host's stamp decides whether its observer is asked for the
        // Semantic Tree: once built, not again until the stamp moves; and
        // with no stamp, every frame.
        #[test]
        fn the_observer_builds_the_semantic_tree_only_when_the_stamp_moves() {
            #[derive(Default)]
            struct Observed {
                stamp: u64,
                semantic: u32,
                asked: u32,
            }
            unsafe extern "C" fn observe(context: *mut c_void, out: *mut AutomationBuild, _: u32, semantic: u32) -> u32 {
                let observed = &mut *(context as *mut Observed);
                observed.asked += 1;
                observed.semantic += semantic;
                let json = br#"[{"id":"workspace/w","kind":"workspace","durable":true}]"#;
                if semantic == 1 {
                    wheelhouse_ingress_automation_workspaces(out, Text { data: json.as_ptr(), len: json.len() });
                }
                1
            }
            unsafe extern "C" fn stamp(context: *mut c_void) -> u64 {
                (*(context as *const Observed)).stamp
            }
            let (_queue, receiver) = mpsc::sync_channel(1);
            let mut server = ingress(receiver);
            server.automation.streams.store(1, SeqCst);
            let mut observed = Observed::default();
            let mut frame = |observed: &mut Observed, stamped: bool| {
                let host = AutomationHost {
                    mode: AUTOMATION_FULL,
                    observe: Some(observe),
                    context: observed as *mut Observed as *mut c_void,
                    stamp: stamped.then_some(stamp as AutomationStamp),
                    commands: None,
                    invoke: None,
                    settle: None,
                    apply: None,
                    capture: None,
                };
                unsafe { wheelhouse_ingress_automation(&mut server, &host) };
            };
            for _ in 0..5 {
                frame(&mut observed, true);
            }
            assert_eq!((observed.asked, observed.semantic), (1, 1));
            observed.stamp = 1;
            for _ in 0..5 {
                frame(&mut observed, true);
            }
            assert_eq!((observed.asked, observed.semantic), (2, 2));
            for _ in 0..3 {
                frame(&mut observed, false);
            }
            assert_eq!((observed.asked, observed.semantic), (5, 5));
        }
        #[test]
        fn failed_observation_is_shared_only_within_the_drain() {
            let (queue, receiver) = mpsc::sync_channel(64);
            let mut server = ingress(receiver);
            let mut host = Host { fail: true, ..Host::default() };
            let reads: Vec<_> = (0..4).map(|_| read(&queue)).collect();
            unsafe {
                wheelhouse_ingress_poll_observed(&mut server, apply, None, Some(observe), &mut host as *mut _ as *mut c_void);
            }
            assert_eq!(host.reads, 1);
            for response in reads {
                assert!(response.blocking_recv().unwrap().is_none());
            }
            host.fail = false;
            let response = read(&queue);
            unsafe {
                wheelhouse_ingress_poll_observed(&mut server, apply, None, Some(observe), &mut host as *mut _ as *mut c_void);
            }
            assert!(response.blocking_recv().unwrap().is_some());
            assert_eq!(host.reads, 2);
        }
        #[test]
        fn burst_reads_share_snapshot_but_patches_invalidate_it() {
            let (queue, receiver) = mpsc::sync_channel(64);
            let mut server = ingress(receiver);
            let mut host = Host::default();
            let mut reads = Vec::new();
            drop(read(&queue)); // Cancelled reads do not call the observer.
            for _ in 0..4 {
                reads.push(read(&queue));
            }
            let (reply, ack) = oneshot::channel();
            assert!(queue.send(Pending::Patch { bodies: vec![Bytes::new()], replace: false, reply }).is_ok());
            for _ in 0..4 {
                reads.push(read(&queue));
            }
            unsafe {
                wheelhouse_ingress_poll_observed(&mut server, apply, None, Some(observe), &mut host as *mut _ as *mut c_void);
            }
            assert_eq!(host.reads, 2);
            assert_eq!(ack.blocking_recv().unwrap(), 1);
            for (index, response) in reads.into_iter().enumerate() {
                let value = response.blocking_recv().unwrap().unwrap();
                assert_eq!(value["workdirs"][0]["workspace_id"], if index < 4 { 0 } else { 1 });
            }
            let response = read(&queue);
            unsafe {
                wheelhouse_ingress_poll_observed(&mut server, apply, None, Some(observe), &mut host as *mut _ as *mut c_void);
            }
            assert!(response.blocking_recv().unwrap().is_some());
            assert_eq!(host.reads, 3); // The cache never survives a UI drain.
        }
    }
}

#[cfg(any(unix, windows))]
pub use transport::Ingress;
#[cfg(not(any(unix, windows)))]
pub struct Ingress;

/// Start a local HTTP listener (Unix socket or Windows named pipe).
/// Error is NUL-terminated on failure.
///
/// # Safety
/// A null or empty path is rejected. Other input/output pointers must be valid
/// for their lengths; `error` may be null only when capacity is zero. `wake` must be safe
/// on a background thread and remain valid until stop returns.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_start(
    path: *const u8,
    len: usize,
    wake: Wake,
    error: *mut u8,
    capacity: usize,
) -> *mut Ingress {
    wheelhouse_ingress_start_recorded(path, len, wake, std::ptr::null(), 0, 0, 0, error, capacity)
}

/// Start with optional UTF-8 recording file and retention limits; NULL disables recording.
/// # Safety
/// Same requirements as start; recording_path must be valid for recording_len bytes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_start_recorded(
    path: *const u8,
    len: usize,
    wake: Wake,
    recording_path: *const u8,
    recording_len: usize,
    bytes: u64,
    files: usize,
    error: *mut u8,
    capacity: usize,
) -> *mut Ingress {
    #[cfg(any(unix, windows))]
    let result = if path.is_null() || len == 0 {
        Err("socket path must not be null or empty".into())
    } else {
        std::str::from_utf8(from_raw_parts(path, len)).map_err(|e| e.to_string()).and_then(|p| {
            let recording = if recording_path.is_null() {
                None
            } else {
                let path = std::str::from_utf8(from_raw_parts(recording_path, recording_len)).map_err(|e| e.to_string())?;
                Some((path.into(), bytes, files))
            };
            Ingress::start(p.into(), wake, recording)
        })
    };
    #[cfg(not(any(unix, windows)))]
    let result: Result<Ingress, String> = {
        let _ = (path, len, wake);
        Err("Local HTTP ingress is supported on Unix and Windows hosts".into())
    };
    boxed_or_error(result, error, capacity)
}

/// This instance's default Automation Endpoint address, `wheelhouse/<instance
/// UUID>` under the runtime directory (address.rs), NUL-terminated in
/// `address`. On Unix its private directory is made. Returns 1, or 0 with
/// why NUL-terminated in `address` (cut to fit).
///
/// # Safety
/// `address` must be writable for `capacity` bytes, or NULL with 0.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_default_address(address: *mut u8, capacity: usize) -> u32 {
    #[cfg(any(unix, windows))]
    let result = address::default_address().and_then(|path| path.into_os_string().into_string().map_err(|_| "address is not UTF-8".into()));
    #[cfg(not(any(unix, windows)))]
    let result: Result<String, String> = Err("Local HTTP ingress is supported on Unix and Windows hosts".into());
    let (ok, text) = match result {
        Ok(path) if path.len() < capacity => (1, path),
        Ok(_) => (0, "address buffer too small".to_owned()),
        Err(why) => (0, why),
    };
    copy_text(&text, address, capacity);
    ok
}

/// Writes `address` (empty: there is none) to the file at `path`, replacing
/// it whole (address.rs). Returns 1, or 0 with why NUL-terminated in `error`.
///
/// # Safety
/// Text pointers must be valid UTF-8 for their lengths (NULL only for length
/// zero); `error` writable for `capacity` bytes, or NULL with 0.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_write_address_file(path: Text, address: Text, error: *mut u8, capacity: usize) -> u32 {
    let text = |t: &Text| -> Result<&str, String> {
        if t.len == 0 {
            return Ok("");
        }
        std::str::from_utf8(from_raw_parts(t.data, t.len)).map_err(|e| e.to_string())
    };
    #[cfg(any(unix, windows))]
    let result = text(&path).and_then(|path| {
        if path.is_empty() {
            return Err("address file path must not be empty".to_owned());
        }
        address::write_address_file(path.as_ref(), text(&address)?)
    });
    #[cfg(not(any(unix, windows)))]
    let result: Result<(), String> = {
        let _ = (path, address, text);
        Err("Local HTTP ingress is supported on Unix and Windows hosts".into())
    };
    match result {
        Ok(()) => 1,
        Err(why) => {
            copy_text(&why, error, capacity);
            0
        }
    }
}

/// `text` NUL-terminated in `out`, cut at a character boundary to fit.
unsafe fn copy_text(text: &str, out: *mut u8, capacity: usize) {
    if out.is_null() || capacity == 0 {
        return;
    }
    let mut end = text.len().min(capacity - 1);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, end);
    *out.add(end) = 0;
}

/// The handle for `result`, or NULL with its message NUL-terminated in `error`.
unsafe fn boxed_or_error<T>(result: Result<T, String>, error: *mut u8, capacity: usize) -> *mut T {
    match result {
        Ok(value) => Box::into_raw(Box::new(value)),
        Err(message) => {
            if capacity > 0 {
                let n = message.len().min(capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error, n);
                *error.add(n) = 0;
            }
            std::ptr::null_mut()
        }
    }
}

#[cfg(any(unix, windows))]
pub use connector::Connector;
#[cfg(not(any(unix, windows)))]
pub struct Connector;

/// Start supervising a connector: `argv` (program first), in Wheelhouse's
/// environment changed by `env` entries ("NAME=value" sets NAME, "NAME"
/// removes it), its output appended to `log`. It restarts when it exits; see
/// connector.rs. `flags` is [`CONNECTOR_READY_LINE`] or 0.
///
/// # Safety
/// Text pointers must be valid UTF-8 for their lengths (NULL only for length
/// zero) and arrays valid for their counts; `error` as for start. `wake` must
/// be safe on a background thread and remain valid until stop returns.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_start(
    argv: *const Text,
    argc: usize,
    env: *const Text,
    env_count: usize,
    log: Text,
    flags: u32,
    wake: Wake,
    error: *mut u8,
    capacity: usize,
) -> *mut Connector {
    unsafe fn text(t: &Text) -> Result<String, String> {
        if t.len == 0 {
            return Ok(String::new());
        }
        std::str::from_utf8(from_raw_parts(t.data, t.len)).map(str::to_owned).map_err(|e| e.to_string())
    }
    unsafe fn list(items: *const Text, count: usize) -> Result<Vec<String>, String> {
        if count == 0 {
            return Ok(Vec::new());
        }
        from_raw_parts(items, count).iter().map(|t| text(t)).collect()
    }
    #[cfg(any(unix, windows))]
    let result = (|| {
        let argv = list(argv, argc)?;
        let env = list(env, env_count)?
            .into_iter()
            .map(|entry| match entry.split_once('=') {
                Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), Some(value.to_owned()))),
                None if !entry.is_empty() => Ok((entry, None)),
                _ => Err(format!("environment entry must be NAME=value or NAME: {entry}")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let log = text(&log)?;
        if log.is_empty() {
            return Err("connector log path must not be empty".to_owned());
        }
        Connector::start(connector::Spec { argv, env, log: log.into(), ready_line: flags & CONNECTOR_READY_LINE != 0 }, wake)
    })();
    #[cfg(not(any(unix, windows)))]
    let result: Result<Connector, String> = {
        let _ = (argv, argc, env, env_count, log, flags, wake, text, list);
        Err("Connectors are supported on Unix and Windows hosts".into())
    };
    boxed_or_error(result, error, capacity)
}

/// Whether the connector's command runs now, and (optional) how many times
/// it has started.
///
/// # Safety
/// `connector` must be NULL or a live handle; `starts` NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_running(connector: *const Connector, starts: *mut u64) -> u32 {
    #[cfg(any(unix, windows))]
    if let Some(connector) = connector.as_ref() {
        if !starts.is_null() {
            *starts = connector.starts();
        }
        return connector.running() as u32;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = connector;
    if !starts.is_null() {
        *starts = 0;
    }
    0
}

/// The first stdout line is the ready line; see connector.rs.
pub const CONNECTOR_READY_LINE: u32 = 1;

/// Where the connector is: 0 waiting (starting, or to restart), 1 running,
/// 2 ready, 3 failed. For ready its ready line, and for failed why, is copied
/// to `text` (NUL-terminated, cut at a character boundary to fit `capacity`)
/// and its full length stored in `len`; otherwise `len` is 0.
///
/// # Safety
/// `connector` must be NULL or a live handle; `text` writable for `capacity`
/// bytes (or NULL with 0); `len` NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_state(connector: *const Connector, text: *mut u8, capacity: usize, len: *mut usize) -> u32 {
    #[cfg(any(unix, windows))]
    let (code, detail) = match connector.as_ref().map(Connector::state) {
        None | Some(connector::State::Waiting) => (0, String::new()),
        Some(connector::State::Running) => (1, String::new()),
        Some(connector::State::Ready(line)) => (2, line),
        Some(connector::State::Failed(why)) => (3, why),
    };
    #[cfg(not(any(unix, windows)))]
    let (code, detail) = {
        let _ = connector;
        (0, String::new())
    };
    if !len.is_null() {
        *len = detail.len();
    }
    copy_text(&detail, text, capacity);
    code
}

/// Stop the connector and whatever it started, and release the handle.
///
/// # Safety
/// `connector` must be NULL or a live handle, never used again after this.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_stop(connector: *mut Connector) {
    if !connector.is_null() {
        drop(Box::from_raw(connector));
    }
}

/// End the connector's current run and start the next at once, without
/// waiting.
///
/// # Safety
/// `connector` must be NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_restart(connector: *const Connector) {
    #[cfg(any(unix, windows))]
    if let Some(connector) = connector.as_ref() {
        connector.restart();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = connector;
}

/// Ask the connector to stop without waiting, so that several stop at once;
/// stop then waits for it and releases the handle.
///
/// # Safety
/// `connector` must be NULL or a live handle, exclusively accessed by this call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_connector_stop_begin(connector: *mut Connector) {
    #[cfg(any(unix, windows))]
    if let Some(connector) = connector.as_mut() {
        connector.stop_begin();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = connector;
}

/// Have SIGTERM, SIGINT and SIGHUP ask to quit (see quit.rs): `wake` runs
/// on a background thread at the first, and `wheelhouse_quit_signalled`
/// reports it; a second ends the process. Returns 0 if they could not be
/// installed. Without such signals (Windows) it does nothing and returns 1.
#[no_mangle]
pub extern "C" fn wheelhouse_quit_signals_install(wake: Wake) -> u32 {
    #[cfg(unix)]
    return quit::install(wake).is_ok() as u32;
    #[cfg(not(unix))]
    {
        let _ = wake;
        1
    }
}

/// Whether a quit signal has arrived since the handlers were installed.
#[no_mangle]
pub extern "C" fn wheelhouse_quit_signalled() -> u32 {
    #[cfg(unix)]
    return quit::signalled() as u32;
    #[cfg(not(unix))]
    0
}

/// Drain queued patches on the UI thread.
///
/// # Safety
/// `server` must be NULL or a live handle, exclusively accessed by this call.
/// `apply` and its context must remain valid for the call. The callback may
/// borrow its byte slice only until it returns and must not unwind.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_poll(server: *mut Ingress, apply: Apply, retract: Option<Retract>, context: *mut c_void) {
    wheelhouse_ingress_poll_observed(server, apply, retract, None, context);
}

/// Drain patch and read requests on the UI thread. Each emitted record is
/// copied during the callback; no host pointer reaches the transport thread.
///
/// # Safety
/// Same handle/context requirements as poll. Observe must call emit synchronously
/// with valid buffers (NULL only for length zero; invalid UTF-8 yields 503), and must not unwind.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_poll_observed(
    server: *mut Ingress,
    apply: Apply,
    retract: Option<Retract>,
    observe: Option<Observe>,
    context: *mut c_void,
) {
    #[cfg(any(unix, windows))]
    if let Some(server) = server.as_mut() {
        if !*server.draining.borrow() {
            server.draining.send_replace(true);
        }
        struct Snapshot {
            values: Vec<serde_json::Value>,
            valid: bool,
        }
        unsafe extern "C" fn emit(context: *mut c_void, record: *const Workdir) {
            let snapshot = &mut *(context as *mut Snapshot);
            let r = &*record;
            let (Ok(cwd), Ok(live_cwd), Ok(kind), Ok(id)) = (text(&r.cwd), text(&r.live_cwd), text(&r.entity_kind), text(&r.entity_id))
            else {
                snapshot.valid = false;
                return;
            };
            if cwd.is_none() && live_cwd.is_none() {
                return;
            }
            snapshot.values.push(serde_json::json!({"workspace_id": r.workspace_id, "view_id": r.view_id, "view": r.view.automation_id(),
                "entity_kind": kind, "entity_id": id, "cwd": cwd, "live_cwd": live_cwd}));
        }
        // Coalesce adjacent reads within this UI drain. A patch invalidates the
        // snapshot so a later read still observes preceding host mutations.
        let mut cached = None;
        for _ in 0..64 {
            let Ok(pending) = server.queue.try_recv() else {
                break;
            };
            match pending {
                transport::Pending::Patch { bodies, replace, reply } => {
                    if !reply.is_closed() {
                        cached = None;
                        let _ = reply.send(apply_request(context, apply, retract, &bodies, replace));
                    }
                }
                transport::Pending::Workdirs { reply } => {
                    if !reply.is_closed() {
                        let value = cached.get_or_insert_with(|| {
                            let mut snapshot = Snapshot { values: Vec::new(), valid: true };
                            let ok = observe.is_some_and(|f| f(context, emit, &mut snapshot as *mut _ as *mut c_void) == 1);
                            (ok && snapshot.valid).then(|| std::sync::Arc::new(serde_json::json!({"workdirs": snapshot.values})))
                        });
                        let _ = reply.send(value.clone());
                    }
                }
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (server, apply, retract, observe, context);
}

/// At a frame's end, the host's `automation` setting, and while a client
/// wants it the Semantic Tree, which the host's observer gives (automation.rs).
///
/// # Safety
/// `server` must be NULL or a live handle, exclusively accessed by this
/// call; `host` NULL or valid for the call. The observer must give to `out`
/// synchronously, with valid records, and must not unwind.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation(server: *mut Ingress, host: *const AutomationHost) {
    #[cfg(any(unix, windows))]
    if let (Some(server), Some(host)) = (server.as_mut(), host.as_ref()) {
        if let (None, Some(commands)) = (server.automation.commands.get(), host.commands) {
            let mut table = AutomationCommandTable::default();
            commands(host.context, &mut table);
            if let Some(table) = table.into_commands() {
                let _ = server.automation.commands.set(table);
            } else {
                eprintln!("wheelhouse ingress: the command tables had malformed text or arguments; listing none");
                let _ = server.automation.commands.set(Vec::new());
            }
        }
        let malformed = &mut server.malformed;
        let settling = server.running.any();
        server.frames += 1;
        let frames = server.frames;
        let stamp = || match host.stamp {
            Some(stamp) => stamp(host.context),
            None => frames,
        };
        let built = automation::frame_end(&server.automation, &mut server.generation, host.mode, settling, stamp, |wanted, build| {
            let Some(observe) = host.observe else { return false };
            let ok = observe(host.context, build, u32::from(wanted.screens), u32::from(wanted.semantic)) == 1;
            if ok && !build.valid && !*malformed {
                eprintln!("wheelhouse ingress: the automation observer gave malformed JSON, text or placement; answering 503");
            }
            if ok {
                *malformed = !build.valid;
            }
            ok && build.valid
        });
        let generation = &server.generation;
        let placement = if built { generation.placement() } else { None };
        capture::frame_end(&server.automation, generation.generation, placement, || capture_from_host(host));
        let mode = server.automation.mode.load(SeqCst);
        server.running.frame_end(&server.automation, mode, server.generation.generation, &mut HostInvoker(host));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (server, host);
}

/// A host without a capture reads nothing back, so its images time out.
#[cfg(any(unix, windows))]
unsafe fn capture_from_host(host: &AutomationHost) -> Taken<'_> {
    let Some(take) = host.capture else { return Taken::NotNow };
    let mut out = Readback {
        width: 0,
        height: 0,
        format: 0,
        data: ptr::null(),
        len: 0,
        blanked: ptr::null(),
        blanked_count: 0,
        covers: ptr::null(),
        cover_count: 0,
        overflowed: 0,
    };
    if take(host.context, &mut out) != CAPTURED || out.data.is_null() {
        return Taken::NotNow;
    }
    let blanked = if out.blanked.is_null() { &[][..] } else { slice::from_raw_parts(out.blanked, out.blanked_count) };
    let covers = if out.covers.is_null() { &[][..] } else { slice::from_raw_parts(out.covers, out.cover_count) };
    Taken::Pixels(capture::Readback {
        width: out.width,
        height: out.height,
        format: out.format,
        data: slice::from_raw_parts(out.data, out.len),
        blanked: placement_nodes(blanked).into_iter().map(|node| node.id).collect(),
        covers: covers.iter().map(rounded_out).collect(),
        overflowed: out.overflowed != 0,
    })
}

/// `r` as every logical pixel it touches.
#[cfg(any(unix, windows))]
fn rounded_out(r: &CaptureRect) -> Bounds {
    let (x0, y0) = (r.x0.floor() as i64, r.y0.floor() as i64);
    let (x1, y1) = (r.x1.ceil() as i64, r.y1.ceil() as i64);
    Bounds { x: x0, y: y0, width: (x1 - x0).max(0), height: (y1 - y0).max(0) }
}

/// [`CAPTURE_WINDOW`] or [`CAPTURE_WORKSPACE`] with its ID in `id`, or 0.
/// Called each frame; allocates nothing while no image is wanted.
///
/// # Safety
/// `server` NULL or from `wheelhouse_ingress_start`; `id` NULL or
/// writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_capture_wanted(server: *const Ingress, id: *mut [u8; 16]) -> u32 {
    #[cfg(any(unix, windows))]
    if let (Some(server), Some(id)) = (server.as_ref(), id.as_mut()) {
        match capture::wanted(&server.automation) {
            Some(Route::Window(window)) => {
                *id = window;
                return CAPTURE_WINDOW;
            }
            Some(Route::Workspace(workspace)) => {
                *id = workspace;
                return CAPTURE_WORKSPACE;
            }
            None => {}
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (server, id);
    0
}

/// The wanted walk's records, as the placement takes them, and its device
/// pixels per logical pixel: 1 with what to render in `crop`, or 0 when the
/// request was answered instead.
///
/// # Safety
/// `server` NULL or from `wheelhouse_ingress_start`; `nodes` valid for
/// `count` records as for the placement; `crop` writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_capture_locate(
    server: *const Ingress,
    nodes: *const PlacementNode,
    count: usize,
    finest: f32,
    crop: *mut CaptureCrop,
) -> u32 {
    #[cfg(any(unix, windows))]
    if let (Some(server), Some(crop)) = (server.as_ref(), crop.as_mut()) {
        let records = if count == 0 || nodes.is_null() { &[][..] } else { slice::from_raw_parts(nodes, count) };
        let walk = placement_nodes(records);
        let finest = if finest > 0.0 { f64::from(finest) } else { 1.0 };
        if let Some((bounds, plan)) = capture::locate(&server.automation, walk, finest) {
            let edge = |v: i64| v as f32;
            *crop = CaptureCrop {
                x0: edge(bounds.x),
                y0: edge(bounds.y),
                x1: edge(bounds.x + bounds.width),
                y1: edge(bounds.y + bounds.height),
                width: plan.width,
                height: plan.height,
            };
            return 1;
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (server, nodes, count, finest, crop);
    0
}

/// The host's invoke and settle, as invocation needs them; a host without
/// them runs nothing.
#[cfg(any(unix, windows))]
struct HostInvoker<'a>(&'a AutomationHost);

#[cfg(any(unix, windows))]
impl Host for HostInvoker<'_> {
    fn invoke(&mut self, ticket: u64, invocation: &Planned) -> Result<(), Refusal> {
        let invoke = self.0.invoke.ok_or_else(|| unavailable("this endpoint runs no commands"))?;
        let record = invocation_record(ticket, invocation);
        let mut reason = Text { data: std::ptr::null(), len: 0 };
        // The record borrows `invocation`, which outlives the call; the host copies what it keeps.
        refusal(unsafe { invoke(self.0.context, &record, &mut reason) }, &reason)
    }

    fn settle(&mut self, ticket: u64) -> Result<(), Refusal> {
        let settle = self.0.settle.ok_or_else(|| unavailable("this endpoint runs no commands"))?;
        let mut reason = Text { data: std::ptr::null(), len: 0 };
        refusal(unsafe { settle(self.0.context, ticket, &mut reason) }, &reason)
    }

    fn apply(&mut self, ticket: u64, intent: &intents::Intent) -> Result<Applied, Refusal> {
        let apply = self.0.apply.ok_or_else(|| unavailable("this endpoint applies no intents"))?;
        let record = intent_record(ticket, intent);
        let (mut applied, mut reason) = (IntentApplied::default(), Text { data: std::ptr::null(), len: 0 });
        // The record borrows `intent`, which outlives the call.
        refusal(unsafe { apply(self.0.context, &record, &mut applied, &mut reason) }, &reason)?;
        let workspace = (applied.has_workspace != 0).then(|| WorkspaceId::from_bytes(applied.workspace));
        Ok(Applied { request: applied.request, workspace })
    }
}

/// `source` as the host reads it, borrowing its texts.
#[cfg(any(unix, windows))]
fn intent_record(ticket: u64, source: &intents::Intent) -> Intent {
    use intents::{Arrangement, Intent as Named, Lifecycle, Sidebar};
    let borrow = |s: &str| Text { data: s.as_ptr(), len: s.len() };
    let none = || View { owner: AUTOMATION_OWNER_NONE, id: [0; 16], key: borrow(""), previous: 0 };
    let view = |view: &ViewAddress| {
        let (owner, id) = owner_record(view.owner);
        View { owner, id, key: borrow(&view.key), previous: u32::from(view.previous) }
    };
    let (family, owner) = match source {
        Named::Arrangement { owner, .. } if owner.kind == OwnerKind::Sidebar => (INTENT_ARRANGEMENT, ViewOwner::Window(owner.id)),
        Named::Arrangement { owner, .. } => (INTENT_ARRANGEMENT, ViewOwner::Workspace(owner.id)),
        Named::Sidebar { owner, .. } => (INTENT_SIDEBAR, *owner),
        Named::Lifecycle { owner, .. } => (INTENT_LIFECYCLE, *owner),
    };
    let (owner, owner_id) = owner_record(owner);
    let mut record = Intent {
        ticket,
        family,
        name: borrow(source.name()),
        owner,
        owner_id,
        panel: borrow(""),
        after_panel: borrow(""),
        has_tab: 0,
        tab: none(),
        has_after: 0,
        after: none(),
        dir: INTENT_DIR_NONE,
        delta: 0.0,
        floor: 0.0,
        key: borrow(""),
        entity_provider: borrow(""),
        entity_kind: borrow(""),
        entity_id: borrow(""),
        variable: borrow(""),
        has_value: 0,
        value: borrow(""),
        workspace: [0; 16],
        workspace_name: borrow(""),
        keep: 0,
        has_group: 0,
        group: borrow(""),
        project: borrow(""),
    };
    let dir = |dir: Option<Dir>| match dir {
        None => INTENT_DIR_NONE,
        Some(Dir::Left) => INTENT_DIR_LEFT,
        Some(Dir::Up) => INTENT_DIR_UP,
        Some(Dir::Right) => INTENT_DIR_RIGHT,
        Some(Dir::Down) => INTENT_DIR_DOWN,
    };
    let (panel, after_panel, tab, after) = match source {
        Named::Arrangement { intent, .. } => match intent {
            Arrangement::SelectTab { panel, tab } => (Some(panel), None, tab.as_ref(), None),
            Arrangement::MoveTab { tab, to, after } => (Some(to), None, Some(tab), after.as_ref()),
            Arrangement::CloseTab { tab } => (None, None, Some(tab), None),
            Arrangement::DropTab { tab, to, dir: d, after } => {
                record.dir = dir(*d);
                (Some(to), None, Some(tab), after.as_ref())
            }
            Arrangement::SplitPanel { panel, dir: d } => {
                record.dir = dir(Some(*d));
                (Some(panel), None, None, None)
            }
            Arrangement::ClosePanel { panel } | Arrangement::EqualizePanel { panel } => (Some(panel), None, None, None),
            Arrangement::ReorderPanel { panel, after } => (Some(panel), after.as_ref(), None, None),
            Arrangement::ResizePanel { panel, delta, floor } => {
                (record.delta, record.floor) = (*delta, *floor);
                (Some(panel), None, None, None)
            }
        },
        Named::Sidebar { intent, .. } => {
            let entity = |record: &mut Intent, entity: &EntityRef| {
                (record.entity_provider, record.entity_kind, record.entity_id) =
                    (borrow(&entity.provider), borrow(&entity.kind), borrow(&entity.id));
            };
            match intent {
                Sidebar::CopySubjectUrl { entity: e } | Sidebar::Activate { entity: e } => entity(&mut record, e),
                Sidebar::ActivatePlacement { row } | Sidebar::TogglePlacement { row } => record.key = borrow(&row.key),
                Sidebar::SetVariable { row, name, value } => {
                    (record.key, record.variable) = (borrow(&row.key), borrow(name));
                    if let Some(value) = value {
                        (record.has_value, record.value) = (1, borrow(value));
                    }
                }
                Sidebar::ToggleDisplayVariable { name } => record.variable = borrow(name),
            }
            (None, None, None, None)
        }
        Named::Lifecycle { intent, .. } => {
            let some = |id: &Option<String>| borrow(id.as_deref().unwrap_or(""));
            match intent {
                Lifecycle::NewWorkspace { name, home } => {
                    (record.workspace_name, record.group, record.project) = (some(name), some(&home.group), some(&home.project));
                }
                Lifecycle::CloseWorkspace { workspace, keep } => (record.workspace, record.keep) = (workspace.to_bytes(), u32::from(*keep)),
                Lifecycle::SetWorkspaceHome { workspace, edit } => {
                    record.workspace = workspace.to_bytes();
                    match edit {
                        HomeEdit::Group(group) => (record.has_group, record.group) = (1, borrow(group)),
                        HomeEdit::Project(project) => record.project = some(project),
                    }
                }
                Lifecycle::RenameWorkspace { workspace, name: value } | Lifecycle::SetWorkspaceMood { workspace, mood: value } => {
                    record.workspace = workspace.to_bytes();
                    if let Some(value) = value {
                        (record.has_value, record.value) = (1, borrow(value));
                    }
                }
                Lifecycle::RemoveEnded { entity } => {
                    (record.entity_provider, record.entity_kind, record.entity_id) =
                        (borrow(&entity.provider), borrow(&entity.kind), borrow(&entity.id));
                }
            }
            (None, None, None, None)
        }
    };
    record.panel = borrow(panel.map_or("", String::as_str));
    record.after_panel = borrow(after_panel.map_or("", String::as_str));
    if let Some(tab) = tab {
        (record.has_tab, record.tab) = (1, view(tab));
    }
    if let Some(after) = after {
        (record.has_after, record.after) = (1, view(after));
    }
    record
}

#[cfg(any(unix, windows))]
fn owner_record(owner: ViewOwner) -> (u32, [u8; 16]) {
    match owner {
        ViewOwner::Workspace(id) => (AUTOMATION_OWNER_WORKSPACE, id.to_bytes()),
        ViewOwner::Window(id) => (AUTOMATION_OWNER_WINDOW, id.to_bytes()),
    }
}

#[cfg(any(unix, windows))]
fn unavailable(reason: &str) -> Refusal {
    Refusal(StatusCode::SERVICE_UNAVAILABLE, reason.into())
}

/// The host's answer: 0 is done; a status it can't name is a 500.
#[cfg(any(unix, windows))]
fn refusal(status: u32, reason: &Text) -> Result<(), Refusal> {
    if status == 0 {
        return Ok(());
    }
    let status =
        u16::try_from(status).ok().and_then(|status| StatusCode::from_u16(status).ok()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    // SAFETY: the host's reason is valid for its length until it returns.
    let reason = unsafe { text(reason) }.ok().flatten().unwrap_or_default().to_owned();
    Err(Refusal(status, reason))
}

/// `source` as the host reads it, borrowing its texts.
#[cfg(any(unix, windows))]
fn invocation_record(ticket: u64, source: &Planned) -> Invocation {
    let borrow = |s: &str| Text { data: s.as_ptr(), len: s.len() };
    let (kind, owner, key, previous) = match &source.target {
        None => (TARGET_NONE, None, "", false),
        Some(Named::Workspace(id)) => (TARGET_OWNER, Some(ViewOwner::Workspace(*id)), "", false),
        Some(Named::Window(id)) => (TARGET_OWNER, Some(ViewOwner::Window(*id)), "", false),
        Some(Named::Panel(panel)) => (TARGET_PANEL, Some(panel.owner), panel.id.as_str(), false),
        Some(Named::View(view)) => (TARGET_VIEW, Some(view.owner), view.key.as_str(), view.previous),
    };
    let (owner, id) = owner.map_or((AUTOMATION_OWNER_NONE, [0; 16]), owner_record);
    let mut record = Invocation {
        ticket,
        command: borrow(&source.command),
        target: Target { kind, view: View { owner, id, key: borrow(key), previous: u32::from(previous) } },
        arg: COMMAND_ARG_NONE,
        text: borrow(""),
        line: 0,
        column: 0,
        address: 0,
    };
    if let Some((kind, value)) = &source.arg {
        record.arg = match kind {
            ArgKind::FilePath => COMMAND_ARG_FILE_PATH,
            ArgKind::String => COMMAND_ARG_STRING,
            ArgKind::Cursor => COMMAND_ARG_CURSOR,
            ArgKind::Cfg => COMMAND_ARG_CFG,
            ArgKind::Address => COMMAND_ARG_ADDRESS,
            ArgKind::Command => COMMAND_ARG_COMMAND,
        };
        match value {
            ArgValue::Text(text) => record.text = borrow(text),
            ArgValue::Cursor { line, column } => (record.line, record.column) = (*line, *column),
            ArgValue::Address(address) => record.address = *address,
        }
    }
    record
}

/// Gives `out` one command table entry.
///
/// # Safety
/// `out` is the host's commands callback's; `command` valid, its texts for
/// their lengths.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_command(out: *mut AutomationCommandTable, command: *const Command) {
    #[cfg(any(unix, windows))]
    if let (Some(out), Some(c)) = (out.as_mut(), command.as_ref()) {
        let texts = (text(&c.name), text(&c.display_name), text(&c.description), text(&c.tags), text(&c.context));
        let (Ok(Some(name)), Ok(display_name), Ok(description), Ok(tags), Ok(context)) = texts else {
            return out.invalidate();
        };
        let kind = match c.arg {
            COMMAND_ARG_NONE => None,
            COMMAND_ARG_FILE_PATH => Some(ArgKind::FilePath),
            COMMAND_ARG_STRING => Some(ArgKind::String),
            COMMAND_ARG_CURSOR => Some(ArgKind::Cursor),
            COMMAND_ARG_CFG => Some(ArgKind::Cfg),
            COMMAND_ARG_ADDRESS => Some(ArgKind::Address),
            COMMAND_ARG_COMMAND => Some(ArgKind::Command),
            _ => return out.invalidate(),
        };
        let owned = |t: Option<&str>| t.unwrap_or_default().to_owned();
        out.push(commands::Command {
            name: name.to_owned(),
            display_name: owned(display_name),
            description: owned(description),
            tags: owned(tags),
            context: owned(context),
            flags: c.flags,
            arg: kind.map(|kind| Arg { kind, required: c.required != 0 }),
        });
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, command);
}

/// Gives `out` a View keys go to in its window.
///
/// # Safety
/// `out` is the observer's; `view` valid, its key for its length.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_focused(out: *mut AutomationBuild, view: *const View) {
    #[cfg(any(unix, windows))]
    if let (Some(out), Some(view)) = (out.as_mut(), view.as_ref()) {
        out.focused.extend(view.automation_id());
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, view);
}

/// Gives `out` a core's workspaces: a JSON array of workspace nodes
/// (wheelhouse_semantic_workspaces).
///
/// # Safety
/// `out` is the observer's; `json` valid for its length.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_workspaces(out: *mut AutomationBuild, json: Text) {
    #[cfg(any(unix, windows))]
    if let Some(out) = out.as_mut() {
        match text(&json).ok().flatten().map(serde_json::from_str::<Vec<wheelhouse_core::automation::Node>>) {
            Some(Ok(nodes)) => out.workspaces.extend(nodes),
            _ => out.valid = false,
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, json);
}

/// Gives `out` a workspace a window shows, by its Workspace ID.
///
/// # Safety
/// `out` is the observer's; `id` 16 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_selected(out: *mut AutomationBuild, id: *const [u8; 16]) {
    #[cfg(any(unix, windows))]
    if let (Some(out), Some(id)) = (out.as_mut(), id.as_ref()) {
        out.selected.push(wheelhouse_core::WorkspaceId::from_bytes(*id));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, id);
}

/// Gives `out` what the UI knows of a terminal View.
///
/// # Safety
/// `out` is the observer's; `terminal` valid, its texts and `screen` for
/// their lengths.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_terminal(out: *mut AutomationBuild, terminal: *const Terminal) {
    #[cfg(any(unix, windows))]
    if let (Some(out), Some(t)) = (out.as_mut(), terminal.as_ref()) {
        use wheelhouse_core::automation::{Cursor, Terminal};
        let screen = (!t.screen.is_null()).then(|| from_raw_parts(t.screen, t.screen_rows));
        let rows: Option<Result<Vec<String>, _>> =
            screen.map(|rows| rows.iter().map(|row| text(row).map(|row| row.unwrap_or_default().to_owned())).collect());
        let (Ok(session), Ok(rows)) = (text(&t.session), rows.transpose()) else {
            out.valid = false;
            return;
        };
        // A View no address names keeps its node, without what the UI knows.
        let Some(id) = t.view.automation_id() else {
            return;
        };
        let known = Terminal {
            session: session.map(str::to_owned),
            cols: (t.cols != 0).then_some(t.cols),
            rows: (t.rows != 0).then_some(t.rows),
            cursor: rows.is_some().then_some(Cursor { row: t.cursor_row, col: t.cursor_col, visible: t.cursor_visible != 0 }),
            text: rows,
            ..Terminal::default()
        };
        out.terminals.push((id, known));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, terminal);
}

/// Gives `out` a Slot's View's wait.
///
/// # Safety
/// `out` is the observer's; `wait` valid, its texts for their lengths.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_wait(out: *mut AutomationBuild, wait: *const Wait) {
    #[cfg(any(unix, windows))]
    if let (Some(out), Some(w)) = (out.as_mut(), wait.as_ref()) {
        use wheelhouse_core::automation::{Wait, WaitState};
        let state = match w.state {
            SLOT_WAIT_NONE => WaitState::None,
            SLOT_WAIT_UNAVAILABLE => WaitState::Unavailable,
            SLOT_WAIT_HELD => WaitState::Held,
            SLOT_WAIT_FAILED => WaitState::Failed,
            _ => {
                out.valid = false;
                return;
            }
        };
        let (Ok(title), Ok(detail)) = (text(&w.title), text(&w.detail)) else {
            out.valid = false;
            return;
        };
        let Some(id) = w.view.automation_id() else {
            return;
        };
        out.waits.push((id, Wait { state, title: title.map(str::to_owned), detail: detail.map(str::to_owned) }));
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, wait);
}

/// The input stamp of `inputs`, for an `AutomationStamp` to return: it
/// differs whenever any input does, but for a 64-bit hash's collisions.
/// Allocates nothing. 0 for NULL.
///
/// # Safety
/// `inputs` NULL or valid for the call, its windows for `window_count`
/// records.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_stamp(inputs: *const AutomationInputs) -> u64 {
    let Some(inputs) = inputs.as_ref() else { return 0 };
    let windows =
        if inputs.window_count == 0 || inputs.windows.is_null() { &[][..] } else { from_raw_parts(inputs.windows, inputs.window_count) };
    automation::stamp(inputs.config, inputs.arrangements, inputs.terminals, windows)
}

/// Whether a client wants the Placement Tree: a read waiting for it, or a
/// stream that asked for it. Only then does the UI annotate its boxes and
/// walk them.
///
/// # Safety
/// `server` is NULL or from `wheelhouse_ingress_start`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_placement_wanted(server: *const Ingress) -> u32 {
    #[cfg(any(unix, windows))]
    if let Some(server) = server.as_ref() {
        return u32::from(server.automation.placement.load(SeqCst) > 0);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = server;
    0
}

/// Whether a read waits for a frame. An idle window builds none on a bare
/// wake, so the UI asks for one while this holds; the frame that serves the
/// read must have built the windows.
///
/// # Safety
/// `server` is NULL or from `wheelhouse_ingress_start`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_read_pending(server: *const Ingress) -> u32 {
    #[cfg(any(unix, windows))]
    if let Some(server) = server.as_ref() {
        return u32::from(server.automation.read_pending());
    }
    #[cfg(not(any(unix, windows)))]
    let _ = server;
    0
}

/// Gives `out` one window's Placement Tree: the nodes its walk found,
/// parents first, and whether its camera is still (`settled` 1) or in a
/// flight. The records are copied; they need last only for the call. A
/// record that can't be read is left out, not the rest (Walks::push).
///
/// # Safety
/// `out` is the observer's; `nodes` valid for `count` records, their texts,
/// props and items for their lengths.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_automation_placement(
    out: *mut AutomationBuild,
    nodes: *const PlacementNode,
    count: usize,
    settled: u32,
) {
    #[cfg(any(unix, windows))]
    if let Some(out) = out.as_mut() {
        let records = if count == 0 || nodes.is_null() { &[][..] } else { from_raw_parts(nodes, count) };
        out.placement.push(records, settled != 0);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (out, nodes, count, settled);
}

/// `t`'s text: `None` when empty, an error when it isn't UTF-8.
unsafe fn text(t: &Text) -> Result<Option<&str>, std::str::Utf8Error> {
    if t.len == 0 || t.data.is_null() {
        return Ok(None);
    }
    std::str::from_utf8(from_raw_parts(t.data, t.len)).map(Some)
}

impl View {
    /// The View's Automation ID, mirroring its View Address; `None` for one
    /// the address can't name.
    #[cfg(any(unix, windows))]
    unsafe fn automation_id(&self) -> Option<String> {
        use wheelhouse_core::{
            automation::{ViewAddress, ViewOwner},
            WorkspaceId,
        };
        let id = WorkspaceId::from_bytes(self.id);
        let owner = match self.owner {
            AUTOMATION_OWNER_WORKSPACE => ViewOwner::Workspace(id),
            AUTOMATION_OWNER_WINDOW => ViewOwner::Window(id),
            _ => return None,
        };
        let key = text(&self.key).ok()??.to_owned();
        Some(ViewAddress { owner, key, previous: self.previous != 0 }.automation_id())
    }
}

/// One request's patches, between frames: a snapshot retracts the provider's
/// facts first (refused without a retract), then every patch is applied. Any
/// rejected patch rejects the request; one the host couldn't take yet makes
/// it unavailable.
#[cfg(any(unix, windows))]
unsafe fn apply_request(context: *mut c_void, apply: Apply, retract: Option<Retract>, bodies: &[axum::body::Bytes], replace: bool) -> u32 {
    use transport::{APPLIED, REJECTED, UNAVAILABLE, UNSUPPORTED};
    // A retract some window couldn't take still lets the patches reach the
    // others; the request is unavailable, so the producer resends it.
    let mut outcome = APPLIED;
    if replace {
        match retract.map(|retract| retract(context)) {
            Some(APPLIED) => {}
            Some(UNAVAILABLE) => outcome = UNAVAILABLE,
            _ => return UNSUPPORTED,
        }
    }
    for body in bodies {
        match apply(context, body.as_ptr(), body.len()) {
            REJECTED => outcome = REJECTED,
            APPLIED => {}
            _ if outcome == APPLIED => outcome = UNAVAILABLE,
            _ => {}
        }
    }
    outcome
}

#[cfg(all(test, any(unix, windows)))]
mod placement_tests;

/// Stop the worker and release the listener.
///
/// # Safety
/// `server` must be NULL or a live handle returned by start, with no concurrent
/// poll/stop calls. It must never be accessed again after this call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_ingress_stop(server: *mut Ingress) {
    if !server.is_null() {
        drop(Box::from_raw(server));
    }
}

/// Process-local monotonic milliseconds, shared by apply and expiry ticks.
#[no_mangle]
pub extern "C" fn wheelhouse_ingress_now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}
