//! Tries Sprites' relay as WASM beside the compiled-in one, over a real
//! WebSocket on loopback. `harness GUEST.component.wasm [checks|speed|long SECONDS]`
mod compiled;
mod server;
mod wasm;
use relay::ByteStream;
use server::{Seen, pattern};
use std::{
    sync::{Arc, atomic::Ordering::SeqCst},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

enum Way {
    Compiled(compiled::Compiled),
    Wasm(wasm::Wasm),
}
impl Way {
    fn name(&self) -> &str {
        match self {
            Way::Compiled(_) => "compiled",
            Way::Wasm(_) => "wasm",
        }
    }
    async fn open(&self, url: String) -> Result<ByteStream, String> {
        match self {
            Way::Compiled(host) => compiled::open(host, &url).await,
            Way::Wasm(host) => host.open(&url).await,
        }
    }
    /// Until no instance is alive.
    async fn settled(&self) -> Duration {
        let at = Instant::now();
        if let Way::Wasm(host) = self {
            while host.live.load(SeqCst) > 0 {
                assert!(at.elapsed() < Duration::from_secs(10), "an instance is still alive");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        at.elapsed()
    }
}
async fn closed(seen: &Arc<Seen>, limit: Duration) -> Option<Duration> {
    let at = Instant::now();
    while seen.open.load(SeqCst) > 0 {
        if at.elapsed() > limit {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    Some(at.elapsed())
}
fn rss() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb = status.lines().find_map(|l| l.strip_prefix("VmRSS:")).unwrap().trim().trim_end_matches(" kB").parse::<f64>().unwrap();
    kb / 1024.0
}
/// Sends `total` patterned bytes in odd-sized writes and checks what returns.
async fn echo(stream: ByteStream, total: u64) -> (bool, u64) {
    let (mut read, mut write) = tokio::io::split(stream);
    let send = tokio::spawn(async move {
        let mut at = 0;
        let sizes = [65536, 1, 4093, 32769, 70001, 17];
        for i in 0.. {
            let n = (sizes[i % sizes.len()] as u64).min(total - at) as usize;
            if n == 0 {
                break;
            }
            let mut b = vec![0; n];
            pattern(at, &mut b);
            write.write_all(&b).await.unwrap();
            at += n as u64;
        }
        write.shutdown().await.unwrap();
        write
    });
    let (mut at, mut good, mut b, mut e) = (0, true, vec![0; 64 << 10], vec![0; 64 << 10]);
    loop {
        let n = read.read(&mut b).await.unwrap();
        if n == 0 {
            break;
        }
        pattern(at, &mut e[..n]);
        good &= b[..n] == e[..n];
        at += n as u64;
    }
    send.await.unwrap();
    (good && at == total, at)
}

async fn checks(way: &Way, at: &str, seen: &Arc<Seen>) {
    let w = way.name();
    let long = Duration::from_secs(5);
    let (good, n) = echo(way.open(format!("{at}/echo")).await.unwrap(), 256 << 20).await;
    println!("{w}: echo 256 MiB whole and in order: {good} ({n})");
    println!("{w}:   then the connection closed: {:?}, instance gone {:?}", closed(seen, long).await, way.settled().await);

    // Input's end leaves output open: the server only starts then.
    let mut stream = way.open(format!("{at}/after")).await.unwrap();
    stream.write_all(b"hello").await.unwrap();
    stream.shutdown().await.unwrap();
    let (mut got, mut b, mut e, mut good) = (0u64, vec![0; 64 << 10], vec![0; 64 << 10], true);
    loop {
        let n = stream.read(&mut b).await.unwrap();
        if n == 0 {
            break;
        }
        pattern(got, &mut e[..n]);
        good &= b[..n] == e[..n];
        got += n as u64;
    }
    println!("{w}: 64 MiB after closing our direction: {}", good && got == 64 << 20);
    drop(stream);
    println!("{w}:   closed {:?}, instance gone {:?}", closed(seen, long).await, way.settled().await);

    // A caller that writes and goes: what it wrote still arrives.
    let mut stream = way.open(format!("{at}/sink")).await.unwrap();
    let mut b = vec![0; 10 << 20];
    pattern(0, &mut b);
    stream.write_all(&b).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    println!("{w}: 10 MiB in, the server read: {answer}");
    drop(stream);
    closed(seen, long).await;
    way.settled().await;

    let stream = way.open(format!("{at}/idle")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(stream);
    let c = closed(seen, long).await;
    println!("{w}: dropped while the far end ignores it: connection closed {c:?}, instance gone {:?}", way.settled().await);
    if let Way::Wasm(host) = way {
        println!("{w}:   relays the guest still ran after cancel: {}", host.left.load(SeqCst));
    }
    if c.is_none() {
        println!("{w}:   (left open for good; later counts of open connections start from {})", seen.open.load(SeqCst));
        seen.open.store(0, SeqCst);
    }

    let dial = tokio::time::timeout(Duration::from_millis(100), way.open(format!("{at}/silent"))).await;
    println!("{w}: cancelled while dialling: {}, connection closed {:?}, instance gone {:?}", dial.is_err(), closed(seen, long).await, way.settled().await);

    let mut stream = way.open(format!("{at}/drop")).await.unwrap();
    let mut b = Vec::new();
    let begun = Instant::now();
    let end = tokio::time::timeout(long, stream.read_to_end(&mut b)).await;
    let wrote = async {
        for _ in 0..200 {
            if stream.write_all(&[0; 4096]).await.is_err() {
                return true;
            }
        }
        false
    };
    let refused = tokio::time::timeout(Duration::from_secs(1), wrote).await;
    println!("{w}: connection reset: read {} bytes, ended {end:?} at {:?}; later writes fail: {refused:?}", b.len(), begun.elapsed());
    drop(stream);
    println!("{w}:   instance gone {:?}", way.settled().await);

    // A reader that stops holds the sender back; dropped mid-flood, it all ends.
    let before = rss();
    let stream = way.open(format!("{at}/flood")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let half = seen.flooded.load(SeqCst);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let full = seen.flooded.load(SeqCst);
    println!("{w}: unread flood: far end held at {:.1} MiB (still {}), RSS +{:.1} MiB", full as f64 / 1048576.0, half == full, rss() - before);
    drop(stream);
    println!("{w}:   dropped mid-flood: connection closed {:?}, instance gone {:?}", closed(seen, long).await, way.settled().await);

    println!("{w}: refused: {:?}", way.open(format!("{at}/refuse")).await.err());
    println!("{w}: nothing there: {:?}", way.open("ws://127.0.0.1:1/echo".into()).await.err());
    println!("{w}:   instances gone {:?}", way.settled().await);
}

async fn speed(way: &Way, at: &str) {
    let w = way.name();
    let mut opens = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        let mut s = way.open(format!("{at}/echo")).await.unwrap();
        s.write_all(b"x").await.unwrap();
        s.read_exact(&mut [0]).await.unwrap();
        opens.push(t.elapsed());
        s.shutdown().await.unwrap();
    }
    opens.sort();
    println!("{w}: open to first echoed byte: median {:?}, p99 {:?}", opens[100], opens[197]);
    for size in [16usize, 1024] {
        let mut s = way.open(format!("{at}/echo")).await.unwrap();
        let (m, mut b) = (vec![7; size], vec![0; size]);
        let mut took = Vec::new();
        for i in 0..22_000 {
            let t = Instant::now();
            s.write_all(&m).await.unwrap();
            s.read_exact(&mut b).await.unwrap();
            if i >= 2000 {
                took.push(t.elapsed());
            }
        }
        took.sort();
        println!("{w}: {size}-byte round trip: median {:?}, p99 {:?}, p99.9 {:?}", took[10_000], took[19_800], took[19_980]);
    }
    let mut rates = Vec::new();
    for _ in 0..5 {
        let s = way.open(format!("{at}/echo")).await.unwrap();
        let (mut r, mut wr) = tokio::io::split(s);
        let total: u64 = 1 << 30;
        let t = Instant::now();
        let send = tokio::spawn(async move {
            let b = vec![7; 64 << 10];
            for _ in 0..total >> 16 {
                wr.write_all(&b).await.unwrap();
            }
            wr.shutdown().await.unwrap();
        });
        let (mut b, mut n) = (vec![0; 64 << 10], 0);
        loop {
            let read = r.read(&mut b).await.unwrap();
            if read == 0 {
                break;
            }
            n += read as u64;
        }
        assert_eq!(n, total);
        send.await.unwrap();
        rates.push(1024.0 / t.elapsed().as_secs_f64());
    }
    rates.sort_by(f64::total_cmp);
    println!("{w}: echo of 1 GiB, five runs: median {:.0} MiB/s each way ({:.0} to {:.0})", rates[2], rates[0], rates[4]);
    // Many idle relays: what one costs.
    let before = rss();
    let mut held = Vec::new();
    for _ in 0..200 {
        let mut s = way.open(format!("{at}/echo")).await.unwrap();
        s.write_all(b"x").await.unwrap();
        s.read_exact(&mut [0]).await.unwrap();
        held.push(s);
    }
    println!("{w}: 200 idle relays: {:.0} KiB each, both ends of the socket", (rss() - before) * 1024.0 / 200.0);
}

async fn long(way: &Way, at: &str, seconds: u64) {
    let s = way.open(format!("{at}/echo")).await.unwrap();
    let (mut r, mut wr) = tokio::io::split(s);
    let until = Instant::now() + Duration::from_secs(seconds);
    let send = tokio::spawn(async move {
        let (mut at, mut b) = (0, vec![0; 40_000]);
        while Instant::now() < until {
            pattern(at, &mut b);
            wr.write_all(&b).await.unwrap();
            at += b.len() as u64;
        }
        wr.shutdown().await.unwrap();
        at
    });
    let (mut n, mut b, mut e, mut good, mut next) = (0u64, vec![0; 64 << 10], vec![0; 64 << 10], true, Instant::now());
    loop {
        if Instant::now() >= next {
            println!("{}: {:.1} GiB, RSS {:.1} MiB", way.name(), n as f64 / (1 << 30) as f64, rss());
            next = Instant::now() + Duration::from_secs((seconds / 6).max(1));
        }
        let read = r.read(&mut b).await.unwrap();
        if read == 0 {
            break;
        }
        pattern(n, &mut e[..read]);
        good &= b[..read] == e[..read];
        n += read as u64;
    }
    let sent = send.await.unwrap();
    println!("{}: {n} of {sent} bytes back, whole and in order: {}", way.name(), good && n == sent);
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if std::env::var_os("NO_HUGE_PAGES").is_some() {
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0) }, 0);
    }
    let (at, seen) = server::serve().await;
    let wasm = Way::Wasm(wasm::Wasm::new(args[0].as_ref()).unwrap());
    let compiled = Way::Compiled(compiled::Compiled(drydock_transport::websocket::TlsDialer::new().unwrap()));
    match args[1].as_str() {
        "checks" => {
            checks(&compiled, &at, &seen).await;
            println!();
            checks(&wasm, &at, &seen).await;
        }
        "speed" => {
            speed(&compiled, &at).await;
            speed(&wasm, &at).await;
        }
        "long" => long(&wasm, &at, args[2].parse().unwrap()).await,
        other => panic!("{other}"),
    }
}
