//! A window's elements over any xa11y provider: porthole's refs and selectors on top of xa11y's
//! nodes, and what an action came to. A platform adapter supplies the provider and the window;
//! nothing here knows the platform.
//!
//! Every call reads the application and may block: an adapter calls it off the async threads.
mod refs;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use porthole_core::{
    ErrorCode, PortholeError, SurfaceId,
    display::Rect,
    element::{Delivery, ElementAction, ElementRef, ElementRow, ElementTarget, ElementTree, Refusal, RefusalCode, Stopped},
};
use refs::{Lookup, Refs};
use xa11y_core::{
    CaptureOptions, Delivery as Sent, Element, ElementData, Error, Locator, Provider, Role, SelectorGroup, StaleReason, element::Toggled,
};

/// The most refs a refusal offers.
const CANDIDATES: usize = 10;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most elements one read answers.
    pub nodes: usize,
    /// The most refs held for one surface.
    pub refs: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            nodes: 2_000,
            refs: 10_000,
        }
    }
}

type Outcome<T> = Result<T, Stopped>;

/// The elements read through one provider, and the refs given out for them.
pub struct Elements {
    provider: Arc<dyn Provider>,
    limits: Limits,
    refs: Mutex<Refs>,
}

impl Elements {
    pub fn new(provider: Arc<dyn Provider>, limits: Limits) -> Self {
        Self {
            provider,
            limits,
            refs: Mutex::new(Refs::new(limits.refs)),
        }
    }

    pub fn provider(&self) -> &Arc<dyn Provider> {
        &self.provider
    }

    /// Reads `window` and everything in it.
    pub fn tree(&self, surface: &SurfaceId, window: &ElementData) -> Outcome<ElementTree> {
        let mut options = CaptureOptions::new();
        options.max_nodes = self.limits.nodes;
        let capture = self.element(window.clone()).capture(&options).map_err(stopped)?;
        let origin = window.bounds.map(|bounds| (f64::from(bounds.x), f64::from(bounds.y)));
        let selectors = unique_selectors(capture.nodes.iter().map(|node| node.element.data()));

        self.open(surface, window);
        let given = self.lock().give(surface, capture.nodes.iter().map(|node| node.element.clone()));
        let mut refs = Vec::with_capacity(given.len());
        for reference in given {
            refs.push(match reference {
                Ok(reference) => Some(reference),
                // Nothing tells this node from another, or it went during the read.
                Err(Error::Unsupported { .. } | Error::ElementStale { .. }) => None,
                Err(error) => return Err(stopped(error)),
            });
        }

        let mut elements = Vec::with_capacity(capture.nodes.len());
        let mut left_out = false;
        for (node, selector) in capture.nodes.iter().zip(selectors) {
            // What is under a node left out has no place to be given, so it goes with it.
            let parent = node.parent.map(|parent| refs[parent]);
            let (Some(reference), None | Some(Some(_))) = (refs[node.index], parent) else {
                refs[node.index] = None;
                left_out = true;
                continue;
            };
            let position = node
                .parent
                .and_then(|parent| capture.nodes[parent].children.iter().position(|&child| child == node.index))
                .unwrap_or(0);
            elements.push(row(node.element.data(), reference, parent.flatten(), position, selector, origin));
        }
        let unread = capture.nodes.iter().any(|node| node.children_truncated);
        Ok(ElementTree {
            elements,
            truncated: capture.truncated.any() || unread || left_out,
        })
    }

    /// Whether anything in `window` matches `selector` now.
    pub fn present(&self, window: &ElementData, selector: &str) -> Outcome<bool> {
        self.locator(window, selector).exists().map_err(stopped)
    }

    /// Does `action` to the element `target` names, and says what is known of it.
    pub fn act(&self, surface: &SurfaceId, window: &ElementData, target: &ElementTarget, action: &ElementAction) -> Outcome<Delivery> {
        self.open(surface, window);
        let element = match target {
            ElementTarget::Ref(reference) => self.by_ref(surface, window, *reference)?,
            ElementTarget::Selector(selector) => self.by_selector(surface, window, selector)?,
        };
        if !element.data().states.enabled {
            return Err(Refusal::new(RefusalCode::Disabled, format!("{} is disabled", described(element.data()))).into());
        }
        // Some apps accept an action their element doesn't offer and do nothing.
        let needed = match action {
            ElementAction::Press => "press",
            ElementAction::Set { .. } => "set_value",
            ElementAction::Focus => "focus",
        };
        let offered = &element.data().actions;
        if !offered.iter().any(|offer| offer == needed) {
            let reason = format!("{} has no {needed}; it has: {}", described(element.data()), offered.join(", "));
            return Err(Refusal::new(RefusalCode::Unsupported, reason).into());
        }
        let sent = match action {
            ElementAction::Press => element.press(),
            ElementAction::Set { value } => element.set_value(value),
            ElementAction::Focus => element.focus(),
        };
        match sent {
            Ok(()) => Ok(self.read_back(window, &element, action)),
            Err(error) if error.delivery() == Sent::NotDelivered => Err(self.with_candidates(surface, window, &element, stopped(error))),
            // It was sent, or may have been: never answered as a failure, which invites a retry.
            Err(_) => Ok(Delivery::Uncertain),
        }
    }

    fn by_selector(&self, surface: &SurfaceId, window: &ElementData, selector: &str) -> Outcome<Element> {
        let (mut found, total) = self.locator(window, selector).elements_prefix(CANDIDATES).map_err(stopped)?;
        match total {
            0 => Err(Refusal::new(RefusalCode::NotFound, format!("nothing matches {selector}")).into()),
            1 => found
                .pop()
                .ok_or_else(|| Stopped::Failed(PortholeError::new(ErrorCode::InternalError, "a match was counted but not returned"))),
            _ => {
                let refs = self.give(surface, found);
                Err(Refusal::new(RefusalCode::Ambiguous, format!("{total} elements match {selector}"))
                    .with_candidates(refs)
                    .into())
            }
        }
    }

    /// The node a ref names, read again: its actions and whether it is enabled may have changed.
    fn by_ref(&self, surface: &SurfaceId, window: &ElementData, reference: ElementRef) -> Outcome<Element> {
        let found = self.lock().find(surface, reference);
        let held = match found {
            Lookup::Held(element) => *element,
            Lookup::Evicted => {
                let reason = format!("{reference} was dropped to make room; read the window again");
                return Err(Refusal::new(RefusalCode::Evicted, reason).into());
            }
            Lookup::Unknown => {
                return Err(Refusal::new(RefusalCode::UnknownRef, format!("this surface gave out no {reference}")).into());
            }
        };
        if let Err(error) = held.check_alive() {
            return Err(self.with_candidates(surface, window, &held, stopped(error)));
        }
        Ok(self.reread(window, &held).unwrap_or(held))
    }

    /// `element`'s node as it is now; none when it is the window itself or can't be read.
    fn reread(&self, window: &ElementData, element: &Element) -> Option<Element> {
        let same_role = self.locator(window, element.data().role.to_snake_case()).elements().ok()?;
        same_role.into_iter().find(|found| found.same_as(element).unwrap_or(false))
    }

    fn read_back(&self, window: &ElementData, element: &Element, action: &ElementAction) -> Delivery {
        let seen = match action {
            // Nothing about a pressed element says it was pressed; the caller's `expect` does.
            ElementAction::Press => false,
            ElementAction::Set { value } => self
                .reread(window, element)
                .is_some_and(|now| now.data().value.as_ref() == Some(value)),
            ElementAction::Focus => self.reread(window, element).is_some_and(|now| now.data().states.focused),
        };
        if seen { Delivery::Confirmed } else { Delivery::Executed }
    }

    /// Adds, to a refusal for a node that has gone, the elements now like it.
    fn with_candidates(&self, surface: &SurfaceId, window: &ElementData, gone: &Element, stop: Stopped) -> Stopped {
        let Stopped::Refused(refusal) = stop else { return stop };
        let stale = matches!(
            refusal.code,
            RefusalCode::Removed | RefusalCode::ProcessExited | RefusalCode::ProcessRestarted | RefusalCode::IdentityChanged
        );
        let selector = by_id(gone.data()).or_else(|| by_name(gone.data()));
        let Some(selector) = selector.filter(|_| stale) else {
            return refusal.into();
        };
        let found = self
            .locator(window, &selector)
            .elements_prefix(CANDIDATES)
            .map(|(found, _)| found)
            .unwrap_or_default();
        let candidates = self.give(surface, found);
        refusal.with_candidates(candidates).into()
    }

    /// Refs for `found`; one whose node goes meanwhile is left out.
    fn give(&self, surface: &SurfaceId, found: Vec<Element>) -> Vec<ElementRef> {
        self.lock().give(surface, found).into_iter().flatten().collect()
    }

    /// Starts a surface's refs, and lets go of those of windows that have closed: nothing says
    /// when one does, and only a new surface adds to what is held.
    fn open(&self, surface: &SurfaceId, window: &ElementData) {
        let others = {
            let refs = self.lock();
            if refs.knows(surface) {
                return;
            }
            refs.windows()
        };
        // Asking an application may block, so not while holding the lock.
        let closed: Vec<_> = others
            .into_iter()
            .filter(|(_, window)| matches!(window.check_alive(), Err(Error::ElementStale { .. })))
            .collect();
        let mut refs = self.lock();
        for (surface, _) in &closed {
            refs.close(surface);
        }
        refs.open(surface, self.element(window.clone()));
    }

    fn element(&self, data: ElementData) -> Element {
        Element::new(data, Arc::clone(&self.provider))
    }

    fn locator(&self, window: &ElementData, selector: &str) -> Locator {
        Locator::new(Arc::clone(&self.provider), Some(window.clone()), selector)
    }

    fn lock(&self) -> MutexGuard<'_, Refs> {
        self.refs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Refuses a selector that can't be read.
pub fn check_selector(selector: &str) -> Outcome<()> {
    SelectorGroup::parse(selector).map(drop).map_err(stopped)
}

/// xa11y's error as porthole's answer: a refusal where nothing was done and the caller can act
/// on why, else a failure.
pub fn stopped(error: Error) -> Stopped {
    let reason = error.to_string();
    let code = match &error {
        Error::ElementStale { reason, .. } => match reason {
            StaleReason::Removed => RefusalCode::Removed,
            StaleReason::ProcessExited => RefusalCode::ProcessExited,
            StaleReason::ProcessRestarted => RefusalCode::ProcessRestarted,
            StaleReason::Evicted => RefusalCode::Evicted,
            _ => RefusalCode::IdentityChanged,
        },
        Error::InvalidSelector { .. } => RefusalCode::InvalidSelector,
        Error::SelectorNotMatched { .. } => RefusalCode::NotFound,
        Error::ActionNotSupported { .. } | Error::TextValueNotSupported | Error::Unsupported { .. } => RefusalCode::Unsupported,
        Error::PermissionDenied { .. } => return Stopped::Failed(PortholeError::new(ErrorCode::SystemPermissionNeeded, reason)),
        _ => return Stopped::Failed(PortholeError::new(ErrorCode::InternalError, reason)),
    };
    Refusal::new(code, reason).into()
}

fn row(
    data: &ElementData,
    reference: ElementRef,
    parent: Option<ElementRef>,
    position: usize,
    selector: Option<String>,
    origin: Option<(f64, f64)>,
) -> ElementRow {
    let bounds = data.bounds.zip(origin).map(|(bounds, (x, y))| Rect {
        x: f64::from(bounds.x) - x,
        y: f64::from(bounds.y) - y,
        w: f64::from(bounds.width),
        h: f64::from(bounds.height),
    });
    ElementRow {
        reference,
        parent,
        position,
        role: data.role.to_snake_case().to_owned(),
        name: data.name.clone(),
        value: data.value.clone(),
        description: data.description.clone(),
        placeholder: data.placeholder.clone(),
        selector,
        enabled: data.states.enabled,
        focused: data.states.focused,
        selected: data.states.selected,
        checked: data.states.checked.map(|checked| match checked {
            Toggled::On => "on",
            Toggled::Off => "off",
            Toggled::Mixed => "mixed",
        }),
        expanded: data.states.expanded,
        bounds,
        actions: data.actions.clone(),
    }
}

/// For each element, the first of its id and its role and name that no other element shares.
fn unique_selectors<'a>(elements: impl Iterator<Item = &'a ElementData>) -> Vec<Option<String>> {
    let spelled: Vec<_> = elements.map(|data| [by_id(data), by_name(data)]).collect();
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for selector in spelled.iter().flatten().flatten() {
        *uses.entry(selector).or_default() += 1;
    }
    spelled
        .iter()
        .map(|ways| ways.iter().flatten().find(|selector| uses[selector.as_str()] == 1).cloned())
        .collect()
}

fn by_id(data: &ElementData) -> Option<String> {
    Some(format!("[stable_id={}]", quoted(data.stable_id.as_deref()?)?))
}

fn by_name(data: &ElementData) -> Option<String> {
    if data.role == Role::Unknown {
        return None;
    }
    Some(format!("{}[name={}]", data.role.to_snake_case(), quoted(data.name.as_deref()?)?))
}

/// `text` as a selector's value. The grammar has no escape, so text with both quotes has none.
fn quoted(text: &str) -> Option<String> {
    match (text.is_empty(), text.contains('\''), text.contains('"')) {
        (true, ..) | (_, true, true) => None,
        (_, false, _) => Some(format!("'{text}'")),
        (_, true, false) => Some(format!("\"{text}\"")),
    }
}

fn described(data: &ElementData) -> String {
    let role = data.role.to_snake_case();
    data.name
        .as_ref()
        .map_or_else(|| role.to_owned(), |name| format!("{role} \"{name}\""))
}

#[cfg(test)]
mod tests;
