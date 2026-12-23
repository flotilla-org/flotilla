//! Wheelhouse.app's setup through the C ABI, from inside a bundle: this test
//! binary copies itself into one and runs again there. Native asks how things
//! stand every frame (AGENTS.md, "Allocation"), so that is counted, by this
//! binary's global allocator on the measuring thread.
#![cfg(unix)]
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::Duration;
use std::{env, fs, ptr, thread};

use wheelhouse_ffi::suite::*;
use wheelhouse_ffi::Text;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        System.realloc(ptr, layout, size)
    }
}

fn count() {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> u64 {
    COUNT.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    COUNT.with(Cell::get)
}

const KEY: &str = "5f0c2ab1d9e84776a3b0c1f2e3d4a5b6978897a6b5c4d3e2f10a1b2c3d4e5f60";
const FINGERPRINT: &str = "3103dcb4a6bff3c801478b32bb3133e3ab74bec63facb0e8ccf65ceaa10fca17";
/// Set for the copy inside the bundle.
const INSIDE: &str = "WHEELHOUSE_SUITE_TEST_INSIDE";

static WAKE: Mutex<Option<Sender<()>>> = Mutex::new(None);

extern "C" fn wake() {
    if let Some(wake) = &*WAKE.lock().unwrap() {
        let _ = wake.send(());
    }
}

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

unsafe fn read(text: Text) -> String {
    String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap()
}

/// Enough of a Tender: its feed, kept open, and its identity.
fn serve_tender(control: &Path) {
    fs::create_dir_all(control.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(control).unwrap();
    thread::spawn(move || {
        let mut feeds = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            if request(&stream).contains("/identity") {
                let body = format!(r#"{{"key":"{KEY}","fingerprint":"{FINGERPRINT}","peer_socket":"/run/peer"}}"#);
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close";
                write!(stream, "{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
            } else {
                write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\nconnection: close\r\n\r\n\n").unwrap();
                feeds.push(stream);
            }
        }
    });
}

fn request(stream: &UnixStream) -> String {
    let mut lines = BufReader::new(stream).lines().map(Result::unwrap);
    let first = lines.next().unwrap();
    lines.find(String::is_empty);
    first
}

#[test]
fn a_bare_build_sets_nothing_up() {
    let path = env::var_os("PATH");
    // SAFETY: no command link and no wake.
    assert!(unsafe { wheelhouse_suite_start(text(""), None) }.is_null());
    assert_eq!(env::var_os("PATH"), path);
}

#[test]
fn a_bundle_sets_itself_up_from_a_bare_environment_and_idle_frames_allocate_nothing() {
    if env::var_os(INSIDE).is_some() {
        return inside();
    }
    // Short, as sockets go under it.
    let dir = tempfile::Builder::new().prefix("wh-s").tempdir_in("/tmp").unwrap();
    let contents = dir.path().join("Wheelhouse.app/Contents");
    let home = dir.path().join("home");
    let tender = home.join("Applications/Tender.app/Contents");
    for dir in [&contents.join("MacOS"), &contents.join("Resources"), &tender.join("MacOS")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(contents.join("Resources/Tender.app.zip"), "").unwrap();
    let plist = |key| format!("<plist><dict>\n  <key>{key}</key>\n  <string>1</string>\n</dict></plist>\n");
    fs::write(contents.join("Info.plist"), plist("WheelhouseTenderMinimumVersion")).unwrap();
    fs::write(tender.join("Info.plist"), plist("CFBundleVersion")).unwrap();
    // Installed already, and its agent waits for the person's approval.
    let tenderctl = tender.join("MacOS/tenderctl");
    fs::write(&tenderctl, "#!/bin/sh\nexit 2\n").unwrap();
    fs::set_permissions(&tenderctl, fs::Permissions::from_mode(0o755)).unwrap();
    let program = contents.join("MacOS/wheelhouse");
    fs::copy(env::current_exe().unwrap(), &program).unwrap();
    let mut command = Command::new(&program);
    command.args(["--exact", "a_bundle_sets_itself_up_from_a_bare_environment_and_idle_frames_allocate_nothing", "--nocapture"]);
    command.env_clear().env("PATH", "/usr/bin:/bin").env("HOME", &home).env("TENDER_ROOT", dir.path().join("t")).env(INSIDE, "1");
    let ran = command.current_dir("/").output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
    assert!(ran.status.success() && said.contains("busy frames"), "{said}");
    println!("{said}");
}

fn inside() {
    let home = env::var("HOME").unwrap();
    let link = format!("{home}/flotilla.sock");
    let (wake_sender, woken) = channel();
    *WAKE.lock().unwrap() = Some(wake_sender);
    // SAFETY: the texts live through each call, and the handle is dropped once.
    unsafe {
        let suite = wheelhouse_suite_start(text(&link), Some(wake));
        assert!(!suite.is_null());
        let programs = env::current_exe().unwrap().parent().unwrap().display().to_string();
        assert_eq!(env::var("PATH").unwrap(), format!("{programs}:{home}/Applications/Tender.app/Contents/MacOS:/usr/bin:/bin"));
        assert_eq!(env::var("FLOTILLA_DAEMON_SOCKET").unwrap(), link);
        assert_eq!(env::current_dir().unwrap(), fs::canonicalize(&home).unwrap());

        let mut view: WheelhouseSuiteView = std::mem::zeroed();
        let mut busy = 0;
        let mut until = |view: &mut WheelhouseSuiteView, done: fn(&WheelhouseSuiteView) -> bool| loop {
            busy += allocations(|| wheelhouse_suite_show(suite, view));
            if done(view) {
                return;
            }
            woken.recv_timeout(Duration::from_secs(30)).expect("a wake with what is left");
        };
        until(&mut view, |view| view.tender == WHEELHOUSE_TENDER_AWAITING_APPROVAL);
        // Approved: launchd starts Tender.
        serve_tender(&tender_types::paths::control_socket(&tender_types::paths::runtime_dir_from_env().unwrap()));
        until(&mut view, |view| view.tender == WHEELHOUSE_TENDER_READY && view.fingerprint.len != 0);
        assert_eq!((read(view.key), read(view.fingerprint), view.answering), (KEY.into(), FINGERPRINT.into(), 1));
        let idle = allocations(|| (0..1000).for_each(|_| wheelhouse_suite_show(suite, &mut view)));
        println!("the busy frames until it is ready: {busy} allocations; 1000 idle frames: {idle}");
        assert_eq!(idle, 0);

        let publication = "tender/ab12:flotilla/http/lab/home";
        wheelhouse_suite_route(suite, text(""), text(publication), 0);
        assert!(fs::read_link(&link).unwrap().starts_with(tender_types::paths::runtime_dir_from_env().unwrap()));
        wheelhouse_suite_route(suite, text(""), text(""), 1);
        assert!(fs::read_link(&link).is_err());
        wheelhouse_suite_stop(suite);
        wheelhouse_suite_stop(ptr::null_mut());
    }
}
