//! Each window's adapter, and the actions its tool asks for, queued for the
//! UI thread (docs/accessibility.md).
// Platforms without an adapter never give the handlers to one.
#![cfg_attr(not(any(target_os = "linux", target_os = "macos", target_os = "windows")), allow(dead_code))]
use std::mem::swap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(test)]
use accesskit::TreeId;
use accesskit::{Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, NodeId, Rect, TreeUpdate};
#[cfg(target_os = "windows")]
use accesskit_windows::LRESULT;

use crate::platform::{Adapter, Events, Native};
use crate::records::Record;
use crate::tree::{Model, Route};

/// Runs on any thread: it only wakes the UI thread's loop.
pub type Wake = extern "C" fn();

/// What a window's handlers share with the UI thread.
pub struct Shared {
    model: Mutex<Model>,
    /// An assistive tool wants the tree.
    active: AtomicBool,
    /// It asked for the tree before there was one: a frame should walk.
    awaiting: AtomicBool,
}

impl Shared {
    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub window: u64,
    pub node: NodeId,
    pub action: Action,
}

pub struct Queue {
    requests: Mutex<Vec<Request>>,
    wake: Option<Wake>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Vec<Request>> {
        self.requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wake(&self) {
        if let Some(wake) = self.wake {
            wake();
        }
    }
}

/// The handlers an adapter calls, on whatever thread it calls them.
pub struct Activation {
    pub shared: Arc<Shared>,
    pub queue: Arc<Queue>,
    /// The platform must be handed a tree at once (Windows): the window
    /// alone, when no frame has walked it yet.
    pub at_once: bool,
}

impl ActivationHandler for Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.shared.active.store(true, Ordering::Release);
        let mut model = self.shared.model();
        // No frame has walked the window since a tool last came: one must.
        let waits = model.is_empty();
        let tree = model.initial().or_else(|| self.at_once.then(|| model.update()));
        drop(model);
        if waits {
            self.shared.awaiting.store(true, Ordering::Release);
        }
        self.queue.wake();
        tree
    }
}

// Only AT-SPI says when a tool has left; AppKit and UI Automation don't.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Deactivation(pub Arc<Shared>);

impl DeactivationHandler for Deactivation {
    fn deactivate_accessibility(&mut self) {
        self.0.active.store(false, Ordering::Release);
        // A tool that came and went before any frame walked: no frame is owed.
        self.0.awaiting.store(false, Ordering::Release);
        self.0.model().clear();
    }
}

pub struct Actions {
    pub window: u64,
    pub queue: Arc<Queue>,
}

impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        if !matches!(request.action, Action::Click | Action::Focus) {
            return;
        }
        self.queue.lock().push(Request { window: self.window, node: request.target_node, action: request.action });
        self.queue.wake();
    }
}

/// Where a window is on its screen, in its platform's units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub outer: Rect,
    pub inner: Rect,
    pub focused: bool,
}

struct Window {
    key: u64,
    shared: Arc<Shared>,
    adapter: Option<Adapter>,
    place: Option<Place>,
}

/// Every window's adapter, and the queue their actions wait in.
pub struct Shim {
    windows: Vec<Window>,
    queue: Arc<Queue>,
    /// The queue's requests while they are routed; kept, so draining
    /// allocates nothing once it has room.
    draining: Vec<Request>,
}

impl Shim {
    pub fn new(wake: Option<Wake>) -> Shim {
        Shim {
            windows: Vec::new(),
            queue: Arc::new(Queue { requests: Mutex::new(Vec::with_capacity(16)), wake }),
            draining: Vec::with_capacity(16),
        }
    }

    fn window(&mut self, key: u64) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.key == key)
    }

    pub fn has(&self, key: u64) -> bool {
        self.windows.iter().any(|w| w.key == key)
    }

    /// Gives the window `key`, not yet open, whose Automation ID is `id`, an
    /// adapter. Without one for its platform it has a tree but no tool reads it.
    pub fn open(&mut self, key: u64, id: &str, native: Native) {
        let shared = self.shared_for(id);
        let adapter = Adapter::new(native, &shared, &self.queue, key);
        self.windows.push(Window { key, shared, adapter, place: None });
    }

    fn shared_for(&self, id: &str) -> Arc<Shared> {
        Arc::new(Shared { model: Mutex::new(Model::new(id)), active: AtomicBool::new(false), awaiting: AtomicBool::new(false) })
    }

    /// A window no platform adapter reads, whose tool the test plays: it
    /// activates at once, and asks for actions through [`Shim::queue`].
    #[cfg(test)]
    pub fn open_headless(&mut self, key: u64, id: &str) {
        let shared = self.shared_for(id);
        shared.active.store(true, Ordering::Release);
        self.windows.push(Window { key, shared, adapter: None, place: None });
    }

    pub fn keep(&mut self, keys: &[u64]) {
        self.windows.retain(|w| keys.contains(&w.key));
    }

    /// Whether some tool wants a tree, so frames should walk.
    pub fn active(&self) -> bool {
        self.windows.iter().any(|w| w.shared.active.load(Ordering::Acquire))
    }

    /// Whether a frame should run: a tool waits for its tree, or actions
    /// wait to be routed.
    pub fn pending(&self) -> bool {
        self.windows.iter().any(|w| w.shared.awaiting.load(Ordering::Acquire)) || !self.queue.lock().is_empty()
    }

    /// Takes the window's place; the adapter hears only of a change. The
    /// caller raises the events once the shim is no longer borrowed.
    pub fn place(&mut self, key: u64, place: Place) -> Option<Events> {
        let w = self.window(key)?;
        if w.place == Some(place) {
            return None;
        }
        let was = w.place.replace(place);
        let adapter = w.adapter.as_mut()?;
        if was.is_none_or(|was| was.outer != place.outer || was.inner != place.inner) {
            adapter.set_bounds(place.outer, place.inner);
        }
        if was.is_none_or(|was| was.focused != place.focused) {
            return adapter.set_focused(place.focused);
        }
        None
    }

    /// Takes a frame's walk of the window while a tool wants its tree, and
    /// sends what changed. A frame that changed nothing allocates nothing.
    /// The caller raises the events once the shim is no longer borrowed.
    ///
    /// # Safety
    /// The records, and all they point at, valid for the call.
    pub unsafe fn update(&mut self, key: u64, records: &[Record]) -> Option<Events> {
        let w = self.window(key)?;
        if !w.shared.active.load(Ordering::Acquire) {
            return None;
        }
        let moved = w.shared.model().take(records);
        let awaiting = w.shared.awaiting.swap(false, Ordering::AcqRel);
        if !(moved || awaiting) {
            return None;
        }
        // The adapter is locked first, then the model, as when it activates.
        let shared = &w.shared;
        match w.adapter.as_mut() {
            Some(adapter) => adapter.update(|| shared.model().update()),
            None => {
                drop(shared.model().update());
                None
            }
        }
    }

    /// Routes each queued action, oldest first, by its node's Automation
    /// ID; one on a node that has gone is dropped.
    pub fn drain(&mut self, mut route: impl FnMut(Route<'_>, bool)) {
        swap(&mut *self.queue.lock(), &mut self.draining);
        for request in self.draining.drain(..) {
            let Some(w) = self.windows.iter().find(|w| w.key == request.window) else { continue };
            let model = w.shared.model();
            if let Some(r) = model.route(request.node, request.action) {
                route(r, request.action == Action::Focus);
            }
        }
    }

    /// The window's answer to `WM_GETOBJECT`, if AccessKit gives one. The
    /// shim is no longer borrowed when the caller turns it into an
    /// `LRESULT`, which may send the window another.
    #[cfg(target_os = "windows")]
    pub fn get_object(&mut self, key: u64, wparam: usize, lparam: isize) -> Option<impl Into<LRESULT> + use<>> {
        self.window(key)?.adapter.as_mut()?.get_object(wparam, lparam)
    }

    /// Activates the window as its adapter would when a tool comes.
    #[cfg(test)]
    pub fn activate(&self, key: u64, at_once: bool) -> Option<TreeUpdate> {
        let w = self.windows.iter().find(|w| w.key == key)?;
        Activation { shared: Arc::clone(&w.shared), queue: Arc::clone(&self.queue), at_once }.request_initial_tree()
    }

    #[cfg(test)]
    pub fn deactivate(&self, key: u64) {
        let Some(w) = self.windows.iter().find(|w| w.key == key) else { return };
        Deactivation(Arc::clone(&w.shared)).deactivate_accessibility();
    }

    /// Asks for `action` on `node`, as the window's adapter would.
    #[cfg(test)]
    pub fn ask(&self, window: u64, node: NodeId, action: Action) {
        Actions { window, queue: Arc::clone(&self.queue) }.do_action(ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        });
    }
}
