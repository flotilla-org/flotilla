//! `GET /v1/observed/image`: requests waiting for a frame to render them
//! (docs/protocol/automation-endpoint.md, "Images").
use std::{
    collections::VecDeque,
    mem, slice,
    sync::{atomic::Ordering::SeqCst, Arc},
    time::{Duration, Instant},
};

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{to_value, Value};
use tokio::{sync::oneshot, task, time::timeout};
use wheelhouse_core::automation::{Bounds, Kind, Node, ViewOwner};

use super::{
    cbor_wanted, encode, find,
    image::{encode as encode_image, in_image, mark, plan, Format, Pixels, Plan, MAX_SIDE},
    nest_workspaces, Automation, Held, FRAME_WAIT, SCHEMA,
};
use crate::AUTOMATION_OFF;

/// The most requests waiting at once; more get 503.
pub const MAX_WAITING: usize = 8;

#[derive(Debug, Default, Deserialize)]
pub struct Params {
    pub id: Option<String>,
    pub max: Option<String>,
    pub format: Option<String>,
    pub marks: Option<String>,
}

/// What a node's image walks: its window, or its workspace, which can be
/// drawn when no window shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Window([u8; 16]),
    Workspace([u8; 16]),
}

impl Route {
    /// The path for the node with Automation ID `id`, by the owner its ID
    /// starts with: its first two segments, `window/<uuid>` or
    /// `workspace/<uuid>`. Any other is no route (404).
    pub fn of(id: &str) -> Option<Route> {
        let end = id.match_indices('/').nth(1).map_or(id.len(), |(i, _)| i);
        Some(match ViewOwner::from_automation_id(&id[..end])? {
            ViewOwner::Window(window) => Route::Window(window.to_bytes()),
            ViewOwner::Workspace(workspace) => Route::Workspace(workspace.to_bytes()),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Asked {
    pub id: String,
    pub route: Route,
    pub max: u32,
    pub format: Format,
    pub marks: bool,
}

impl Asked {
    pub fn from_params(params: Params) -> Result<Asked, (StatusCode, &'static str)> {
        let id = params.id.filter(|id| !id.is_empty()).ok_or((StatusCode::BAD_REQUEST, "id is required"))?;
        let max = match params.max {
            None => MAX_SIDE,
            Some(max) => max.parse::<u32>().ok().filter(|&max| max > 0).ok_or((StatusCode::BAD_REQUEST, "max is a positive number"))?,
        };
        let format = match params.format {
            None => Format::Png,
            Some(format) => Format::parse(&format).ok_or((StatusCode::BAD_REQUEST, "format is png or webp"))?,
        };
        let marks = match params.marks.as_deref() {
            None | Some("0") => false,
            Some("1") => true,
            Some(_) => return Err((StatusCode::BAD_REQUEST, "marks is 0 or 1")),
        };
        let route = Route::of(&id).ok_or((StatusCode::NOT_FOUND, "no node has that ID"))?;
        Ok(Asked { id, route, max: max.min(MAX_SIDE), format, marks })
    }
}

pub struct Waiting {
    asked: Asked,
    deadline: Instant,
    /// What [`locate`] found in this frame's walk.
    located: Locating,
    reply: oneshot::Sender<Result<Shot, StatusCode>>,
}

enum Locating {
    /// Not looked for yet, or looked for in a frame that rendered nothing.
    Not,
    /// [`wanted`] this frame: the frame walks it, unless it can't yet (its
    /// window's camera is in a flight).
    Asked,
    /// Not drawn in the walk: the frame's end says 409 or 404 by its trees.
    Missing,
    Found(Box<Located>),
}

struct Located {
    plan: Plan,
    crop: Bounds,
    subtree: Node,
}

/// The pixels read back, still in the readback's order.
pub struct Shot {
    asked: Asked,
    pixels: Pixels,
    readback_format: u32,
    cursor: String,
    plan: Plan,
    crop: Bounds,
    subtree: Node,
    redacted: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    pub schema: u32,
    pub cursor: String,
    pub scale: f64,
    pub width: u32,
    pub height: u32,
    /// The node and what is under it, bounds in image pixels.
    pub nodes: Vec<Node>,
    /// What the walk blanked, each once, in the order drawn.
    pub redacted: Vec<String>,
}

/// What the recorder keeps of an image's response: its metadata, never its
/// pixels.
#[derive(Clone, Debug)]
pub struct Recorded(pub Value);

/// What the host rendered: its size, pixel order (`READBACK_*`) and bytes,
/// and what its walk blanked.
pub struct Readback<'a> {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub data: &'a [u8],
    /// The placed nodes drawn as placeholders, by Automation ID, in the
    /// order drawn: inside a preview too.
    pub blanked: Vec<String>,
    /// Boxes blanked that no node places (a preview that couldn't be
    /// walked, a View dragged): their rects in the walk's logical pixels.
    pub covers: Vec<Bounds>,
    /// More were blanked than the host could list.
    pub overflowed: bool,
}

pub enum Taken<'a> {
    Pixels(Readback<'a>),
    /// This frame rendered nothing.
    NotNow,
}

pub async fn image(State(automation): State<Arc<Automation>>, Query(params): Query<Params>, headers: HeaderMap) -> Response {
    if automation.mode.load(SeqCst) == AUTOMATION_OFF {
        return StatusCode::NOT_FOUND.into_response();
    }
    let cbor = cbor_wanted(&headers);
    let asked = match Asked::from_params(params) {
        Ok(asked) => asked,
        Err(refused) => return refused.into_response(),
    };
    // Boxes are annotated, so sensitive ones are known, while it waits.
    let _placement = Held::new(&automation, |a| &a.placement);
    let Some(shot) = queue(&automation, asked) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    (automation.wake)();
    let shot = match timeout(FRAME_WAIT + Duration::from_secs(1), shot).await {
        Ok(Ok(Ok(shot))) => shot,
        Ok(Ok(Err(status))) => return status.into_response(),
        _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    match task::spawn_blocking(move || finish(shot, cbor)).await {
        Ok(Some((body, recorded))) => {
            let content_type = format!("multipart/mixed; boundary={BOUNDARY}");
            let mut response =
                ([(header::CACHE_CONTROL, "no-store".to_owned()), (header::CONTENT_TYPE, content_type)], body).into_response();
            response.extensions_mut().insert(recorded);
            response
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "the image couldn't be encoded").into_response(),
    }
}

/// `asked` waiting for the UI thread: its answer, or `None` when too many
/// wait.
pub fn queue(automation: &Automation, asked: Asked) -> Option<oneshot::Receiver<Result<Shot, StatusCode>>> {
    let (reply, shot) = oneshot::channel();
    let mut queue = automation.captures.lock().unwrap_or_else(|e| e.into_inner());
    // Counted, not the queue's length: frame_end holds the queue apart
    // while the host reads back, and those requests still wait.
    if automation.capturing.load(SeqCst) >= MAX_WAITING {
        return None;
    }
    queue.push_back(Waiting { asked, deadline: Instant::now() + FRAME_WAIT, located: Locating::Not, reply });
    automation.capturing.fetch_add(1, SeqCst);
    Some(shot)
}

/// Never in the metadata, which has no `-` beside `=`. An image's bytes
/// could hold it only by chance; each part carries its Content-Length, so
/// a client reading by length doesn't depend on that.
pub const BOUNDARY: &str = "wheelhouse-image-7f3c9a";

/// The response's body, and what is recorded of it.
pub(super) fn finish(shot: Shot, cbor: bool) -> Option<(Vec<u8>, Recorded)> {
    let Shot { asked, pixels: mut image, readback_format, cursor, plan, crop, subtree, redacted } = shot;
    let origin = (crop.x, crop.y);
    image.make_rgba(readback_format);
    let subtree = in_image(&subtree, origin, plan.scale);
    if asked.marks {
        mark(&mut image, slice::from_ref(&subtree));
    }
    let mut encoded = Vec::new();
    if let Err(error) = encode_image(&image, asked.format, &mut encoded) {
        eprintln!("wheelhouse ingress: an image of {} couldn't be encoded: {error}", asked.id);
        return None;
    }
    let metadata =
        Metadata { schema: SCHEMA, cursor, scale: plan.scale, width: plan.width, height: plan.height, nodes: vec![subtree], redacted };
    let meta = encode(&metadata, cbor)?;
    let recorded = Recorded(to_value(&metadata).ok()?);
    Some((multipart(asked.format.content_type(), &encoded, if cbor { "application/cbor" } else { "application/json" }, &meta), recorded))
}

/// The IDs `readback`'s walk blanked, each once, in the order first drawn:
/// a placed node by its own ID, wherever it was drawn (a View inside an
/// overview tile is its own), and a cover by the deepest node of `subtree`
/// holding its centre. Past what the host could list, the node asked for
/// stands for the rest.
fn redacted(readback: Readback, subtree: &Node) -> Vec<String> {
    let Readback { blanked, covers, overflowed, .. } = readback;
    let rest = overflowed.then(|| subtree.id.clone());
    let held = covers.iter().map(|cover| holder(subtree, cover).id.clone()).chain(rest);
    let mut ids: Vec<String> = Vec::with_capacity(blanked.len() + covers.len());
    for id in blanked.into_iter().chain(held) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The deepest node under `node` (itself included) whose bounds hold
/// `cover`'s centre; `node` when none of its children's do.
fn holder<'n>(node: &'n Node, cover: &Bounds) -> &'n Node {
    let (x, y) = (cover.x + cover.width / 2, cover.y + cover.height / 2);
    let holds = |n: &&Node| n.bounds.is_some_and(|b| x >= b.x && x < b.x + b.width && y >= b.y && y < b.y + b.height);
    node.children.iter().rev().find(holds).map_or(node, |child| holder(child, cover))
}

pub fn multipart(image_type: &str, image: &[u8], meta_type: &str, meta: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(image.len() + meta.len() + 256);
    for (kind, bytes) in [(image_type, image), (meta_type, meta)] {
        body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", bytes.len()).as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn refuse(queue: &mut VecDeque<Waiting>, index: usize, status: StatusCode) {
    if let Some(waiting) = queue.remove(index) {
        let _ = waiting.reply.send(Err(status));
    }
}

/// Allocates nothing.
pub fn wanted(automation: &Automation) -> Option<Route> {
    if automation.capturing.load(SeqCst) == 0 {
        return None;
    }
    let mut queue = automation.captures.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = queue.iter_mut().find(|w| matches!(w.located, Locating::Not))?;
    waiting.located = Locating::Asked;
    Some(waiting.asked.route)
}

/// The crop and the image's size for the [`wanted`] request's node in
/// `walk`; `None` leaves the request for the frame's end to answer. A
/// Detached Card isn't cropped to its window: one in a popup is placed
/// past the window's edge.
pub fn locate(automation: &Automation, mut walk: Vec<Node>, finest: f64) -> Option<(Bounds, Plan)> {
    let mut queue = automation.captures.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = queue.iter_mut().find(|w| matches!(w.located, Locating::Asked))?;
    // Panels under their splits, as the Placement Tree has them. This
    // frame's Semantic Tree isn't built yet; the splits rarely change, and
    // a panel without its split still has its own bounds.
    let semantic = automation.published.borrow().tree.clone().unwrap_or_default();
    nest_workspaces(&mut walk, &semantic);
    let shown = match waiting.asked.route {
        Route::Window(_) => walk.first().and_then(|root| root.bounds),
        Route::Workspace(_) => None,
    };
    let found = find(&walk, &waiting.asked.id).and_then(|node| {
        let bounds = node.bounds?;
        let crop = match shown {
            Some(shown) if node.kind != Kind::Card => intersect(bounds, shown)?,
            _ => bounds,
        };
        (crop.width > 0 && crop.height > 0).then_some((node, crop))
    });
    let Some((node, crop)) = found else {
        waiting.located = Locating::Missing;
        return None;
    };
    let plan = plan(crop.width, crop.height, finest, waiting.asked.max);
    waiting.located = Locating::Found(Box::new(Located { plan, crop, subtree: node.clone() }));
    Some((crop, plan))
}

/// Serves, answers or leaves each request waiting; one without its frame
/// yet holds up none behind it. `placement` is `None` when this frame
/// built no trees: its boxes weren't annotated, so nothing is served from
/// it. Allocates nothing while none waits.
pub fn frame_end<'a>(automation: &Automation, generation: u64, placement: Option<&[Node]>, mut take: impl FnMut() -> Taken<'a>) {
    if automation.capturing.load(SeqCst) == 0 {
        return;
    }
    // Out of the lock while the host reads back, which can be slow: a
    // request arriving meanwhile waits behind these, not on the readback.
    let mut queue = mem::take(&mut *automation.captures.lock().unwrap_or_else(|e| e.into_inner()));
    // The request this frame was asked to walk and drew nothing for: it
    // goes behind the others, so it holds up none.
    let mut yielded = None;
    let mut index = 0;
    while index < queue.len() {
        let waiting = &mut queue[index];
        if automation.mode.load(SeqCst) == AUTOMATION_OFF {
            refuse(&mut queue, index, StatusCode::NOT_FOUND);
            continue;
        }
        // A client gone is noticed only here, at a frame's end; it still
        // holds a place until then, and asks for that frame.
        if waiting.reply.is_closed() {
            queue.remove(index);
            continue;
        }
        if Instant::now() >= waiting.deadline {
            refuse(&mut queue, index, StatusCode::SERVICE_UNAVAILABLE);
            continue;
        }
        let located = mem::replace(&mut waiting.located, Locating::Not);
        let Some(windows) = placement else {
            index += 1;
            continue;
        };
        let shot = match located {
            Locating::Not => None,
            Locating::Asked => {
                yielded = Some(index);
                None
            }
            Locating::Missing => {
                // A node with an ID that drew nothing: a View its panel
                // doesn't show, or one off its window. Built for a frame,
                // on request, would go here: for now, not built.
                let semantic = automation.published.borrow().tree.clone().unwrap_or_default();
                let known = find(&semantic, &waiting.asked.id).is_some() || find(windows, &waiting.asked.id).is_some();
                refuse(&mut queue, index, if known { StatusCode::CONFLICT } else { StatusCode::NOT_FOUND });
                continue;
            }
            // Rendered nothing after all: looked for again next frame. Each
            // try asks the host for a frame, so one that never renders (a
            // camera that never settles) forces frames until its deadline,
            // no longer.
            Locating::Found(located) => match take() {
                Taken::Pixels(readback) => {
                    let Located { plan, crop, subtree } = *located;
                    // The walk drew at the plan's size: a readback of another
                    // size, or short of its own, isn't that drawing.
                    let pixels = ((readback.width, readback.height) == (plan.width, plan.height)).then(|| copy(&readback)).flatten();
                    let Some(pixels) = pixels else {
                        refuse(&mut queue, index, StatusCode::INTERNAL_SERVER_ERROR);
                        continue;
                    };
                    let readback_format = readback.format;
                    let redacted = redacted(readback, &subtree);
                    Some(Shot {
                        asked: waiting.asked.clone(),
                        pixels,
                        readback_format,
                        cursor: String::new(),
                        plan,
                        crop,
                        subtree,
                        redacted,
                    })
                }
                Taken::NotNow => {
                    yielded = Some(index);
                    None
                }
            },
        };
        let Some(mut shot) = shot else {
            index += 1;
            continue;
        };
        shot.cursor = automation.cursor(generation);
        if let Some(waiting) = queue.remove(index) {
            let _ = waiting.reply.send(Ok(shot));
        }
    }
    if let Some(waiting) = yielded.and_then(|index| queue.remove(index)) {
        queue.push_back(waiting);
    }
    let mut shared = automation.captures.lock().unwrap_or_else(|e| e.into_inner());
    let newer = mem::replace(&mut *shared, queue);
    shared.extend(newer);
    let queue = shared;
    automation.capturing.store(queue.len(), SeqCst);
}

/// What `a` and `b` share; `None` when they share no pixel.
fn intersect(a: Bounds, b: Bounds) -> Option<Bounds> {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = ((a.x + a.width).min(b.x + b.width), (a.y + a.height).min(b.y + b.height));
    (x1 > x0 && y1 > y0).then_some(Bounds { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
}

/// `readback`'s pixels, copied; `None` for one shorter than its size says
/// or empty, refused rather than served part blank.
fn copy(readback: &Readback) -> Option<Pixels> {
    let len = readback.width as usize * readback.height as usize * 4;
    let Some(data) = readback.data.get(..len).filter(|data| !data.is_empty()) else {
        eprintln!("wheelhouse ingress: a readback of {}×{} came with {} bytes", readback.width, readback.height, readback.data.len());
        return None;
    };
    Some(Pixels { width: readback.width, height: readback.height, data: data.to_vec() })
}

#[cfg(test)]
mod tests;
