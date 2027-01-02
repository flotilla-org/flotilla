//! What an app may expect of a session through the C interface, whoever runs
//! its terminal: each case runs against a host in this process and a daemon.
#![cfg(all(unix, feature = "ghostty-vt"))]

use std::{
    ffi::c_void,
    process::{Child, Command, Stdio},
    ptr, slice,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

use cleat::host_ffi::*;

/// Lines enough to scroll through, then what is typed.
const HISTORY: &str = "i=0; while [ $i -lt 60 ]; do echo line-$i; i=$((i+1)); done; exec cat";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Host {
    InApp,
    Daemon,
}

/// Said by the wake callback, which is all that a test waits for.
#[derive(Default)]
struct Wakes {
    woken: Mutex<bool>,
    changed: Condvar,
}

unsafe extern "C" fn on_wake(wakes: *mut c_void) {
    let wakes = unsafe { &*(wakes as *const Wakes) };
    *wakes.woken.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
    wakes.changed.notify_all();
}

struct App {
    host: Host,
    // Outlives the provider, which calls it.
    wakes: Box<Wakes>,
    provider: *mut CleatProvider,
    session: *mut CleatSession,
    daemon: Option<Child>,
    temp: tempfile::TempDir,
}

impl App {
    fn new(host: Host, command: &str) -> Self {
        Self::with_role(host, command, CLEAT_ROLE_CONTROLLER)
    }

    fn with_role(host: Host, command: &str, role: u32) -> Self {
        let temp = tempfile::Builder::new().prefix("cleat-hosts-").tempdir_in("/tmp").unwrap();
        let root = temp.path().to_str().unwrap();
        // One for the in-app cases too: they may move to it.
        let daemon = Command::new(env!("CARGO_BIN_EXE_cleat"))
            .args(["--runtime-root", root, "--server", "default", "serve"])
            .env_remove("CLEAT_DAEMON")
            .env_remove("CLEAT_SESSION")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while !temp.path().join("default/socket").exists() {
            assert!(Instant::now() < end, "the daemon never listened");
            std::thread::sleep(Duration::from_millis(5));
        }
        let wakes = Box::<Wakes>::default();
        let (provider, session) = unsafe {
            let provider = cleat_provider_open(&CleatProviderDesc {
                abi_version: CLEAT_PROVIDER_ABI_VERSION,
                backend: if host == Host::InApp { CLEAT_PROVIDER_BACKEND_IN_PROCESS } else { CLEAT_PROVIDER_BACKEND_DAEMON },
                runtime_root: root.as_ptr(),
                runtime_root_len: root.len(),
                ..Default::default()
            });
            assert!(!provider.is_null());
            cleat_provider_set_wake_callback(provider, Some(on_wake), &*wakes as *const Wakes as *mut c_void);
            let session = cleat_session_create(
                provider,
                &CleatSessionDesc {
                    cols: 80,
                    rows: 24,
                    cell_width_px: 8.0,
                    cell_height_px: 16.0,
                    vt_engine: CLEAT_PROVIDER_VT_GHOSTTY,
                    id: b"shown".as_ptr(),
                    id_len: 5,
                    command: command.as_ptr(),
                    command_len: command.len(),
                    role,
                    ..Default::default()
                },
            );
            assert!(!session.is_null());
            (provider, session)
        };
        let app = Self { host, wakes, provider, session, daemon: Some(daemon), temp };
        if role == CLEAT_ROLE_CONTROLLER {
            app.until("control", || unsafe { cleat_session_role(session) } == CLEAT_ROLE_CONTROLLER);
        }
        app
    }

    /// Wait for a wake, and look again after each.
    #[track_caller]
    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "{:?}: timed out waiting for {what}", self.host);
            let woken = self.wakes.woken.lock().unwrap();
            // Longer than any test would take if a wake were missed.
            let (mut woken, wait) = self.wakes.changed.wait_timeout_while(woken, left, |woken| !*woken).unwrap();
            assert!(!wait.timed_out(), "{:?}: no wake for {what}", self.host);
            *woken = false;
        }
    }

    fn view(&self, cols: u16, rows: u16, role: u32) -> Shown {
        let desc = CleatViewDesc { cols, rows, cell_width_px: 8.0, cell_height_px: 16.0, role };
        let view = unsafe { cleat_session_open_view(self.session, &desc) };
        assert!(!view.is_null());
        let granted = if role == CLEAT_ROLE_TYPIST { CLEAT_ROLE_CONTROLLER } else { role };
        self.until("the view's role", || unsafe { cleat_view_role(view) } == granted);
        Shown { surface: Surface::View(view), rows: Vec::new(), kind: 0, images: 0, cursor: (0, 0), frames: 0 }
    }

    fn main_view(&self) -> Shown {
        Shown { surface: Surface::Session(self.session), rows: Vec::new(), kind: 0, images: 0, cursor: (0, 0), frames: 0 }
    }

    /// Look at `shown` after each wake until `done` likes what it shows.
    #[track_caller]
    fn sees(&self, shown: &mut Shown, what: &str, mut done: impl FnMut(&Shown) -> bool) {
        self.until(what, || {
            shown.take();
            done(shown)
        });
    }

    fn hosting(&self) -> String {
        let mut hosting = CleatStr::default();
        assert!(unsafe { cleat_session_hosting(self.session, &mut hosting) });
        text(hosting)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            cleat_session_end(self.session);
            cleat_session_destroy(self.session);
            cleat_provider_close(self.provider);
        }
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        let _ = &self.temp;
    }
}

fn text(text: CleatStr) -> String {
    if text.len == 0 {
        return String::new();
    }
    String::from_utf8_lossy(unsafe { slice::from_raw_parts(text.ptr, text.len) }).into_owned()
}

#[derive(Clone, Copy)]
enum Surface {
    Session(*mut CleatSession),
    View(*mut CleatView),
}

/// The screen as an app keeps it: rows replaced by each update.
struct Shown {
    surface: Surface,
    rows: Vec<String>,
    kind: u32,
    images: usize,
    cursor: (u16, u16),
    frames: usize,
}

impl Shown {
    fn take(&mut self) {
        let mut update = CleatRenderUpdate::default();
        unsafe {
            let taken = match self.surface {
                Surface::Session(session) => cleat_session_render_update(session, &mut update),
                Surface::View(view) => cleat_view_render_update(view, &mut update),
            };
            if !taken {
                return;
            }
            if update.dirty != CleatDirtyState::Clean {
                self.frames += 1;
                self.kind = update.viewport_kind;
                self.images = update.image_placement_count;
                self.cursor = (update.cursor.col, update.cursor.row);
                self.rows.resize(usize::from(update.rows), String::new());
                let ops = if update.op_count == 0 { &[] } else { slice::from_raw_parts(update.ops, update.op_count) };
                for row in ops.iter().filter(|op| op.row_desc_count > 0).flat_map(|op| slice::from_raw_parts(op.rows, op.row_desc_count)) {
                    let cells = if row.cell_count == 0 { &[] } else { slice::from_raw_parts(row.cells, row.cell_count) };
                    let letters = cells.iter().map(|cell| match cell.grapheme_count {
                        0 => ' ',
                        _ => char::from_u32(*cell.graphemes).unwrap_or(' '),
                    });
                    self.rows[usize::from(row.row)] = letters.collect::<String>().trim_end().to_string();
                }
            }
            match self.surface {
                Surface::Session(session) => cleat_session_release_render_update(session, &mut update),
                Surface::View(view) => cleat_view_release_render_update(view, &mut update),
            }
        }
    }

    fn has(&self, line: &str) -> bool {
        self.rows.iter().any(|row| row == line)
    }

    fn write(&self, bytes: &str) -> bool {
        unsafe {
            match self.surface {
                Surface::Session(session) => cleat_session_write_bytes(session, bytes.as_ptr(), bytes.len()),
                Surface::View(view) => cleat_view_write_bytes(view, bytes.as_ptr(), bytes.len()),
            }
        }
    }

    fn scroll(&self, delta_rows: i64) {
        let command = CleatViewportCommand { kind: CLEAT_VIEWPORT_COMMAND_DELTA_ROWS, delta_rows };
        let moved = unsafe {
            match self.surface {
                Surface::Session(session) => cleat_session_scroll_viewport(session, &command, ptr::null_mut()),
                Surface::View(view) => cleat_view_scroll_viewport(view, &command, ptr::null_mut()),
            }
        };
        assert!(moved);
    }

    fn browsing(&self) -> bool {
        self.kind == CLEAT_VIEWPORT_NORMAL_SCROLLBACK
    }
}

// The issue's example: one terminal in two places, each at its own height.
fn views_scroll_apart_and_typing_returns_only_its_own(host: Host) {
    let app = App::new(host, HISTORY);
    let mut left = app.main_view();
    app.sees(&mut left, "the history", |left| left.has("line-59"));
    let mut right = app.view(80, 24, CLEAT_ROLE_CONTROLLER);
    app.sees(&mut right, "the same screen", |right| right.has("line-59"));

    left.scroll(-20);
    right.scroll(-40);
    app.sees(&mut left, "the left view 20 rows up", |left| left.browsing() && left.has("line-30") && !left.has("line-59"));
    app.sees(&mut right, "the right view 40 rows up", |right| right.browsing() && right.has("line-10") && !right.has("line-30"));

    assert!(left.write("typed-left\n"));
    app.sees(&mut left, "the left view live again", |left| !left.browsing() && left.has("typed-left"));
    // Its frame is due at the same moment: nothing would move it later.
    app.sees(&mut right, "the right view left where it was", |right| right.browsing() && right.has("line-10"));
    let Surface::View(view) = right.surface else { unreachable!() };
    unsafe { cleat_view_destroy(view) };
    assert!(left.write("after\n"));
    app.sees(&mut left, "output after a view closed", |left| left.has("after"));
}

// More views browse than are captured in one pass: the rest must follow
// without anything else happening.
fn many_browsing_views_all_get_their_frames(host: Host) {
    let app = App::new(host, HISTORY);
    let mut main = app.main_view();
    app.sees(&mut main, "the history", |main| main.has("line-59"));
    let mut views: Vec<Shown> = (0..6).map(|_| app.view(80, 24, CLEAT_ROLE_WATCHER)).collect();
    for (n, view) in views.iter().enumerate() {
        view.scroll(-(10 + n as i64));
    }
    for view in &mut views {
        app.sees(view, "a browsing view's frame", Shown::browsing);
    }
}

fn a_watcher_cannot_type_until_it_takes_control(host: Host) {
    let app = App::new(host, "exec cat");
    let mut main = app.main_view();
    let watcher = app.view(80, 24, CLEAT_ROLE_WATCHER);
    let Surface::View(view) = watcher.surface else { unreachable!() };
    assert!(!watcher.write("refused\n"));
    assert!(unsafe { cleat_view_set_role(view, CLEAT_ROLE_CONTROLLER, true) });
    app.until("control taken", || unsafe { cleat_view_role(view) } == CLEAT_ROLE_CONTROLLER);
    app.until("the other view demoted", || unsafe { cleat_session_role(app.session) } == CLEAT_ROLE_WATCHER);
    assert!(watcher.write("allowed\n"));
    app.sees(&mut main, "what the new controller typed", |main| main.has("allowed"));
    assert!(!main.has("refused"));
}

// The screen fits every view that controls it.
fn the_screen_is_the_smallest_controlling_view(host: Host) {
    // It asks for its size: bash drops a SIGWINCH that comes during the trap
    // of the one before.
    let app = App::new(host, "while :; do now=$(stty size); [ \"$now\" = \"$was\" ] || echo \"$now\"; was=$now; sleep 0.05; done");
    let mut main = app.main_view();
    app.sees(&mut main, "the size at the start", |main| main.has("24 80"));
    let small = app.view(60, 30, CLEAT_ROLE_CONTROLLER);
    app.sees(&mut main, "the size both fit", |main| main.has("24 60"));
    let Surface::View(view) = small.surface else { unreachable!() };
    unsafe { cleat_view_destroy(view) };
    assert!(unsafe { cleat_session_resize(app.session, 100, 40) });
    app.sees(&mut main, "the size of the one left", |main| main.has("40 100"));
}

fn an_exit_is_reported_after_the_last_output(host: Host) {
    // A daemon sends no more frames once the program has ended, so one that
    // waits for an acknowledgement then is lost. Give it time to go.
    let app = App::new(
        host,
        match host {
            Host::InApp => "read go; echo last-words; exit 7",
            Host::Daemon => "read go; echo last-words; sleep 0.5; exit 7",
        },
    );
    let mut main = app.main_view();
    assert!(main.write("\n"));
    let mut code = -1;
    app.sees(&mut main, "the exit", |_| unsafe { cleat_session_program_state(app.session, &mut code) } == CLEAT_PROGRAM_EXITED);
    assert_eq!(code, 7);
    app.sees(&mut main, "the last output", |main| main.has("last-words"));
    assert!(!main.write("too late"));
    let state = || unsafe { cleat_session_connection_state(app.session) };
    match host {
        // It is the app's to close, which may still show it.
        Host::InApp => {
            assert_eq!(state(), CLEAT_SESSION_STREAMING);
            let mut late = app.view(80, 24, CLEAT_ROLE_WATCHER);
            app.sees(&mut late, "the last screen in a new view", |late| late.has("last-words"));
        }
        Host::Daemon => app.until("the session closed", || state() == CLEAT_SESSION_CLOSED),
    }
}

fn a_controller_ends_the_session_and_a_watcher_cannot(host: Host) {
    let app = App::new(host, "trap '' TERM; echo ready; sleep 600");
    let mut main = app.main_view();
    app.sees(&mut main, "the trap", |main| main.has("ready"));
    let watcher = unsafe {
        cleat_session_attach(
            app.provider,
            &CleatAttachDesc { cols: 80, rows: 24, id: b"shown".as_ptr(), id_len: 5, role: CLEAT_ROLE_WATCHER, ..Default::default() },
        )
    };
    assert!(!watcher.is_null());
    app.until("the watcher's role", || unsafe { cleat_session_role(watcher) } == CLEAT_ROLE_WATCHER);
    let error = |session| {
        let mut error = CleatStr::default();
        assert!(unsafe { cleat_session_end_error(session, &mut error) });
        text(error)
    };
    unsafe {
        assert!(!cleat_session_end(watcher));
        assert!(error(watcher).contains("watcher"));
        assert!(cleat_session_end(app.session), "{}", error(app.session));
    }
    // It ignores TERM, so this takes the kill that follows.
    app.until("the end", || unsafe { cleat_session_program_state(app.session, ptr::null_mut()) } == CLEAT_PROGRAM_EXITED);
    unsafe { cleat_session_destroy(watcher) };
}

fn a_second_handle_sees_the_same_session(host: Host) {
    let app = App::new(host, "exec cat");
    let second = unsafe {
        cleat_session_attach(app.provider, &CleatAttachDesc { cols: 80, rows: 24, id: b"shown".as_ptr(), id_len: 5, ..Default::default() })
    };
    assert!(!second.is_null());
    app.until("its role", || unsafe { cleat_session_role(second) } == CLEAT_ROLE_CONTROLLER);
    let mut other = Shown { surface: Surface::Session(second), rows: Vec::new(), kind: 0, images: 0, cursor: (0, 0), frames: 0 };
    assert!(app.main_view().write("from-the-first\n"));
    app.sees(&mut other, "the first handle's text", |other| other.has("from-the-first"));
    unsafe { cleat_session_destroy(second) };
    let mut main = app.main_view();
    assert!(main.write("still-here\n"));
    app.sees(&mut main, "output after the second handle closed", |main| main.has("still-here"));
}

fn the_clipboard_reaches_an_attachment_once(host: Host) {
    let app = App::new(host, r"read go; printf '\033]52;c;Y29waWVk\a'; printf done; sleep 600");
    let watcher = app.view(80, 24, CLEAT_ROLE_WATCHER);
    let mut main = app.main_view();
    assert!(main.write("\n"));
    let mut events = Vec::new();
    app.until("the copied text", || {
        let event = unsafe { cleat_session_acquire_clipboard_event(app.session) };
        if !event.is_null() {
            events.push(event);
            unsafe { cleat_clipboard_event_release(event) };
        }
        !events.is_empty()
    });
    app.sees(&mut main, "the end of the output", |main| main.has("done"));
    assert!(unsafe { cleat_session_acquire_clipboard_event(app.session) }.is_null());
    let _ = watcher;
}

unsafe extern "C" fn is_one_pixel(_: *mut c_void, bytes: *const u8, len: usize) -> bool {
    unsafe { slice::from_raw_parts(bytes, len) == [1, 2, 3] }
}

fn an_image_is_there_with_the_frame_that_shows_it(host: Host) {
    let app = App::new(host, r"printf '\033_Ga=T,C=1,q=2,i=77,p=1,f=24,s=1,v=1,c=1,r=1;AQID\033\\'; sleep 600");
    app.until("the image", || unsafe {
        let mut update = CleatRenderUpdate::default();
        if !cleat_session_render_update(app.session, &mut update) {
            return false;
        }
        let shown = update.image_placement_count > 0;
        if shown {
            let image = &slice::from_raw_parts(update.image_resources, update.image_resource_count)[0];
            assert!(cleat_session_with_image_resource_data(
                app.session,
                image.image_id,
                image.generation,
                Some(is_one_pixel),
                ptr::null_mut()
            ));
        }
        cleat_session_release_render_update(app.session, &mut update);
        shown
    });
}

// With the typing not echoed, each of these is a frame in which no row changes.
fn an_image_or_the_cursor_alone_is_a_change(host: Host) {
    let app = App::new(host, "stty raw -echo; printf ready; exec cat");
    let mut main = app.main_view();
    let mut second = app.view(80, 24, CLEAT_ROLE_WATCHER);
    let mut each_sees = |what: &str, done: &dyn Fn(&Shown) -> bool| {
        app.sees(&mut main, what, done);
        app.sees(&mut second, what, done);
    };
    each_sees("the start", &|view| view.has("ready"));
    let write = |bytes: &str| assert!(app.main_view().write(bytes));
    write("\x1b_Ga=T,C=1,q=2,i=77,p=1,f=24,s=1,v=1,c=1,r=1;AQID\x1b\\");
    each_sees("the image", &|view| view.images == 1);
    write("\x1b[5;7H");
    each_sees("the cursor elsewhere", &|view| view.cursor == (6, 4));
    write("\x1b_Ga=d,d=A,q=2\x1b\\");
    each_sees("the image gone", &|view| view.images == 0);
}

// Moving takes every view along, live, with its size and role: none has to be
// opened again.
fn a_move_takes_every_view_along(host: Host) {
    let app = App::new(host, HISTORY);
    let mut main = app.main_view();
    let mut second = app.view(70, 20, CLEAT_ROLE_CONTROLLER);
    let mut watcher = app.view(80, 24, CLEAT_ROLE_WATCHER);
    let mut typist = app.view(30, 10, CLEAT_ROLE_TYPIST);
    app.sees(&mut second, "the history", |second| second.has("line-59"));
    second.scroll(-20);
    app.sees(&mut second, "history in one view", Shown::browsing);

    let moves: [(&str, bool); 2] = match host {
        Host::InApp => [("daemon:default", true), ("in_process", false)],
        Host::Daemon => [("in_process", false), ("daemon:default", true)],
    };
    for (n, (hosting, to_daemon)) in moves.into_iter().enumerate() {
        let moved = unsafe {
            if to_daemon {
                cleat_session_transfer(app.session, b"default".as_ptr(), 7)
            } else {
                cleat_session_adopt(app.session)
            }
        };
        let mut error = CleatStr::default();
        unsafe { cleat_session_transfer_error(app.session, &mut error) };
        assert!(moved, "{}", text(error));
        assert_eq!(app.hosting(), hosting);
        let Surface::View(second_view) = second.surface else { unreachable!() };
        let Surface::View(watcher_view) = watcher.surface else { unreachable!() };
        unsafe {
            app.until("control", || cleat_session_role(app.session) == CLEAT_ROLE_CONTROLLER);
            app.until("the second view's control", || cleat_view_role(second_view) == CLEAT_ROLE_CONTROLLER);
            app.until("the watcher", || cleat_view_role(watcher_view) == CLEAT_ROLE_WATCHER);
        }
        let line = format!("moved-{n}");
        assert!(second.write(&format!("{line}\n")));
        for shown in [&mut main, &mut second, &mut watcher] {
            app.sees(shown, &line, |shown| shown.has(&line));
        }
        assert!(!watcher.write("no"));
        assert!(typist.write("typed\n"));
        app.sees(&mut typist, "what it typed", |typist| typist.has("typed"));
        // Both controlling views still have a say in the size, and the typist none.
        assert_eq!(main.rows.len(), 20);
    }
}

// For an app to tell a shell left at its prompt from one that runs something.
fn a_shell_waiting_at_its_prompt_says_so(host: Host) {
    let app = App::new(host, "PS1='$ ' exec bash --norc --noprofile -i");
    let main = app.main_view();
    let at_prompt = || unsafe { cleat_session_at_prompt(app.session) };
    let running = || {
        let (mut name, mut len) = ([0; 64], 0);
        assert!(unsafe { cleat_session_running(app.session, name.as_mut_ptr(), name.len(), &mut len) });
        String::from_utf8(name[..len].to_vec()).unwrap()
    };
    app.until("the prompt", at_prompt);
    assert_eq!(running(), "");
    for (run, end, name) in [("cat\n", "\x04", "cat"), ("read line\n", "\n", "bash"), ("sleep 600 &\n", "kill %1; wait\n", "sleep")] {
        assert!(main.write(run));
        app.until(&format!("{run:?} to run"), || !at_prompt() && running() == name);
        assert!(main.write(end));
        app.until(&format!("the prompt after {run:?}"), at_prompt);
    }
    assert!(main.write("exit\n"));
    app.until("the exit", || unsafe { cleat_session_program_state(app.session, ptr::null_mut()) } == CLEAT_PROGRAM_EXITED);
    assert!(!at_prompt());
}

macro_rules! on_both_hosts {
    ($($case:ident)*) => {
        mod in_app {
            $(#[test] fn $case() { super::$case(super::Host::InApp); })*
        }
        mod daemon {
            $(#[test] fn $case() { super::$case(super::Host::Daemon); })*
        }
    };
}

on_both_hosts! {
    views_scroll_apart_and_typing_returns_only_its_own
    many_browsing_views_all_get_their_frames
    a_watcher_cannot_type_until_it_takes_control
    the_screen_is_the_smallest_controlling_view
    an_exit_is_reported_after_the_last_output
    a_controller_ends_the_session_and_a_watcher_cannot
    a_second_handle_sees_the_same_session
    the_clipboard_reaches_an_attachment_once
    an_image_is_there_with_the_frame_that_shows_it
    an_image_or_the_cursor_alone_is_a_change
    a_move_takes_every_view_along
    a_shell_waiting_at_its_prompt_says_so
}

// A view that is not drawn takes no frames. It still hears of the exit, and
// what it takes next is the last screen. A daemon can lose that one (cleat#443).
#[test]
fn an_in_app_exit_comes_with_the_last_screen() {
    let app = App::new(Host::InApp, "echo first; read go; echo last-words; exit 7");
    let mut main = app.main_view();
    app.until("a frame to take", || unsafe { cleat_session_dirty(app.session) } != CleatDirtyState::Clean);
    assert!(main.write("\n"));
    app.until("the exit", || unsafe { cleat_session_program_state(app.session, ptr::null_mut()) } == CLEAT_PROGRAM_EXITED);
    main.take();
    assert!(main.has("first") && main.has("last-words"), "{:?}", main.rows);
}

// What only the app's own host can do: hold a program that has no other owner.
#[test]
fn an_in_app_program_ends_with_its_handle() {
    let app = App::new(Host::InApp, "echo pid-$$; exec sleep 600");
    let mut main = app.main_view();
    let mut pid = 0;
    app.sees(&mut main, "its pid", |main| {
        let line = main.rows.iter().find_map(|row| row.strip_prefix("pid-"));
        pid = line.and_then(|pid| pid.parse().ok()).unwrap_or(0);
        pid != 0
    });
    let watcher = app.view(80, 24, CLEAT_ROLE_WATCHER);
    let mut app = std::mem::ManuallyDrop::new(app);
    unsafe {
        cleat_session_destroy(app.session);
        // The view's handle outlives its attachment, and says so.
        let Surface::View(view) = watcher.surface else { unreachable!() };
        assert_eq!(cleat_view_connection_state(view), CLEAT_SESSION_CLOSED);
        cleat_view_destroy(view);
        cleat_provider_close(app.provider);
    }
    // Gone, or a zombie where nothing reaps orphans.
    let end = Instant::now() + Duration::from_secs(10);
    let runs = || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        unsafe { libc::kill(pid, 0) == 0 && !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z') }
    };
    while runs() {
        assert!(Instant::now() < end, "the program outlived its handle");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut daemon = app.daemon.take().unwrap();
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = std::fs::remove_dir_all(app.temp.path());
}
