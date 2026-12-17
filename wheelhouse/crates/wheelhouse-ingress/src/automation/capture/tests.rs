use std::{io::Cursor, str, sync::atomic::Ordering::SeqCst, time::Instant};

use axum::http::StatusCode;
use png::Decoder;
use serde_json::{from_slice, to_value};
use tokio::sync::oneshot::{self, error::TryRecvError};
use uuid::Uuid;
use wheelhouse_core::automation::{Bounds, Kind, Node, State};

use super::{finish, frame_end, locate, queue, wanted, Asked, Format, Metadata, Params, Readback, Route, Shot, Taken, BOUNDARY, MAX_SIDE};
use crate::automation::{Automation, Published};
use crate::{AUTOMATION_FULL, AUTOMATION_OFF, READBACK_BGRA8, READBACK_RGBA8};

const WINDOW: &str = "window/01a26286-0118-7346-8498-3f6dbbae3a97";
const WORKSPACE: &str = "workspace/50c1641f-4c80-4f20-8ab6-98de65127107";

extern "C" fn wake() {}

fn automation() -> Automation {
    let automation = Automation::new(wake);
    automation.mode.store(AUTOMATION_FULL, SeqCst);
    automation
}

fn asked(query: &[(&str, &str)]) -> Result<Asked, StatusCode> {
    let get = |key: &str| query.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned());
    Asked::from_params(Params { id: get("id"), max: get("max"), format: get("format"), marks: get("marks") }).map_err(|(status, _)| status)
}

/// Queues an image of `id`: what it is answered.
fn ask(automation: &Automation, id: &str) -> oneshot::Receiver<Result<Shot, StatusCode>> {
    queue(automation, asked(&[("id", id)]).unwrap()).unwrap()
}

fn node(id: &str, kind: Kind, bounds: Bounds) -> Node {
    let mut node = Node::new(id.to_owned(), kind);
    node.bounds = Some(bounds);
    node.state = vec![State::Visible];
    node
}

fn at(x: i64, y: i64, width: i64, height: i64) -> Bounds {
    Bounds { x, y, width, height }
}

/// A 40×30 window: a card, and a terminal View.
fn window() -> Vec<Node> {
    let mut window = node(WINDOW, Kind::Window, at(0, 0, 40, 30));
    window.children.push(node(&format!("{WINDOW}/card/a"), Kind::Card, at(0, 0, 40, 10)));
    window.children.push(node(&format!("{WINDOW}/view/u:1"), Kind::View, at(10, 12, 20, 10)));
    vec![window]
}

/// A BGRA render of 80×60: pixel (x, y) is (x, y, 200) in RGBA.
fn render() -> Vec<u8> {
    (0..60_u8).flat_map(|y| (0..80_u8).flat_map(move |x| [200, y, x, 255])).collect()
}

fn rendered<'a>(data: &'a [u8], blanked: &[String], covers: &[Bounds]) -> Taken<'a> {
    Taken::Pixels(Readback {
        width: 80,
        height: 60,
        format: READBACK_BGRA8,
        data,
        blanked: blanked.to_vec(),
        covers: covers.to_vec(),
        overflowed: false,
    })
}

fn decode(body: &[u8]) -> ((u32, u32, Vec<u8>), Metadata) {
    let delimiter = format!("--{BOUNDARY}\r\n");
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.windows(delimiter.len()).position(|w| w == delimiter.as_bytes()) {
        rest = &rest[start + delimiter.len()..];
        let head_end = rest.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = str::from_utf8(&rest[..head_end]).unwrap();
        let length: usize = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).unwrap().parse().unwrap();
        let kind = head.lines().find_map(|l| l.strip_prefix("Content-Type: ")).unwrap().to_owned();
        parts.push((kind, rest[head_end + 4..head_end + 4 + length].to_vec()));
        rest = &rest[head_end + 4 + length..];
    }
    assert!(rest.ends_with(format!("--{BOUNDARY}--\r\n").as_bytes()));
    assert_eq!(parts.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["image/png", "application/json"]);
    let mut reader = Decoder::new(Cursor::new(&parts[0].1)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    ((info.width, info.height, pixels), from_slice(&parts[1].1).unwrap())
}

#[test]
fn a_request_is_its_id_and_options_or_refused() {
    assert_eq!(Route::of(WINDOW), Some(Route::Window(*Uuid::parse_str(&WINDOW[7..]).unwrap().as_bytes())));
    assert!(matches!(Route::of(&format!("{WORKSPACE}/panel/1")), Some(Route::Workspace(_))));
    assert_eq!(Route::of("tile/x"), None);
    let a = asked(&[("id", WORKSPACE), ("max", "100"), ("format", "webp"), ("marks", "1")]).unwrap();
    assert_eq!((a.max, a.format, a.marks), (100, Format::Webp, true));
    assert_eq!(asked(&[("id", WORKSPACE), ("max", "999999")]).unwrap().max, MAX_SIDE);
    for bad in [
        &[][..],
        &[("id", "")],
        &[("id", WORKSPACE), ("max", "0")],
        &[("id", WORKSPACE), ("format", "gif")],
        &[("id", WORKSPACE), ("marks", "yes")],
    ] {
        assert_eq!(asked(bad).err(), Some(StatusCode::BAD_REQUEST), "{bad:?}");
    }
    assert_eq!(asked(&[("id", "nothing")]).err(), Some(StatusCode::NOT_FOUND));
}

// A window's node: located in the window's walk, which renders it at the
// plan's size; the render is the image, and what the walk blanked is
// listed: a placed node by its own ID, a cover by the node holding it.
#[test]
fn a_windows_node_is_located_in_its_walk_and_rendered() {
    let automation = automation();
    let placement = window();
    let data = render();
    assert!(!automation.read_pending());
    let mut answer = ask(&automation, WINDOW);
    // Queued, it asks for frames, so an idle window builds one.
    assert!(automation.read_pending());
    assert_eq!(wanted(&automation), Some(Route::of(WINDOW).unwrap()));
    let (crop, plan) = locate(&automation, placement.clone(), 2.0).unwrap();
    assert_eq!((crop, plan.width, plan.height, plan.scale), (at(0, 0, 40, 30), 80, 60, 2.0));
    // A frame that built no trees serves nothing: asked again.
    frame_end(&automation, 1, None, || unreachable!());
    assert!(matches!(answer.try_recv(), Err(TryRecvError::Empty)));
    assert!(wanted(&automation).is_some() && automation.read_pending());
    locate(&automation, placement.clone(), 2.0).unwrap();
    // A View inside a tile is listed as itself; a cover in the card, by
    // the card, once for two.
    let inner = format!("{WORKSPACE}/view/u:1");
    let blanked = [format!("{WINDOW}/view/u:1"), inner.clone(), format!("{WINDOW}/view/u:1")];
    frame_end(&automation, 2, Some(&placement), || rendered(&data, &blanked, &[at(2, 2, 6, 6), at(9, 2, 6, 6)]));
    assert!(!automation.read_pending());
    let shot = answer.try_recv().unwrap().unwrap();
    let (body, recorded) = finish(shot, false).unwrap();
    let ((width, height, pixels), meta) = decode(&body);
    assert_eq!((width, height, meta.width, meta.height, meta.scale), (80, 60, 80, 60, 2.0));
    assert!(meta.cursor.ends_with(":2"));
    assert_eq!(meta.redacted, [format!("{WINDOW}/view/u:1"), inner, format!("{WINDOW}/card/a")]);
    assert_eq!(meta.nodes[0].children[1].bounds, Some(at(20, 24, 40, 20)));
    assert_eq!(recorded.0, to_value(&meta).unwrap());
    // The pixels as rendered: nothing is filled after.
    for y in 0..60_u32 {
        for x in 0..80_u32 {
            let i = ((y * 80 + x) * 4) as usize;
            assert_eq!(pixels[i..i + 4], [x as u8, y as u8, 200, 255], "({x},{y})");
        }
    }
    // A cover no child holds is the asked node's.
    let mut card = ask(&automation, &format!("{WINDOW}/card/a"));
    wanted(&automation);
    locate(&automation, placement.clone(), 2.0).unwrap();
    frame_end(&automation, 3, Some(&placement), || {
        // The card's 40×10 at scale 2.
        Taken::Pixels(Readback {
            width: 80,
            height: 20,
            format: READBACK_BGRA8,
            data: &data[..80 * 20 * 4],
            blanked: Vec::new(),
            covers: vec![at(1, 1, 2, 2)],
            overflowed: false,
        })
    });
    let (_, meta) = decode(&finish(card.try_recv().unwrap().unwrap(), false).unwrap().0);
    assert_eq!(meta.redacted, [format!("{WINDOW}/card/a")]);
    // More blanked than the host could list: the node asked for stands for
    // the rest.
    let mut full = ask(&automation, WINDOW);
    wanted(&automation);
    locate(&automation, placement.clone(), 2.0).unwrap();
    frame_end(&automation, 4, Some(&placement), || {
        Taken::Pixels(Readback {
            width: 80,
            height: 60,
            format: READBACK_BGRA8,
            data: &data,
            blanked: Vec::new(),
            covers: Vec::new(),
            overflowed: true,
        })
    });
    let (_, meta) = decode(&finish(full.try_recv().unwrap().unwrap(), false).unwrap().0);
    assert_eq!(meta.redacted, [WINDOW]);
}

// Asked for what can't be served: refused, and the queue goes on.
#[test]
fn what_cant_be_served_is_refused() {
    let automation = automation();
    let placement = window();
    let mut gone = ask(&automation, &format!("{WINDOW}/card/none"));
    wanted(&automation);
    assert_eq!(locate(&automation, placement.clone(), 1.0), None);
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert_eq!(gone.try_recv().unwrap().err(), Some(StatusCode::NOT_FOUND));
    // A window no frame can find: nothing to walk.
    let mut closed = ask(&automation, "window/01a26286-0118-7346-8498-3f6dbbae3a99");
    wanted(&automation);
    assert_eq!(locate(&automation, Vec::new(), 1.0), None);
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert_eq!(closed.try_recv().unwrap().err(), Some(StatusCode::NOT_FOUND));
    // A readback not the size the walk drew at, or short of its own size,
    // isn't that drawing: refused, not served.
    let data = render();
    for (width, height, bytes) in [(40, 30, &data[..40 * 30 * 4]), (80, 60, &data[..80 * 59 * 4])] {
        let mut bad = ask(&automation, WINDOW);
        wanted(&automation);
        locate(&automation, placement.clone(), 2.0).unwrap();
        frame_end(&automation, 1, Some(&placement), || {
            Taken::Pixels(Readback {
                width,
                height,
                format: READBACK_BGRA8,
                data: bytes,
                blanked: Vec::new(),
                covers: Vec::new(),
                overflowed: false,
            })
        });
        assert_eq!(bad.try_recv().unwrap().err(), Some(StatusCode::INTERNAL_SERVER_ERROR), "{width}×{height}");
    }
    let mut late = ask(&automation, WINDOW);
    automation.captures.lock().unwrap()[0].deadline = Instant::now();
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert_eq!(late.try_recv().unwrap().err(), Some(StatusCode::SERVICE_UNAVAILABLE));
    let mut off = ask(&automation, WINDOW);
    automation.mode.store(AUTOMATION_OFF, SeqCst);
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert_eq!(off.try_recv().unwrap().err(), Some(StatusCode::NOT_FOUND));
    assert_eq!(automation.capturing.load(SeqCst), 0);
}

// The workspace path: found in the workspace's own walk, rendered at the
// plan's size; a View not built is 409, a node no tree has 404.
#[test]
fn a_workspaces_node_is_located_in_its_walk_and_rendered() {
    let automation = automation();
    let mut workspace = node(WORKSPACE, Kind::Workspace, at(0, 0, 900, 600));
    let mut view = node(&format!("{WORKSPACE}/view/u:1"), Kind::View, at(100, 50, 400, 200));
    view.state.push(State::Sensitive);
    workspace.children.push(view);
    let mut semantic = Node::new(WORKSPACE.to_owned(), Kind::Workspace);
    semantic.children.push(Node::new(format!("{WORKSPACE}/view/u:2"), Kind::View));
    automation.published.send_replace(Published { tree: Some(vec![semantic].into()), ..Published::default() }.into());

    let mut answer = ask(&automation, &format!("{WORKSPACE}/view/u:1"));
    assert!(matches!(wanted(&automation), Some(Route::Workspace(_))));
    let (crop, plan) = locate(&automation, vec![workspace.clone()], 1.0).unwrap();
    assert_eq!((crop, plan.width, plan.height), (at(100, 50, 400, 200), 400, 200));
    assert_eq!(wanted(&automation), None, "located: rendered this frame");
    let data = vec![9; 400 * 200 * 4];
    let blanked = [format!("{WORKSPACE}/view/u:1")];
    frame_end(&automation, 3, Some(&[]), || {
        Taken::Pixels(Readback {
            width: 400,
            height: 200,
            format: READBACK_RGBA8,
            data: &data,
            blanked: blanked.to_vec(),
            covers: Vec::new(),
            overflowed: false,
        })
    });
    let ((width, height, pixels), meta) = decode(&finish(answer.try_recv().unwrap().unwrap(), false).unwrap().0);
    assert_eq!((width, height), (400, 200));
    assert_eq!(meta.redacted, blanked);
    assert!(pixels.iter().all(|&b| b == 9));
    assert_eq!(meta.nodes[0].bounds, Some(at(0, 0, 400, 200)));

    // Not in the walk: answered at the frame's end, by the Semantic Tree
    // that frame built.
    let mut unbuilt = ask(&automation, &format!("{WORKSPACE}/view/u:2"));
    wanted(&automation);
    assert_eq!(locate(&automation, vec![workspace.clone()], 1.0), None);
    assert!(matches!(unbuilt.try_recv(), Err(TryRecvError::Empty)));
    frame_end(&automation, 4, Some(&[]), || unreachable!());
    assert_eq!(unbuilt.try_recv().unwrap().err(), Some(StatusCode::CONFLICT));
    let mut unknown = ask(&automation, &format!("{WORKSPACE}/view/u:9"));
    wanted(&automation);
    assert_eq!(locate(&automation, vec![workspace], 1.0), None);
    frame_end(&automation, 4, Some(&[]), || unreachable!());
    assert_eq!(unknown.try_recv().unwrap().err(), Some(StatusCode::NOT_FOUND));
    assert_eq!(automation.capturing.load(SeqCst), 0);
}

// The host's readback can be slow: a request arriving while it runs is
// queued at once, not held up on it, and waits behind the others.
#[test]
fn a_request_can_be_queued_while_the_host_reads_back() {
    let automation = automation();
    let placement = window();
    let data = render();
    let mut first = ask(&automation, WINDOW);
    wanted(&automation);
    locate(&automation, placement.clone(), 2.0).unwrap();
    let mut second = None;
    frame_end(&automation, 1, Some(&placement), || {
        second = Some(ask(&automation, WINDOW));
        rendered(&data, &[], &[])
    });
    assert!(first.try_recv().unwrap().is_ok());
    let mut second = second.unwrap();
    assert!(matches!(second.try_recv(), Err(TryRecvError::Empty)));
    assert_eq!(automation.capturing.load(SeqCst), 1);
    wanted(&automation);
    locate(&automation, placement.clone(), 2.0).unwrap();
    frame_end(&automation, 2, Some(&placement), || rendered(&data, &[], &[]));
    assert!(second.try_recv().unwrap().is_ok());
}

// A request its frame can't walk yet (its window's camera in a flight:
// asked, never located) goes behind the others, so it holds up none.
#[test]
fn a_request_waiting_holds_up_no_other() {
    let automation = automation();
    let placement = window();
    let data = render();
    let mut flying = ask(&automation, &format!("{WINDOW}/card/a"));
    let mut still = ask(&automation, WINDOW);
    assert_eq!(wanted(&automation), Some(Route::of(WINDOW).unwrap()));
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert!(matches!(flying.try_recv(), Err(TryRecvError::Empty)));
    // Next frame, the other goes first.
    wanted(&automation);
    let (crop, _) = locate(&automation, placement.clone(), 2.0).unwrap();
    assert_eq!(crop, at(0, 0, 40, 30));
    frame_end(&automation, 2, Some(&placement), || rendered(&data, &[], &[]));
    assert!(still.try_recv().unwrap().is_ok());
    assert!(matches!(flying.try_recv(), Err(TryRecvError::Empty)));
    assert_eq!(automation.capturing.load(SeqCst), 1);
}

// A window node partly outside its window: only what the window shows; one
// it shows none of drew nothing, so 409.
#[test]
fn a_node_is_cropped_to_its_window() {
    let automation = automation();
    let mut placement = window();
    placement[0].children.push(node(&format!("{WINDOW}/overlay/wide"), Kind::Overlay, at(30, 20, 100, 100)));
    placement[0].children.push(node(&format!("{WINDOW}/overlay/off"), Kind::Overlay, at(50, 50, 10, 10)));
    ask(&automation, &format!("{WINDOW}/overlay/wide"));
    wanted(&automation);
    let (crop, plan) = locate(&automation, placement.clone(), 2.0).unwrap();
    assert_eq!((crop, plan.width, plan.height), (at(30, 20, 10, 10), 20, 20));
    automation.captures.lock().unwrap().clear();
    let mut off = ask(&automation, &format!("{WINDOW}/overlay/off"));
    wanted(&automation);
    assert_eq!(locate(&automation, placement.clone(), 2.0), None);
    frame_end(&automation, 1, Some(&placement), || unreachable!());
    assert_eq!(off.try_recv().unwrap().err(), Some(StatusCode::CONFLICT));
}

// A Detached Card in a popup window is placed where the popup shows it,
// in its window's coordinates, past the window's edge: it is imaged whole,
// not cropped to nothing.
#[test]
fn a_card_in_a_popup_is_imaged_whole() {
    let automation = automation();
    let mut placement = window();
    placement[0].children.push(node(&format!("{WINDOW}/card/popup"), Kind::Card, at(50, -20, 30, 15)));
    placement[0].children.push(node(&format!("{WINDOW}/card/edge"), Kind::Card, at(30, 20, 30, 15)));
    for (id, bounds) in [("popup", at(50, -20, 30, 15)), ("edge", at(30, 20, 30, 15))] {
        automation.captures.lock().unwrap().clear();
        ask(&automation, &format!("{WINDOW}/card/{id}"));
        wanted(&automation);
        let (crop, plan) = locate(&automation, placement.clone(), 2.0).unwrap();
        assert_eq!((crop, plan.width, plan.height), (bounds, 60, 30), "{id}");
    }
}
