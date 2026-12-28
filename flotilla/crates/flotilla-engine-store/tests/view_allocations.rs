//! What a follower's view allocates as another home's log moves (#5689). An isolated target: it
//! counts through the process's allocator, so its one test owns it.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use flotilla_engine_store::{
    follow::{self, Resumed},
    registry,
    views::Views,
    StoreLog,
};
use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::{NewChange, Timestamp, Token, Tokens};
use flotilla_schema_sqlite::stream::{Follower, Service};
use flotilla_state_machines::{
    machines::agent_session::{AgentSession, MemoryAgentSessionWorld},
    Home, Resource,
};

struct Counting;
static BYTES: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        BYTES.fetch_add(size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const RECORDS: usize = 500;

/// Applies a round of `home`'s log after `after` at `replica`, as a follower of it receives it,
/// and waits until `views` hold it; the bytes allocated meanwhile.
async fn receive(home: &Service, replica: &Service, views: &Views, after: Option<u64>) -> usize {
    let mut frames = Vec::new();
    home.serve(after, Timestamp(1), |frame| {
        frames.push(frame.to_vec());
        Ok(())
    })
    .expect("serve");
    let before = BYTES.load(Ordering::Relaxed);
    let deliver = |sink: &mut dyn FnMut(&[u8]) -> _| frames.iter().try_for_each(|frame| sink(frame));
    replica.with_store(|store| Follower::new(store).receive(home.home(), deliver)).expect("follow");
    views.at_least(&Tokens::from_iter([Token::new(home.home(), home.store().position(home.home()))])).await;
    BYTES.load(Ordering::Relaxed) - before
}

// Behaviour (#5689): a change that wrote no entry moves another home's log and nothing it holds, so
// the view of that home moves past it as it is, allocating what the round takes and not what the
// home's records do, and a reader resumes across it. A full copy of the home still replaces the view.
#[tokio::test]
async fn an_empty_change_at_another_home_does_not_rebuild_its_view() {
    let dir = tempfile::tempdir().expect("tempdir");
    let open =
        |home: &str| Arc::new(Service::open(&dir.path().join(format!("{home}.db")), home, registry().expect("registry")).expect("service"));
    let (alpha, beta) = (open("alpha"), open("beta"));
    let sessions = Home::<AgentSession, StoreLog>::with_log("beta", StoreLog::new(beta.store())).expect("session home");
    let create = |name: &str| {
        sessions.create(name, agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    };
    for n in 0..RECORDS {
        create(&format!("session-{n}"));
    }
    let views = Views::of(&alpha.store()).expect("views");
    let copied = receive(&beta, &alpha, &views, None).await;
    let held = views.read().expect("read");
    let position = beta.store().position("beta");
    assert_eq!(held.watermarks()["beta"], position);

    beta.with_store(|store| {
        let mut write = store.write()?;
        write.open_change(&NewChange::new("writer", Timestamp(2)))?;
        write.commit()
    })
    .expect("an empty change");
    assert_eq!(beta.store().position("beta"), position + 1, "the empty change takes a sequence");
    let passed = receive(&beta, &alpha, &views, Some(position)).await;
    assert!(passed * 20 < copied, "an empty change allocated {passed} bytes; the copy of {RECORDS} records allocated {copied}");
    let kinds = [<Resource<AgentSession> as flotilla_schema::Kind>::CODE];
    let since = views.read().expect("read").changed_since(&kinds, &held.watermarks()).expect("the view continues");
    assert!(since.changed.is_empty(), "an empty change names nothing");
    assert_eq!(since.through["beta"], position + 1);
    let resumed = alpha.with_store(|store| follow::since(&mut store.read()?, kinds, &["beta".to_owned()], &held.watermarks()));
    let Resumed::Followed { changed, through } = resumed.expect("since") else { panic!("the log continues for a write too") };
    assert_eq!((changed, through["beta"]), (Vec::new(), position + 1));

    create("late");
    receive(&beta, &alpha, &views, None).await;
    let read = views.read().expect("read");
    assert!(read.get::<Resource<AgentSession>>("late", "beta").expect("read").is_some(), "the full copy is what the view holds");
    assert!(read.changed_since(&kinds, &since.through).is_err(), "a full copy names no change before it");
}
