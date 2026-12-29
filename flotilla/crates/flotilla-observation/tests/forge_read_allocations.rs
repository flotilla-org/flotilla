//! What the forge read cache allocates and holds. Its own target, because it installs a
//! process-wide counting allocator.
use std::{future::Future, sync::Arc};

use chrono::{DateTime, Duration, Utc};
use flotilla_observation::forge_observation::{ForgeReadRequest, ForgeReads, SourceOwnership};
use flotilla_protocol::{
    issue_query::{IssueQuery, IssueResultPage},
    Issue, IssueRef, IssueSource, IssueState, NodeId,
};
use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE};
use flotilla_store_testkit::VirtualClock;
use rigging_alloc::{counted, Counts};
use tokio::runtime::{Builder, Runtime};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const BODY: usize = 4096;
const FRESHNESS: Duration = Duration::seconds(60);

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_780_000_000, 0).expect("timestamp")
}

fn source() -> IssueSource {
    IssueSource { service: "https://github.com".into(), scope: "org/shared".into() }
}

fn issue(id: usize) -> Issue {
    Issue::builder()
        .reference(IssueRef { source: source(), id: id.to_string() })
        .title("An issue".into())
        .body("x".repeat(BODY))
        .state(IssueState::Open)
        .labels(vec!["bug".into()])
        .as_of(start())
        .provider_name("github".into())
        .provider_display_name("GitHub".into())
        .build()
}

/// The records the reads are judged by, whose own work stays on this runtime's thread.
struct Engine {
    _reads: EngineReads,
    _runtime: Runtime,
}

fn clocked_reads() -> (ForgeReads, Arc<VirtualClock>, Engine) {
    let runtime = Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime");
    let engine = {
        let _entered = runtime.enter();
        EngineReads::open("host")
    };
    let ownership = SourceOwnership {
        home: NodeId::new("host"),
        forges: engine.listed(),
        projects: engine.listed(),
        repositories: engine.keyed(),
        hosts: engine.listed(),
    };
    let clock = Arc::new(VirtualClock::new(start()));
    (ForgeReads::new(ownership, ENGINE_NAMESPACE.into()).with_clock(clock.clone()), clock, Engine { _reads: engine, _runtime: runtime })
}

/// Runs `work` on this thread, whose allocations alone are counted.
fn run<T>(work: impl Future<Output = T>) -> T {
    Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime").block_on(work)
}

fn page_request() -> ForgeReadRequest {
    ForgeReadRequest::Query { params: IssueQuery::default(), page: 1, count: 100 }
}

/// What a read answered from the cache allocates, for a page of `issues`.
fn cached_read(issues: usize) -> Counts {
    let (reads, _, _engine) = clocked_reads();
    let source = source();
    run(async {
        let page = IssueResultPage { items: (0..issues).map(issue).collect(), total: None, has_more: false };
        reads.read(&source, page_request(), || async { Ok(page) }).await.expect("first read");
    });
    let cached = reads.read::<IssueResultPage, _, _>(&source, page_request(), || async { panic!("the page is held") });
    let runtime = Builder::new_current_thread().build().expect("runtime");
    let (page, made) = counted(|| runtime.block_on(cached));
    assert_eq!(page.expect("cached read").items.len(), issues);
    made
}

#[test]
fn a_cached_read_allocates_the_same_whatever_the_answer_holds() {
    let (small, large) = (cached_read(1), cached_read(1000));
    println!("cached read: 1 issue {small:?}, 1000 issues {large:?}");
    assert_eq!(small, large);
}

#[test]
fn the_memory_of_answers_past_use_is_returned_at_the_next_read() {
    const ISSUES: usize = 500;
    let (reads, clock, _engine) = clocked_reads();
    let source = source();
    let read = |id: usize| reads.read(&source, ForgeReadRequest::Issue { id: id.to_string() }, move || async move { Ok(issue(id)) });
    let ((), all) = counted(|| {
        run(async {
            for id in 0..ISSUES {
                read(id).await.expect("read");
            }
        })
    });
    let ((), after) = counted(|| {
        clock.advance(FRESHNESS);
        run(async { drop(read(ISSUES).await.expect("read")) })
    });
    let held = all.live_bytes() + after.live_bytes();
    println!("held: {} bytes for {ISSUES} fresh issues, {held} bytes once they are past use", all.live_bytes());
    assert!(all.live_bytes() > (ISSUES * BODY) as i64, "the answers are held while they are fresh");
    assert!(held < 4 * BODY as i64, "{held} bytes held for one usable answer of {BODY}");
}

// Behaviour: what the answers say they hold is what dropping them frees.
#[test]
fn the_answers_claim_what_dropping_them_frees() {
    let (reads, _, _engine) = clocked_reads();
    let source = source();
    run(async {
        for id in 0..200 {
            let request = ForgeReadRequest::Issue { id: id.to_string() };
            reads.read(&source, request, move || async move { Ok(issue(id)) }).await.expect("read");
        }
        let page = IssueResultPage { items: (0..100).map(issue).collect(), total: None, has_more: false };
        reads.read(&source, page_request(), || async { Ok(page) }).await.expect("a page");
    });
    let claimed = reads.held_bytes();
    let ((), counts) = counted(|| drop(reads));
    let freed = -counts.live_bytes();
    assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
}
