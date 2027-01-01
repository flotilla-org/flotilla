//! Live checks on an interactive desktop, against a window of a child process:
//! `buck2 run //porthole:porthole-adapter-windows-unittest -- elements --ignored --test-threads 1`.
//! They take the foreground for a few seconds, and give it back.
use std::{
    ffi::OsStr,
    mem::zeroed,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    time::{Duration, Instant},
};

use porthole_core::{
    adapter::Adapter,
    element::{ElementRow, Refusal, RefusalCode},
    search::SearchQuery,
    wait::{LastObserved, WaitCondition, WaitTimeout},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::COLOR_WINDOW,
    System::Threading::CREATE_NO_WINDOW,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

use super::*;
use crate::native::foreground;

const TITLE: &str = "PORTHOLE_ELEMENTS_FIXTURE_TITLE";
const SAVE: usize = 1;
const REPLACE: usize = 2;
const REPLACED: usize = 3;
const STATUS: usize = 4;
const LATER: usize = 5;

#[test]
fn bounds_are_in_the_windows_logical_points() {
    let physical = Rect {
        x: 150.0,
        y: 75.0,
        w: 300.0,
        h: 30.0,
    };
    let expected = Rect {
        x: 100.0,
        y: 50.0,
        w: 200.0,
        h: 20.0,
    };
    assert_eq!(logical(physical, 1.5), expected);
}

/// A window of ours in front, so that what the tests see in front is not the user's own doing;
/// what was in front comes back after.
struct Front {
    app: App,
    was: usize,
}

impl Front {
    async fn take() -> Self {
        let was = foreground_and_pointer().0;
        let app = App::start().await;
        app.adapter.focus(&app.surface).await.unwrap();
        Self { app, was }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        if foreground_and_pointer().0 == self.app.hwnd() as usize {
            // Windows lets the process in front pass that on; ours may only ask.
            unsafe { SetForegroundWindow(self.was as HWND) };
        }
    }
}

struct App {
    child: Child,
    adapter: WindowsAdapter,
    surface: SurfaceInfo,
}

impl App {
    async fn start() -> Self {
        let title = format!("porthole elements fixture {}", uuid::Uuid::new_v4());
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "elements::tests::fixture", "--ignored", "--nocapture"])
            .env(TITLE, &title)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let adapter = WindowsAdapter::new();
        let query = SearchQuery {
            title_pattern: Some(title),
            ..SearchQuery::default()
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        let found = loop {
            if let Some(found) = adapter.search(&query).await.unwrap().pop() {
                break found;
            }
            assert!(Instant::now() < deadline, "the fixture showed no window");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let surface = adapter.surface_alive(found.pid, &found.platform_ref).await.unwrap().unwrap();
        let app = Self { child, adapter, surface };
        // UI Automation may list a window a moment after it opens.
        app.wait("button[name='Save']", Duration::from_secs(5)).await.unwrap();
        app
    }

    async fn rows(&self) -> Vec<ElementRow> {
        self.adapter.elements(&self.surface).await.unwrap().elements
    }

    async fn row(&self, role: &str, name: &str) -> ElementRow {
        let rows = self.rows().await;
        let found = rows.iter().find(|row| row.role == role && row.name.as_deref() == Some(name));
        found.unwrap_or_else(|| panic!("no {role} {name} in {rows:#?}")).clone()
    }

    async fn act(&self, target: &str, action: ElementAction) -> Result<Delivery, Stopped> {
        self.adapter
            .act_on_element(&self.surface, &ElementTarget::from(target), &action)
            .await
    }

    async fn refusal(&self, target: &str, action: ElementAction) -> Refusal {
        match self.act(target, action).await {
            Err(Stopped::Refused(refusal)) => refusal,
            other => panic!("{target} was not refused: {other:?}"),
        }
    }

    async fn wait(&self, selector: &str, within: Duration) -> Result<u64, WaitTimeout> {
        let condition = WaitCondition::Element { selector: selector.into() };
        let waited = self.adapter.wait(&self.surface, &condition, Instant::now() + within).await;
        waited.map(|outcome| outcome.elapsed_ms)
    }

    fn hwnd(&self) -> HWND {
        self.adapter.resolve(&self.surface).unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn set(value: &str) -> ElementAction {
    ElementAction::Set { value: value.into() }
}

fn foreground_and_pointer() -> (usize, (i32, i32)) {
    let mut pointer = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pointer);
        (foreground() as usize, (pointer.x, pointer.y))
    }
}

#[tokio::test]
#[ignore = "needs an interactive desktop"]
async fn pressing_and_setting_work_behind_another_window() {
    let app = App::start().await;
    // Windows lets an app just launched bring itself forward once, and this may be it.
    app.act("button[name='Replace']", ElementAction::Press).await.unwrap();
    app.wait("button[name='New']", Duration::from_secs(5)).await.unwrap();
    let front = Front::take().await;
    let before = foreground_and_pointer();
    assert_eq!(before.0, front.app.hwnd() as usize);

    assert_eq!(
        app.act("text_field[name='Name']", set("Zoë & co")).await.unwrap(),
        Delivery::Confirmed
    );
    assert_eq!(app.row("text_field", "Name").await.value.as_deref(), Some("Zoë & co"));
    assert_eq!(app.row("check_box", "Remember").await.checked, Some("off"));
    app.act("check_box[name='Remember']", ElementAction::Press).await.unwrap();
    assert_eq!(app.row("check_box", "Remember").await.checked, Some("on"));

    assert!(app.rows().await.iter().all(|row| row.name.as_deref() != Some("Saved")));
    let save = app.row("button", "Save").await.reference.to_string();
    assert_eq!(app.act(&save, ElementAction::Press).await.unwrap(), Delivery::Executed);
    let took = app.wait("static_text[name='Saved']", Duration::from_secs(5)).await.unwrap();
    assert!(took >= 300, "it was there after {took} ms, before the app showed it");
    app.wait("static_text[name='Saved']", Duration::ZERO).await.unwrap();

    assert_eq!(foreground_and_pointer(), before, "the fixture is {:?}", app.hwnd());
}

#[tokio::test]
#[ignore = "needs an interactive desktop"]
async fn bounds_are_measured_from_the_window_as_clicks_are() {
    let app = App::start().await;
    let window = app.rows().await[0].bounds.unwrap();
    assert_eq!((window.x, window.y), (0.0, 0.0));
    let save = app.row("button", "Save").await.bounds.unwrap();
    let point = crate::native::screen_point(app.hwnd(), save.x + save.w / 2.0, save.y + save.h / 2.0).unwrap();
    let under = unsafe { FindWindowExW(app.hwnd(), null_mut(), null_mut(), wide("Save").as_ptr()) };
    assert!(crate::native::covers(under, point), "{save:?} is not where Save is");
}

#[tokio::test]
#[ignore = "needs an interactive desktop"]
async fn what_cannot_be_done_is_refused() {
    let app = App::start().await;
    let code = |refusal: Refusal| refusal.code;
    assert!(matches!(app.adapter.check_selector("[["), Err(Stopped::Refused(r)) if r.code == RefusalCode::InvalidSelector));
    assert_eq!(code(app.refusal("[[", ElementAction::Press).await), RefusalCode::InvalidSelector);
    assert_eq!(
        code(app.refusal("button[name='None']", ElementAction::Press).await),
        RefusalCode::NotFound
    );
    let same = app.refusal("button[name='Same']", ElementAction::Press).await;
    assert_eq!((same.code, same.candidates.len()), (RefusalCode::Ambiguous, 2));
    assert_eq!(
        code(app.refusal("button[name='Off']", ElementAction::Press).await),
        RefusalCode::Disabled
    );
    assert_eq!(code(app.refusal("button[name='Save']", set("x")).await), RefusalCode::Unsupported);
    assert_eq!(
        code(app.refusal("text_field[name='Fixed']", set("x")).await),
        RefusalCode::Unsupported
    );
    assert_eq!(
        code(app.refusal("static_text[name='Name']", ElementAction::Press).await),
        RefusalCode::Unsupported
    );
    assert_eq!(code(app.refusal("e999999", ElementAction::Press).await), RefusalCode::UnknownRef);

    let old = app.row("button", "Old").await.reference.to_string();
    app.act("button[name='Replace']", ElementAction::Press).await.unwrap();
    app.wait("button[name='New']", Duration::from_secs(5)).await.unwrap();
    assert_eq!(code(app.refusal(&old, ElementAction::Press).await), RefusalCode::Removed);
}

#[tokio::test]
#[ignore = "needs an interactive desktop"]
async fn a_wait_runs_out_if_the_element_never_comes_or_the_window_closes() {
    let mut app = App::start().await;
    let never = app.wait("button[name='None']", Duration::from_millis(300)).await.unwrap_err();
    assert_eq!(never.last_observed, LastObserved::Element { present: Some(false) });
    let hwnd = app.hwnd() as usize;
    let close = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
    };
    let (gone, ()) = tokio::join!(app.wait("button[name='None']", Duration::from_secs(3)), close);
    assert_eq!(gone.unwrap_err().last_observed, LastObserved::Element { present: None });
    app.child.wait().unwrap();
    let Err(Stopped::Failed(error)) = app.adapter.elements(&app.surface).await else {
        panic!("a closed window was read")
    };
    assert_eq!(error.code, ErrorCode::SurfaceDead);
}

#[tokio::test]
#[ignore = "needs an interactive desktop"]
async fn focusing_brings_the_window_forward() {
    let _front = Front::take().await;
    let app = App::start().await;
    let (_, pointer) = foreground_and_pointer();
    let delivery = app.act("text_field[name='Name']", ElementAction::Focus).await.unwrap();
    assert_eq!(delivery, Delivery::Confirmed);
    assert!(app.row("text_field", "Name").await.focused);
    assert_eq!(foreground_and_pointer(), (app.hwnd() as usize, pointer));
    app.adapter.text(&app.surface, "typed").await.unwrap();
    app.wait("text_field[value*='typed']", Duration::from_secs(5)).await.unwrap();
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

/// The window the other tests read, run by them in a process of its own.
#[test]
#[ignore = "run by the tests above"]
fn fixture() {
    let Ok(title) = std::env::var(TITLE) else { return };
    let class = wide("PortholeElementsFixture");
    unsafe {
        let registered = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: class.as_ptr(),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            ..zeroed()
        });
        assert_ne!(registered, 0);
        let title = wide(&title);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            160,
            160,
            420,
            440,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        assert!(!window.is_null());
        child(window, "STATIC", "Name", 0, 10, 0);
        child(window, "EDIT", "", WS_BORDER | WS_TABSTOP, 40, 0);
        child(window, "STATIC", "Fixed", 0, 70, 0);
        child(window, "EDIT", "as it is", WS_BORDER | WS_TABSTOP | ES_READONLY as u32, 100, 0);
        child(window, "BUTTON", "Remember", BS_AUTOCHECKBOX as u32 | WS_TABSTOP, 130, 0);
        child(window, "BUTTON", "Save", WS_TABSTOP, 160, SAVE);
        child(window, "BUTTON", "Same", WS_TABSTOP, 190, 0);
        child(window, "BUTTON", "Same", WS_TABSTOP, 220, 0);
        EnableWindow(child(window, "BUTTON", "Off", 0, 250, 0), 0);
        child(window, "BUTTON", "Replace", WS_TABSTOP, 280, REPLACE);
        child(window, "BUTTON", "Old", WS_TABSTOP, 310, REPLACED);
        child(window, "STATIC", "Unsaved", 0, 340, STATUS);
        ShowWindow(window, SW_SHOWNOACTIVATE);
        let mut message = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe fn child(window: HWND, class: &str, text: &str, style: u32, y: i32, id: usize) -> HWND {
    let (class, text) = (wide(class), wide(text));
    let made = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            10,
            y,
            200,
            24,
            window,
            id as HMENU,
            null_mut(),
            null_mut(),
        )
    };
    assert!(!made.is_null());
    made
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match (message, w & 0xffff) {
            (WM_COMMAND, SAVE) => {
                SetTimer(window, LATER, 500, None);
            }
            (WM_COMMAND, REPLACE) => {
                DestroyWindow(GetDlgItem(window, REPLACED as i32));
                child(window, "BUTTON", "New", WS_TABSTOP, 310, REPLACED);
            }
            (WM_TIMER, LATER) => {
                KillTimer(window, LATER);
                SetWindowTextW(GetDlgItem(window, STATUS as i32), wide("Saved").as_ptr());
            }
            (WM_DESTROY, _) => PostQuitMessage(0),
            _ => return DefWindowProcW(window, message, w, l),
        }
    }
    0
}
