use super::*;
use hegel::generators as gs;
use hegel::TestCase;
use serde_json::{json, Value};
use wheelhouse_core::automation::{placement::strip_bounds, WaitState};

use super::placement::{Frames, Walks, PLACEMENT_PANEL, PLACEMENT_WINDOW};
#[cfg(unix)]
use crate::Seen;
use crate::{AutomationIdParts, AutomationWindowInputs, PlacementNode, Text, View, AUTOMATION_OWNER_WORKSPACE, PLACEMENT_ROOT};
#[cfg(unix)]
use std::sync::Mutex;

const A: &str = "workspace/00000000-0000-0000-0000-00000000000a";
const B: &str = "workspace/00000000-0000-0000-0000-00000000000b";

fn node(id: &str, kind: &str, children: Vec<Value>) -> Value {
    let mut node = json!({"id": id, "kind": kind, "durable": true});
    if !children.is_empty() {
        node["children"] = children.into();
    }
    node
}

fn terminal(id: &str, session: &str, text: &str) -> Value {
    let mut view = node(id, "view", vec![]);
    view["props"] =
        json!({"content": "terminal", "terminal": {"session": session, "text": [text], "cursor": {"row": 0, "col": 0, "visible": true}}});
    view
}

/// Two workspaces: one with a split of a terminal and a sessions View, the
/// other with a terminal showing the same session.
pub(super) fn nodes() -> Vec<Node> {
    let mut first = node(
        A,
        "workspace",
        vec![node(
            &format!("{A}/panel/1"),
            "panel",
            vec![
                node(&format!("{A}/panel/2"), "panel", vec![terminal(&format!("{A}/view/u:1"), "s1", "$ ls")]),
                node(&format!("{A}/panel/3"), "panel", vec![node(&format!("{A}/view/u:2"), "view", vec![])]),
            ],
        )],
    );
    first["props"] = json!({"subject": {"provider": "p", "kind": "vessel", "id": "v"}});
    serde_json::from_value(json!([first, node(B, "workspace", vec![terminal(&format!("{B}/view/u:1"), "s1", "$ top")])])).unwrap()
}

/// What the UI gives for `nodes`: their terminals' screens apart, and only
/// when `screens`.
pub(super) fn build(mut nodes: Vec<Node>, screens: bool) -> Build {
    let mut terminals = Vec::new();
    for node in &mut nodes {
        node.visit_mut(&mut |node| {
            if let Some(terminal) = &mut node.props.terminal {
                let (text, cursor) = (terminal.text.take(), terminal.cursor.take());
                if screens {
                    terminals.push((node.id.clone(), Terminal { session: terminal.session.clone(), text, cursor, ..Terminal::default() }));
                }
            }
        });
    }
    Build { workspaces: nodes, terminals, valid: true, ..Build::default() }
}

fn published(nodes: Vec<Node>) -> Published {
    Published { served: 1, generation: 3, tree: Some(Arc::new(nodes)), placement: None }
}

/// `query` as axum's `Query` reads it.
fn params(query: &str) -> Params {
    let uri: axum::http::Uri = format!("/?{query}").parse().unwrap();
    Query::<Params>::try_from_uri(&uri).unwrap().0
}

#[test]
fn root_returns_exactly_that_subtree() {
    let published = published(nodes());
    for wanted in nodes().iter().flat_map(Node::preorder) {
        let tree = tree(&published, &params(&format!("root={}&include=terminal_text", wanted.id)), Which::Semantic).unwrap();
        assert_eq!((tree.schema, tree.generation), (1, 3));
        assert_eq!(tree.nodes, std::slice::from_ref(wanted));
    }
    // Percent-encoded, as a client would send it.
    assert_eq!(tree(&published, &params("root=workspace%2F00000000-0000-0000-0000-00000000000b"), Which::Semantic).unwrap().nodes[0].id, B);
    assert_eq!(tree(&published, &params("root=workspace/none"), Which::Semantic), None);
    // Without a root, every workspace; while off, nothing.
    assert_eq!(tree(&published, &params(""), Which::Semantic).unwrap().nodes.len(), 2);
    assert_eq!(tree(&Published::default(), &params(""), Which::Semantic), None);
}

#[test]
fn terminal_text_only_when_asked() {
    let published = published(nodes());
    let text = |query| serde_json::to_string(&tree(&published, &params(query), Which::Semantic).unwrap()).unwrap();
    assert!(!text("").contains("$ ls") && !text("").contains("cursor"));
    assert!(text("include=terminal_text").contains("$ ls") && text("include=other,terminal_text").contains("cursor"));
}

#[test]
fn caller_context_lists_the_views_showing_a_session() {
    let nodes = nodes();
    let first = json!({"id": format!("{A}/view/u:1"), "workspace": A, "subject": {"provider": "p", "kind": "vessel", "id": "v"}});
    let views = |root: Option<&str>| serde_json::to_value(caller_views(&nodes, "s1", root)).unwrap();
    assert_eq!(views(None), json!([first, {"id": format!("{B}/view/u:1"), "workspace": B}]));
    // A root below a workspace keeps the views under it, each with its own
    // workspace and subject.
    assert_eq!(views(Some(&format!("{A}/panel/2"))), json!([first]));
    assert_eq!(views(Some(&format!("{A}/panel/3"))), json!([]));
    assert_eq!(caller_views(&nodes, "s1", Some("workspace/none")).map(|views| views.len()), None);
    // No view shows it: an empty list, not an error.
    assert_eq!(caller_views(&nodes, "other", None).map(|views| views.len()), Some(0));
}

#[test]
fn the_size_cap_drops_terminal_text_first() {
    let mut nodes = nodes();
    nodes[0].visit_mut(&mut |node| {
        if let Some(terminal) = &mut node.props.terminal {
            terminal.text = Some(vec!["x".repeat(4000)]);
        }
    });
    let tree = tree(&published(nodes), &params("include=terminal_text"), Which::Semantic).unwrap();
    let within = |limit: usize| move |tree: &Tree| encode(tree, false).filter(|body| body.len() <= limit);
    let whole: Value = serde_json::from_slice(&fit(Cow::Borrowed(&tree), within(MAX_RESPONSE)).unwrap()).unwrap();
    assert!(whole.to_string().contains("xxxx") && whole.get("truncated").is_none());
    // Over the cap: the text goes, the nodes stay.
    let capped: Value = serde_json::from_slice(&fit(Cow::Borrowed(&tree), within(3000)).unwrap()).unwrap();
    assert_eq!(capped["truncated"], true);
    assert!(!capped.to_string().contains("xxxx") && !capped.to_string().contains("cursor"));
    assert_eq!(capped["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(capped["nodes"][0]["children"][0]["children"][0]["children"][0]["props"]["terminal"]["session"], "s1");
    // Still over: none.
    assert_eq!(fit(Cow::Owned(tree), within(100)), None);
}

fn no_text() -> Text {
    Text { data: std::ptr::null(), len: 0 }
}

/// Window `n`'s walk, as the UI gives it: the window, 100 square, and
/// A's panel 2 at `x`; its camera `settled` or in a flight.
fn walk(n: u8, x: f32, settled: bool, out: &mut Walks) {
    let a = A.strip_prefix("workspace/").unwrap().parse::<WorkspaceId>().unwrap().to_bytes();
    let parts = |owner, id, number| AutomationIdParts {
        view: View { owner, id, key: no_text(), previous: 0 },
        number,
        row: no_text(),
        other: [0; 16],
    };
    let record = |kind, id, parent, x0: f32, x1: f32| PlacementNode {
        kind,
        id,
        name: no_text(),
        parent,
        x0,
        y0: 0.0,
        x1,
        y1: 10.0,
        state: 0,
        props: std::ptr::null(),
    };
    let records = [
        record(PLACEMENT_WINDOW, parts(0, [n; 16], 0), PLACEMENT_ROOT, 0.0, 100.0),
        record(PLACEMENT_PANEL, parts(AUTOMATION_OWNER_WORKSPACE, a, 2), 0, x, x + 10.0),
    ];
    // The records borrow nothing past the call.
    unsafe { out.push(&records, settled) };
}

/// The Placement Tree of still windows, each `(n, x)` as [`walk`] has it.
fn placed(windows: &[(u8, f32)]) -> Vec<Node> {
    let mut raw = Walks::default();
    for &(n, x) in windows {
        walk(n, x, true, &mut raw);
    }
    let mut frames = Frames::default();
    frames.settle(raw.bytes());
    frames.decode().unwrap()
}

fn window_id(n: u8) -> String {
    format!("window/{}", WorkspaceId::from_bytes([n; 16]))
}

/// One window of [`Inputs`]: what its Core's workspace is named and the
/// Core's stamp, the workspace it shows, its panels, its terminal's size and
/// whether its View is focused.
#[derive(Clone, Debug)]
struct ModelWindow {
    id: u8,
    identity: u64,
    core: u64,
    name: u8,
    shown: u8,
    panels: u8,
    cols: u8,
    focused: bool,
}

/// A model of what the UI builds the Semantic Tree from: the counters it
/// keeps (crate::AutomationInputs) and the state they count changes of.
#[derive(Clone, Debug, Default)]
struct Inputs {
    config: u64,
    arrangements: u64,
    terminals: u64,
    windows: Vec<ModelWindow>,
    next: u8,
    cores: u64,
}

impl Inputs {
    /// One edit, drawn: each changes the state and moves the counter the UI
    /// moves for it, as a Core's stamp moves for its own changes; or moves a
    /// counter alone, as the UI may.
    fn edit(&mut self, tc: &TestCase) {
        let edit = tc.draw(gs::integers::<u8>().max_value(8));
        let count = self.windows.len();
        if count == 0 || edit == 4 {
            self.next += 1;
            self.cores += 1;
            let (id, identity) = (self.next, self.cores);
            self.windows.push(ModelWindow { id, identity, core: 1, name: 0, shown: 0, panels: 1, cols: 80, focused: false });
            self.config += 1;
            return;
        }
        let w = &mut self.windows[tc.draw(gs::integers::<usize>().max_value(count - 1))];
        let value = tc.draw(gs::integers::<u8>().max_value(3));
        match edit {
            // Rename a workspace: the Core's.
            0 => {
                w.name = value;
                w.core += 1;
            }
            // Split a panel, or switch tabs: the live arrangement.
            1 => {
                w.panels = value + 1;
                self.arrangements += 1;
            }
            // Resize a terminal.
            2 => {
                w.cols = 80 + value;
                self.terminals += 1;
            }
            // Switch the shown workspace: the window's own.
            3 => w.shown = value,
            // Focus moves: the config's.
            5 => {
                w.focused = !w.focused;
                self.config += 1;
            }
            6 => {
                self.windows.remove(tc.draw(gs::integers::<usize>().max_value(count - 1)));
                self.config += 1;
            }
            // A counter moves with nothing changed.
            7 => match value {
                0 => self.config += 1,
                1 => self.arrangements += 1,
                2 => self.terminals += 1,
                _ => w.core += 1,
            },
            // The window's Core made again: its clock starts again, so it
            // may reach the stamp the last one had with another name.
            _ => {
                self.cores += 1;
                w.identity = self.cores;
                w.core = 1;
                w.name = value;
            }
        }
    }

    fn stamp(&self) -> u64 {
        let windows: Vec<_> = self
            .windows
            .iter()
            .map(|w| AutomationWindowInputs {
                window: u64::from(w.id),
                has_core: 1,
                core_identity: w.identity,
                core: w.core,
                shown: u64::from(w.shown),
            })
            .collect();
        stamp(self.config, self.arrangements, self.terminals, &windows)
    }

    /// The Semantic Tree these inputs build.
    fn tree(&self) -> Vec<Node> {
        let nodes: Vec<Value> = self
            .windows
            .iter()
            .map(|w| {
                let id = format!("workspace/00000000-0000-0000-0000-0000000000{:02x}", w.id);
                let mut workspace = node(&id, "workspace", vec![]);
                workspace["name"] = format!("W{}", w.name).into();
                workspace["props"] = json!({"workspace": format!("shown {}", w.shown)});
                let mut view = terminal(&format!("{id}/view/u:1"), "s", "");
                view["props"]["terminal"] = json!({"cols": w.cols});
                if w.focused {
                    view["state"] = json!(["focused"]);
                }
                let panels = (0..w.panels).map(|p| node(&format!("{id}/panel/{p}"), "panel", vec![view.clone()])).collect();
                workspace["children"] = Value::Array(panels);
                workspace
            })
            .collect();
        serde_json::from_value(Value::Array(nodes)).unwrap()
    }
}

/// `published`'s Semantic Tree, as a stream reading no screens sees it.
fn shown(published: &Published) -> Option<Vec<Node>> {
    tree(published, &params(""), Which::Semantic).map(|tree| tree.nodes)
}

// The stamp never misses a change the tree shows. A stream is open while
// random edits are made to the inputs (Inputs::edit), several or none a
// frame, and a frame is ended with the input stamp: it builds the Semantic
// Tree only when the stamp moved, and publishes just what a frame that
// builds the tree every frame does, at the same generation. That moves
// exactly when either tree differs from the last frame's: placement shapes
// are drawn too, and whether a client wants the Placement Tree, whose
// clients going and coming back is no change to the trees anyone still
// there is shown.
#[hegel::test(test_cases = 300)]
fn a_frame_whose_stamp_is_unchanged_builds_no_tree_and_misses_no_change(tc: TestCase) {
    extern "C" fn wake() {}
    let (stamped, every) = (Automation::new(wake), Automation::new(wake));
    stamped.streams.store(1, SeqCst);
    every.streams.store(1, SeqCst);
    let placements: [&[(u8, f32)]; 4] = [&[(1, 0.0)], &[(1, 5.0)], &[(1, 0.0), (2, 0.0)], &[]];
    let (mut generation, mut reference) = (Generation::default(), Generation::default());
    let mut inputs = Inputs::default();
    let (mut last_stamp, mut last_tree, mut last_placement) = (None, None, None);
    for frame in 0..tc.draw(gs::integers::<u64>().max_value(16)) {
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(2)) {
            inputs.edit(&tc);
        }
        let placement = tc.draw(gs::integers::<usize>().max_value(3));
        let wanted = tc.draw(gs::booleans());
        stamped.placement.store(usize::from(wanted), SeqCst);
        every.placement.store(usize::from(wanted), SeqCst);
        let give = |asked: Wanted, out: &mut Build| {
            if asked.semantic {
                *out = build(inputs.tree(), false);
            }
            for &(n, x) in placements[placement] {
                walk(n, x, true, &mut out.placement);
            }
            true
        };
        let stamp = inputs.stamp();
        let before = generation.generation;
        let mut built = false;
        frame_end(
            &stamped,
            &mut generation,
            AUTOMATION_FULL,
            false,
            || stamp,
            |asked, out| {
                built |= asked.semantic;
                give(asked, out)
            },
        );
        frame_end(&every, &mut reference, AUTOMATION_FULL, false, || frame, give);
        assert_eq!(built, last_stamp != Some(stamp), "built at an unchanged stamp, or not at a moved one");
        let (published, expected) = (stamped.published.borrow().clone(), every.published.borrow().clone());
        assert_eq!(shown(&published), shown(&expected), "the stamp missed a change");
        assert_eq!(published.placement, expected.placement);
        assert_eq!(published.generation, expected.generation);
        let tree = inputs.tree();
        let placement_changed = wanted && last_placement.is_some_and(|last| last != placement);
        let changed = last_tree.as_ref() != Some(&tree) || placement_changed;
        assert_eq!(generation.generation, before + u64::from(changed));
        (last_stamp, last_tree, last_placement) = (Some(stamp), Some(tree), wanted.then_some(placement));
    }
}

// Each View carries the wait the UI gave for it, and nothing else does: a
// wait given for a panel is dropped. A change of a wait's state or words
// moves the generation; the same waits again don't.
#[hegel::test(test_cases = 200)]
fn a_views_wait_joins_it_and_moves_the_generation_when_it_changes(tc: TestCase) {
    extern "C" fn wake() {}
    let automation = Automation::new(wake);
    automation.streams.store(1, SeqCst);
    let ids = [format!("{A}/view/u:1"), format!("{A}/view/u:2"), format!("{B}/view/u:1"), format!("{A}/panel/1")];
    let states = [WaitState::None, WaitState::Unavailable, WaitState::Held, WaitState::Failed];
    let mut generation = Generation::default();
    let mut last = None;
    for frame in 0..tc.draw(gs::integers::<usize>().max_value(10)) {
        let waits: Vec<Option<Wait>> = ids
            .iter()
            .map(|_| {
                let state = tc.draw(gs::integers::<usize>().max_value(states.len()));
                let words = tc.draw(gs::booleans());
                states.get(state).map(|&state| Wait {
                    state,
                    title: words.then(|| "title".to_owned()),
                    detail: words.then(|| "detail".to_owned()),
                })
            })
            .collect();
        let before = generation.generation;
        // A changed wait moves the UI's input stamp (#922).
        frame_end(
            &automation,
            &mut generation,
            AUTOMATION_FULL,
            false,
            || frame as u64 + 1,
            |_, out| {
                *out = build(nodes(), false);
                out.waits.extend(ids.iter().zip(&waits).filter_map(|(id, wait)| Some((id.clone(), wait.clone()?))));
                true
            },
        );
        let tree = automation.published.borrow().tree.clone().unwrap();
        let shown: Vec<_> = ids
            .iter()
            .map(|id| tree.iter().flat_map(Node::preorder).find(|node| &node.id == id).and_then(|node| node.props.wait.clone()))
            .collect();
        let mut expected = waits;
        expected[3] = None;
        assert_eq!(shown, expected);
        assert_eq!(generation.generation, before + u64::from(last.as_ref() != Some(&expected)));
        last = Some(expected);
    }
}

// A wait whose View no address names is left out; a state the endpoint
// doesn't know, or words that aren't UTF-8, fail the build.
#[test]
fn a_wait_it_cant_read_fails_the_build() {
    let wait = |owner, state, title: &[u8]| crate::Wait {
        view: crate::View { owner, id: [1; 16], key: crate::Text { data: b"u:1".as_ptr(), len: 3 }, previous: 0 },
        state,
        title: crate::Text { data: title.as_ptr(), len: title.len() },
        detail: no_text(),
    };
    let mut build = Build { valid: true, ..Build::default() };
    unsafe { crate::wheelhouse_ingress_automation_wait(&mut build, &wait(crate::AUTOMATION_OWNER_NONE, crate::SLOT_WAIT_HELD, b"t")) };
    assert!(build.valid && build.waits.is_empty());
    unsafe { crate::wheelhouse_ingress_automation_wait(&mut build, &wait(AUTOMATION_OWNER_WORKSPACE, crate::SLOT_WAIT_HELD, b"t")) };
    assert!(build.valid);
    assert_eq!(build.waits[0].1, Wait { state: WaitState::Held, title: Some("t".into()), detail: None });
    unsafe { crate::wheelhouse_ingress_automation_wait(&mut build, &wait(AUTOMATION_OWNER_WORKSPACE, 9, b"t")) };
    assert!(!build.valid);
    let mut build = Build { valid: true, ..Build::default() };
    unsafe { crate::wheelhouse_ingress_automation_wait(&mut build, &wait(AUTOMATION_OWNER_WORKSPACE, crate::SLOT_WAIT_NONE, b"\xff")) };
    assert!(!build.valid);
}

// During a camera flight a window's placement stays as it was when the
// camera was last still, so its bounds don't move; one never seen still
// has no bounds. Once the camera settles, the window is as walked. Each
// frame draws whether the camera is still and where the panel is.
#[hegel::test(test_cases = 200)]
fn a_window_in_flight_keeps_its_settled_placement(tc: TestCase) {
    let mut frames = Frames::default();
    let mut still: Option<f32> = None;
    let mut raw = Walks::default();
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(10)) {
        let x = f32::from(tc.draw(gs::integers::<u8>().max_value(3)));
        let settled = tc.draw(gs::booleans());
        raw.clear();
        walk(1, x, settled, &mut raw);
        frames.settle(raw.bytes());
        let expected = match (settled, still) {
            (true, _) => placed(&[(1, x)]),
            (false, Some(kept)) => placed(&[(1, kept)]),
            (false, None) => {
                let mut bare = placed(&[(1, x)]);
                bare.iter_mut().for_each(strip_bounds);
                bare
            }
        };
        assert_eq!(frames.decode().unwrap(), expected);
        if settled {
            still = Some(x);
        }
    }
}

/// The frames a test's UI has ended, each published with the streams open at
/// its end.
#[cfg(unix)]
#[derive(Default)]
pub(crate) struct Ended(Seen<(u64, usize)>);

#[cfg(unix)]
impl Ended {
    pub fn publish(&self, automation: &Automation) {
        self.0.publish(|(frames, streams)| (*frames, *streams) = (*frames + 1, automation.streams.load(SeqCst)));
    }

    /// Waits for `frames` more to end. The second began after this call, so
    /// it took up what was set before.
    pub fn pass(&self, frames: u64) {
        let (ended, _) = self.0.get();
        self.0.until("more frames", |(now, _)| now >= ended + frames);
    }

    fn until_no_stream_is_open(&self) {
        let (ended, _) = self.0.get();
        self.0.until("frame without a stream", |(now, streams)| now > ended && streams == 0);
    }
}

/// An endpoint on a real socket, with a UI that ends a frame every 10ms
/// showing `tree`, under the `mode` setting; it gives screens only when
/// asked, and `screens` says whether the last build was. Dropped, the UI
/// stops and the socket's directory goes.
#[cfg(unix)]
struct Endpoint {
    path: std::path::PathBuf,
    frames: Option<std::thread::JoinHandle<()>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    automation: Arc<Automation>,
    tree: Arc<Mutex<Vec<Node>>>,
    /// Each window's `(n, x)`, as [`walk`] has it.
    placement: Arc<Mutex<Vec<(u8, f32)>>>,
    mode: Arc<AtomicU32>,
    screens: Arc<std::sync::atomic::AtomicBool>,
    ended: Arc<Ended>,
}

#[cfg(unix)]
type Body = std::io::BufReader<std::os::unix::net::UnixStream>;

#[cfg(unix)]
impl Endpoint {
    fn start() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        extern "C" fn wake() {}
        let dir = crate::socket_test_dir();
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("socket");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let automation = Arc::new(Automation::new(wake));
        let routes = router(automation.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async move { axum::serve(tokio::net::UnixListener::from_std(listener).unwrap(), routes).await.unwrap() });
        });
        let tree = Arc::new(Mutex::new(nodes()));
        let placement = Arc::new(Mutex::new(vec![(1, 0.0)]));
        let mode = Arc::new(AtomicU32::new(AUTOMATION_FULL));
        let screens = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ended = Arc::new(Ended::default());
        let mut endpoint = Endpoint {
            path,
            frames: None,
            stop: stop.clone(),
            automation: automation.clone(),
            tree: tree.clone(),
            placement: placement.clone(),
            mode: mode.clone(),
            screens: screens.clone(),
            ended: ended.clone(),
        };
        endpoint.frames = Some(std::thread::spawn(move || {
            let mut generation = Generation::default();
            // A new stamp each frame: the tree is built every frame.
            let mut frame = 0;
            while !stop.load(SeqCst) {
                frame += 1;
                frame_end(
                    &automation,
                    &mut generation,
                    mode.load(SeqCst),
                    false,
                    || frame,
                    |asked, out| {
                        screens.store(asked.screens, SeqCst);
                        *out = build(tree.lock().unwrap().clone(), asked.screens);
                        for &(n, x) in placement.lock().unwrap().iter() {
                            walk(n, x, true, &mut out.placement);
                        }
                        true
                    },
                );
                ended.publish(&automation);
                std::thread::sleep(Duration::from_millis(10));
            }
        }));
        endpoint
    }

    /// A GET's status and head, and its body as it comes.
    fn get(&self, target: &str, headers: &str) -> (u16, String, Body) {
        self.request(&format!("GET {target} HTTP/1.0\r\n{headers}\r\n"))
    }

    /// HTTP/1.0 bodies run to the close, unchunked; HTTP/1.1 ones are chunked.
    fn request(&self, request: &str) -> (u16, String, Body) {
        use std::io::{BufRead, Write};
        let mut stream = std::os::unix::net::UnixStream::connect(&self.path).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).unwrap(), 0, "{head}");
        }
        (head[9..12].parse().unwrap(), head, reader)
    }

    fn read(&self, target: &str, headers: &str) -> (u16, String, Vec<u8>) {
        use std::io::Read;
        let (status, head, mut reader) = self.get(target, headers);
        let mut body = Vec::new();
        reader.read_to_end(&mut body).unwrap();
        (status, head, body)
    }

    fn rename(&self, name: &str) {
        self.tree.lock().unwrap()[1].name = Some(name.into());
    }
}

#[cfg(unix)]
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some(frames) = self.frames.take() {
            let _ = frames.join();
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Whether the stream closes within `wait` (rather than staying open).
#[cfg(unix)]
fn closes(reader: &mut Body, wait: Duration) -> bool {
    use std::io::Read;
    // macOS refuses a timeout (EINVAL) once the peer has closed; the read
    // then ends at once.
    let _ = reader.get_ref().set_read_timeout(Some(wait));
    let mut rest = Vec::new();
    match reader.read_to_end(&mut rest) {
        Ok(_) => true,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => false,
        Err(e) => panic!("{e}"),
    }
}

/// The next event line, or `None` when none comes within `wait`.
#[cfg(unix)]
fn next(reader: &mut Body, wait: Duration) -> Option<Record<'static>> {
    use std::io::BufRead;
    // macOS refuses a timeout (EINVAL) once the peer has closed; the read
    // then ends at once.
    let _ = reader.get_ref().set_read_timeout(Some(wait));
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => None,
        Err(e) => panic!("{e}"),
    }
}

#[cfg(unix)]
fn snapshot(record: Record) -> Tree {
    match record.event {
        Event::Snapshot { tree } => tree.into_owned(),
        Event::Placement { .. } => panic!("a placement event, not a snapshot"),
    }
}

// A snapshot first; another after a change, and none without one; a
// current cursor resumes without one, and a stale or foreign one gets one.
#[cfg(unix)]
#[test]
fn the_event_stream_sends_a_snapshot_first_and_after_each_change() {
    let endpoint = Endpoint::start();
    let wait = Duration::from_secs(5);
    let (status, head, mut events) = endpoint.get("/v1/observed/events", "");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: application/x-ndjson"), "{head}");
    let first = next(&mut events, wait).unwrap();
    let tree = snapshot(first.clone());
    assert_eq!(first.cursor, format!("{}:{}", instance_uuid(), tree.generation));
    assert_eq!(tree.nodes.len(), 2);
    assert!(!serde_json::to_string(&tree).unwrap().contains("$ ls"), "text only when asked");
    // Nothing changes: nothing comes.
    assert_eq!(next(&mut events, Duration::from_millis(300)), None);
    endpoint.rename("renamed");
    let second = next(&mut events, wait).unwrap();
    let changed = snapshot(second.clone());
    assert_eq!((changed.generation, changed.nodes[1].name.as_deref()), (tree.generation + 1, Some("renamed")));
    // Resuming at the current cursor: nothing until a change.
    let (_, _, mut resumed) = endpoint.get(&format!("/v1/observed/events?since={}", second.cursor), "");
    assert_eq!(next(&mut resumed, Duration::from_millis(300)), None);
    endpoint.rename("again");
    assert_eq!(snapshot(next(&mut resumed, wait).unwrap()).nodes[1].name.as_deref(), Some("again"));
    // A stale cursor, another instance's or nonsense: a snapshot at once.
    for since in [first.cursor.clone(), format!("other:{}", tree.generation + 2), "x".into()] {
        let (_, _, mut stream) = endpoint.get(&format!("/v1/observed/events?since={since}"), "");
        assert_eq!(snapshot(next(&mut stream, wait).unwrap()).nodes[1].name.as_deref(), Some("again"), "{since}");
    }
    // A root narrows each snapshot, and terminal text comes when asked.
    let (_, _, mut rooted) = endpoint.get(&format!("/v1/observed/events?root={B}&include=terminal_text"), "");
    let tree = snapshot(next(&mut rooted, wait).unwrap());
    assert_eq!((tree.nodes.len(), tree.nodes[0].id.as_str()), (1, B));
    assert!(serde_json::to_string(&tree).unwrap().contains("$ top"));
    // Its screens are read when the tree changes, not every frame.
    endpoint.ended.pass(5);
    assert!(!endpoint.screens.load(SeqCst), "screens read every frame for a stream");
    // A change outside its root sends it nothing; one under it does.
    endpoint.tree.lock().unwrap()[0].name = Some("elsewhere".into());
    assert_eq!(next(&mut rooted, Duration::from_millis(300)), None);
    endpoint.rename("under the root");
    let tree = snapshot(next(&mut rooted, wait).unwrap());
    assert_eq!(tree.nodes[0].name.as_deref(), Some("under the root"));
    assert!(serde_json::to_string(&tree).unwrap().contains("$ top"), "no screens with a change");
    assert_eq!(endpoint.read("/v1/observed/events?root=workspace/none", "").0, 404);
    // Turning automation off ends the streams, and the routes answer 404.
    assert_eq!(snapshot(next(&mut events, wait).unwrap()).nodes[1].name.as_deref(), Some("again"));
    endpoint.mode.store(AUTOMATION_OFF, SeqCst);
    assert!(closes(&mut events, wait), "the stream stayed open");
    assert!(closes(&mut rooted, wait) && closes(&mut resumed, wait));
    endpoint.ended.until_no_stream_is_open();
    for route in [
        "/v1/observed/events",
        "/v1/observed/events?include=placement",
        "/v1/observed/semantic",
        "/v1/observed/placement",
        "/v1/observed/self?session=s1",
    ] {
        assert_eq!(endpoint.read(route, "").0, 404, "{route}");
    }
}

// The Placement Tree reads as the Semantic Tree does, its own route. On
// the event stream it comes only when asked, as placement events: one
// after the first snapshot, then one for each change to it, with no
// snapshot when only it changed; a stream that didn't ask sees nothing of
// a placement change. A root finds a node in either tree.
#[cfg(unix)]
#[test]
fn the_placement_tree_reads_and_streams_when_asked() {
    let endpoint = Endpoint::start();
    let wait = Duration::from_secs(5);
    let (status, _, body) = endpoint.read("/v1/observed/placement", "");
    assert_eq!(status, 200);
    let tree: Tree = serde_json::from_slice(&body).unwrap();
    assert_eq!(tree.nodes, placed(&[(1, 0.0)]));
    let (status, _, body) = endpoint.read(&format!("/v1/observed/placement?root={}", window_id(1)), "");
    assert_eq!((status, serde_json::from_slice::<Tree>(&body).unwrap().nodes[0].id.clone()), (200, window_id(1)));
    assert_eq!(endpoint.read("/v1/observed/placement?root=window/none", "").0, 404);

    let (_, _, mut both) = endpoint.get("/v1/observed/events?include=placement", "");
    let (_, _, mut semantic) = endpoint.get("/v1/observed/events", "");
    let first = next(&mut both, wait).unwrap();
    assert!(matches!(first.event, Event::Snapshot { .. }));
    let Event::Placement { tree } = next(&mut both, wait).unwrap().event else { panic!("no placement event") };
    assert_eq!(tree.nodes, placed(&[(1, 0.0)]));
    snapshot(next(&mut semantic, wait).unwrap());

    endpoint.placement.lock().unwrap()[0].1 = 7.0;
    let Event::Placement { tree } = next(&mut both, wait).unwrap().event else { panic!("a snapshot for a placement change") };
    assert_eq!(tree.nodes, placed(&[(1, 7.0)]));
    assert!(tree.generation > first_generation(&first));
    assert_eq!(next(&mut semantic, Duration::from_millis(300)), None, "a placement change reached a semantic stream");

    endpoint.rename("renamed");
    assert_eq!(snapshot(next(&mut both, wait).unwrap()).nodes[1].name.as_deref(), Some("renamed"));
    assert_eq!(next(&mut both, Duration::from_millis(300)), None, "a placement event without a placement change");
    assert_eq!(snapshot(next(&mut semantic, wait).unwrap()).nodes[1].name.as_deref(), Some("renamed"));

    // A root in the Placement Tree only: its placement events, no snapshots.
    let (status, _, mut rooted) = endpoint.get(&format!("/v1/observed/events?include=placement&root={}", window_id(1)), "");
    assert_eq!(status, 200);
    let Event::Placement { tree } = next(&mut rooted, wait).unwrap().event else { panic!("a snapshot without its root") };
    assert_eq!(tree.nodes[0].id, window_id(1));
}

#[cfg(unix)]
fn first_generation(record: &Record) -> u64 {
    match &record.event {
        Event::Snapshot { tree } | Event::Placement { tree } => tree.generation,
    }
}

// The same events in CBOR, each one of ADR 0063's frames.
#[cfg(unix)]
#[test]
fn the_event_stream_frames_cbor() {
    use std::io::Read;
    let endpoint = Endpoint::start();
    let (status, head, mut events) = endpoint.get("/v1/observed/events", "Accept: application/cbor\r\n");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: application/cbor"), "{head}");
    let mut header = [0; flotilla_cbor::HEADER_LEN];
    events.read_exact(&mut header).unwrap();
    let mut frame = header.to_vec();
    frame.resize(flotilla_cbor::HEADER_LEN + FRAMING.body_len(&header).unwrap(), 0);
    events.read_exact(&mut frame[flotilla_cbor::HEADER_LEN..]).unwrap();
    let record: Record<'static> = FRAMING.decode(&frame).unwrap();
    assert_eq!(record.frame.as_deref(), Some("event"));
    assert_eq!(snapshot(record).nodes.len(), 2);
}

// One-shot reads: the tree as of the next frame, in JSON or CBOR; `self`
// needs a session.
#[cfg(unix)]
#[test]
fn reads_answer_from_the_next_frame() {
    let endpoint = Endpoint::start();
    let (status, _, body) = endpoint.read("/v1/observed/semantic", "");
    assert_eq!(status, 200);
    let json: Tree = serde_json::from_slice(&body).unwrap();
    let mut plain = nodes();
    drop_terminal_text(&mut plain);
    assert_eq!(json.nodes, plain);
    assert!(!endpoint.screens.load(SeqCst), "no screens unless asked");
    let (_, _, body) = endpoint.read("/v1/observed/semantic?include=terminal_text", "");
    assert!(String::from_utf8(body).unwrap().contains("$ ls"));
    let (_, head, body) = endpoint.read("/v1/observed/semantic", "Accept: application/cbor\r\n");
    assert!(head.contains("content-type: application/cbor"), "{head}");
    assert_eq!(flotilla_cbor::from_slice::<Tree>(&body, &LIMITS).unwrap(), json);
    // A change shows in the next read, a generation on.
    endpoint.rename("renamed");
    let renamed: Tree = serde_json::from_slice(&endpoint.read("/v1/observed/semantic", "").2).unwrap();
    assert_eq!((renamed.generation, renamed.nodes[1].name.as_deref()), (json.generation + 1, Some("renamed")));
    let (status, _, body) = endpoint.read("/v1/observed/self?session=s1", "");
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["views"].as_array().unwrap().len(), 2);
    assert_eq!(endpoint.read("/v1/observed/self", "").0, 400);
    // `self` gives no text, so asking builds no screens.
    assert_eq!(endpoint.read("/v1/observed/self?session=s1&include=terminal_text", "").0, 200);
    assert!(!endpoint.screens.load(SeqCst), "self built screens");
    assert_eq!(endpoint.read("/v1/observed/semantic?root=workspace/none", "").0, 404);
}

// A frame whose build failed recorded no stamp, so the next frame builds
// again at the same stamp, and only a successful build lets one go by.
#[test]
fn a_failed_build_is_retried_at_the_same_stamp() {
    extern "C" fn wake() {}
    let automation = Automation::new(wake);
    automation.streams.store(1, SeqCst);
    let mut generation = Generation::default();
    let mut frame = |stamp: u64, succeeds: bool| {
        let mut asked_semantic = false;
        frame_end(
            &automation,
            &mut generation,
            AUTOMATION_FULL,
            false,
            || stamp,
            |asked, out| {
                asked_semantic = asked.semantic;
                *out = build(nodes(), asked.screens);
                succeeds
            },
        );
        asked_semantic
    };
    assert!(frame(1, true));
    assert!(frame(2, false));
    assert!(frame(2, true), "the failed build's stamp was kept");
    assert!(!frame(2, true), "built again at an unchanged stamp");
}

// A read that waits is served a tree built for it, whatever the stamp says:
// never one a skipped frame left, nor none.
#[test]
fn a_waiting_read_builds_the_tree_at_an_unchanged_stamp() {
    extern "C" fn wake() {}
    let automation = Automation::new(wake);
    automation.streams.store(1, SeqCst);
    let mut generation = Generation::default();
    let mut frame = || {
        let mut asked_semantic = false;
        frame_end(
            &automation,
            &mut generation,
            AUTOMATION_FULL,
            false,
            || 7,
            |asked, out| {
                asked_semantic = asked.semantic;
                *out = build(nodes(), asked.screens);
                true
            },
        );
        asked_semantic
    };
    assert!(frame());
    assert!(!frame(), "built at an unchanged stamp with no read waiting");
    let ticket = automation.requested.fetch_add(1, SeqCst) + 1;
    assert!(frame(), "a waiting read was served without a build");
    let published = automation.published.borrow().clone();
    assert!(published.served >= ticket, "the read wasn't served");
    assert!(published.tree.as_ref().is_some_and(|tree| !tree.is_empty()), "the read was served no tree");
}

// A setting the ingress doesn't know is taken as off.
#[test]
fn an_unknown_mode_is_off() {
    extern "C" fn wake() {}
    let automation = Automation::new(wake);
    frame_end(
        &automation,
        &mut Generation::default(),
        AUTOMATION_FULL + 1,
        false,
        || 0,
        |asked, out| {
            *out = build(nodes(), asked.screens);
            true
        },
    );
    assert_eq!(automation.mode.load(SeqCst), AUTOMATION_OFF);
}

// Past the cap, a stream is refused before it makes the UI build.
#[cfg(unix)]
#[test]
fn a_stream_past_the_cap_is_refused_without_a_build() {
    let endpoint = Endpoint::start();
    endpoint.automation.streams.store(MAX_STREAMS, SeqCst);
    let requested = endpoint.automation.requested.load(SeqCst);
    assert_eq!(endpoint.read("/v1/observed/events", "").0, 503);
    assert_eq!(endpoint.automation.requested.load(SeqCst), requested);
    assert_eq!(endpoint.automation.streams.load(SeqCst), MAX_STREAMS);
}

// Turning automation off ends a stream cleanly; a later snapshot over the
// cap breaks it off, without the final chunk, and a first one is a 500.
#[cfg(unix)]
#[test]
fn an_oversize_snapshot_breaks_the_stream_off() {
    use std::io::{BufRead, Read};
    let endpoint = Endpoint::start();
    let stream = |endpoint: &Endpoint| endpoint.request("GET /v1/observed/events HTTP/1.1\r\nConnection: close\r\n\r\n");
    let rest = |mut body: Body| {
        let mut rest = Vec::new();
        body.read_to_end(&mut rest).unwrap();
        rest
    };
    let (status, head, mut body) = stream(&endpoint);
    assert!(status == 200 && head.contains("transfer-encoding: chunked"), "{head}");
    body.read_line(&mut String::new()).unwrap();
    endpoint.mode.store(AUTOMATION_OFF, SeqCst);
    assert!(rest(body).ends_with(b"0\r\n\r\n"), "turning off ends it cleanly");
    endpoint.mode.store(AUTOMATION_FULL, SeqCst);
    endpoint.ended.pass(2);
    let (status, _, mut body) = stream(&endpoint);
    assert_eq!(status, 200);
    body.read_line(&mut String::new()).unwrap();
    endpoint.rename(&"x".repeat(MAX_RESPONSE));
    assert!(!rest(body).ends_with(b"0\r\n\r\n"), "an oversize snapshot ended it cleanly");
    // Over the cap from the start: a 500, as for one read.
    assert_eq!(endpoint.read("/v1/observed/events", "").0, 500);
}

// A client that goes while its stream is idle frees its place.
#[cfg(unix)]
#[test]
fn a_stream_whose_client_goes_is_released_while_idle() {
    let endpoint = Endpoint::start();
    let (_, _, mut events) = endpoint.get("/v1/observed/events", "");
    next(&mut events, Duration::from_secs(5)).unwrap();
    assert_eq!(endpoint.automation.streams.load(SeqCst), 1);
    drop(events);
    endpoint.ended.until_no_stream_is_open();
}

// A terminal whose View no address names is left out, not the whole tree;
// text that isn't UTF-8 still fails the build.
#[test]
fn an_unnamed_terminal_is_left_out() {
    let terminal = |owner, session: &[u8]| crate::Terminal {
        view: crate::View { owner, id: [1; 16], key: crate::Text { data: b"u:1".as_ptr(), len: 3 }, previous: 0 },
        session: crate::Text { data: session.as_ptr(), len: session.len() },
        cols: 80,
        rows: 24,
        screen: std::ptr::null(),
        screen_rows: 0,
        cursor_row: 0,
        cursor_col: 0,
        cursor_visible: 0,
    };
    let mut build = Build { valid: true, ..Build::default() };
    unsafe { crate::wheelhouse_ingress_automation_terminal(&mut build, &terminal(crate::AUTOMATION_OWNER_NONE, b"s1")) };
    assert!(build.valid && build.terminals.is_empty());
    unsafe { crate::wheelhouse_ingress_automation_terminal(&mut build, &terminal(crate::AUTOMATION_OWNER_WORKSPACE, b"s1")) };
    assert!(build.valid && build.terminals.len() == 1);
    unsafe { crate::wheelhouse_ingress_automation_terminal(&mut build, &terminal(crate::AUTOMATION_OWNER_WORKSPACE, b"\xff")) };
    assert!(!build.valid);
}

// A stream's screens come with the change or not at all: if the build with
// screens fails, nothing is published until one succeeds.
#[test]
fn a_change_waits_for_its_screens() {
    extern "C" fn wake() {}
    let automation = Arc::new(Automation::new(wake));
    automation.streams.store(1, SeqCst);
    automation.screen_streams.store(1, SeqCst);
    let mut generation = Generation::default();
    frame_end(
        &automation,
        &mut generation,
        AUTOMATION_FULL,
        false,
        || 0,
        |asked, out| {
            *out = build(nodes(), false);
            !asked.screens
        },
    );
    assert!(automation.published.borrow().tree.is_none(), "published without its screens");
    // The same stamp: the failed build is built again.
    frame_end(
        &automation,
        &mut generation,
        AUTOMATION_FULL,
        false,
        || 0,
        |asked, out| {
            *out = build(nodes(), asked.screens);
            true
        },
    );
    let published = automation.published.borrow().clone();
    assert_eq!(published.tree.as_deref(), Some(&nodes()));
}
