//! The joining page's part of a frame (AGENTS.md, "Allocation"): polling and
//! reading what is open and every join allocate nothing while nothing came.
//! Counted by this test binary's global allocator, on the measuring thread.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, process, ptr, thread};

use rigging_alloc::allocations;
use wheelhouse_ffi::joining::*;
use wheelhouse_ffi::Text;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

static WOKEN: AtomicU32 = AtomicU32::new(0);

/// One reply made, whose code is yet to be compared.
const JOINS: &str = r#"[
 {
  "stage": "compare",
  "reply": {
   "link": "tender://reply/1/b",
   "name": "Grace's Studio",
   "key": "b",
   "fingerprint": "b",
   "ssh_key": "ssh-ed25519 AAAA",
   "parts": {
    "person": "grace"
   },
   "check": "4821 0937 5516 2204 7689 1350",
   "invite": {
    "link": "tender://invite/1/a",
    "name": "kiwi",
    "address": "ada@home.example:22",
    "host_key": "ssh-ed25519 AAAA",
    "key": "a",
    "fingerprint": "a",
    "parts": {
     "fleet": "lab",
     "inviter": "ada",
     "person": "grace"
    }
   }
  }
 }
]"#;

extern "C" fn wake() {
    WOKEN.fetch_add(1, Ordering::SeqCst);
}

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

fn read(t: Text) -> String {
    // SAFETY: the view's handle has not changed since.
    unsafe { String::from_utf8(std::slice::from_raw_parts(t.data, t.len).to_vec()).unwrap() }
}

/// What the host does each frame the page shows.
unsafe fn frame(joining: *mut WheelhouseJoining) -> (u32, WheelhouseOpenedView, WheelhouseJoinView) {
    let came = wheelhouse_joining_poll(joining);
    let mut door = text("");
    assert_eq!(wheelhouse_joining_take_door(joining, &mut door), 0);
    let (mut opened, mut join) = (std::mem::zeroed(), std::mem::zeroed());
    wheelhouse_joining_opened(joining, &mut opened);
    assert_eq!(wheelhouse_joining_join_at(joining, 0, &mut join), 1);
    assert_eq!(wheelhouse_joining_join_at(joining, 1, &mut join), 0);
    (came, opened, join)
}

#[test]
fn an_idle_frame_allocates_nothing() {
    let root = env::temp_dir().join(format!("wj-alloc-{}", process::id()));
    fs::create_dir_all(&root).unwrap();
    // No Tender runs there, so what is asked is answered with why it failed.
    env::set_var("TENDER_ROOT", &root);
    let file = root.join("joining.json");
    fs::write(&file, JOINS).unwrap();
    unsafe {
        let joining = wheelhouse_joining_start(text(file.to_str().unwrap()), Some(wake), ptr::null_mut());
        assert!(!joining.is_null());
        let (_, _, join) = frame(joining);
        assert_eq!((join.stage, read(join.fleet), read(join.person)), (WHEELHOUSE_JOIN_COMPARE, "lab".into(), "grace".into()));
        let idle = allocations(|| assert!((0..1000).all(|_| frame(joining).0 == 0)));

        wheelhouse_joining_open(joining, text("tender://invite/1/abc"));
        let started = Instant::now();
        while WOKEN.load(Ordering::SeqCst) == 0 {
            assert!(started.elapsed() < Duration::from_secs(15), "no answer");
            thread::sleep(Duration::from_millis(5));
        }
        let mut came = 0;
        let busy = allocations(|| came = frame(joining).0);
        let (_, opened, _) = frame(joining);
        assert_eq!((came, opened.busy), (1, 0));
        assert!(read(opened.trouble).contains("No Tender runs"));
        eprintln!("1000 idle frames with a join listed: {idle} allocations; the frame an answer comes in: {busy}");
        assert_eq!(idle, 0);
        assert!(busy <= 8, "{busy}");
        wheelhouse_joining_stop(joining);
    }
    fs::remove_dir_all(&root).unwrap();
}
