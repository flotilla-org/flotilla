//! #6224: what a tunnel's WebSocket holds between messages. An isolated target: it counts through the
//! process's allocator.
use drydock_transport::websocket::{
    self, TlsDialer, WebSocketDialer,
    tokio_tungstenite::accept_async,
    tungstenite::{Message, http::HeaderMap},
};
use futures::{SinkExt, StreamExt};
use rigging_alloc::held::grown;
use std::{
    future::{Future, poll_fn},
    pin::pin,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// The largest frame a provider takes of us (Sail's).
const MAX_FRAME: usize = 1 << 20;
const SENT: usize = 4 << 20;

/// Does `work`, adding what it leaves allocated to `held`: the far end's work is not in it.
async fn counted<T>(held: &mut i64, work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    poll_fn(|context| {
        let (polled, more) = grown(|| work.as_mut().poll(context));
        *held += more;
        polled
    })
    .await
}

// Behaviour: a tunnel that has carried megabytes each way, in writes and frames of any size up to the
// provider's limit, holds no more than a small buffer each way.
#[tokio::test]
async fn a_tunnel_holds_small_buffers_whatever_it_has_carried() {
    // An in-process pipe's buffer would be counted too.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/tunnel", listener.local_addr().unwrap());
    let dialer = TlsDialer::new().unwrap();
    let far = tokio::spawn(async move {
        let mut socket = accept_async(listener.accept().await.unwrap().0).await.unwrap();
        let mut taken = 0;
        while taken < SENT {
            if let Message::Binary(bytes) = socket.next().await.unwrap().unwrap() {
                taken += bytes.len();
            }
        }
        for _ in 0..SENT >> 14 {
            socket.send(Message::Binary(vec![7; 1 << 14].into())).await.unwrap();
        }
        socket
    });
    let mut held = 0;
    let mut tunnel = counted(&mut held, async { websocket::stream(dialer.dial(&url, HeaderMap::new()).await.unwrap(), MAX_FRAME) }).await;
    println!("a tunnel holds {held} bytes opened");
    assert!(held < 64 << 10, "a tunnel holds {held} bytes opened");
    counted(&mut held, async {
        // Small writes wait together; a large one behind them is the most that waits.
        for _ in 0..100 {
            tunnel.write_all(&[7; 100]).await.unwrap();
        }
        tunnel.write_all(&vec![7; SENT - 10_000]).await.unwrap();
        tunnel.flush().await.unwrap();
        let mut buffer = vec![0; 1 << 14];
        let mut read = 0;
        while read < SENT {
            read += tunnel.read(&mut buffer).await.unwrap();
        }
    })
    .await;
    println!("a tunnel holds {held} bytes after {SENT} each way");
    assert!(held < 96 << 10, "a tunnel holds {held} bytes after {SENT} each way");
    drop(far.await.unwrap());
}
