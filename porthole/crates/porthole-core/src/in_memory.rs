use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::{
    ErrorCode, PortholeError,
    adapter::{
        Adapter, ArtifactLaunchSpec, Confidence, Correlation, LaunchOutcome, ProcessLaunchSpec, Rect, Screenshot, VideoCaptureColorSpace,
        VideoCaptureDamageKind, VideoCaptureFrame, VideoCapturePixelFormat, VideoCaptureSession, VideoCaptureSyncKind,
        VideoCaptureTimestampClock,
    },
    attention::{AttentionInfo, CursorPos},
    content_rect::{ContentRectInfo, Descent},
    display::{DisplayId, DisplayInfo, Rect as DisplayRect},
    element::{Delivery, ElementAction, ElementTarget, ElementTree, Refusal, RefusalCode, Stopped},
    input::{ButtonSpec, ClickSpec, KeyEvent, KeyStrokeSpec, PointerMoveSpec, ScrollSpec},
    permission::{SystemPermissionPromptOutcome, SystemPermissionStatus},
    placement::GeometrySnapshot,
    search::{Candidate, SearchQuery},
    surface::{PlatformSurfaceRef, SurfaceId, SurfaceInfo, SurfaceKind, SurfaceState},
    wait::{WaitCondition, WaitOutcome, WaitTimeout},
};

#[derive(Clone, Default)]
pub struct InMemoryAdapter {
    script: Arc<Mutex<Script>>,
    /// Held outside the async Mutex so the sync `capabilities()` method can
    /// read it without blocking_lock acrobatics.
    advertise_system_permission_prompt: Arc<AtomicBool>,
    /// As above, for the sync `check_selector()`.
    selector_refusal: Arc<OnceLock<String>>,
}

#[derive(Default)]
struct Script {
    next_launch_outcome: Option<Result<LaunchOutcome, PortholeError>>,
    next_screenshot: Option<Result<Screenshot, PortholeError>>,
    next_key_result: Option<Result<(), PortholeError>>,
    next_text_result: Option<Result<(), PortholeError>>,
    next_click_result: Option<Result<(), PortholeError>>,
    next_scroll_result: Option<Result<(), PortholeError>>,
    next_pointer_move_result: Option<Result<(), PortholeError>>,
    next_close_result: Option<Result<(), PortholeError>>,
    next_focus_result: Option<Result<(), PortholeError>>,
    next_wait_result: Option<Result<WaitOutcome, WaitTimeout>>,
    next_attention: Option<Result<AttentionInfo, PortholeError>>,
    next_displays: Option<Result<Vec<DisplayInfo>, PortholeError>>,
    next_system_permissions: Option<Result<Vec<SystemPermissionStatus>, PortholeError>>,
    next_search_result: Option<Result<Vec<Candidate>, PortholeError>>,
    next_surface_alive_result: Option<Result<Option<SurfaceInfo>, PortholeError>>,
    next_launch_artifact_outcome: Option<Result<LaunchOutcome, PortholeError>>,
    next_place_surface_result: Option<Result<(), PortholeError>>,
    next_snapshot_geometry: Option<Result<GeometrySnapshot, PortholeError>>,
    next_content_rect: Option<Result<ContentRectInfo, PortholeError>>,
    next_request_system_permission_prompt: Option<Result<SystemPermissionPromptOutcome, PortholeError>>,
    next_ensure_system_permission: Option<Result<(), PortholeError>>,
    next_element_action: Option<Result<Delivery, Stopped>>,
    /// Answers in order; none left is "nothing matches".
    element_actions: Vec<(SurfaceId, ElementTarget, ElementAction)>,
    launch_artifact_calls: Vec<ArtifactLaunchSpec>,
    place_surface_calls: Vec<(SurfaceId, Rect)>,
    snapshot_geometry_calls: Vec<SurfaceId>,
    content_rect_calls: Vec<SurfaceId>,
    search_calls: Vec<SearchQuery>,
    surface_alive_calls: Vec<(u32, PlatformSurfaceRef)>,

    launch_calls: Vec<ProcessLaunchSpec>,
    screenshot_calls: Vec<SurfaceId>,
    key_calls: Vec<(SurfaceId, Vec<KeyEvent>)>,
    key_stroke_calls: Vec<(SurfaceId, KeyStrokeSpec)>,
    button_calls: Vec<(SurfaceId, ButtonSpec)>,
    release_held_calls: Vec<SurfaceId>,
    text_calls: Vec<(SurfaceId, String)>,
    click_calls: Vec<(SurfaceId, ClickSpec)>,
    scroll_calls: Vec<(SurfaceId, ScrollSpec)>,
    pointer_move_calls: Vec<(SurfaceId, PointerMoveSpec)>,
    close_calls: Vec<SurfaceId>,
    focus_calls: Vec<SurfaceId>,
    wait_calls: Vec<(SurfaceId, WaitCondition)>,
    attention_calls: usize,
    displays_calls: usize,
    system_permissions_calls: usize,
    video_capture_calls: Vec<SurfaceId>,
}

struct InMemoryVideoCaptureSession {
    emitted: bool,
}

#[async_trait]
impl VideoCaptureSession for InMemoryVideoCaptureSession {
    async fn next_frame(&mut self) -> Result<Option<VideoCaptureFrame>, PortholeError> {
        if self.emitted {
            return Ok(None);
        }
        self.emitted = true;
        Ok(Some(VideoCaptureFrame {
            sequence: 1,
            timestamp_ns: 123_456_789,
            timestamp_clock: VideoCaptureTimestampClock::UnixTime,
            width: 2,
            height: 1,
            stride: 8,
            pixel_format: VideoCapturePixelFormat::Bgra8Unorm,
            color_space: VideoCaptureColorSpace::Unknown,
            sync_kind: VideoCaptureSyncKind::CpuCopyComplete,
            damage_kind: VideoCaptureDamageKind::FullFrame,
            damage_base_sequence: 1,
            dropped_before_publish: 0,
            producer_drop_count: 0,
            bytes: vec![0, 64, 128, 255, 255, 64, 128, 255],
        }))
    }
}

impl InMemoryAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    // Scripting setters — existing two retained:
    pub async fn set_next_launch_outcome(&self, v: Result<LaunchOutcome, PortholeError>) {
        self.script.lock().await.next_launch_outcome = Some(v);
    }
    pub async fn set_next_screenshot(&self, v: Result<Screenshot, PortholeError>) {
        self.script.lock().await.next_screenshot = Some(v);
    }

    // New scripting setters:
    pub async fn set_next_key_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_key_result = Some(v);
    }
    pub async fn set_next_text_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_text_result = Some(v);
    }
    pub async fn set_next_click_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_click_result = Some(v);
    }
    pub async fn set_next_scroll_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_scroll_result = Some(v);
    }
    pub async fn set_next_pointer_move_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_pointer_move_result = Some(v);
    }
    pub async fn set_next_close_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_close_result = Some(v);
    }
    pub async fn set_next_focus_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_focus_result = Some(v);
    }
    pub async fn set_next_wait_result(&self, v: Result<WaitOutcome, WaitTimeout>) {
        self.script.lock().await.next_wait_result = Some(v);
    }
    pub async fn set_next_attention(&self, v: Result<AttentionInfo, PortholeError>) {
        self.script.lock().await.next_attention = Some(v);
    }
    pub async fn set_next_displays(&self, v: Result<Vec<DisplayInfo>, PortholeError>) {
        self.script.lock().await.next_displays = Some(v);
    }
    pub async fn set_next_system_permissions(&self, v: Result<Vec<SystemPermissionStatus>, PortholeError>) {
        self.script.lock().await.next_system_permissions = Some(v);
    }
    pub async fn set_next_search_result(&self, v: Result<Vec<Candidate>, PortholeError>) {
        self.script.lock().await.next_search_result = Some(v);
    }
    pub async fn set_next_surface_alive_result(&self, v: Result<Option<SurfaceInfo>, PortholeError>) {
        self.script.lock().await.next_surface_alive_result = Some(v);
    }
    pub async fn set_next_launch_artifact_outcome(&self, v: Result<LaunchOutcome, PortholeError>) {
        self.script.lock().await.next_launch_artifact_outcome = Some(v);
    }
    pub async fn set_next_place_surface_result(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_place_surface_result = Some(v);
    }
    pub async fn set_next_snapshot_geometry(&self, v: Result<GeometrySnapshot, PortholeError>) {
        self.script.lock().await.next_snapshot_geometry = Some(v);
    }

    pub async fn set_next_element_action(&self, v: Result<Delivery, Stopped>) {
        self.script.lock().await.next_element_action = Some(v);
    }

    pub fn refuse_selectors(&self, reason: &str) {
        let _ = self.selector_refusal.set(reason.to_owned());
    }

    pub async fn element_actions(&self) -> Vec<(SurfaceId, ElementTarget, ElementAction)> {
        self.script.lock().await.element_actions.clone()
    }

    pub async fn set_next_content_rect(&self, v: Result<ContentRectInfo, PortholeError>) {
        self.script.lock().await.next_content_rect = Some(v);
    }
    pub async fn set_next_request_system_permission_prompt(&self, v: Result<SystemPermissionPromptOutcome, PortholeError>) {
        self.script.lock().await.next_request_system_permission_prompt = Some(v);
    }
    pub async fn set_next_ensure_system_permission(&self, v: Result<(), PortholeError>) {
        self.script.lock().await.next_ensure_system_permission = Some(v);
    }
    /// Toggle whether `capabilities()` advertises `"system_permission_prompt"`.
    /// Off by default — the in-memory adapter cannot really open OS prompts,
    /// so it correctly returns `capability_missing` for the route. Tests that
    /// want to script the post-capability-check path opt in here.
    pub fn set_system_permission_prompt_capability(&self, advertised: bool) {
        self.advertise_system_permission_prompt.store(advertised, Ordering::SeqCst);
    }

    // Recorders:
    pub async fn launch_calls(&self) -> Vec<ProcessLaunchSpec> {
        self.script.lock().await.launch_calls.clone()
    }
    pub async fn screenshot_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.screenshot_calls.clone()
    }
    pub async fn key_calls(&self) -> Vec<(SurfaceId, Vec<KeyEvent>)> {
        self.script.lock().await.key_calls.clone()
    }
    pub async fn key_stroke_calls(&self) -> Vec<(SurfaceId, KeyStrokeSpec)> {
        self.script.lock().await.key_stroke_calls.clone()
    }
    pub async fn button_calls(&self) -> Vec<(SurfaceId, ButtonSpec)> {
        self.script.lock().await.button_calls.clone()
    }
    pub async fn release_held_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.release_held_calls.clone()
    }
    pub async fn text_calls(&self) -> Vec<(SurfaceId, String)> {
        self.script.lock().await.text_calls.clone()
    }
    pub async fn click_calls(&self) -> Vec<(SurfaceId, ClickSpec)> {
        self.script.lock().await.click_calls.clone()
    }
    pub async fn scroll_calls(&self) -> Vec<(SurfaceId, ScrollSpec)> {
        self.script.lock().await.scroll_calls.clone()
    }
    pub async fn pointer_move_calls(&self) -> Vec<(SurfaceId, PointerMoveSpec)> {
        self.script.lock().await.pointer_move_calls.clone()
    }
    pub async fn close_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.close_calls.clone()
    }
    pub async fn focus_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.focus_calls.clone()
    }
    pub async fn wait_calls(&self) -> Vec<(SurfaceId, WaitCondition)> {
        self.script.lock().await.wait_calls.clone()
    }
    pub async fn attention_calls(&self) -> usize {
        self.script.lock().await.attention_calls
    }
    pub async fn displays_calls(&self) -> usize {
        self.script.lock().await.displays_calls
    }
    pub async fn system_permissions_calls(&self) -> usize {
        self.script.lock().await.system_permissions_calls
    }
    pub async fn search_calls(&self) -> Vec<SearchQuery> {
        self.script.lock().await.search_calls.clone()
    }
    pub async fn surface_alive_calls(&self) -> Vec<(u32, PlatformSurfaceRef)> {
        self.script.lock().await.surface_alive_calls.clone()
    }
    pub async fn launch_artifact_calls(&self) -> Vec<ArtifactLaunchSpec> {
        self.script.lock().await.launch_artifact_calls.clone()
    }
    pub async fn place_surface_calls(&self) -> Vec<(SurfaceId, Rect)> {
        self.script.lock().await.place_surface_calls.clone()
    }
    pub async fn snapshot_geometry_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.snapshot_geometry_calls.clone()
    }
    pub async fn content_rect_calls(&self) -> Vec<SurfaceId> {
        self.script.lock().await.content_rect_calls.clone()
    }

    pub fn make_default_launch_outcome(pid: u32) -> LaunchOutcome {
        let surface = SurfaceInfo {
            id: SurfaceId::new(),
            kind: SurfaceKind::Window,
            state: SurfaceState::Alive,
            title: Some("test window".to_string()),
            app_name: Some("test-app".to_string()),
            pid: Some(pid),
            parent_surface_id: None,
            platform_ref: None,
        };
        LaunchOutcome {
            surface,
            confidence: Confidence::Strong,
            correlation: Correlation::Tag,
            surface_was_preexisting: false,
        }
    }

    pub fn default_attention() -> AttentionInfo {
        AttentionInfo {
            focused_surface_id: None,
            focused_app_name: None,
            focused_display_id: None,
            cursor: CursorPos {
                x: 0.0,
                y: 0.0,
                display_id: None,
            },
            recently_active_surface_ids: vec![],
        }
    }

    pub fn default_displays() -> Vec<DisplayInfo> {
        vec![DisplayInfo {
            id: DisplayId::new("in-mem-display-0"),
            bounds: DisplayRect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            scale: 1.0,
            primary: true,
            focused: true,
        }]
    }

    /// Pre-load `next_displays` with a single display whose id matches the
    /// default `snapshot_geometry` display_id (`in-mem-display-0`) but with
    /// the given backing scale. Used by pipeline tests that exercise
    /// `CoordUnits::Physical` — one set per pipeline call (the queue is
    /// `take()`-consumed).
    pub async fn set_test_scale_for_snapshot(&self, scale: f64) {
        let mut displays = Self::default_displays();
        displays[0].scale = scale;
        let mut s = self.script.lock().await;
        s.next_displays = Some(Ok(displays));
    }
}

#[async_trait]
impl Adapter for InMemoryAdapter {
    fn name(&self) -> &'static str {
        "in-memory"
    }

    async fn launch_process(&self, spec: &ProcessLaunchSpec) -> Result<LaunchOutcome, PortholeError> {
        let mut s = self.script.lock().await;
        s.launch_calls.push(spec.clone());
        s.next_launch_outcome
            .take()
            .unwrap_or_else(|| Ok(Self::make_default_launch_outcome(4242)))
    }

    async fn screenshot(&self, surface: &SurfaceInfo) -> Result<Screenshot, PortholeError> {
        let mut s = self.script.lock().await;
        s.screenshot_calls.push(surface.id.clone());
        s.next_screenshot.take().unwrap_or_else(|| {
            Ok(Screenshot {
                png_bytes: minimal_png(),
                window_bounds_points: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 800.0,
                    h: 600.0,
                },
                content_bounds_points: None,
                scale: 2.0,
                captured_at_unix_ms: 0,
            })
        })
    }

    async fn start_video_capture(&self, surface: &SurfaceInfo) -> Result<Box<dyn VideoCaptureSession>, PortholeError> {
        self.script.lock().await.video_capture_calls.push(surface.id.clone());
        Ok(Box::new(InMemoryVideoCaptureSession { emitted: false }))
    }

    async fn key(&self, surface: &SurfaceInfo, events: &[KeyEvent]) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.key_calls.push((surface.id.clone(), events.to_vec()));
        s.next_key_result.take().unwrap_or(Ok(()))
    }

    async fn text(&self, surface: &SurfaceInfo, text: &str) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.text_calls.push((surface.id.clone(), text.to_string()));
        s.next_text_result.take().unwrap_or(Ok(()))
    }

    async fn click(&self, surface: &SurfaceInfo, spec: &ClickSpec) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.click_calls.push((surface.id.clone(), spec.clone()));
        s.next_click_result.take().unwrap_or(Ok(()))
    }

    async fn scroll(&self, surface: &SurfaceInfo, spec: &ScrollSpec) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.scroll_calls.push((surface.id.clone(), spec.clone()));
        s.next_scroll_result.take().unwrap_or(Ok(()))
    }

    async fn pointer_move(&self, surface: &SurfaceInfo, spec: &PointerMoveSpec) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.pointer_move_calls.push((surface.id.clone(), spec.clone()));
        s.next_pointer_move_result.take().unwrap_or(Ok(()))
    }

    async fn key_stroke(&self, surface: &SurfaceInfo, spec: &KeyStrokeSpec) -> Result<(), PortholeError> {
        self.script.lock().await.key_stroke_calls.push((surface.id.clone(), spec.clone()));
        Ok(())
    }

    async fn button(&self, surface: &SurfaceInfo, spec: &ButtonSpec) -> Result<(), PortholeError> {
        self.script.lock().await.button_calls.push((surface.id.clone(), spec.clone()));
        Ok(())
    }

    async fn release_held(&self, surface: &SurfaceInfo) -> Result<(), PortholeError> {
        self.script.lock().await.release_held_calls.push(surface.id.clone());
        Ok(())
    }

    async fn close(&self, surface: &SurfaceInfo) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.close_calls.push(surface.id.clone());
        s.next_close_result.take().unwrap_or(Ok(()))
    }

    async fn focus(&self, surface: &SurfaceInfo) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.focus_calls.push(surface.id.clone());
        s.next_focus_result.take().unwrap_or(Ok(()))
    }

    async fn wait(
        &self,
        surface: &SurfaceInfo,
        condition: &WaitCondition,
        _deadline: std::time::Instant,
    ) -> Result<WaitOutcome, WaitTimeout> {
        let mut s = self.script.lock().await;
        s.wait_calls.push((surface.id.clone(), condition.clone()));
        s.next_wait_result.take().unwrap_or_else(|| {
            Ok(WaitOutcome {
                condition: condition.name().to_string(),
                elapsed_ms: 0,
            })
        })
    }

    async fn attention(&self) -> Result<AttentionInfo, PortholeError> {
        let mut s = self.script.lock().await;
        s.attention_calls += 1;
        s.next_attention.take().unwrap_or_else(|| Ok(Self::default_attention()))
    }

    async fn focused_platform_surface_ref(&self) -> Result<Option<PlatformSurfaceRef>, PortholeError> {
        Ok(None)
    }

    async fn displays(&self) -> Result<Vec<DisplayInfo>, PortholeError> {
        let mut s = self.script.lock().await;
        s.displays_calls += 1;
        s.next_displays.take().unwrap_or_else(|| Ok(Self::default_displays()))
    }

    async fn system_permissions(&self) -> Result<Vec<SystemPermissionStatus>, PortholeError> {
        let mut s = self.script.lock().await;
        s.system_permissions_calls += 1;
        s.next_system_permissions.take().unwrap_or(Ok(vec![]))
    }

    async fn request_system_permission_prompt(&self, _name: &str) -> Result<SystemPermissionPromptOutcome, PortholeError> {
        let mut s = self.script.lock().await;
        s.next_request_system_permission_prompt.take().unwrap_or_else(|| {
            Err(PortholeError::new(
                ErrorCode::AdapterUnsupported,
                "in-memory adapter does not support system permission prompts",
            ))
        })
    }

    async fn ensure_system_permission(&self, _name: &str) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.next_ensure_system_permission.take().unwrap_or(Ok(()))
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<Candidate>, PortholeError> {
        let mut s = self.script.lock().await;
        s.search_calls.push(query.clone());
        s.next_search_result.take().unwrap_or_else(|| Ok(vec![]))
    }

    async fn surface_alive(&self, pid: u32, platform_ref: &PlatformSurfaceRef) -> Result<Option<SurfaceInfo>, PortholeError> {
        let mut s = self.script.lock().await;
        s.surface_alive_calls.push((pid, platform_ref.clone()));
        s.next_surface_alive_result.take().unwrap_or(Ok(None))
    }

    async fn launch_artifact(&self, spec: &ArtifactLaunchSpec) -> Result<LaunchOutcome, PortholeError> {
        let mut s = self.script.lock().await;
        s.launch_artifact_calls.push(spec.clone());
        s.next_launch_artifact_outcome
            .take()
            .unwrap_or_else(|| Ok(Self::make_default_launch_outcome(7777)))
    }

    async fn place_surface(&self, surface: &SurfaceInfo, rect: Rect) -> Result<(), PortholeError> {
        let mut s = self.script.lock().await;
        s.place_surface_calls.push((surface.id.clone(), rect));
        s.next_place_surface_result.take().unwrap_or(Ok(()))
    }

    async fn snapshot_geometry(&self, surface: &SurfaceInfo) -> Result<GeometrySnapshot, PortholeError> {
        let mut s = self.script.lock().await;
        s.snapshot_geometry_calls.push(surface.id.clone());
        s.next_snapshot_geometry.take().unwrap_or_else(|| {
            Ok(GeometrySnapshot {
                display_id: DisplayId::new("in-mem-display-0"),
                display_local: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 800.0,
                    h: 600.0,
                },
            })
        })
    }

    async fn content_rect(&self, surface: &SurfaceInfo) -> Result<ContentRectInfo, PortholeError> {
        let mut s = self.script.lock().await;
        s.content_rect_calls.push(surface.id.clone());
        s.next_content_rect.take().unwrap_or_else(|| {
            Ok(ContentRectInfo {
                rect: Rect {
                    x: 0.0,
                    y: 28.0,
                    w: 800.0,
                    h: 572.0,
                },
                role: "AXScrollArea".to_string(),
                descent: Descent::Contents,
            })
        })
    }

    async fn elements(&self, _surface: &SurfaceInfo) -> Result<ElementTree, Stopped> {
        Ok(ElementTree {
            elements: Vec::new(),
            truncated: false,
        })
    }

    fn check_selector(&self, _selector: &str) -> Result<(), Stopped> {
        match self.selector_refusal.get() {
            Some(reason) => Err(Refusal::new(RefusalCode::InvalidSelector, reason).into()),
            None => Ok(()),
        }
    }

    async fn act_on_element(&self, surface: &SurfaceInfo, target: &ElementTarget, action: &ElementAction) -> Result<Delivery, Stopped> {
        let mut s = self.script.lock().await;
        s.element_actions.push((surface.id.clone(), target.clone(), action.clone()));
        s.next_element_action.take().unwrap_or(Ok(Delivery::Executed))
    }

    fn capabilities(&self) -> Vec<&'static str> {
        // The in-memory adapter scripts outcomes for most verbs and returns
        // defaults otherwise. It does NOT resolve OS-level focus, so
        // `attention_focused_surface` is excluded.
        let mut caps = vec![
            "launch_process",
            "screenshot",
            "input_key",
            "input_text",
            "input_click",
            "input_scroll",
            "input_pointer_move",
            "wait",
            "close",
            "focus",
            "attention",
            "attention_cursor",
            "attention_focused_app",
            "attention_focused_display",
            "displays",
            "search",
            "track",
            "launch_artifact",
            "placement",
            "replace",
            "auto_dismiss",
            "content_rect",
            "elements",
        ];
        if self.advertise_system_permission_prompt.load(Ordering::SeqCst) {
            caps.push("system_permission_prompt");
        }
        caps
    }
}

fn minimal_png() -> Vec<u8> {
    const BYTES: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x62,
        0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60,
        0x82,
    ];
    BYTES.to_vec()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::adapter::RequireConfidence;

    #[tokio::test]
    async fn launch_records_call_and_returns_default_outcome() {
        let adapter = InMemoryAdapter::new();
        let spec = ProcessLaunchSpec {
            app: "/Applications/Test.app".to_string(),
            args: vec!["--help".to_string()],
            cwd: None,
            env: vec![],
            timeout: Duration::from_secs(5),
            require_confidence: RequireConfidence::Strong,
            require_fresh_surface: false,
            force_place: false,
        };
        let outcome = adapter.launch_process(&spec).await.unwrap();
        assert_eq!(outcome.confidence, Confidence::Strong);
        assert_eq!(adapter.launch_calls().await.len(), 1);
    }

    #[tokio::test]
    async fn screenshot_returns_png_bytes() {
        let adapter = InMemoryAdapter::new();
        let outcome = InMemoryAdapter::make_default_launch_outcome(1);
        let shot = adapter.screenshot(&outcome.surface).await.unwrap();
        assert!(shot.png_bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]));
    }

    #[tokio::test]
    async fn scripted_error_is_surfaced() {
        let adapter = InMemoryAdapter::new();
        adapter
            .set_next_key_result(Err(PortholeError::new(ErrorCode::SystemPermissionNeeded, "no ax")))
            .await;
        let outcome = InMemoryAdapter::make_default_launch_outcome(1);
        let err = adapter.key(&outcome.surface, &[]).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::SystemPermissionNeeded);
    }

    #[tokio::test]
    async fn key_call_is_recorded() {
        let adapter = InMemoryAdapter::new();
        let outcome = InMemoryAdapter::make_default_launch_outcome(1);
        adapter
            .key(
                &outcome.surface,
                &[KeyEvent {
                    key: "Enter".into(),
                    modifiers: vec![],
                }],
            )
            .await
            .unwrap();
        let calls = adapter.key_calls().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1[0].key, "Enter");
    }

    #[tokio::test]
    async fn attention_counter_increments() {
        let adapter = InMemoryAdapter::new();
        adapter.attention().await.unwrap();
        adapter.attention().await.unwrap();
        assert_eq!(adapter.attention_calls().await, 2);
    }

    #[tokio::test]
    async fn wait_returns_default_outcome_with_condition_tag() {
        let adapter = InMemoryAdapter::new();
        let outcome = InMemoryAdapter::make_default_launch_outcome(1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let result = adapter.wait(&outcome.surface, &WaitCondition::Exists, deadline).await.unwrap();
        assert_eq!(result.condition, "exists");
    }

    #[test]
    fn capabilities_non_empty_and_excludes_attention_focused_surface() {
        let adapter = InMemoryAdapter::new();
        let caps = adapter.capabilities();
        assert!(!caps.is_empty(), "in-memory adapter must advertise at least one capability");
        assert!(
            !caps.contains(&"attention_focused_surface"),
            "in-memory adapter must not advertise attention_focused_surface \
             because focused_platform_surface_ref() always returns None"
        );
    }

    #[tokio::test]
    async fn search_records_query_and_returns_scripted_candidates() {
        let adapter = InMemoryAdapter::new();
        let candidate = Candidate {
            ref_: "ref_abc".to_string(),
            app_name: Some("TestApp".into()),
            title: Some("t".into()),
            pid: 42,
            platform_ref: PlatformSurfaceRef::macos(7),
        };
        adapter.set_next_search_result(Ok(vec![candidate.clone()])).await;
        let result = adapter
            .search(&SearchQuery {
                app_name: Some("TestApp".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].platform_ref, PlatformSurfaceRef::macos(7));
        let calls = adapter.search_calls().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].app_name, Some("TestApp".into()));
    }

    #[tokio::test]
    async fn launch_artifact_records_call_and_returns_default() {
        let adapter = InMemoryAdapter::new();
        let spec = ArtifactLaunchSpec {
            path: "/tmp/test.pdf".into(),
            require_confidence: crate::adapter::RequireConfidence::Strong,
            require_fresh_surface: false,
            force_place: false,
            timeout: std::time::Duration::from_secs(5),
        };
        let outcome = adapter.launch_artifact(&spec).await.unwrap();
        assert_eq!(outcome.confidence, Confidence::Strong);
        let calls = adapter.launch_artifact_calls().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].path.to_str(), Some("/tmp/test.pdf"));
    }

    #[tokio::test]
    async fn place_surface_records_call() {
        let adapter = InMemoryAdapter::new();
        let info = SurfaceInfo::window(SurfaceId::new(), 1);
        let rect = crate::display::Rect {
            x: 10.0,
            y: 20.0,
            w: 300.0,
            h: 400.0,
        };
        adapter.place_surface(&info, rect).await.unwrap();
        let calls: Vec<(SurfaceId, Rect)> = adapter.place_surface_calls().await;
        assert_eq!(calls.len(), 1);
    }

    #[tokio::test]
    async fn snapshot_geometry_returns_default() {
        let adapter = InMemoryAdapter::new();
        let info = SurfaceInfo::window(SurfaceId::new(), 1);
        let snap = adapter.snapshot_geometry(&info).await.unwrap();
        assert_eq!(snap.display_local.w, 800.0);
    }

    #[tokio::test]
    async fn surface_alive_returns_scripted_outcome() {
        let adapter = InMemoryAdapter::new();
        let mut info = SurfaceInfo::window(SurfaceId::new(), 42);
        info.platform_ref = Some(PlatformSurfaceRef::macos(7));
        adapter.set_next_surface_alive_result(Ok(Some(info))).await;
        let got = adapter.surface_alive(42, &PlatformSurfaceRef::macos(7)).await.unwrap();
        assert!(got.is_some());
        let calls = adapter.surface_alive_calls().await;
        assert_eq!(calls, vec![(42, PlatformSurfaceRef::macos(7))]);
    }

    #[tokio::test]
    async fn video_capture_frame_has_explicit_metadata_defaults() {
        let adapter = InMemoryAdapter::new();
        let info = SurfaceInfo::window(SurfaceId::new(), 1);
        let mut capture = adapter.start_video_capture(&info).await.unwrap();
        let frame = capture.next_frame().await.unwrap().unwrap();

        assert_eq!(frame.timestamp_clock, VideoCaptureTimestampClock::UnixTime);
        assert_eq!(frame.color_space, VideoCaptureColorSpace::Unknown);
        assert_eq!(frame.sync_kind, VideoCaptureSyncKind::CpuCopyComplete);
        assert_eq!(frame.damage_kind, VideoCaptureDamageKind::FullFrame);
        assert_eq!(frame.damage_base_sequence, frame.sequence);
        assert_eq!(frame.dropped_before_publish, 0);
        assert_eq!(frame.producer_drop_count, 0);
    }
}

#[cfg(test)]
mod system_permission_prompt_tests {
    use super::*;
    use crate::adapter::Adapter;

    #[tokio::test]
    async fn in_memory_returns_adapter_unsupported() {
        let adapter = InMemoryAdapter::new();
        let err = adapter
            .request_system_permission_prompt("accessibility")
            .await
            .expect_err("should error");
        assert_eq!(err.code, ErrorCode::AdapterUnsupported);
    }

    #[test]
    fn in_memory_does_not_advertise_system_permission_prompt_capability() {
        let adapter = InMemoryAdapter::new();
        assert!(!adapter.capabilities().contains(&"system_permission_prompt"));
    }
}
