//! Real libraries, loaded as a program loads them. Buck builds and names them.
use rigging_part::{
    Joined,
    native::{Answer, Library, Message, Peer, Serve},
    pipe,
};
use rigging_part_echo::{ASK, CANCELLED, ECHO, INTERFACE, PANIC, WAIT};
use std::{path::PathBuf, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};

struct Files {
    folder: tempfile::TempDir,
}
impl Files {
    fn new() -> Self {
        Self { folder: tempfile::tempdir().unwrap() }
    }
    fn file(variable: &str) -> Vec<u8> {
        std::fs::read(PathBuf::from(std::env::var_os(variable).expect("run by Buck, which builds the library"))).unwrap()
    }
    fn load(&self, variable: &str) -> Library {
        Library::load(&Self::file(variable), INTERFACE, self.folder.path()).unwrap()
    }
}
const FIRST: &str = "RIGGING_PART_ECHO";
const SECOND: &str = "RIGGING_PART_ECHO_SECOND";

#[derive(Default)]
struct Program(Arc<Notify>);
impl Serve for Program {
    fn call(&self, method: u32, mut message: Message) -> Answer {
        if method == CANCELLED {
            self.0.notify_one();
        }
        message.bytes.reverse();
        Box::pin(async { message })
    }
}
fn start(library: Library) -> Peer {
    library.start(Arc::new(Program::default())).unwrap()
}
fn bytes(bytes: &[u8]) -> Message {
    Message { bytes: bytes.to_vec(), streams: Vec::new() }
}
/// A stream both ways through the copy, which sends back what it is sent.
async fn stream(copy: &Peer) -> Joined {
    let (writer, reader) = pipe(1 << 10);
    let mut answer = copy.call(ECHO, Message { bytes: Vec::new(), streams: vec![reader] }).await.unwrap();
    Joined { reader: answer.streams.remove(0), writer }
}

#[test]
fn a_file_for_another_interface_is_refused_unloaded() {
    let files = Files::new();
    let error = Library::load(&Files::file(FIRST), "native table 1, echo 2", files.folder.path()).err().unwrap();
    assert!(error.contains(INTERFACE) && error.contains("echo 2"), "{error}");
    assert_eq!(std::fs::read_dir(files.folder.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn calls_go_both_ways() {
    let copy = start(Files::new().load(FIRST));
    assert_eq!(copy.call(ECHO, bytes(b"abc")).await.unwrap().bytes, b"\x01abc");
    assert_eq!(copy.call(ASK, bytes(b"abc")).await.unwrap().bytes, b"cba");
}

#[tokio::test]
async fn closing_one_way_leaves_the_other_open() {
    let copy = start(Files::new().load(FIRST));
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
    let copy = start(Files::new().load(FIRST));
    let Joined { reader, mut writer } = stream(&copy).await;
    drop(reader);
    while writer.write_all(&[0; 1 << 10]).await.is_ok() {}
}

#[tokio::test]
async fn a_failed_stream_says_why() {
    let copy = start(Files::new().load(FIRST));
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
    let cancelled = Arc::new(Notify::new());
    let copy = Files::new().load(FIRST).start(Arc::new(Program(cancelled.clone()))).unwrap();
    tokio::select! {
        biased;
        _ = copy.call(WAIT, Message::default()) => unreachable!("it never answers"),
        // The copy has started the call above by when it answers this one.
        _ = copy.call(ECHO, Message::default()) => {}
    }
    cancelled.notified().await;
}

#[tokio::test]
async fn a_panic_ends_every_call_and_stream_with_the_reason() {
    let library = Files::new().load(FIRST);
    let copy = start(library);
    let mut stream = stream(&copy).await;
    let waiting = tokio::spawn({
        let copy = copy.clone();
        async move { copy.call(WAIT, Message::default()).await.err().unwrap() }
    });
    copy.call(ECHO, Message::default()).await.unwrap();
    let gone = copy.call(PANIC, Message::default()).await.err().unwrap();
    assert!(gone.to_string().starts_with("this copy has gone: panicked at") && gone.to_string().contains("asked to"), "{gone}");
    assert_eq!(waiting.await.unwrap(), gone);
    assert_eq!(stream.read_u8().await.unwrap_err().to_string(), gone.to_string());
    assert_eq!(copy.gone(), Some(gone.clone()));
    assert_eq!(copy.call(ECHO, Message::default()).await.err().unwrap(), gone);
    // Another copy knows nothing of it.
    assert_eq!(start(library).call(ECHO, bytes(b"abc")).await.unwrap().bytes, b"\x01abc");
}

#[tokio::test]
async fn a_new_version_leaves_the_old_ones_streams_open() {
    let files = Files::new();
    let old = start(files.load(FIRST));
    let mut stream = stream(&old).await;
    let new = start(files.load(SECOND));
    drop(old);
    assert_eq!(new.call(ECHO, Message::default()).await.unwrap().bytes, [2]);
    stream.write_all(b"still").await.unwrap();
    let mut received = [0; 5];
    stream.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"still");
}
