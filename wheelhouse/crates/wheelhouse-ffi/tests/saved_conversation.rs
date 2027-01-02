//! A finished crew's conversation as a C host watches it (wheelhouse#1045):
//! read from this machine's flotillad by its session's address, nothing sent
//! there, and a frame of it, read or refused, that allocates nothing
//! (AGENTS.md, "Allocation").
#![cfg(unix)]
use std::ffi::c_char;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const SESSION: &str = "host:feta/convoy:c%231/role:coder/session:s%231";
const LOST: &str = "host:feta/convoy:c%232/role:coder/session:s%232";
const SAVED: &str = r#"{"type":"Hello","contract":2,"threadId":"t","snapshot":{"earlierItems":0,"oldestSeq":1}}
{"type":"TextMessageStart","threadId":"t","seq":1,"messageId":"m","role":"assistant"}
{"type":"TextMessageContent","threadId":"t","seq":2,"messageId":"m","delta":"The parser is fixed."}
{"type":"TextMessageEnd","threadId":"t","seq":3,"messageId":"m"}
{"type":"RunError","threadId":"t","seq":4,"message":"The end of this conversation was not saved.","code":"log_not_closed"}
"#;
const REFUSED: &str = r#"{"code":"not_saved","message":"The coder has ended, and its conversation was not saved."}"#;

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

unsafe fn read(t: Text) -> String {
    String::from_utf8(std::slice::from_raw_parts(t.data, t.len).to_vec()).unwrap()
}

/// Answers each request with the one conversation, or that the other was not
/// saved, and keeps its request line.
fn flotillad(listener: UnixListener, asked: Arc<Mutex<Vec<String>>>) {
    for connection in listener.incoming() {
        let mut connection = connection.unwrap();
        let mut head = vec![];
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") && connection.read(&mut byte).unwrap_or(0) == 1 {
            head.push(byte[0]);
        }
        let line = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_owned();
        let (status, kind, body) = match line.contains("c%25231") {
            true => ("200 OK", "application/jsonl", SAVED),
            false => ("500 Internal Server Error", "application/json", REFUSED),
        };
        asked.lock().unwrap().push(line);
        let _ = write!(
            connection,
            "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}

#[test]
fn a_saved_conversation_is_read_once_sent_nothing_and_costs_an_idle_frame_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("f.sock");
    std::env::set_var("FLOTILLA_DAEMON_SOCKET", &socket);
    let asked = Arc::new(Mutex::new(vec![]));
    let listener = UnixListener::bind(&socket).unwrap();
    spawn({
        let asked = asked.clone();
        move || flotillad(listener, asked)
    });
    unsafe {
        let mut error: *mut c_char = ptr::null_mut();
        let cases = [
            (SESSION, WHEELHOUSE_AGENT_FINISHED, "its end wasn't kept"),
            (LOST, WHEELHOUSE_AGENT_FAILED, "The coder has ended, and its conversation was not saved."),
        ];
        for (session, settled, said) in cases {
            let watch = wheelhouse_agent_watch_open(text("flotillad"), text(""), text("local"), text(session), None, &mut error);
            assert!(!watch.is_null());
            let rich = wheelhouse_rich_text_watch_conversation(&mut error);
            let mut subscription = 0;
            assert_eq!(wheelhouse_rich_text_subscribe(rich, &mut subscription, &mut error), 1);
            let mut frame = || {
                let mut why = text("");
                let flags = wheelhouse_agent_watch_pump(watch, rich, subscription, &mut error);
                (flags, wheelhouse_agent_watch_connection(watch, &mut why, &mut error), why)
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while frame().1 != settled {
                assert!(Instant::now() < deadline, "{session} never settled");
                sleep(Duration::from_millis(5));
            }
            assert_eq!(read(frame().2), said);
            let (_, idle) = rigging_alloc::counted(|| (0..1000).for_each(|_| drop(frame())));
            println!("1000 idle frames of a conversation in state {settled}: {} allocations", idle.allocations);
            assert_eq!(idle.allocations, 0);
            let mut all = Bytes { data: ptr::null_mut(), len: 0 };
            assert_eq!(wheelhouse_rich_text_copy_all(rich, &mut all, ptr::null_mut()), 1);
            let shown = String::from_utf8(std::slice::from_raw_parts(all.data, all.len).to_vec()).unwrap();
            wheelhouse_bytes_free(all);
            assert_eq!(shown.contains("The parser is fixed."), session == SESSION, "{shown}");
            wheelhouse_rich_text_free(rich);
            wheelhouse_agent_watch_free(watch);
        }

        let path = format!("/threads/{SESSION}/run");
        let ticket = wheelhouse_agent_input_post(text("flotillad"), text(""), text("local"), text(&path), text("{}"), &mut error);
        assert_eq!(ticket, 0);
        assert!(std::ffi::CStr::from_ptr(error).to_string_lossy().contains("finished"));
    }
    let one =
        |n: u32| format!("GET /v1/conversations/host:feta%2Fconvoy:c%2523{n}%2Frole:coder%2Fsession:s%2523{n}/events HTTP/1.1");
    assert_eq!(*asked.lock().unwrap(), [one(1), one(2)]);
}
