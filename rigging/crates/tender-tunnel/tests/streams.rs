//! Many streams on one connection, over a stream in memory that a test may cut.

use std::{
    convert::Infallible,
    future::{pending, poll_fn},
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    task::Poll,
    time::Duration,
};

use rigging_stream::ByteStream;
use tender_protocol::Key;
use tender_tunnel::{Caller, Host, Sleep};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional, duplex},
    select, spawn,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const HOST: [u8; 32] = [1; 32];
const DEVICE: [u8; 32] = [2; 32];
/// Far beyond every limit, which paused time gets to at once.
const LONG: Duration = Duration::from_secs(3600);

fn clock() -> Sleep {
    Arc::new(|time| Box::pin(sleep(time)))
}

/// What carries one connection.
struct Wire {
    carrying: JoinHandle<()>,
    hush: oneshot::Sender<()>,
}

impl Wire {
    /// Both ends see it end.
    fn cut(self) {
        self.carrying.abort();
    }

    /// Nothing passes any more, and neither end is told.
    fn hush(self) {
        self.hush.send(()).expect("carrying");
    }
}

struct Way {
    caller: Caller<usize>,
    trusted: bool,
    dials: AtomicUsize,
    wires: mpsc::UnboundedSender<Wire>,
    streams: mpsc::UnboundedSender<ByteStream>,
}

fn way() -> (Arc<Way>, mpsc::UnboundedReceiver<Wire>, mpsc::UnboundedReceiver<ByteStream>) {
    way_of(true)
}

fn way_of(trusted: bool) -> (Arc<Way>, mpsc::UnboundedReceiver<Wire>, mpsc::UnboundedReceiver<ByteStream>) {
    let caller = Caller::new(Key::from_secret(DEVICE), Key::from_secret(HOST).fingerprint(), clock());
    let (wires, laid) = mpsc::unbounded_channel();
    let (streams, opened) = mpsc::unbounded_channel();
    (Arc::new(Way { caller, trusted, dials: AtomicUsize::new(0), wires, streams }), laid, opened)
}

impl Way {
    async fn open(&self) -> io::Result<ByteStream> {
        let dial = || async {
            let (near, mut near_wire) = duplex(16 * 1024);
            let (far, mut far_wire) = duplex(16 * 1024);
            let (hush, hushed) = oneshot::channel();
            let carrying = spawn(async move {
                select! {
                    _ = copy_bidirectional(&mut near_wire, &mut far_wire) => {}
                    _ = hushed => pending().await,
                }
            });
            self.wires.send(Wire { carrying, hush }).expect("the test is there");
            let (streams, trusted) = (self.streams.clone(), self.trusted);
            spawn(async move {
                let mut host = Host::accept(&Key::from_secret(HOST), Box::new(far), clock()).await?;
                if trusted {
                    host.trust();
                }
                while let Some(stream) = host.next().await? {
                    let _ = streams.send(stream);
                }
                io::Result::Ok(())
            });
            Ok::<_, Infallible>((Box::new(near) as ByteStream, self.dials.fetch_add(1, SeqCst)))
        };
        self.caller.open(dial).await.map(|(stream, _)| stream).map_err(io::Error::other)
    }

    fn dials(&self) -> usize {
        self.dials.load(SeqCst)
    }
}

async fn echo(near: &mut ByteStream, far: &mut ByteStream) {
    for (from, to) in [(0, 1), (1, 0)] {
        let ends = [&mut *near, &mut *far];
        ends[from].write_all(b"k").await.expect("written");
        assert_eq!(timeout(LONG, ends[to].read_u8()).await.expect("in time").expect("read"), b'k');
    }
}

// As many streams as fit, each with all it may have in flight and nobody reading.
#[tokio::test(start_paused = true)]
async fn streams_nobody_reads_hold_up_no_other() {
    let (way, _wires, mut streams) = way();
    let mut stalled = Vec::new();
    for _ in 0..255 {
        let mut near = way.open().await.expect("opened");
        let far = streams.recv().await.expect("arrived");
        let writing = spawn(async move { near.write_all(&vec![7; 1024 * 1024]).await });
        stalled.push((far, writing));
    }
    sleep(Duration::from_secs(1)).await;
    assert!(stalled.iter().all(|(_, writing)| !writing.is_finished()));
    let mut near = way.open().await.expect("opened");
    echo(&mut near, &mut streams.recv().await.expect("arrived")).await;
    assert_eq!(way.dials(), 1, "all on one connection");
}

#[tokio::test(start_paused = true)]
async fn a_caller_not_trusted_yet_has_little_in_flight_on_all_its_streams() {
    let (way, _wires, mut streams) = way_of(false);
    let mut sent = 0;
    let mut held = Vec::new();
    for _ in 0..8 {
        let mut near = way.open().await.expect("opened");
        held.push(streams.recv().await.expect("arrived"));
        while let Ok(count) = timeout(Duration::from_secs(1), near.write(&[7; 16 * 1024])).await {
            sent += count.expect("written");
        }
        held.push(near);
    }
    assert!(sent < 128 * 1024, "{sent} bytes");
}

// What the way takes at once is far less than what is written here.
#[tokio::test(start_paused = true)]
async fn what_is_flushed_has_gone_though_the_stream_is_not_used_again() {
    let (way, _wires, mut streams) = way();
    let mut near = way.open().await.expect("opened");
    let mut far = streams.recv().await.expect("arrived");
    let sent = vec![7; 256 * 1024];
    near.write_all(&sent).await.expect("written");
    near.flush().await.expect("gone");
    let mut came = vec![0; sent.len()];
    timeout(LONG, far.read_exact(&mut came)).await.expect("in time").expect("whole");
}

#[tokio::test(start_paused = true)]
async fn a_half_closed_stream_still_takes_its_answer() {
    let (way, _wires, mut streams) = way();
    let mut near = way.open().await.expect("opened");
    let mut far = streams.recv().await.expect("arrived");
    near.write_all(b"question").await.expect("written");
    near.shutdown().await.expect("half closed");
    let mut came = Vec::new();
    // Nobody uses the near end here, so this end's task alone moves the bytes.
    far.read_to_end(&mut came).await.expect("whole");
    assert_eq!(came, b"question");
    far.write_all(b"answer").await.expect("written");
    far.shutdown().await.expect("ended");
    came.clear();
    near.read_to_end(&mut came).await.expect("whole");
    assert_eq!(came, b"answer");
}

#[tokio::test(start_paused = true)]
async fn a_dropped_stream_ends_alone_once_what_it_wrote_has_arrived() {
    let (way, _wires, mut streams) = way();
    let mut kept = way.open().await.expect("opened");
    let mut kept_far = streams.recv().await.expect("arrived");
    for round in 0..300 {
        let (near, far) = (way.open().await.expect("opened"), streams.recv().await.expect("arrived"));
        let (mut dropped, mut other) = if round % 2 == 0 { (near, far) } else { (far, near) };
        dropped.write_all(b"last words").await.expect("written");
        drop(dropped);
        let mut came = Vec::new();
        timeout(LONG, other.read_to_end(&mut came)).await.expect("in time").expect("ended");
        assert_eq!(came, b"last words");
    }
    echo(&mut kept, &mut kept_far).await;
    assert_eq!(way.dials(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_cut_connection_ends_every_stream_at_once_and_the_next_dial_makes_another() {
    let (way, mut wires, mut streams) = way();
    let mut ends = Vec::new();
    for _ in 0..3 {
        ends.push(way.open().await.expect("opened"));
        ends.push(streams.recv().await.expect("arrived"));
    }
    let start = Instant::now();
    wires.recv().await.expect("a wire").cut();
    for end in &mut ends {
        let error = end.read(&mut [0]).await.expect_err("cut, and not finished");
        assert!(error.to_string().starts_with("the encrypted connection was lost: "), "{error}");
        end.write_all(b"more").await.expect_err("nothing more goes");
    }
    assert_eq!(start.elapsed(), Duration::ZERO);
    let mut near = way.open().await.expect("another");
    echo(&mut near, &mut streams.recv().await.expect("arrived")).await;
    assert_eq!(way.dials(), 2);
}

// Waits on a stream while the way goes without a word: nothing says it ended.
#[tokio::test(start_paused = true)]
async fn a_silent_way_is_given_up_by_both_ends_and_a_quiet_one_is_not() {
    let (way, mut wires, mut streams) = way();
    let mut near = way.open().await.expect("opened");
    let mut far = streams.recv().await.expect("arrived");
    timeout(LONG, near.read(&mut [0])).await.expect_err("quiet, and there");
    wires.recv().await.expect("a wire").hush();
    let start = Instant::now();
    for (end, limit) in [(&mut near, 24), (&mut far, 90)] {
        let error = end.read(&mut [0]).await.expect_err("given up");
        assert!(error.to_string().ends_with("the far end stopped answering"), "{error}");
        assert!(start.elapsed() <= Duration::from_secs(limit), "{:?}", start.elapsed());
    }
}

// As when a phone changes network just after something arrived.
#[tokio::test(start_paused = true)]
async fn a_way_that_goes_silent_right_after_a_word_ends_all_its_streams_in_time() {
    let (way, mut wires, mut streams) = way();
    let mut near = [way.open().await.expect("opened"), way.open().await.expect("opened")];
    let mut far = streams.recv().await.expect("arrived");
    sleep(Duration::from_millis(1)).await;
    far.write_all(&[7]).await.expect("written");
    near[0].read_exact(&mut [0]).await.expect("read");
    wires.recv().await.expect("a wire").hush();
    let start = Instant::now();
    let [one, other] = &mut near;
    let (mut one_byte, mut other_byte) = ([0], [0]);
    let (one, other) = tokio::join!(one.read(&mut one_byte), other.read(&mut other_byte));
    for error in [one.expect_err("given up"), other.expect_err("given up")] {
        assert!(error.to_string().ends_with("the far end stopped answering"), "{error}");
    }
    let took = start.elapsed();
    assert!(took > Duration::from_secs(24) && took <= Duration::from_secs(44), "{took:?}");
}

// With no stream in use nobody sees the way die, so the next dial must.
#[tokio::test(start_paused = true)]
async fn a_dial_over_a_way_that_died_unseen_makes_another_within_tenders_limit() {
    // After the longer time the machine has asked, which nobody has read.
    for idle in [0, 75] {
        let (way, mut wires, mut streams) = way();
        drop(way.open().await.expect("opened"));
        drop(streams.recv().await);
        sleep(Duration::from_secs(idle)).await;
        wires.recv().await.expect("a wire").hush();
        sleep(Duration::from_secs(5)).await;
        let start = Instant::now();
        let mut near = way.open().await.expect("another");
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        echo(&mut near, &mut streams.recv().await.expect("arrived")).await;
        assert_eq!(way.dials(), 2);
    }
}

#[tokio::test(start_paused = true)]
async fn dials_at_once_share_one_connection_and_one_given_up_spoils_no_other() {
    let (way, _wires, mut streams) = way();
    let mut given_up = Box::pin(way.open());
    let waits = poll_fn(|context| Poll::Ready(given_up.as_mut().poll(context).is_pending())).await;
    assert!(waits);
    let opens: Vec<_> = (0..8)
        .map(|_| {
            let way = way.clone();
            spawn(async move { way.open().await })
        })
        .collect();
    sleep(Duration::from_secs(1)).await;
    drop(given_up);
    for open in opens {
        let mut near = timeout(LONG, open).await.expect("in time").expect("ran").expect("opened");
        near.write_all(b"k").await.expect("written");
        assert_eq!(streams.recv().await.expect("arrived").read_u8().await.expect("read"), b'k');
    }
    assert_eq!(way.dials(), 2, "the one given up, and one for all the rest");
}
