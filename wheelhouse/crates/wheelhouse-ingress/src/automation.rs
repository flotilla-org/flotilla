//! The Automation Endpoint (docs/protocol/automation-endpoint.md). Its read
//! routes (#554, #564), `GET /v1/observed/semantic`, `/v1/observed/placement`,
//! `/v1/observed/self` and `/v1/observed/events`, are here: the UI thread
//! builds the Semantic and Placement Trees at a frame's end while a client
//! wants them, and publishes `(generation, trees)` on a watch channel;
//! handlers read and follow that. Images (`/v1/observed/image`, #882) are in
//! [`capture`], commands in [`commands`], and intents in [`intents`].
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use flotilla_cbor::{Framing, Limits};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use wheelhouse_core::{
    automation::{placement::nest_panels, Cursor, Kind, Node, State as Flag, Terminal, Wait},
    EntityRef, WorkspaceId,
};

use crate::{address::instance_uuid, AutomationWindowInputs, Wake, AUTOMATION_FULL, AUTOMATION_OFF};

pub mod capture;
pub mod commands;
pub mod image;
pub mod intents;

/// The schema every response carries.
pub const SCHEMA: u32 = 1;
/// The largest response or event; past it terminal text goes.
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
/// CBOR within [`MAX_RESPONSE`]. Panels nest, so deeper than the profile's
/// default; elements are bounded by the bytes.
pub const LIMITS: Limits = Limits { max_message: MAX_RESPONSE, max_depth: 512, max_elements: MAX_RESPONSE, max_byte_string: MAX_RESPONSE };
/// The event stream's frames in CBOR (ADR 0063).
pub const FRAMING: Framing = Framing::new(*b"WHEVENTS", LIMITS);
/// How long a read waits for the UI to build the tree.
const FRAME_WAIT: Duration = Duration::from_secs(5);
/// No frame has said yet.
pub const MODE_UNKNOWN: u32 = u32::MAX;
/// The most event streams open at once; more get 503.
pub const MAX_STREAMS: usize = 64;

/// What the read routes take.
#[derive(Debug, Default, Deserialize)]
pub struct Params {
    /// An Automation ID: only that node and what is under it.
    pub root: Option<String>,
    /// `terminal_text`: terminals' screens, where the setting allows;
    /// `placement`: the event stream's Placement Tree events.
    pub include: Option<String>,
    /// `self`'s Cleat session.
    pub session: Option<String>,
    /// The events' cursor to resume from.
    pub since: Option<String>,
}

impl Params {
    fn includes(&self, wanted: &str) -> bool {
        self.include.as_deref().is_some_and(|include| include.split(',').any(|item| item == wanted))
    }

    fn terminal_text(&self) -> bool {
        self.includes("terminal_text")
    }
}

/// Which of the two trees a read is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Semantic,
    Placement,
}

/// The Semantic or Placement Tree, as `semantic` or `placement` answers and
/// an event carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    pub schema: u32,
    pub generation: u64,
    pub nodes: Vec<Node>,
    /// Terminal text was dropped to keep within [`MAX_RESPONSE`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One line of the event stream; in CBOR, one frame, with `type` "event".
/// It borrows the tree it sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record<'a> {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    pub cursor: String,
    pub event: Event<'a>,
}

impl flotilla_cbor::Message for Record<'_> {
    const TYPES: &'static [&'static str] = &["event"];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event<'a> {
    /// The whole Semantic Tree: first, after every change, and for a cursor
    /// that can't be resumed.
    Snapshot { tree: Cow<'a, Tree> },
    /// The whole Placement Tree, for a stream that asked: as a snapshot is.
    Placement { tree: Cow<'a, Tree> },
}

/// `self`: the views showing a Cleat session.
#[derive(Serialize)]
struct Caller {
    schema: u32,
    generation: u64,
    session: String,
    views: Vec<CallerView>,
}

#[derive(Serialize)]
struct CallerView {
    id: String,
    workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<EntityRef>,
}

/// What the UI last published.
#[derive(Debug, Default)]
pub struct Published {
    /// The last read it built for ([`Automation::requested`]).
    pub served: u64,
    pub generation: u64,
    /// The Semantic Tree; `None` while automation is off.
    pub tree: Option<Arc<Vec<Node>>>,
    /// The Placement Tree: its windows. `None` while automation is off.
    pub placement: Option<Arc<Vec<Node>>>,
}

impl Published {
    fn nodes(&self, which: Which) -> Option<&Arc<Vec<Node>>> {
        match which {
            Which::Semantic => self.tree.as_ref(),
            Which::Placement => self.placement.as_ref(),
        }
    }
}

/// What the routes and the UI thread share.
pub struct Automation {
    wake: Wake,
    /// The `automation` setting, as the UI last said.
    pub mode: AtomicU32,
    /// Reads asking for a fresh build, numbered.
    pub requested: AtomicU64,
    /// Open event streams; while any is, every frame compares the tree.
    pub streams: AtomicUsize,
    /// Reads waiting that asked for terminal text; while none has, the UI
    /// gives no screens.
    pub screens: AtomicUsize,
    /// Streams that asked for terminal text: the UI gives screens only when
    /// the tree has changed.
    pub screen_streams: AtomicUsize,
    /// Reads waiting for the Placement Tree and streams that asked for it:
    /// while there are none, the UI neither annotates nor walks its boxes.
    pub placement: AtomicUsize,
    pub published: watch::Sender<Arc<Published>>,
    /// The command tables, as the UI gave them once.
    pub commands: OnceLock<Vec<commands::Command>>,
    /// Commands and intents waiting for a frame's end.
    pub queued: Mutex<Vec<commands::Queued>>,
    /// Images waiting for the UI thread, served first come first.
    pub captures: Mutex<VecDeque<capture::Waiting>>,
    /// How many wait: read each frame without the lock.
    pub capturing: AtomicUsize,
}

impl Automation {
    pub fn new(wake: Wake) -> Self {
        Automation {
            wake,
            mode: AtomicU32::new(MODE_UNKNOWN),
            requested: AtomicU64::new(0),
            streams: AtomicUsize::new(0),
            screens: AtomicUsize::new(0),
            screen_streams: AtomicUsize::new(0),
            placement: AtomicUsize::new(0),
            published: watch::channel(Arc::default()).0,
            commands: OnceLock::new(),
            queued: Mutex::new(Vec::new()),
            captures: Mutex::new(VecDeque::new()),
            capturing: AtomicUsize::new(0),
        }
    }

    /// The instance's UUID, so a cursor from another is never resumed.
    fn cursor(&self, generation: u64) -> String {
        format!("{}:{generation}", instance_uuid())
    }

    /// Whether a read waits for a frame: a tree read's ticket not yet
    /// served, or an image queued. An idle window builds no frame of its
    /// own accord, so the UI asks for one while this holds.
    pub fn read_pending(&self) -> bool {
        self.requested.load(SeqCst) > self.published.borrow().served || self.capturing.load(SeqCst) > 0
    }

    /// The trees as of the UI's next frame, with `screens` and the
    /// `placement` if asked: 404 while automation is off, 503 when no frame
    /// comes in time.
    async fn fresh(self: &Arc<Self>, screens: bool, placement: bool) -> Result<Arc<Published>, StatusCode> {
        if self.mode.load(SeqCst) == AUTOMATION_OFF {
            return Err(StatusCode::NOT_FOUND);
        }
        // Counted before the ticket, so the frame that serves it sees it.
        let _screens = screens.then(|| Held::new(self, |a| &a.screens));
        let _placement = placement.then(|| Held::new(self, |a| &a.placement));
        let mut published = self.published.subscribe();
        let ticket = self.requested.fetch_add(1, SeqCst) + 1;
        (self.wake)();
        let built = tokio::time::timeout(FRAME_WAIT, published.wait_for(|p| p.served >= ticket)).await;
        let built = built.ok().and_then(Result::ok).map(|p| p.clone()).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        built.tree.is_some().then_some(built).ok_or(StatusCode::NOT_FOUND)
    }
}

pub fn router(automation: Arc<Automation>) -> Router {
    Router::new()
        .route("/v1/observed/semantic", get(semantic))
        .route("/v1/observed/placement", get(placement))
        .route("/v1/observed/self", get(caller))
        .route("/v1/observed/events", get(events))
        .route("/v1/observed/image", get(capture::image))
        .route("/v1/commands", get(commands::commands))
        .route("/v1/commands/invoke", post(commands::invoke))
        .route("/v1/intents/apply", post(intents::apply))
        .with_state(automation)
}

fn cbor_wanted(headers: &HeaderMap) -> bool {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("");
    accept.split(',').any(|item| item.split(';').next().map(str::trim) == Some("application/cbor"))
}

fn content_type(cbor: bool) -> &'static str {
    if cbor {
        "application/cbor"
    } else {
        "application/json"
    }
}

fn reply(cbor: bool, body: Option<Vec<u8>>) -> Response {
    match body {
        Some(body) => ([(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, content_type(cbor))], body).into_response(),
        None => (StatusCode::INTERNAL_SERVER_ERROR, "the response exceeds 4 MiB").into_response(),
    }
}

async fn semantic(State(automation): State<Arc<Automation>>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    read(automation, params, headers, Which::Semantic).await
}

async fn placement(State(automation): State<Arc<Automation>>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    read(automation, params, headers, Which::Placement).await
}

async fn read(automation: Arc<Automation>, params: Params, headers: HeaderMap, which: Which) -> Response {
    let cbor = cbor_wanted(&headers);
    let published = match automation.fresh(params.terminal_text(), which == Which::Placement).await {
        Ok(published) => published,
        Err(status) => return status.into_response(),
    };
    match tree(&published, &params, which) {
        Some(tree) => reply(cbor, fit(Cow::Owned(tree), |tree| encode(tree, cbor))),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn caller(State(automation): State<Arc<Automation>>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    let cbor = cbor_wanted(&headers);
    let Some(session) = params.session.clone().filter(|session| !session.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "session is required").into_response();
    };
    // `self` gives no screens.
    let published = match automation.fresh(false, false).await {
        Ok(published) => published,
        Err(status) => return status.into_response(),
    };
    let all = published.tree.as_deref().map_or(&[][..], Vec::as_slice);
    let Some(views) = caller_views(all, &session, params.root.as_deref()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    reply(cbor, encode(&Caller { schema: SCHEMA, generation: published.generation, session, views }, cbor))
}

/// One of an [`Automation`]'s counts, held up while this lives.
struct Held(Arc<Automation>, fn(&Automation) -> &AtomicUsize);

impl Held {
    fn new(automation: &Arc<Automation>, count: fn(&Automation) -> &AtomicUsize) -> Held {
        count(automation).fetch_add(1, SeqCst);
        Held(automation.clone(), count)
    }

    /// Held, unless the count is already `max`.
    fn under(automation: &Arc<Automation>, count: fn(&Automation) -> &AtomicUsize, max: usize) -> Option<Held> {
        let before = count(automation).fetch_add(1, SeqCst);
        // Over the cap, dropping it takes the count back down.
        let held = Held(automation.clone(), count);
        (before < max).then_some(held)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        (self.1)(&self.0).fetch_sub(1, SeqCst);
    }
}

/// A snapshot first, unless `since` is current, then one after each change
/// (with a `root`, each change under it); with `include=placement`, a
/// placement event beside each, for the Placement Tree. The stream ends when
/// automation turns off or `root` goes from both trees. A first event over
/// [`MAX_RESPONSE`] is a 500; a later one breaks the stream off unfinished.
async fn events(State(automation): State<Arc<Automation>>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    let cbor = cbor_wanted(&headers);
    // The cap first, so a refused client never makes the UI build.
    let Some(stream) = Held::under(&automation, |a| &a.streams, MAX_STREAMS) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let screens = params.terminal_text().then(|| Held::new(&automation, |a| &a.screen_streams));
    let placement = params.includes("placement");
    // Held with the stream, so every frame walks while it is open.
    let screens = (screens, placement.then(|| Held::new(&automation, |a| &a.placement)));
    let published = match automation.fresh(params.terminal_text(), placement).await {
        Ok(published) => published,
        Err(status) => return status.into_response(),
    };
    let mut last = Sent::default();
    let first = match last.update(&automation, &published, &params, cbor) {
        Update::Gone => return StatusCode::NOT_FOUND.into_response(),
        Update::TooLarge => return reply(cbor, None),
        Update::Send(lines) => lines,
    };
    let first = (params.since.as_deref() != Some(&automation.cursor(published.generation))).then_some(first);
    let state = (stream, screens, automation.published.subscribe(), published.generation, last, params);
    let rest = futures_util::stream::unfold(state, move |(stream, screens, mut changes, mut sent, mut last, params)| async move {
        loop {
            let published = changes.borrow_and_update().clone();
            // Automation turned off.
            published.tree.as_ref()?;
            if sent != published.generation {
                sent = published.generation;
                let lines = match last.update(&stream.0, &published, &params, cbor) {
                    Update::Gone => return None,
                    // Too large: break off, unlike the clean end of turning off.
                    Update::TooLarge => Err(std::io::Error::other("the event exceeds 4 MiB")),
                    Update::Send(lines) if lines.is_empty() => continue,
                    Update::Send(lines) => Ok(lines),
                };
                return Some((lines, (stream, screens, changes, sent, last, params)));
            }
            changes.changed().await.ok()?;
        }
    });
    let lines = futures_util::stream::iter(first.filter(|lines| !lines.is_empty()).map(Ok)).chain(rest);
    let content_type = if cbor { "application/cbor" } else { "application/x-ndjson" };
    ([(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, content_type)], Body::from_stream(lines)).into_response()
}

/// What a stream last sent of each tree, to send only what changed.
#[derive(Default)]
struct Sent {
    semantic: Option<Vec<u8>>,
    placement: Option<Vec<u8>>,
}

enum Update {
    /// The events for what changed since the last, each a line or frame.
    Send(Vec<u8>),
    /// The `root` is in neither tree.
    Gone,
    TooLarge,
}

impl Sent {
    /// The events `published` makes for a stream that last sent `self`.
    fn update(&mut self, automation: &Automation, published: &Published, params: &Params, cbor: bool) -> Update {
        let wants_placement = params.includes("placement");
        let semantic = tree(published, params, Which::Semantic);
        let placement = wants_placement.then(|| tree(published, params, Which::Placement)).flatten();
        if semantic.is_none() && placement.is_none() {
            return Update::Gone;
        }
        let mut lines = Vec::new();
        for (tree, last, which) in [(semantic, &mut self.semantic, Which::Semantic), (placement, &mut self.placement, Which::Placement)] {
            let Some(tree) = tree else { continue };
            // Compared without the generation, which moves for either tree.
            let seen = serde_json::to_vec(&tree.nodes).ok();
            if seen.is_some() && *last == seen {
                continue;
            }
            *last = seen;
            match event(automation, &tree, which, cbor) {
                Some(line) => lines.extend(line),
                None => return Update::TooLarge,
            }
        }
        Update::Send(lines)
    }
}

/// `tree` as one event, a snapshot or a placement event as `which` it is,
/// a line of JSON or a CBOR frame; `None` past [`MAX_RESPONSE`].
fn event(automation: &Automation, tree: &Tree, which: Which, cbor: bool) -> Option<Vec<u8>> {
    let cursor = automation.cursor(tree.generation);
    fit(Cow::Borrowed(tree), |tree| {
        let event = match which {
            Which::Semantic => Event::Snapshot { tree: Cow::Borrowed(tree) },
            Which::Placement => Event::Placement { tree: Cow::Borrowed(tree) },
        };
        let record = Record { frame: None, cursor: cursor.clone(), event };
        if cbor {
            FRAMING.encode(&Record { frame: Some("event".into()), ..record }).ok()
        } else {
            // The newline counts toward the cap too.
            encode(&record, false).filter(|line| line.len() < MAX_RESPONSE).map(|mut line| {
                line.push(b'\n');
                line
            })
        }
    })
}

/// What `params` read of `published`'s `which` tree: `None` while
/// automation is off, or when no node has the `root` asked for.
pub fn tree(published: &Published, params: &Params, which: Which) -> Option<Tree> {
    let all = published.nodes(which)?;
    let mut nodes = match &params.root {
        Some(root) => vec![find(all, root)?.clone()],
        None => all.to_vec(),
    };
    if !params.terminal_text() {
        drop_terminal_text(&mut nodes);
    }
    Some(Tree { schema: SCHEMA, generation: published.generation, nodes, truncated: false })
}

/// The node with Automation ID `id`, at any depth.
pub fn find<'a>(nodes: &'a [Node], id: &str) -> Option<&'a Node> {
    // Recursive rather than Node::preorder, whose stack is a Vec: a capture
    // waiting on a flight looks its node up every frame.
    nodes.iter().find_map(|node| if node.id == id { Some(node) } else { find(&node.children, id) })
}

/// Remove every terminal's screen; whether there was any.
pub fn drop_terminal_text(nodes: &mut [Node]) -> bool {
    let mut dropped = false;
    for node in nodes {
        node.visit_mut(&mut |node| {
            if let Some(terminal) = &mut node.props.terminal {
                dropped |= terminal.text.take().is_some() | terminal.cursor.take().is_some();
            }
        });
    }
    dropped
}

/// `tree` encoded, without terminal text and marked truncated if it
/// doesn't fit otherwise; `None` if it still doesn't.
pub fn fit(mut tree: Cow<Tree>, encode: impl Fn(&Tree) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    encode(&tree).or_else(|| {
        let tree = tree.to_mut();
        drop_terminal_text(&mut tree.nodes);
        tree.truncated = true;
        encode(tree)
    })
}

/// `value` as JSON or CBOR, or `None` past [`MAX_RESPONSE`].
pub fn encode<T: Serialize>(value: &T, cbor: bool) -> Option<Vec<u8>> {
    if cbor {
        return flotilla_cbor::to_vec(value, &LIMITS).ok();
    }
    let body = serde_json::to_vec(value).ok()?;
    (body.len() <= MAX_RESPONSE).then_some(body)
}

/// The views that show `session`, with their workspace and its Workspace
/// Subject; with `root`, only those under it, still with their own
/// workspace. `None` when no node has `root`.
fn caller_views(workspaces: &[Node], session: &str, root: Option<&str>) -> Option<Vec<CallerView>> {
    let under: Option<HashSet<&str>> = match root {
        Some(root) => Some(find(workspaces, root)?.preorder().into_iter().map(|node| node.id.as_str()).collect()),
        None => None,
    };
    let mut views = Vec::new();
    for workspace in workspaces {
        for node in workspace.preorder() {
            if under.as_ref().is_some_and(|under| !under.contains(node.id.as_str())) {
                continue;
            }
            if node.props.terminal.as_ref().is_some_and(|terminal| terminal.session.as_deref() == Some(session)) {
                views.push(CallerView { id: node.id.clone(), workspace: workspace.id.clone(), subject: workspace.props.subject.clone() });
            }
        }
    }
    Some(views)
}

/// The trees as the UI gives them at a frame's end: each core's workspaces,
/// which workspaces windows show, which View has focus, what it knows of
/// terminals, and what each window drew where, as bytes
/// ([`placement::Walks`]). Kept across frames and cleared, so its
/// buffers are reused.
#[derive(Default)]
pub struct Build {
    pub workspaces: Vec<Node>,
    pub selected: Vec<WorkspaceId>,
    /// By the View's Automation ID.
    pub terminals: Vec<(String, Terminal)>,
    /// Slots' waits, by the View's Automation ID.
    pub waits: Vec<(String, Wait)>,
    /// The Automation IDs of the Views keys go to, one per window at most.
    pub focused: Vec<String>,
    pub placement: placement::Walks,
    pub valid: bool,
}

/// The terminals' screens, by the View's Automation ID, apart from the tree
/// until it has been compared.
pub struct Screens(HashMap<String, (Option<Vec<String>>, Option<Cursor>)>);

impl Build {
    /// Empty, keeping its buffers' room.
    pub fn clear(&mut self) {
        self.workspaces.clear();
        self.selected.clear();
        self.terminals.clear();
        self.waits.clear();
        self.focused.clear();
        self.placement.clear();
        self.valid = true;
    }

    /// The Semantic Tree, with what the UI knows merged into its nodes, all
    /// but the screens, which it gives apart.
    pub fn assemble(&mut self) -> (Vec<Node>, Screens) {
        let mut screens = HashMap::new();
        let terminals: HashMap<_, _> = self
            .terminals
            .drain(..)
            .map(|(id, mut known)| {
                screens.insert(id.clone(), (known.text.take(), known.cursor.take()));
                (id, known)
            })
            .collect();
        let mut waits: HashMap<_, _> = self.waits.drain(..).collect();
        let mut nodes = std::mem::take(&mut self.workspaces);
        for workspace in &mut nodes {
            if self.selected.iter().any(|id| workspace.id == format!("workspace/{id}")) {
                workspace.state.push(Flag::Selected);
            }
            workspace.visit_mut(&mut |node| {
                if self.focused.contains(&node.id) {
                    node.state.push(Flag::Focused);
                }
                if let Some(known) = terminals.get(&node.id) {
                    let terminal = node.props.terminal.get_or_insert_with(Terminal::default);
                    terminal.session = known.session.clone().or(terminal.session.take());
                    terminal.cols = known.cols;
                    terminal.rows = known.rows;
                }
                if node.kind == Kind::View {
                    node.props.wait = waits.remove(&node.id);
                }
            });
        }
        (nodes, Screens(screens))
    }
}

/// Each window's placement, a shown workspace's panels under the splits
/// its Semantic Tree node has.
fn nest_workspaces(windows: &mut [Node], semantic: &[Node]) {
    for window in windows {
        window.visit_mut(&mut |node| {
            if node.kind != Kind::Workspace {
                return;
            }
            if let Some(semantic) = semantic.iter().find(|semantic| semantic.id == node.id) {
                nest_panels(node, semantic);
            }
        });
    }
}

impl Screens {
    /// `nodes` with their terminals' screens; an Automation ID names one node.
    pub fn merge(mut self, mut nodes: Vec<Node>) -> Vec<Node> {
        for node in &mut nodes {
            node.visit_mut(&mut |node| {
                if let (Some(terminal), Some(screen)) = (&mut node.props.terminal, self.0.remove(&node.id)) {
                    (terminal.text, terminal.cursor) = screen;
                }
            });
        }
        nodes
    }
}

/// Hashed rather than summed so moves in two windows can't cancel; only a
/// 64-bit collision misses a change. Only ever compared within one process,
/// so DefaultHasher's unstable output across Rust releases doesn't matter;
/// `DefaultHasher::new` has fixed keys, which a `RandomState` would not.
pub fn stamp(config: u64, arrangements: u64, terminals: u64, windows: &[AutomationWindowInputs]) -> u64 {
    let mut hasher = DefaultHasher::new();
    (config, arrangements, terminals, windows).hash(&mut hasher);
    hasher.finish()
}

/// The Placement Tree isn't in here: the UI lays out every frame, so its
/// walk is its own change signal and is given whenever a client wants it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub screens: bool,
    pub semantic: bool,
}

/// Change detection: the generation moves when either tree, the Semantic
/// Tree compared before its screens are merged, differs from the last one
/// built. The Semantic Tree is built only when the UI's input stamp moved
/// since the last build, or a read waits. Its buffers are reused from frame
/// to frame.
#[derive(Default)]
pub struct Generation {
    pub generation: u64,
    semantic: Vec<u8>,
    last: Vec<u8>,
    stale: bool,
    /// The input stamp the last Semantic Tree was built at.
    stamp: Option<u64>,
    placement: placement::Frames,
    /// The last Placement Tree built, while a client wants it.
    tree: Option<Arc<Vec<Node>>>,
    build: Build,
}

impl Generation {
    /// The last Placement Tree built, while a client wants it.
    pub fn placement(&self) -> Option<&[Node]> {
        self.tree.as_deref().map(Vec::as_slice)
    }

    /// Forget the last trees, so the next ones are built and count as a
    /// change.
    pub fn forget(&mut self) {
        self.stale = true;
        self.stamp = None;
        self.placement.forget();
    }

    /// Compare the Semantic Tree with the last one; whether it changed.
    fn observe(&mut self, semantic: &[Node]) -> bool {
        self.semantic.clear();
        // Called from C, so no panics: a tree that won't serialise counts as
        // changed.
        let written = serde_json::to_writer(&mut self.semantic, semantic).is_ok();
        let changed = !written || self.stale || self.semantic != self.last;
        if changed {
            std::mem::swap(&mut self.semantic, &mut self.last);
            self.stale = !written;
        }
        changed
    }
}

/// The UI's side, at each frame's end: note the setting, and while a read
/// waits or a stream is open, have `build` fill the trees in (with screens,
/// if a waiting read asked), and publish them if a read waits or they
/// changed. `build` gives false when there is nothing to publish this frame.
/// The Semantic Tree is built only when `stamp`, which moves whenever any
/// input of it may have changed, differs from the last build's, or a read
/// waits; otherwise `build` is asked only for the Placement Tree, and not at
/// all while no client wants that. Nothing is allocated here on a frame
/// where nothing is wanted, or nothing changed and no read waits, beyond
/// what `build` does. Whether `build` gave this frame's trees: an image is
/// served only from a frame that built them.
pub fn frame_end(
    automation: &Automation,
    generation: &mut Generation,
    mode: u32,
    settling: bool,
    stamp: impl FnOnce() -> u64,
    mut build: impl FnMut(Wanted, &mut Build) -> bool,
) -> bool {
    let mode = if mode > AUTOMATION_FULL { AUTOMATION_OFF } else { mode };
    automation.mode.store(mode, SeqCst);
    let requested = automation.requested.load(SeqCst);
    let current = automation.published.borrow().clone();
    // An image waiting is a read: it is served from this frame's trees.
    let waiting = requested > current.served || settling || automation.capturing.load(SeqCst) > 0;
    // Before the stamp: with no client, a frame reads nothing of the UI.
    if !waiting && automation.streams.load(SeqCst) == 0 {
        return false;
    }
    let publish = |generation: &Generation, tree: Option<Arc<Vec<Node>>>, placement: Option<Arc<Vec<Node>>>| {
        let served = requested.max(current.served);
        automation.published.send_replace(Arc::new(Published { served, generation: generation.generation, tree, placement }));
    };
    if mode == AUTOMATION_OFF {
        // Turning off ends the streams.
        generation.forget();
        generation.tree = None;
        if waiting || current.tree.is_some() {
            publish(generation, None, None);
        }
        return false;
    }
    let stamp = stamp();
    let semantic = waiting || generation.stamp != Some(stamp) || current.tree.is_none();
    let wanted = automation.placement.load(SeqCst) > 0;
    if !wanted {
        generation.placement.clear();
        generation.tree = None;
        if !semantic {
            return false;
        }
    }
    let screens = semantic && automation.screens.load(SeqCst) > 0;
    let mut built = std::mem::take(&mut generation.build);
    built.clear();
    if !build(Wanted { screens, semantic }, &mut built) {
        generation.build = built;
        return false;
    }
    let assembled = semantic.then(|| built.assemble());
    let placement_changed = wanted && generation.placement.settle(built.placement.bytes());
    generation.build = built;
    let mut changed = placement_changed;
    if let Some((nodes, _)) = &assembled {
        generation.stamp = Some(stamp);
        changed |= generation.observe(nodes);
    }
    if changed {
        generation.generation += 1;
    }
    let shown = match &assembled {
        Some((nodes, _)) => nodes.as_slice(),
        None => current.tree.as_deref().map_or(&[][..], Vec::as_slice),
    };
    if wanted && (changed || generation.tree.is_none()) {
        generation.tree = generation.placement.decode().map(|mut windows| {
            nest_workspaces(&mut windows, shown);
            Arc::new(windows)
        });
    }
    if !(waiting || changed) {
        return true;
    }
    // Unbuilt, the Semantic Tree is the one last published, screens and
    // all, so a stream reading screens sees no change in it.
    let Some((nodes, mut screened)) = assembled else {
        publish(generation, current.tree.clone(), generation.tree.clone());
        return true;
    };
    // Streams that asked get screens with each change, not every frame: a
    // second build, reading every core again, but only on frames that
    // changed. If it fails, nothing is published, and the next frame tries
    // again. Its trees were compared already, so only its screens are kept.
    if changed && !screens && automation.screen_streams.load(SeqCst) > 0 {
        let mut again = Build::default();
        again.clear();
        if !build(Wanted { screens: true, semantic: true }, &mut again) {
            generation.forget();
            return false;
        }
        screened = again.assemble().1;
    }
    publish(generation, Some(Arc::new(screened.merge(nodes))), generation.tree.clone());
    true
}

#[cfg(test)]
mod allocation_tests;
pub mod placement;
#[cfg(test)]
mod tests;
