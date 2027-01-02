//! Real components, loaded as a program loads them. Buck builds and names them, but not on
//! Windows, where their linker does not run (toolchains/wasip3).
#![cfg(not(windows))]
use futures_util::future::BoxFuture;
use rigging_part::{Gone, Joined, Reader, pipe};
use rigging_part_echo::WASM_INTERFACE;
use rigging_part_wasm::{Body, Copy, Engine, Exports, Part, State, lift, lower};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};
use wasmtime::{
    Result, Store,
    component::{Accessor, HasSelf, Instance},
};

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "echo",
        imports: { default: async | store | trappable },
        exports: { default: async | store },
    });
}
use bindings::{
    Echo,
    exports::rigging::echo::part::Guest,
    rigging::echo::{program, types},
};

struct Program(Arc<Notify>);
type Stored = State<Program>;
impl types::Host for Stored {}
impl program::Host for Stored {}
impl<T: Send + 'static> program::HostWithStore<T> for HasSelf<Stored> {
    async fn cancelled(accessor: &Accessor<T, Self>) -> Result<()> {
        accessor.with(|mut store| store.get().data.0.notify_one());
        Ok(())
    }
    async fn ask(_: &Accessor<T, Self>, text: String) -> Result<String> {
        Ok(text.chars().rev().collect())
    }
    async fn back(accessor: &Accessor<T, Self>, input: Body) -> Result<Body> {
        accessor.with(|mut store| {
            let fate = store.get().fate.clone();
            let reader = lift(&mut store, input, &fate)?;
            lower(&mut store, reader)
        })
    }
}
impl Exports<Program> for Echo {
    fn bind(store: &mut Store<Stored>, instance: &Instance) -> Result<Self> {
        Echo::new(store, instance)
    }
    async fn cancel(&self, accessor: &Accessor<Stored>, call: u64) -> Result<()> {
        self.rigging_echo_part().call_cancel(accessor, call).await
    }
}

const FIRST: &str = "RIGGING_PART_ECHO_WASM";
const SECOND: &str = "RIGGING_PART_ECHO_WASM_SECOND";
fn file(variable: &str) -> Vec<u8> {
    std::fs::read(PathBuf::from(std::env::var_os(variable).expect("run by Buck, which builds the component"))).unwrap()
}
/// One for all tests here: compiling takes a while.
fn engine() -> &'static Engine {
    static ENGINE: OnceLock<(Engine, tempfile::TempDir)> = OnceLock::new();
    let (engine, _) = ENGINE.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        (Engine::new(folder.path()).unwrap(), folder)
    });
    engine
}
fn part(variable: &str) -> Part<Program> {
    let component = engine().load(&file(variable), WASM_INTERFACE).unwrap();
    Part::new(engine(), &component, |linker| Echo::add_to_linker::<_, HasSelf<Stored>>(linker, |state| state)).unwrap()
}
type EchoCopy = Copy<Program, Echo>;
async fn start(part: &Part<Program>, limit: Duration) -> (EchoCopy, Arc<Notify>) {
    let cancelled = Arc::new(Notify::new());
    (part.start(Program(cancelled.clone()), limit, |_| {}).await.unwrap(), cancelled)
}
const LONG: Duration = Duration::from_secs(60);

type Called<'a, R> = BoxFuture<'a, Result<R>>;
async fn simple<R: Send + 'static>(
    copy: &EchoCopy,
    call: impl for<'a> FnOnce(&'a Accessor<Stored>, &'a Guest, u64) -> Called<'a, R> + Send + 'static,
) -> std::result::Result<R, Gone> {
    let (answer, open) = copy.call(move |accessor, echo, number| call(accessor, echo.rigging_echo_part(), number)).await?;
    open.done();
    Ok(answer)
}
async fn version(copy: &EchoCopy) -> std::result::Result<u8, Gone> {
    simple(copy, |accessor, part, number| Box::pin(part.call_version(accessor, number))).await
}
async fn echo(copy: &EchoCopy, input: Reader) -> Reader {
    let (reader, open) = copy
        .call(|accessor, echo, number| {
            Box::pin(async move {
                let input = accessor.with(|store| lower(store, input))?;
                let output = echo.rigging_echo_part().call_echo(accessor, number, input).await?;
                accessor.with(|mut store| {
                    let fate = store.data_mut().fate.clone();
                    lift(store, output, &fate)
                })
            })
        })
        .await
        .unwrap();
    open.hold(reader)
}
async fn stream(copy: &EchoCopy) -> Joined {
    let (writer, reader) = pipe(1 << 10);
    Joined { reader: echo(copy, reader).await, writer }
}

#[test]
fn a_file_for_another_interface_is_refused() {
    let error = engine().load(&file(FIRST), "echo 2").err().unwrap();
    assert!(error.contains(WASM_INTERFACE) && error.contains("echo 2"), "{error}");
}

#[test]
fn a_compiled_component_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let kept = || {
        let version = std::fs::read_dir(folder.path()).unwrap().next().unwrap().unwrap().path();
        let mut files = std::fs::read_dir(version).unwrap();
        let file = files.next().unwrap().unwrap();
        assert!(files.next().is_none());
        file.metadata().unwrap().modified().unwrap()
    };
    Engine::new(folder.path()).unwrap().load(&file(FIRST), WASM_INTERFACE).unwrap();
    let first = kept();
    Engine::new(folder.path()).unwrap().load(&file(FIRST), WASM_INTERFACE).unwrap();
    assert_eq!(kept(), first);
}

#[tokio::test]
async fn calls_and_streams_go_both_ways() {
    let (copy, _) = start(&part(FIRST), LONG).await;
    assert_eq!(version(&copy).await.unwrap(), 1);
    let (mut writer, input) = pipe(1 << 10);
    let ((text, output), open) = copy
        .call(|accessor, echo, number| {
            Box::pin(async move {
                let input = accessor.with(|store| lower(store, input))?;
                let (text, output) = echo.rigging_echo_part().call_ask(accessor, number, "abc".into(), input).await?;
                let output = accessor.with(|mut store| {
                    let fate = store.data_mut().fate.clone();
                    lift(store, output, &fate)
                })?;
                Ok((text, output))
            })
        })
        .await
        .unwrap();
    let mut output = open.hold(output);
    writer.write_all(b"through the program").await.unwrap();
    writer.shutdown().await.unwrap();
    let mut received = String::new();
    output.read_to_string(&mut received).await.unwrap();
    assert_eq!((text.as_str(), received.as_str()), ("cba", "through the program"));
}

#[tokio::test]
async fn closing_one_way_leaves_the_other_open() {
    let (copy, _) = start(&part(FIRST), LONG).await;
    let sent: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let (mut read, mut write) = tokio::io::split(stream(&copy).await);
    let expected = sent.clone();
    let writing = tokio::spawn(async move {
        write.write_all(&sent).await.unwrap();
        write.shutdown().await.unwrap();
        write
    });
    let mut received = Vec::new();
    read.read_to_end(&mut received).await.unwrap();
    assert!(received == expected);
    writing.await.unwrap();
}

#[tokio::test]
async fn a_dropped_stream_fails_its_writer() {
    let (copy, _) = start(&part(FIRST), LONG).await;
    let Joined { reader, mut writer } = stream(&copy).await;
    drop(reader);
    while writer.write_all(&[0; 1 << 10]).await.is_ok() {}
}

#[tokio::test]
async fn a_failed_stream_says_why() {
    let (copy, _) = start(&part(FIRST), LONG).await;
    let mut stream = stream(&copy).await;
    stream.write_all(b"some").await.unwrap();
    stream.writer.end(Err("the disk is full".into()));
    drop(std::mem::replace(&mut stream.writer, pipe(1).0));
    let mut received = Vec::new();
    let error = stream.read_to_end(&mut received).await.unwrap_err();
    assert_eq!((received.as_slice(), error.to_string().as_str()), (b"some".as_slice(), "the disk is full"));
}

#[tokio::test]
async fn a_dropped_call_is_cancelled_in_the_copy() {
    let (copy, cancelled) = start(&part(FIRST), LONG).await;
    tokio::select! {
        biased;
        _ = simple(&copy, |accessor, part, number| Box::pin(part.call_wait(accessor, number))) => unreachable!("it never answers"),
        // The copy has started the call above by when it answers this one.
        _ = version(&copy) => {}
    }
    cancelled.notified().await;
}

#[tokio::test]
async fn a_panic_ends_every_call_and_stream_with_the_reason() {
    let part = part(FIRST);
    let (copy, _) = start(&part, LONG).await;
    let mut stream = stream(&copy).await;
    let waiting = tokio::spawn({
        let copy = copy.clone();
        async move { simple(&copy, |accessor, part, number| Box::pin(part.call_wait(accessor, number))).await.unwrap_err() }
    });
    version(&copy).await.unwrap();
    let gone = simple(&copy, |accessor, part, number| Box::pin(part.call_panic(accessor, number))).await.unwrap_err();
    assert!(gone.to_string().starts_with("this copy has gone: panicked at") && gone.to_string().ends_with("asked to"), "{gone}");
    assert_eq!(waiting.await.unwrap(), gone);
    assert_eq!(stream.read_u8().await.unwrap_err().to_string(), gone.to_string());
    assert_eq!(copy.gone(), Some(gone.clone()));
    assert_eq!(version(&copy).await.unwrap_err(), gone);
    assert_eq!(version(&start(&part, LONG).await.0).await.unwrap(), 1);
}

// The one test that needs real time: the copy has the thread, and must be interrupted.
#[tokio::test]
async fn a_copy_that_never_yields_is_stopped_and_others_run_on() {
    let part = part(FIRST);
    let ((spins, _), (other, _)) = (start(&part, Duration::from_millis(200)).await, start(&part, LONG).await);
    // Kept busy to show that being entered for one call does not excuse another.
    let mut busy = stream(&spins).await;
    let spinning = tokio::spawn({
        let copy = spins.clone();
        async move { simple(&copy, |accessor, part, number| Box::pin(part.call_spin(accessor, number))).await.unwrap_err() }
    });
    while !spinning.is_finished() {
        let _ = tokio::time::timeout(Duration::from_millis(1), busy.write_all(b"more")).await;
        assert_eq!(version(&other).await.unwrap(), 1);
    }
    let gone = spinning.await.unwrap();
    assert!(gone.to_string().contains("without returning"), "{gone}");
    assert_eq!(version(&other).await.unwrap(), 1);
}

#[tokio::test]
async fn a_new_version_leaves_the_old_ones_streams_open() {
    let (old, _) = start(&part(FIRST), LONG).await;
    let mut stream = stream(&old).await;
    let (new, _) = start(&part(SECOND), LONG).await;
    drop(old);
    assert_eq!(version(&new).await.unwrap(), 2);
    stream.write_all(b"still").await.unwrap();
    let mut received = [0; 5];
    stream.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"still");
}
