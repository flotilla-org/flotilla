//! The composer's per-frame questions of #864 (AGENTS.md, "Allocation"): every
//! frame asks a conversation which input modes it offers, and the hovered
//! Container which actions it has, Remove among them. Neither may allocate,
//! in a frame where nothing changed or after the conversation did. Counted
//! by this test binary's global allocator, on the measuring thread only.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    mem::MaybeUninit,
    ptr,
};

use wheelhouse_ffi::*;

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
    // At a thread's teardown the counters may be gone: nothing to count.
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

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

const HELLO: &str = concat!(
    r#"{"type":"Hello","contract":2,"threadId":"t","capabilities":{"input":true,"modes":["steer","queue"]}}"#,
    "\n",
    r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r1"}"#,
    "\n",
);

const REPLY: &str = concat!(
    r#"{"type":"TextMessageStart","threadId":"t","seq":2,"messageId":"a1","role":"assistant"}"#,
    "\n",
    r#"{"type":"TextMessageContent","threadId":"t","seq":3,"messageId":"a1","delta":"Sounding."}"#,
    "\n",
);

/// Every Container key the conversation shows, as a C host learns them.
unsafe fn keys(h: *mut WheelhouseRichText, sub: u64) -> Vec<u64> {
    let mut error = ptr::null_mut();
    let delta = wheelhouse_rich_text_poll(h, sub, &mut error);
    assert!(error.is_null() && !delta.is_null());
    let mut keys = Vec::new();
    for i in 0..wheelhouse_rich_delta_op_count(delta) {
        let mut node = MaybeUninit::uninit();
        if wheelhouse_rich_delta_node(delta, i, node.as_mut_ptr()) == 1 {
            keys.push(node.assume_init().key);
        }
    }
    wheelhouse_rich_delta_release(delta);
    keys
}

/// One composer frame's questions: the offers, and each Container's actions
/// as if it were hovered.
unsafe fn frame(h: *mut WheelhouseRichText, keys: &[u64]) -> u32 {
    let mut error = ptr::null_mut();
    let mut seen = wheelhouse_rich_text_conversation_offers(h, &mut error);
    for &key in keys {
        let mut actions = 0;
        assert_eq!(wheelhouse_rich_text_actions(h, key, &mut actions, &mut error), 1);
        seen |= actions;
    }
    assert!(error.is_null());
    seen
}

// A frame where nothing changed, and one after a prompt was queued and the
// agent replied: the offers and every Container's actions, asked without a
// heap allocation either time.
#[test]
fn a_frame_asks_offers_and_actions_without_allocating() {
    unsafe {
        let mut error = ptr::null_mut();
        let h = wheelhouse_rich_text_open_conversation(text(HELLO), &mut error);
        assert!(error.is_null() && !h.is_null());
        let mut sub = 0;
        assert_eq!(wheelhouse_rich_text_subscribe(h, &mut sub, &mut error), 1);
        let shown = keys(h, sub);
        assert_eq!(frame(h, &shown) & (WHEELHOUSE_RICH_OFFERS_STEER | WHEELHOUSE_RICH_OFFERS_QUEUE), 3);
        let idle = allocations(|| {
            frame(h, &shown);
        });

        assert_eq!(wheelhouse_rich_text_pend_user_message(h, text("wh-1"), text("Next"), WHEELHOUSE_RICH_PENDING_QUEUED, &mut error), 1);
        let mut changed = 0;
        assert_eq!(wheelhouse_rich_text_append(h, text(REPLY), &mut changed, &mut error), 1);
        let shown = [shown, keys(h, sub)].concat();
        let busy = allocations(|| {
            frame(h, &shown);
        });

        println!("rich text offers and actions: idle frame {idle} allocations, changed frame {busy}");
        assert_eq!((idle, busy), (0, 0));
        wheelhouse_rich_text_free(h);
    }
}
