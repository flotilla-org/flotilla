//! The daemon's periodic passes run in a span each, so what a pass logs carries its trace (d9).

use std::{sync::Arc, time::Duration};

use flotilla_resources::LOCAL_RETRY_BACKOFF;
use flotilla_tracing::SdkTracerProvider;
use flotilla_tracing::TracerProvider as _;
use tracing_subscriber::layer::SubscriberExt;

use crate::runtime::tasks::{pass_on_changes, pass_on_followed, spawn_periodic_task, PeriodicTaskStart};

// Behaviour: a WARN a periodic pass emits is written to the JSON log with the trace and span ids
// of the pass's own span, named after its task.
#[tokio::test(start_paused = true)]
async fn a_warning_inside_a_periodic_pass_carries_its_trace() {
    let provider = SdkTracerProvider::builder().build();
    let logs = flotilla_log_testkit::Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::registry()
        .with(flotilla_tracing::layer().with_tracer(provider.tracer("periodic-test")))
        .with(flotilla_tracing::json_layer(move || writer.clone()));
    // The test's current-thread runtime runs the spawned task on this thread, under this default.
    let _logging = tracing::dispatcher::set_default(&flotilla_log_testkit::dispatch(subscriber));
    let passed = Arc::new(tokio::sync::Notify::new());
    let task = {
        let passed = Arc::clone(&passed);
        spawn_periodic_task("test pass", Duration::from_secs(3600), PeriodicTaskStart::Immediate, move || {
            let passed = Arc::clone(&passed);
            async move {
                tracing::warn!("the pass found something to tell");
                passed.notify_one();
            }
        })
    };
    tokio::time::timeout(Duration::from_secs(10), passed.notified()).await.expect("one pass ran");
    task.abort();

    let warning = logs
        .lines()
        .into_iter()
        .map(|line| serde_json::from_str::<serde_json::Value>(&line).expect("a JSON log line"))
        .find(|record| record["fields"]["message"] == "the pass found something to tell")
        .expect("the pass's warning was logged");
    assert_eq!(warning["level"], "WARN");
    assert_eq!(warning["span"]["name"], "periodic", "{warning}");
    assert_eq!(warning["span"]["task"], "test pass", "{warning}");
    assert!(warning["trace_id"].as_str().is_some_and(|id| id.len() == 32), "{warning}");
    assert!(warning["span_id"].as_str().is_some_and(|id| id.len() == 16), "{warning}");
}

// What a source changes is taken at once and never looked for between. A source that ends is
// followed anew, and one that cannot be followed is taken as it stands at each try.
#[tokio::test(start_paused = true)]
async fn a_followed_source_is_read_at_its_changes_and_afresh_when_followed_anew() {
    let (passed, mut passes) = tokio::sync::mpsc::unbounded_channel();
    let (sources, given) = tokio::sync::mpsc::unbounded_channel::<Result<tokio::sync::mpsc::UnboundedReceiver<()>, String>>();
    let given = tokio::sync::Mutex::new(given);
    let begun = tokio::time::Instant::now();
    let task = tokio::spawn(async move {
        let follow = || async {
            let source = given.lock().await.recv().await.expect("a source")?;
            Ok(Box::pin(futures::stream::unfold(source, |mut source| async move { source.recv().await.map(|()| ((), source)) })))
        };
        let pass = || async { passed.send(begun.elapsed()).map_err(|error| error.to_string()) };
        pass_on_followed("test", follow, pass).await;
    });
    let hour = Duration::from_secs(3600);
    let (change, first) = tokio::sync::mpsc::unbounded_channel();
    sources.send(Ok(first)).expect("followed");
    assert_eq!(passes.recv().await, Some(Duration::ZERO), "as it is followed");
    tokio::time::sleep(hour).await;
    change.send(()).expect("a change");
    assert_eq!(passes.recv().await, Some(hour), "at its change, and not before");

    drop(change);
    sources.send(Err("refused".into())).expect("tried");
    let refused = passes.recv().await.expect("read where it cannot be followed");
    let (_change, second) = tokio::sync::mpsc::unbounded_channel();
    sources.send(Ok(second)).expect("followed");
    let anew = passes.recv().await.expect("read as it is followed anew");
    assert!(hour < refused && refused < anew && anew < hour + Duration::from_secs(60), "{refused:?} {anew:?}");
    task.abort();
}

// Behaviour (#6191): a pass that fails for as long as a full disk may last, whose change is told once,
// is made again until it succeeds, and then no more until the next change.
#[tokio::test(start_paused = true)]
async fn a_pass_that_keeps_failing_is_made_again_until_it_succeeds() {
    let begun = tokio::time::Instant::now();
    let full_for = Duration::from_secs(6 * 3600);
    let (passed, mut passes) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let pass = || async {
            if begun.elapsed() < full_for {
                return Err("database or disk is full".to_owned());
            }
            passed.send(begun.elapsed()).map_err(|error| error.to_string())
        };
        pass_on_changes("test", futures::stream::pending::<()>(), pass).await;
    });
    let taken = passes.recv().await.expect("a pass once it can succeed");
    assert!(taken < full_for + LOCAL_RETRY_BACKOFF.maximum, "{taken:?}");
    assert!(tokio::time::timeout(Duration::from_secs(24 * 3600), passes.recv()).await.is_err(), "nothing changed since");
    task.abort();
}
