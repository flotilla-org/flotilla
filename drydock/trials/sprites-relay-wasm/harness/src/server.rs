//! Plays Sprites' exec WebSocket on loopback, over the real framing: 0 stdin,
//! 4 stdin's end; 1 stdout, 3 the exit. Only for trying the path.
use futures::{SinkExt, StreamExt};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::SeqCst},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[derive(Default)]
pub struct Seen {
    pub open: AtomicU64,
    pub ended: tokio::sync::Notify,
    pub stdin_ends: AtomicU64,
    pub flooded: AtomicU64,
}
/// Bytes whose value depends on where they are, so loss or reorder shows.
pub fn pattern(from: u64, into: &mut [u8]) {
    for (i, byte) in into.iter_mut().enumerate() {
        let at = from + i as u64;
        *byte = (at.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ (at >> 16) as u8;
    }
}
struct Open(Arc<Seen>);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, SeqCst);
        self.0.ended.notify_waiters();
    }
}
pub async fn serve() -> (String, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("ws://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Seen::default());
    let shared = seen.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tcp.set_nodelay(true).unwrap();
            shared.open.fetch_add(1, SeqCst);
            let seen = shared.clone();
            tokio::spawn(async move {
                let _open = Open(seen.clone());
                connection(tcp, &seen).await;
            });
        }
    });
    (at, seen)
}
fn stdout(from: u64, len: usize) -> Message {
    let mut frame = vec![1; len + 1];
    pattern(from, &mut frame[1..]);
    Message::binary(frame)
}
async fn connection(mut tcp: TcpStream, seen: &Seen) {
    let mut head = [0; 64];
    let n = tcp.peek(&mut head).await.unwrap_or(0);
    let head = String::from_utf8_lossy(&head[..n]).into_owned();
    let path = head.split_whitespace().nth(1).unwrap_or("").split('?').next().unwrap().to_owned();
    match path.as_str() {
        "/refuse" => {
            let mut request = [0; 2048];
            let n = tcp.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
            assert!(request.contains("authorization: bearer key-1") && request.contains("sprites-api-beta: 2026-12-01"));
            let body = r#"{"error":{"code":"sprite_gone","message":"no such Sprite"}}"#;
            let _ = tcp.write_all(format!("HTTP/1.1 404 Not Found\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            let _ = tcp.shutdown().await;
            return;
        }
        "/silent" => {
            // Accepts, reads, and never answers the upgrade.
            let mut sink = [0; 1024];
            while matches!(tcp.read(&mut sink).await, Ok(1..)) {}
            return;
        }
        _ => {}
    }
    let mut socket = accept_async(tcp).await.unwrap();
    match path.as_str() {
        "/echo" => {
            while let Some(Ok(message)) = socket.next().await {
                let Message::Binary(frame) = message else { continue };
                if frame[0] == 4 {
                    let _ = socket.send(Message::binary(vec![3, 0])).await;
                    break;
                }
                let mut frame = Vec::from(frame);
                frame[0] = 1;
                if socket.send(Message::binary(frame)).await.is_err() {
                    break;
                }
            }
        }
        // Counts stdin, checks it, and answers its length at stdin's end.
        "/sink" => {
            let (mut total, mut expected, mut good) = (0, Vec::new(), true);
            while let Some(Ok(message)) = socket.next().await {
                let Message::Binary(frame) = message else { continue };
                if frame[0] == 4 {
                    break;
                }
                expected.resize(frame.len() - 1, 0);
                pattern(total, &mut expected);
                good &= expected[..] == frame[1..];
                total += expected.len() as u64;
            }
            let _ = socket.send(Message::binary([&[1][..], format!("{total} {good}").as_bytes()].concat())).await;
            let _ = socket.send(Message::binary(vec![3, 0])).await;
        }
        // Says nothing until stdin ends; then 64 MiB, then the exit.
        "/after" => {
            while let Some(Ok(message)) = socket.next().await {
                if matches!(&message, Message::Binary(frame) if frame[0] == 4) {
                    break;
                }
            }
            seen.stdin_ends.fetch_add(1, SeqCst);
            let mut at = 0;
            while at < 64 << 20 {
                if socket.send(stdout(at, 32 << 10)).await.is_err() {
                    return;
                }
                at += 32 << 10;
            }
            let _ = socket.send(Message::binary(vec![3, 0])).await;
        }
        // Sends for as long as it is read.
        "/flood" => {
            seen.flooded.store(0, SeqCst);
            while socket.send(stdout(0, 32 << 10)).await.is_ok() {
                seen.flooded.fetch_add(32 << 10, SeqCst);
            }
        }
        // Stays open whatever it is sent, stdin's end too.
        "/idle" => while let Some(Ok(_)) = socket.next().await {},
        // 100,000 bytes, then the TCP connection is reset: no close frame.
        "/drop" => {
            let _ = socket.send(stdout(0, 100_000)).await;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let _ = socket2::SockRef::from(socket.get_ref()).set_linger(Some(std::time::Duration::ZERO));
        }
        _ => unreachable!("{path}"),
    }
}
