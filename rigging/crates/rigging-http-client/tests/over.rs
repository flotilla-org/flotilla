//! HTTP over any opener: many connections from one, and what became of a request that got no answer.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use reqwest::{Method, Request};
use rigging_http_client::{HttpClient, ReqwestHttpClient, SendError, http_channel_label};
use rigging_stream::{ByteStream, Open};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex},
    spawn,
    time::sleep,
};

/// Opens in-memory streams to a server that answers each path in its own way.
#[derive(Default)]
struct Served(AtomicUsize);

#[async_trait]
impl Open for Served {
    async fn open(&self) -> io::Result<ByteStream> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let (near, far) = duplex(1024);
        spawn(serve(far));
        Ok(Box::new(near))
    }
}

async fn serve(stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    let mut io = BufReader::new(stream);
    loop {
        let mut path = String::new();
        loop {
            let mut line = String::new();
            if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            if path.is_empty() {
                path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            }
            if line == "\r\n" {
                break;
            }
        }
        let answer: &[u8] = match path.as_str() {
            "/follow" => b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n",
            "/hang-up" => return,
            "/silent" => b"",
            _ => b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        };
        io.write_all(answer).await.expect("answer");
    }
}

fn get(path: &str) -> Request {
    Request::new(Method::GET, format!("http://anywhere{path}").parse().expect("url"))
}

// One opener holds long-lived streams beside ordinary requests: each stream keeps a connection of
// its own, and requests one after another share one.
#[tokio::test]
async fn one_opener_holds_streams_beside_requests() {
    let served = Arc::new(Served::default());
    let client = ReqwestHttpClient::over(served.clone());
    let mut followed = Vec::new();
    for _ in 0..3 {
        let mut body = client.send(get("/follow")).await.expect("a stream").into_body();
        assert_eq!(body.chunk().await.expect("read").as_deref(), Some(&b"first"[..]));
        followed.push(body);
    }
    for _ in 0..3 {
        let answer = client.execute(get("/"), &http_channel_label("GET", "/")).await.expect("an answer");
        assert_eq!(&answer.body()[..], b"ok");
    }
    assert_eq!(served.0.load(Ordering::SeqCst), 4);
}

struct Refused;

#[async_trait]
impl Open for Refused {
    async fn open(&self) -> io::Result<ByteStream> {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "not you"))
    }
}

// A request that was never sent is told from one that may have been, and keeps the opener's error.
#[tokio::test]
async fn what_was_never_sent_is_told_from_what_was_not_answered() {
    let Err(SendError::NotOpened(error)) = ReqwestHttpClient::over(Arc::new(Refused)).send(get("/")).await else { panic!("opened") };
    assert_eq!((error.kind(), error.to_string().as_str()), (io::ErrorKind::PermissionDenied, "not you"));
    let client = ReqwestHttpClient::over(Arc::new(Served::default()));
    assert!(matches!(client.send(get("/hang-up")).await, Err(SendError::NoAnswer(_))));
}

// An error that reaches a person as text says which request it was.
#[tokio::test]
async fn an_error_as_text_names_its_request() {
    let client = ReqwestHttpClient::over(Arc::new(Refused));
    let error = client.execute(get("/threads"), &http_channel_label("GET", "/threads")).await.expect_err("refused");
    assert_eq!(error, "http://anywhere/threads: could not open a connection: not you");
}

// A request's timeout bounds the wait for an answer, and reading a body that stops coming.
#[tokio::test(start_paused = true)]
async fn a_requests_timeout_covers_its_body() {
    let client = ReqwestHttpClient::over(Arc::new(Served::default()));
    let timed = |path| {
        let mut request = get(path);
        *request.timeout_mut() = Some(Duration::from_secs(5));
        request
    };
    assert!(matches!(client.send(timed("/silent")).await, Err(SendError::NoAnswer(_))));
    let mut body = client.send(timed("/follow")).await.expect("a stream").into_body();
    assert!(body.chunk().await.expect("read").is_some());
    sleep(Duration::from_secs(1)).await;
    assert!(body.chunk().await.is_err());
}
