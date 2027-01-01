//! A window's elements, through xa11y's UI Automation provider.
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use porthole_core::{
    ErrorCode, PortholeError,
    display::Rect,
    element::{Delivery, ElementAction, ElementTarget, ElementTree, Stopped},
    surface::{SurfaceId, SurfaceInfo},
};
use porthole_elements::{Elements, Limits, stopped};
use windows_sys::Win32::Foundation::HWND;
use xa11y_core::{ElementData, Error, Provider};
use xa11y_windows::WindowsProvider;

use crate::native::{WindowsAdapter, window_scale};

const LISTED_WITHIN: Duration = Duration::from_secs(1);

pub async fn tree(adapter: &WindowsAdapter, surface: &SurfaceInfo) -> Result<ElementTree, Stopped> {
    let scale = window_scale(adapter.resolve(surface)?)?;
    let mut tree = within(adapter, surface, |elements, surface, window| elements.tree(surface, window)).await?;
    // UI Automation answers in physical pixels.
    for bounds in tree.elements.iter_mut().filter_map(|element| element.bounds.as_mut()) {
        *bounds = logical(*bounds, scale);
    }
    Ok(tree)
}

pub async fn present(adapter: &WindowsAdapter, surface: &SurfaceInfo, selector: &str) -> Result<bool, Stopped> {
    let selector = selector.to_owned();
    within(adapter, surface, move |elements, _, window| elements.present(window, &selector)).await
}

pub async fn act(
    adapter: &WindowsAdapter,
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
    adapter: &WindowsAdapter,
    surface: &SurfaceInfo,
    call: impl FnOnce(&Elements, &SurfaceId, &ElementData) -> Result<T, Stopped> + Send + 'static,
) -> Result<T, Stopped> {
    adapter.desktop()?;
    let hwnd = adapter.resolve(surface)? as usize;
    let pid = surface
        .pid
        .ok_or_else(|| PortholeError::new(ErrorCode::CapabilityMissing, "elements: surface has no pid"))?;
    let (id, shared) = (surface.id.clone(), Arc::clone(&adapter.elements));
    let window = blocking({
        let shared = Arc::clone(&shared);
        move || window(started(&shared)?.provider().as_ref(), pid, hwnd as HWND)
    })
    .await;
    // The handle named the tracked window before UI Automation looked it up; if it still does,
    // the window found is that one and not a later window given the same handle.
    adapter.resolve(surface)?;
    let window = window?;
    blocking(move || call(started(&shared)?, &id, &window)).await
}

async fn blocking<T: Send + 'static>(call: impl FnOnce() -> Result<T, Stopped> + Send + 'static) -> Result<T, Stopped> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| PortholeError::new(ErrorCode::InternalError, format!("elements: {error}")))?
}

fn started(shared: &OnceLock<Elements>) -> Result<&Elements, Stopped> {
    if let Some(elements) = shared.get() {
        return Ok(elements);
    }
    let provider = crate::automation::leaving_focus_alone(WindowsProvider::new)?.map_err(stopped)?;
    Ok(shared.get_or_init(|| Elements::new(Arc::new(provider), Limits::default())))
}

/// xa11y's reading of the window with this handle. UI Automation may take a moment to list a
/// window that has just opened.
fn window(provider: &dyn Provider, pid: u32, hwnd: HWND) -> Result<ElementData, Stopped> {
    let deadline = Instant::now() + LISTED_WITHIN;
    loop {
        if let Some(window) = listed(provider, pid, hwnd)? {
            return Ok(window);
        }
        if Instant::now() >= deadline {
            return Err(PortholeError::new(ErrorCode::InternalError, "UI Automation doesn't list this window").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn listed(provider: &dyn Provider, pid: u32, hwnd: HWND) -> Result<Option<ElementData>, Stopped> {
    let windows = match provider.app_by_pid(pid).and_then(|app| provider.app_windows(&app)) {
        Ok(windows) => windows,
        Err(Error::SelectorNotMatched { .. }) => return Ok(None),
        Err(error) => return Err(stopped(error)),
    };
    let handle = format!("{:#x}", hwnd as usize);
    let named = |window: &ElementData| window.raw.get("native_window_handle").and_then(|held| held.as_str()) == Some(&handle);
    Ok(windows.into_iter().find(named))
}

fn logical(physical: Rect, scale: f64) -> Rect {
    Rect {
        x: physical.x / scale,
        y: physical.y / scale,
        w: physical.w / scale,
        h: physical.h / scale,
    }
}

#[cfg(test)]
#[path = "elements_tests.rs"]
mod tests;
