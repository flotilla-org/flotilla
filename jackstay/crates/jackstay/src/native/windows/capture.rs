//! Windows.Graphics.Capture sessions publishing into a Jackstay arena (#28,
//! placement decided in #23).
//!
//! The host (Porthole) authorizes and selects a window, creates its
//! `GraphicsCaptureItem` and hands it over as a [`CaptureTarget`] with a
//! [`CapturePolicy`]. Jackstay owns everything after that: its own D3D11
//! device, a free-threaded frame pool of two buffers, the session, the
//! immediate copy (cropped to the client area) into its shared pool, fences
//! and adapter identity. Each WGC buffer is copied and returned at once; it is
//! never leased to a consumer.
//!
//! Lifecycle:
//! - Resize: a new content size recreates the frame pool; a new output size
//!   reconfigures the arena (a new pool generation that consumers install;
//!   frames they hold keep their old pool).
//! - `GraphicsCaptureItem.Closed`: terminal. Publication stops; nothing
//!   restarts it.
//! - Lock or RDP disconnect: [`CaptureState::Paused`]; frames are dropped and
//!   capture resumes when the desktop returns. Not a failure.
//! - Device loss (for example after an RDP reconnect): a new device, session
//!   and arena. [`CaptureStatus::epoch`] advances and the new
//!   [`Publication`] carries the new adapter LUID; consumers attach again.
//! - A device that cannot share fences publishes through the CPU arena
//!   instead, reported as [`PublicationMode::Cpu`].
//!
//! Frame-pool events run on system thread-pool threads. All device context
//! use happens under one lock per capture, and teardown closes WGC objects
//! outside that lock.

mod desktop;
mod scale;
mod window;

use std::{
    fmt,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use ::windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus,
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::{D3D11_BOX, D3D11_TEXTURE2D_DESC, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{IInspectable, Interface},
};
pub use desktop::{DesktopMonitor, DesktopUnavailable, SessionDesktop, SessionState};

use super::{
    AdapterInfo, AdapterSelection, D3d11CapturedFrame, D3d11Device, failure,
    publisher::{MAP_TIMEOUT, Publisher, Readback, Staged, lock},
    setup::D3d11Producer,
    video::VideoPublication,
};
use crate::{acquisition::arena::ArenaProducer, error::Result, model::PixelFormat};

/// Device recovery retries (at the watch interval) before the capture fails.
const RECOVERY_ATTEMPTS: u32 = 300;

/// Whether this system has Windows.Graphics.Capture.
#[must_use]
pub fn is_supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

/// The capture item for a window (`IGraphicsCaptureItemInterop::CreateForWindow`).
/// The host selects and authorizes the window; this only creates the item.
pub fn capture_item_for_window(window: HWND) -> Result<GraphicsCaptureItem> {
    let interop =
        ::windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|error| failure("capture-item", error))?;
    // SAFETY: CreateForWindow validates the window handle.
    unsafe { interop.CreateForWindow(window) }.map_err(|error| failure("capture-item", error))
}

/// `Windows.UI.Composition.IVisual`, the default interface of `Visual`.
const IID_IVISUAL: ::windows::core::GUID = ::windows::core::GUID::from_u128(0x117e202d_a859_4c89_873b_c2aa566788e3);

/// `IGraphicsCaptureItemStatics`' vtable with its one method typed. The
/// `windows` crate types `CreateFromVisual` only with its `UI_Composition`
/// feature, which this build does not enable; the WinRT ABI is fixed.
#[repr(C)]
struct CaptureItemStaticsVtbl {
    base: ::windows::core::IInspectable_Vtbl,
    create_from_visual:
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> ::windows::core::HRESULT,
}

/// A capture item for a `Windows.UI.Composition.Visual`, such as the root
/// visual a WebView2 composition controller renders into, passed as any of
/// its interfaces (`visual.cast::<IInspectable>()`). The visual must be in a
/// tree the compositor renders (attached to a target); its owner keeps the
/// compositor's thread pumping. Capture it with [`CaptureTarget::item`].
pub fn capture_item_for_visual(visual: &IInspectable) -> Result<GraphicsCaptureItem> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: QueryInterface on a live object, into a local out pointer.
    unsafe { visual.query(&IID_IVISUAL, &mut raw) }
        .ok()
        .map_err(|error| failure("capture-item", format!("not a composition visual: {error}")))?;
    // SAFETY: QueryInterface returned an owned IVisual reference.
    let visual = unsafe { IInspectable::from_raw(raw) };
    let statics = ::windows::core::factory::<GraphicsCaptureItem, ::windows::Graphics::Capture::IGraphicsCaptureItemStatics>()
        .map_err(|error| failure("capture-item", error))?;
    let mut item = std::ptr::null_mut();
    // SAFETY: the statics' vtable has this layout in the WinRT ABI; both
    // pointers are live and the out pointer is a local.
    unsafe {
        let vtable = &**statics.as_raw().cast::<*const CaptureItemStaticsVtbl>();
        (vtable.create_from_visual)(statics.as_raw(), visual.as_raw(), &mut item).ok()
    }
    .map_err(|error| failure("capture-item", error))?;
    // SAFETY: an owned GraphicsCaptureItem reference on success.
    Ok(unsafe { GraphicsCaptureItem::from_raw(item) })
}

/// What to capture: the host's item, and the window it was created for when
/// the published image should be cropped to that window's client area.
#[derive(Clone)]
pub struct CaptureTarget {
    item: GraphicsCaptureItem,
    window: Option<HWND>,
}

impl fmt::Debug for CaptureTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureTarget")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

impl CaptureTarget {
    /// Publish the whole captured content.
    #[must_use]
    pub fn item(item: GraphicsCaptureItem) -> Self {
        Self { item, window: None }
    }

    /// Publish `window`'s client area. `item` must have been created for it.
    #[must_use]
    pub fn window_client_area(item: GraphicsCaptureItem, window: HWND) -> Self {
        Self {
            item,
            window: Some(window),
        }
    }
}

/// The yellow capture border WGC draws around a captured window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderPolicy {
    /// Leave the system default (a border).
    Show,
    /// Ask for borderless capture; keep capturing with a border if refused.
    #[default]
    PreferHidden,
    /// Ask for borderless capture; fail to start if it is refused.
    RequireHidden,
}

/// The published image size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputSize {
    /// The captured region's own size (a resize reconfigures the arena).
    #[default]
    Source,
    /// Scale down, preserving aspect, to fit within this size; never scale up.
    Fit { max_width: u32, max_height: u32 },
    /// Always this size: the region is scaled to fit, preserving aspect,
    /// centred on black. Resizes do not reconfigure the arena.
    Fixed { width: u32, height: u32 },
}

/// How to publish frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PublicationPreference {
    /// Shared D3D11 textures and fences, or CPU publication (reported) if
    /// the device cannot share fences.
    #[default]
    D3d11,
    /// CPU publication even where fences work.
    Cpu,
}

/// Arena sizing for a capture's publications.
#[derive(Debug, Clone, Copy)]
pub struct CaptureArena {
    /// Pool slots (at most [`super::MAX_POOL_SLOTS`] for D3D11).
    pub resource_capacity: u32,
    pub retained_history: u32,
    pub producer_reserve: u32,
    pub memory_budget: u64,
    pub max_incarnations: u32,
    pub drain_timeout: Duration,
}

impl Default for CaptureArena {
    fn default() -> Self {
        Self {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 1,
            memory_budget: 768 * 1024 * 1024,
            max_incarnations: 8,
            drain_timeout: Duration::from_secs(5),
        }
    }
}

/// Host policy for a capture (#23): cursor, border acceptability, minimum
/// update interval and output size, plus the device and arena to use.
#[derive(Debug, Clone)]
pub struct CapturePolicy {
    pub cursor: bool,
    pub border: BorderPolicy,
    /// Frames are delivered at most this often (Windows 11 24H2+; reported
    /// in the status notes where unsupported).
    pub min_update_interval: Option<Duration>,
    pub output_size: OutputSize,
    /// The device's adapter. After device loss, `Default` picks the new
    /// default; a named LUID that no longer exists fails the capture.
    pub adapter: AdapterSelection,
    pub publication: PublicationPreference,
    pub arena: CaptureArena,
    /// Desktop availability; `None` uses [`SessionDesktop`].
    pub desktop: Option<Arc<dyn DesktopMonitor>>,
    /// How often lock/disconnect and device removal are checked.
    pub watch_interval: Duration,
}

impl Default for CapturePolicy {
    fn default() -> Self {
        Self {
            cursor: true,
            border: BorderPolicy::default(),
            min_update_interval: None,
            output_size: OutputSize::default(),
            adapter: AdapterSelection::default(),
            publication: PublicationPreference::default(),
            arena: CaptureArena::default(),
            desktop: None,
            watch_interval: Duration::from_millis(100),
        }
    }
}

/// Where frames are published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicationMode {
    D3d11 {
        adapter: AdapterInfo,
    },
    /// CPU publication, and why (fences unavailable, or requested).
    Cpu {
        adapter: AdapterInfo,
        reason: String,
    },
}

/// The arena a capture currently publishes into. Serve it with
/// [`super::setup::serve_d3d11`] or [`crate::acquisition::socket::serve_cpu`].
#[derive(Clone)]
pub enum Publication {
    D3d11(D3d11Producer),
    Cpu(Arc<Mutex<ArenaProducer>>),
}

impl fmt::Debug for Publication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::D3d11(_) => "Publication::D3d11",
            Self::Cpu(_) => "Publication::Cpu",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureState {
    Running,
    /// The desktop cannot be seen; frames are dropped until it returns.
    Paused(DesktopUnavailable),
    /// The device was lost; a new one will be created (after the desktop
    /// returns, if it is also unavailable).
    Recovering {
        reason: String,
    },
    /// The item closed (its window went away). Terminal.
    Closed,
    /// The host stopped the capture. Terminal.
    Stopped,
    /// Terminal failure.
    Failed(String),
}

impl CaptureState {
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Closed | Self::Stopped | Self::Failed(_))
    }
}

#[derive(Debug, Clone)]
pub struct CaptureStatus {
    pub state: CaptureState,
    /// Advances when device loss replaces the publication.
    pub epoch: u64,
    pub mode: PublicationMode,
    /// The current published size.
    pub size: (u32, u32),
    pub frames_published: u64,
    /// Frames not published: pool exhaustion, a pending reconfiguration, a
    /// paused desktop or an empty client area.
    pub frames_dropped: u64,
    /// Whether WGC draws its border (None until known).
    pub border_shown: Option<bool>,
    /// Policy settings the system could not apply.
    pub notes: Vec<String>,
    /// Increments on every status change; see [`WgcCapture::wait_for_change`].
    pub revision: u64,
}

/// The newest frame not yet published, kept when publication dropped it, so a
/// static window still publishes once capacity or a paused replacement frees.
struct Deferred {
    texture: ID3D11Texture2D,
    size: (u32, u32),
    timestamp_ns: u64,
}

/// One device, frame pool, session and publication.
struct Engine {
    id: u64,
    device: Arc<D3d11Device>,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame_token: i64,
    content_size: SizeInt32,
    publisher: Publisher,
    scaler: Option<scale::Scaler>,
    /// The newest published timestamp: an older frame is never published
    /// after a newer one.
    last_timestamp: u64,
    /// A copy of the newest dropped frame, and whether it still awaits
    /// publication.
    deferred: Option<Deferred>,
    deferred_pending: bool,
}

// SAFETY: WinRT capture objects are agile; D3D11 objects are free-threaded
// and their context use is serialized by the capture lock (see D3d11Device).
unsafe impl Send for Engine {}

impl Engine {
    fn close(self) {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
        self.publisher.stop();
    }

    /// Keep a copy of a dropped frame for [`retry_deferred`].
    fn defer(&mut self, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<()> {
        let size = frame.size();
        if self.deferred.as_ref().is_none_or(|deferred| deferred.size != size) {
            let mut texture = None;
            let desc = super::texture_desc(size.0, size.1, super::dxgi_format(PixelFormat::Bgra8Unorm)?, false);
            // SAFETY: description and out pointer are live locals.
            unsafe { self.device.raw().CreateTexture2D(&desc, None, Some(&mut texture)) }
                .map_err(|error| failure("capture-defer", error))?;
            self.deferred = Some(Deferred {
                texture: texture.ok_or_else(|| failure("capture-defer", "no texture"))?,
                size,
                timestamp_ns,
            });
        }
        let deferred = self.deferred.as_mut().expect("created above");
        deferred.timestamp_ns = timestamp_ns;
        let region = D3D11_BOX {
            left: frame.left,
            top: frame.top,
            front: 0,
            right: frame.left + size.0,
            bottom: frame.top + size.1,
            back: 1,
        };
        // SAFETY: both textures belong to this device; the context is locked.
        unsafe {
            self.device
                .context()
                .CopySubresourceRegion(&deferred.texture, 0, 0, 0, 0, &frame.texture, 0, Some(&region));
        }
        self.deferred_pending = true;
        Ok(())
    }
}

struct Inner {
    target: CaptureTarget,
    policy: CapturePolicy,
    engine: Option<Engine>,
    publication: Option<Publication>,
    video: Option<VideoPublication>,
    status: CaptureStatus,
    closed_token: Option<i64>,
    lost: Option<String>,
    recovery_attempts: u32,
    /// Something the watcher must handle before its next interval: a new
    /// device loss, closure or a stop.
    wake: bool,
}

// SAFETY: as Engine; the item is agile and the HWND is only passed to Win32.
unsafe impl Send for Inner {}

struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
    stop: AtomicBool,
    closed: AtomicBool,
    next_engine: AtomicU64,
    /// Watch-loop iterations, for tests of its pacing.
    watch_iterations: AtomicU64,
}

impl Shared {
    fn update(&self, inner: &mut Inner, change: impl FnOnce(&mut CaptureStatus)) {
        change(&mut inner.status);
        inner.status.revision += 1;
        self.changed.notify_all();
    }

    fn wake(&self, inner: &mut Inner) {
        inner.wake = true;
        self.changed.notify_all();
    }
}

/// A running capture; see the module docs. Dropping it stops the capture.
pub struct WgcCapture {
    shared: Arc<Shared>,
    watcher: Option<JoinHandle<()>>,
}

impl fmt::Debug for WgcCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WgcCapture").field("status", &self.status()).finish_non_exhaustive()
    }
}

fn timestamp_ns(frame: &Direct3D11CaptureFrame) -> u64 {
    // SystemRelativeTime counts 100 ns QPC-derived ticks.
    frame
        .SystemRelativeTime()
        .map_or(0, |time: TimeSpan| u64::try_from(time.Duration).unwrap_or(0).saturating_mul(100))
}

fn frame_texture(frame: &Direct3D11CaptureFrame) -> ::windows::core::Result<ID3D11Texture2D> {
    let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
    // SAFETY: the frame's surface is a live DXGI surface.
    unsafe { access.GetInterface() }
}

/// The output size and placement for a region `(left, top, width, height)`.
/// Empty regions and limits count as one pixel, so no plan is ever empty.
fn plan(policy: OutputSize, region: (u32, u32, u32, u32)) -> ((u32, u32), Option<scale::Placement>) {
    let (width, height) = (region.2.max(1), region.3.max(1));
    let fit = |max_width: u32, max_height: u32| {
        let scale = (f64::from(max_width) / f64::from(width)).min(f64::from(max_height) / f64::from(height));
        (
            ((f64::from(width) * scale).round() as u32).clamp(1, max_width),
            ((f64::from(height) * scale).round() as u32).clamp(1, max_height),
        )
    };
    match policy {
        OutputSize::Source => ((width, height), None),
        OutputSize::Fit { max_width, max_height } => {
            let (max_width, max_height) = (max_width.max(1), max_height.max(1));
            if width <= max_width && height <= max_height {
                ((width, height), None)
            } else {
                let size = fit(max_width, max_height);
                (
                    size,
                    Some(scale::Placement {
                        left: 0.0,
                        top: 0.0,
                        width: size.0 as f32,
                        height: size.1 as f32,
                    }),
                )
            }
        }
        OutputSize::Fixed {
            width: out_width,
            height: out_height,
        } => {
            let out = (out_width.max(1), out_height.max(1));
            if (width, height) == out {
                return (out, None);
            }
            let inner = fit(out.0, out.1);
            (
                out,
                Some(scale::Placement {
                    left: ((out.0 - inner.0) / 2) as f32,
                    top: ((out.1 - inner.1) / 2) as f32,
                    width: inner.0 as f32,
                    height: inner.1 as f32,
                }),
            )
        }
    }
}

impl WgcCapture {
    /// Start capturing. Fails if WGC is unsupported, the device cannot be
    /// created, or [`BorderPolicy::RequireHidden`] cannot be met. A failed
    /// start leaves no handler on the host's item.
    pub fn start(target: CaptureTarget, policy: CapturePolicy) -> Result<Self> {
        if !is_supported() {
            return Err(failure("capture-start", "Windows.Graphics.Capture is not supported"));
        }
        if policy.arena.resource_capacity > super::MAX_POOL_SLOTS {
            return Err(failure("capture-start", "resource capacity exceeds the D3D11 pool limit"));
        }
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                target,
                policy,
                engine: None,
                publication: None,
                video: None,
                status: CaptureStatus {
                    state: CaptureState::Running,
                    epoch: 0,
                    mode: PublicationMode::Cpu {
                        adapter: AdapterInfo {
                            luid: super::AdapterLuid(0),
                            description: String::new(),
                            vendor_id: 0,
                            device_id: 0,
                            software: false,
                        },
                        reason: "not started".to_owned(),
                    },
                    size: (0, 0),
                    frames_published: 0,
                    frames_dropped: 0,
                    border_shown: None,
                    notes: Vec::new(),
                    revision: 0,
                },
                closed_token: None,
                lost: None,
                recovery_attempts: 0,
                wake: false,
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            next_engine: AtomicU64::new(1),
            watch_iterations: AtomicU64::new(0),
        });
        {
            let mut inner = lock(&shared.inner);
            let weak = Arc::downgrade(&shared);
            let token = inner
                .target
                .item
                .Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                    if let Some(shared) = weak.upgrade() {
                        shared.closed.store(true, Ordering::SeqCst);
                        shared.wake(&mut lock(&shared.inner));
                    }
                    Ok(())
                }))
                .map_err(|error| failure("capture-closed-event", error))?;
            match Self::create_engine(&shared, &mut inner) {
                Ok(engine) => {
                    inner.closed_token = Some(token);
                    Self::install(&shared, &mut inner, engine);
                }
                Err(error) => {
                    let _ = inner.target.item.RemoveClosed(token);
                    return Err(error);
                }
            }
        }
        let watcher = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("jackstay-wgc-watch".to_owned())
                .spawn(move || watch(&shared))
        };
        match watcher {
            Ok(watcher) => Ok(Self {
                shared,
                watcher: Some(watcher),
            }),
            Err(error) => {
                drop(Self { shared, watcher: None });
                Err(failure("capture-watch", error))
            }
        }
    }

    fn create_engine(shared: &Arc<Shared>, inner: &mut Inner) -> Result<Engine> {
        let policy = &inner.policy;
        let device = Arc::new(D3d11Device::new(policy.adapter)?);
        let dxgi: IDXGIDevice = device.raw().cast().map_err(|error| failure("capture-device", error))?;
        // SAFETY: plain interop wrapping of a live DXGI device.
        let winrt_device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|device| device.cast())
            .map_err(|error| failure("capture-device", error))?;
        let item = &inner.target.item;
        // A minimized window can report an empty size: the pool and arena
        // start at one pixel and follow the first real frame.
        let mut content_size = item.Size().map_err(|error| failure("capture-item-size", error))?;
        content_size.Width = content_size.Width.max(1);
        content_size.Height = content_size.Height.max(1);
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content_size)
                .map_err(|error| failure("capture-frame-pool", error))?;
        let session = match pool.CreateCaptureSession(item) {
            Ok(session) => session,
            Err(error) => {
                let _ = pool.Close();
                return Err(failure("capture-session", error));
            }
        };
        let mut frame_token = None;
        let result = (|| {
            let mut notes = Vec::new();
            if let Err(error) = session.SetIsCursorCaptureEnabled(policy.cursor) {
                notes.push(format!("cursor capture setting unavailable: {error}"));
            }
            let border_shown = match policy.border {
                BorderPolicy::Show => true,
                BorderPolicy::PreferHidden | BorderPolicy::RequireHidden => {
                    let allowed = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                        .and_then(|operation| operation.join())
                        .is_ok_and(|status| status == AppCapabilityAccessStatus::Allowed);
                    let hidden = allowed && session.SetIsBorderRequired(false).is_ok();
                    if !hidden {
                        if policy.border == BorderPolicy::RequireHidden {
                            return Err(failure("capture-border", "borderless capture was refused"));
                        }
                        notes.push("borderless capture unavailable; the border is shown".to_owned());
                    }
                    !hidden
                }
            };
            if let Some(interval) = policy.min_update_interval {
                let ticks = i64::try_from(interval.as_nanos() / 100).unwrap_or(i64::MAX);
                if let Err(error) = session.SetMinUpdateInterval(TimeSpan { Duration: ticks }) {
                    notes.push(format!("minimum update interval unavailable: {error}"));
                }
            }
            let region = window::client_region(inner.target.window, content_size.Width as u32, content_size.Height as u32);
            let (size, _) = plan(policy.output_size, region);
            let (publisher, mode) = Publisher::new(&device, &policy.arena, policy.publication, size)?;
            if let Publisher::D3d11 { mirror, .. } = &publisher {
                // A new CPU consumer wakes the watcher, which primes the
                // mirror, rather than waiting for its next interval.
                let weak = Arc::downgrade(shared);
                mirror.writer.mirror().on_prime(move || {
                    if let Some(shared) = weak.upgrade() {
                        shared.wake(&mut lock(&shared.inner));
                    }
                });
            }
            let id = shared.next_engine.fetch_add(1, Ordering::Relaxed);
            let weak: Weak<Shared> = Arc::downgrade(shared);
            frame_token = Some(
                pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                    move |pool, _| {
                        if let (Some(pool), Some(shared)) = (pool.as_ref(), weak.upgrade()) {
                            on_frame(&shared, id, pool);
                        }
                        Ok(())
                    },
                ))
                .map_err(|error| failure("capture-frame-event", error))?,
            );
            session.StartCapture().map_err(|error| failure("capture-start", error))?;
            Ok((notes, border_shown, size, publisher, mode, id))
        })();
        let (notes, border_shown, size, publisher, mode, id) = match result {
            Ok(parts) => parts,
            Err(error) => {
                if let Some(token) = frame_token {
                    let _ = pool.RemoveFrameArrived(token);
                }
                let _ = session.Close();
                let _ = pool.Close();
                return Err(error);
            }
        };
        inner.status.notes = notes;
        inner.status.border_shown = Some(border_shown);
        inner.status.mode = mode;
        inner.status.size = size;
        Ok(Engine {
            id,
            device,
            winrt_device,
            pool,
            session,
            frame_token: frame_token.expect("registered above"),
            content_size,
            publisher,
            scaler: None,
            last_timestamp: 0,
            deferred: None,
            deferred_pending: false,
        })
    }

    fn install(shared: &Shared, inner: &mut Inner, engine: Engine) {
        inner.publication = Some(engine.publisher.publication());
        inner.video = Some(engine.publisher.video());
        inner.engine = Some(engine);
        shared.update(inner, |status| {
            status.epoch += 1;
            status.state = CaptureState::Running;
        });
    }

    #[must_use]
    pub fn status(&self) -> CaptureStatus {
        lock(&self.shared.inner).status.clone()
    }

    /// The current publication and its epoch. After device loss a new epoch
    /// replaces it; the old one is stopped and drains as consumers leave.
    #[must_use]
    pub fn publication(&self) -> Option<(u64, Publication)> {
        let inner = lock(&self.shared.inner);
        inner.publication.clone().map(|publication| (inner.status.epoch, publication))
    }

    /// The current publication as a v3 video track and its epoch: its
    /// descriptor offers `d3d11` (with the CPU mirror as `cpu`) or `cpu`
    /// alone, and [`VideoPublication::serve`] serves the admitted form. After
    /// device loss a new epoch replaces it, as for [`Self::publication`].
    #[must_use]
    pub fn video(&self) -> Option<(u64, VideoPublication)> {
        let inner = lock(&self.shared.inner);
        inner.video.clone().map(|video| (inner.status.epoch, video))
    }

    /// Wait until the status revision passes `revision`, or the timeout.
    #[must_use]
    pub fn wait_for_change(&self, revision: u64, timeout: Duration) -> CaptureStatus {
        let inner = lock(&self.shared.inner);
        let (inner, _) = self
            .shared
            .changed
            .wait_timeout_while(inner, timeout, |inner| inner.status.revision <= revision)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.status.clone()
    }

    /// Treat the device as removed now. Exercises the recovery a host sees
    /// after a real removal (for example an RDP reconnect), without removing
    /// the device.
    pub fn simulate_device_loss(&self, reason: &str) {
        let mut inner = lock(&self.shared.inner);
        inner.lost = Some(reason.to_owned());
        self.shared.wake(&mut inner);
    }

    /// How many times the lock/loss watcher has run, for checks that it
    /// sleeps between intervals.
    #[doc(hidden)]
    #[must_use]
    pub fn watch_iterations(&self) -> u64 {
        self.shared.watch_iterations.load(Ordering::SeqCst)
    }

    /// Stop capturing and publication. Consumers keep held frames; hosts
    /// drain each publication with its `poll_shutdown_ready`.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake(&mut lock(&self.shared.inner));
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        let (engine, token, item) = {
            let mut inner = lock(&self.shared.inner);
            let engine = inner.engine.take();
            if let Some(engine) = &engine {
                engine.publisher.stop();
            }
            let token = inner.closed_token.take();
            if !inner.status.state.is_terminal() {
                self.shared.update(&mut inner, |status| status.state = CaptureState::Stopped);
            }
            (engine, token, inner.target.item.clone())
        };
        if let Some(token) = token {
            let _ = item.RemoveClosed(token);
        }
        if let Some(engine) = engine {
            engine.close();
        }
    }
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Record a staging outcome for the engine it came from.
fn record(shared: &Shared, inner: &mut Inner, engine_id: u64, result: Result<Staged>) {
    let Some(engine) = inner.engine.as_mut().filter(|engine| engine.id == engine_id) else {
        return;
    };
    match result {
        Ok(Staged::Published) => {
            engine.deferred_pending = false;
            let size = engine.publisher.size();
            shared.update(inner, |status| {
                status.frames_published += 1;
                status.size = size;
            });
        }
        Ok(Staged::Dropped) => shared.update(inner, |status| status.frames_dropped += 1),
        Ok(Staged::Readback(_)) => unreachable!("readbacks are finished before recording"),
        Err(error) => {
            if let Some(reason) = engine.device.removed_reason() {
                inner.lost = Some(format!("device removed: {reason}"));
                shared.wake(inner);
            } else {
                let message = error.to_string();
                engine.publisher.stop();
                shared.update(inner, |status| status.state = CaptureState::Failed(message));
                shared.wake(inner);
            }
        }
    }
}

/// Stage `frame` on the engine; keep a copy if publication drops it. Also
/// queue its mirror copy while CPU consumers are served.
fn stage(engine: &mut Engine, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<(Staged, Option<Readback>)> {
    let staged = engine.publisher.stage(&engine.device, frame, timestamp_ns)?;
    match staged {
        Staged::Published => engine.last_timestamp = timestamp_ns,
        Staged::Dropped => engine.defer(frame, timestamp_ns)?,
        Staged::Readback(_) => {}
    }
    let mirror = engine.publisher.mirror(&engine.device, frame, timestamp_ns)?;
    Ok((staged, mirror))
}

/// Map a mirror copy without the capture lock, then publish it.
fn finish_mirror_readback(shared: &Shared, engine_id: u64, device: &D3d11Device, mut readback: Readback) {
    let mapped = readback.map(device, MAP_TIMEOUT);
    let mut guard = lock(&shared.inner);
    let inner = &mut *guard;
    let Some(engine) = inner.engine.as_mut().filter(|engine| engine.id == engine_id) else {
        return;
    };
    if let Err(error) = engine.publisher.cpu_mut().finish_mirror(readback, mapped) {
        record(shared, inner, engine_id, Err(error));
    }
}

/// Copy the newest published frame into the mirror when a CPU consumer has
/// just begun, or while the mirror's last copy was dropped: the content may
/// not change again.
fn prime_mirror(shared: &Shared, inner: &mut Inner) {
    if inner.status.state != CaptureState::Running || inner.lost.is_some() {
        return;
    }
    let Some(engine) = inner.engine.as_mut() else {
        return;
    };
    let engine_id = engine.id;
    if let Err(error) = engine.publisher.prime(&engine.device) {
        record(shared, inner, engine_id, Err(error));
    }
}

/// Map a CPU readback without the capture lock, then publish it unless a
/// newer frame or another engine got there first.
fn finish_readback(shared: &Shared, engine_id: u64, device: &D3d11Device, mut readback: Readback) {
    let mapped = readback.map(device, MAP_TIMEOUT);
    let mut guard = lock(&shared.inner);
    let inner = &mut *guard;
    let Some(engine) = inner.engine.as_mut().filter(|engine| engine.id == engine_id) else {
        return;
    };
    let Publisher::Cpu(cpu) = &mut engine.publisher else {
        unreachable!("readbacks come from CPU publishers")
    };
    let timestamp_ns = readback.timestamp_ns;
    let result = match mapped {
        Err(error) => {
            cpu.abandon(readback);
            Err(error)
        }
        Ok(()) if timestamp_ns <= engine.last_timestamp => {
            cpu.abandon(readback);
            Ok(Staged::Dropped)
        }
        Ok(()) => cpu.finish(readback),
    };
    if matches!(result, Ok(Staged::Published)) {
        engine.last_timestamp = timestamp_ns;
    }
    record(shared, inner, engine_id, result);
}

fn on_frame(shared: &Shared, engine_id: u64, pool: &Direct3D11CaptureFramePool) {
    let mut guard = lock(&shared.inner);
    // Drain under the lock, so overlapping callbacks handle frames in
    // arrival order. Older buffers go straight back to WGC.
    let mut latest = None;
    while let Ok(frame) = pool.TryGetNextFrame() {
        if let Some(previous) = latest.replace(frame) {
            let _ = Direct3D11CaptureFrame::Close(&previous);
        }
    }
    let Some(frame) = latest else {
        return;
    };
    let inner = &mut *guard;
    let result = stage_captured(inner, engine_id, &frame);
    // The queued copies were the buffer's last use: return it to WGC now.
    let _ = frame.Close();
    match result {
        None => {}
        Some(Ok((Staged::Readback(readback), _))) => {
            let device = Arc::clone(&inner.engine.as_ref().expect("staged engine").device);
            drop(guard);
            finish_readback(shared, engine_id, &device, readback);
        }
        Some(Ok((staged, mirror))) => {
            record(shared, inner, engine_id, Ok(staged));
            if let Some(readback) = mirror {
                let device = Arc::clone(&inner.engine.as_ref().expect("staged engine").device);
                drop(guard);
                finish_mirror_readback(shared, engine_id, &device, readback);
            }
        }
        Some(Err(error)) => record(shared, inner, engine_id, Err(error)),
    }
}

/// `None` when the frame belongs to a retired engine.
fn stage_captured(inner: &mut Inner, engine_id: u64, frame: &Direct3D11CaptureFrame) -> Option<Result<(Staged, Option<Readback>)>> {
    let running = inner.status.state == CaptureState::Running && inner.lost.is_none();
    let engine = inner.engine.as_mut().filter(|engine| engine.id == engine_id)?;
    if !running {
        return Some(Ok((Staged::Dropped, None)));
    }
    let timestamp = timestamp_ns(frame);
    if timestamp != 0 && timestamp <= engine.last_timestamp {
        return Some(Ok((Staged::Dropped, None)));
    }
    Some((|| -> Result<(Staged, Option<Readback>)> {
        let content = frame.ContentSize().map_err(|error| failure("capture-frame", error))?;
        let texture = frame_texture(frame).map_err(|error| failure("capture-frame", error))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: GetDesc fills a local structure.
        unsafe { texture.GetDesc(&mut desc) };
        if content.Width > 0
            && content.Height > 0
            && (content.Width != engine.content_size.Width || content.Height != engine.content_size.Height)
        {
            // The next frames arrive at the new size; this one still fits
            // its old buffer.
            engine
                .pool
                .Recreate(&engine.winrt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)
                .map_err(|error| failure("capture-frame-pool", error))?;
            engine.content_size = content;
        }
        let visible = (
            (content.Width.max(0) as u32).min(desc.Width),
            (content.Height.max(0) as u32).min(desc.Height),
        );
        if visible.0 == 0 || visible.1 == 0 {
            return Ok((Staged::Dropped, None));
        }
        let region = window::client_region(inner.target.window, visible.0, visible.1);
        if region.2 == 0 || region.3 == 0 {
            return Ok((Staged::Dropped, None));
        }
        let (size, placement) = plan(inner.policy.output_size, region);
        let source = match placement {
            None => D3d11CapturedFrame::cropped(texture, region.0, region.1, region.2, region.3)?,
            Some(placement) => {
                if engine.scaler.is_none() {
                    engine.scaler = Some(scale::Scaler::new(&engine.device)?);
                }
                let scaler = engine.scaler.as_mut().expect("created above");
                D3d11CapturedFrame::new(scaler.render(&engine.device, &texture, region, size, placement)?)
            }
        };
        stage(engine, &source, timestamp)
    })())
}

/// Publish the kept copy of a dropped frame once publication can take it:
/// capacity freed, or a replacement paused for capacity completed. A static
/// window sends no new frame to retry with.
fn retry_deferred(shared: &Shared, inner: &mut Inner) {
    if inner.status.state != CaptureState::Running || inner.lost.is_some() {
        return;
    }
    let Some(engine) = inner.engine.as_mut().filter(|engine| engine.deferred_pending) else {
        return;
    };
    let engine_id = engine.id;
    let deferred = engine.deferred.as_ref().expect("pending deferred frame");
    let (texture, timestamp) = (deferred.texture.clone(), deferred.timestamp_ns);
    let frame = D3d11CapturedFrame::new(texture);
    let result = match engine.publisher.stage(&engine.device, &frame, timestamp) {
        Ok(Staged::Readback(mut readback)) => {
            // Rare: the watcher maps under the capture lock.
            let cpu = engine.publisher.cpu_mut();
            match readback.map(&engine.device, MAP_TIMEOUT) {
                Ok(()) => cpu.finish(readback),
                Err(error) => {
                    cpu.abandon(readback);
                    Err(error)
                }
            }
        }
        Ok(Staged::Dropped) => return,
        Ok(Staged::Published) => engine
            .publisher
            .mirror_now(&engine.device, &frame, timestamp)
            .map(|()| Staged::Published),
        Err(error) => Err(error),
    };
    if matches!(result, Ok(Staged::Published)) {
        engine.last_timestamp = engine.last_timestamp.max(timestamp);
    }
    record(shared, inner, engine_id, result);
}

/// Lock/disconnect, device removal, recovery, deferred publication, mirror
/// priming and item closure, once per `watch_interval` unless woken for a new
/// event.
fn watch(shared: &Arc<Shared>) {
    let (desktop, interval) = {
        let inner = lock(&shared.inner);
        (
            inner.policy.desktop.clone().unwrap_or_else(|| Arc::new(SessionDesktop)),
            inner.policy.watch_interval,
        )
    };
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        shared.watch_iterations.fetch_add(1, Ordering::SeqCst);
        let unavailable = desktop.unavailable();
        let mut retired = None;
        {
            let mut guard = lock(&shared.inner);
            let inner = &mut *guard;
            inner.wake = false;
            if inner.status.state.is_terminal() {
                retired = inner.engine.take();
                drop(guard);
                if let Some(engine) = retired {
                    engine.close();
                }
                return;
            }
            // WGC's Closed event was not observed for a destroyed window on
            // Beaufort (#28), so a window target is also checked directly.
            let window_gone = inner
                .target
                .window
                // SAFETY: IsWindow accepts any value, including stale handles.
                .is_some_and(|window| !unsafe { ::windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(window)) }.as_bool());
            if shared.closed.load(Ordering::SeqCst) || window_gone {
                let source = if shared.closed.load(Ordering::SeqCst) {
                    "item Closed event"
                } else {
                    "window destroyed (IsWindow)"
                };
                retired = inner.engine.take();
                // Consumers see the terminal state no later than the status.
                if let Some(engine) = &retired {
                    engine.publisher.stop();
                }
                shared.update(inner, |status| {
                    status.state = CaptureState::Closed;
                    status.notes.push(format!("closed: {source}"));
                });
            } else {
                if inner.lost.is_none()
                    && let Some(reason) = inner.engine.as_ref().and_then(|engine| engine.device.removed_reason())
                {
                    inner.lost = Some(format!("device removed: {reason}"));
                }
                match (&inner.lost, unavailable) {
                    (_, Some(reason)) => {
                        if inner.status.state != CaptureState::Paused(reason) {
                            shared.update(inner, |status| status.state = CaptureState::Paused(reason));
                        }
                    }
                    (Some(reason), None) if !matches!(inner.status.state, CaptureState::Recovering { .. }) => {
                        let reason = reason.clone();
                        shared.update(inner, |status| status.state = CaptureState::Recovering { reason });
                        retired = inner.engine.take();
                    }
                    (Some(_), None) => {}
                    (None, None) => {
                        if inner.status.state != CaptureState::Running {
                            shared.update(inner, |status| status.state = CaptureState::Running);
                        }
                        retry_deferred(shared, inner);
                        prime_mirror(shared, inner);
                    }
                }
            }
        }
        // WGC objects close outside the capture lock: an in-flight frame
        // callback may be waiting for it.
        if let Some(engine) = retired {
            engine.close();
        }
        {
            let mut guard = lock(&shared.inner);
            let inner = &mut *guard;
            if matches!(inner.status.state, CaptureState::Recovering { .. }) && unavailable.is_none() {
                match WgcCapture::create_engine(shared, inner) {
                    Ok(engine) => {
                        inner.lost = None;
                        inner.recovery_attempts = 0;
                        WgcCapture::install(shared, inner, engine);
                    }
                    // Adapters can be in flux just after a reconnect: retry
                    // for a while before giving up.
                    Err(error) if inner.recovery_attempts < RECOVERY_ATTEMPTS => {
                        inner.recovery_attempts += 1;
                        let reason = format!("device recovery attempt {} failed: {error}", inner.recovery_attempts);
                        shared.update(inner, |status| status.state = CaptureState::Recovering { reason });
                    }
                    Err(error) => {
                        let message = format!("device recovery failed: {error}");
                        shared.update(inner, |status| status.state = CaptureState::Failed(message));
                    }
                }
            }
            if inner.status.state.is_terminal() {
                continue;
            }
            // Sleep for the interval unless something new needs handling. A
            // loss that is already known (paused or recovering) waits too.
            let _ = shared
                .changed
                .wait_timeout_while(guard, interval, |inner| {
                    !shared.stop.load(Ordering::SeqCst) && !shared.closed.load(Ordering::SeqCst) && !inner.wake
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OutputSize, plan};

    #[test]
    fn plans_are_never_empty() {
        for policy in [
            OutputSize::Source,
            OutputSize::Fit {
                max_width: 0,
                max_height: 0,
            },
            OutputSize::Fit {
                max_width: 80,
                max_height: 0,
            },
            OutputSize::Fixed { width: 0, height: 0 },
            OutputSize::Fixed { width: 64, height: 64 },
        ] {
            for region in [(0, 0, 0, 0), (3, 4, 0, 90), (0, 0, 160, 0), (0, 0, 160, 80)] {
                let ((width, height), _) = plan(policy, region);
                assert!(width >= 1 && height >= 1, "{policy:?} {region:?} -> {width}x{height}");
            }
        }
        assert_eq!(
            plan(
                OutputSize::Fit {
                    max_width: 80,
                    max_height: 80
                },
                (0, 0, 160, 80)
            )
            .0,
            (80, 40)
        );
        assert_eq!(plan(OutputSize::Fixed { width: 64, height: 64 }, (0, 0, 160, 80)).0, (64, 64));
    }
}
