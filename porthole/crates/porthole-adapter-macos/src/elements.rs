//! A Mac window's elements, through xa11y.
#![cfg(target_os = "macos")]

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use porthole_core::{
    ErrorCode, PortholeError,
    element::{Delivery, ElementAction, ElementTarget, ElementTree, Refusal, RefusalCode, Stopped},
    surface::{SurfaceId, SurfaceInfo},
};
use porthole_elements::{Elements, Limits, stopped};
use xa11y_core::{App, ElementData, Provider, strip_bidi};
use xa11y_macos::MacOSProvider;

use crate::{
    MacOsAdapter,
    ax::{AxElement, AxElementRef},
    close_focus,
    permissions::{ensure_accessibility_granted, ensure_screen_recording_granted},
};

pub async fn tree(adapter: &MacOsAdapter, surface: &SurfaceInfo) -> Result<ElementTree, Stopped> {
    within(adapter, surface, |elements, surface, window| elements.tree(surface, window)).await
}

pub async fn present(adapter: &MacOsAdapter, surface: &SurfaceInfo, selector: &str) -> Result<bool, Stopped> {
    let selector = selector.to_owned();
    within(adapter, surface, move |elements, _, window| elements.present(window, &selector)).await
}

pub async fn act(
    adapter: &MacOsAdapter,
    surface: &SurfaceInfo,
    target: &ElementTarget,
    action: &ElementAction,
) -> Result<Delivery, Stopped> {
    let (target, action) = (target.clone(), action.clone());
    within(adapter, surface, move |elements, surface, window| {
        elements.act(surface, window, &target, &action)
    })
    .await
}

/// Runs `call` on the surface's window, off the async threads: every read waits on the app.
async fn within<T: Send + 'static>(
    adapter: &MacOsAdapter,
    surface: &SurfaceInfo,
    call: impl FnOnce(&Elements, &SurfaceId, &ElementData) -> Result<T, Stopped> + Send + 'static,
) -> Result<T, Stopped> {
    ensure_accessibility_granted(adapter)?;
    // From macOS 26 an app's window contents are only readable with this one too.
    ensure_screen_recording_granted(adapter)?;
    let missing = |what: &str| PortholeError::new(ErrorCode::CapabilityMissing, format!("elements: surface has no {what}"));
    let pid = surface.pid.ok_or_else(|| missing("pid"))?;
    let number = surface.macos_cg_window_id().ok_or_else(|| missing("cg_window_id"))?;
    let (id, shared) = (surface.id.clone(), Arc::clone(&adapter.elements));
    tokio::task::spawn_blocking(move || {
        let elements = started(&shared)?;
        let window = window(elements.provider(), pid, number)?;
        call(elements, &id, &window)
    })
    .await
    .map_err(|error| PortholeError::new(ErrorCode::InternalError, format!("elements: {error}")))?
}

fn started(shared: &OnceLock<Elements>) -> Result<&Elements, Stopped> {
    if let Some(elements) = shared.get() {
        return Ok(elements);
    }
    let provider = MacOSProvider::new().map_err(stopped)?;
    Ok(shared.get_or_init(|| Elements::new(Arc::new(provider), Limits::default())))
}

/// What tells one window of an app from another in both readings of it.
#[derive(Debug)]
struct Frame {
    title: Option<String>,
    position: (f64, f64),
    size: (f64, f64),
}

/// xa11y's reading of the window numbered `number`. xa11y doesn't say a window's number, so the
/// window is found by number here and xa11y's is the one with the same title and frame; two that
/// both have them can't be told apart, and neither is used.
fn window(provider: &Arc<dyn Provider>, pid: u32, number: u32) -> Result<ElementData, Stopped> {
    let native = i32::try_from(pid).map_err(|_| PortholeError::new(ErrorCode::InvalidArgument, format!("no process has pid {pid}")))?;
    let wanted = close_focus::with_ax_window_by_cg_id(native, number, frame)?;
    let app = App::by_pid_with(Arc::clone(provider), pid, Duration::ZERO).map_err(stopped)?;
    let mut alike = app
        .windows()
        .map_err(stopped)?
        .into_iter()
        .map(|window| window.data().clone())
        .filter(|window| is_at(window, &wanted));
    match (alike.next(), alike.next()) {
        (Some(window), None) => Ok(window),
        (None, _) => Err(PortholeError::new(ErrorCode::InternalError, "the window changed while it was being read; try again").into()),
        (Some(_), Some(_)) => {
            let reason = "another window of this app has the same title, place and size; move one of them";
            Err(Refusal::new(RefusalCode::Ambiguous, reason).into())
        }
    }
}

fn frame(window: AxElementRef) -> Result<Frame, PortholeError> {
    // SAFETY: `with_ax_window_by_cg_id` keeps the window alive for this call.
    let read = unsafe { AxElement::with_borrowed(window, |window| window.get_position().zip(window.get_size())) };
    let (position, size) = read.ok_or_else(|| PortholeError::new(ErrorCode::CapabilityMissing, "elements: the window has no frame"))?;
    Ok(Frame {
        // SAFETY: as above.
        title: unsafe { crate::ax::copy_string_borrowed(window, "AXTitle") },
        position,
        size,
    })
}

/// Whether `window` has this frame, to the whole points xa11y rounds to.
fn is_at(window: &ElementData, wanted: &Frame) -> bool {
    let near = |whole: f64, exact: f64| (whole - exact).abs() <= 1.0;
    // xa11y names an untitled window by its description, so only a title is compared.
    let title = wanted.title.as_deref().map(strip_bidi).filter(|title| !title.is_empty());
    title.is_none_or(|title| window.name.as_deref() == Some(&*title))
        && window.bounds.is_some_and(|bounds| {
            near(bounds.x.into(), wanted.position.0)
                && near(bounds.y.into(), wanted.position.1)
                && near(bounds.width.into(), wanted.size.0)
                && near(bounds.height.into(), wanted.size.1)
        })
}
