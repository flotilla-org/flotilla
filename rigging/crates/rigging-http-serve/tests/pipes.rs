#![cfg(windows)]
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process,
    time::Duration,
};

use axum::{Extension, Router, routing::get};
use rigging_http_serve::{Caller, PipeServer};
use rigging_stream::local::connect;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    time::timeout,
};

fn name(test: &str) -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\rigging-http-serve-{}-{test}", process::id()))
}

async fn request(name: &Path) -> String {
    let mut stream = connect(name).await.expect("connect");
    stream.write_all(b"GET / HTTP/1.1\r\nHost: pipe\r\nConnection: close\r\n\r\n").await.expect("request");
    let mut response = String::new();
    timeout(Duration::from_secs(3), stream.read_to_string(&mut response)).await.expect("response deadline").expect("response");
    response
}

// Every request over the pipe carries the caller the server was given; the
// name is held until the server stops, and is free again after.
#[tokio::test]
async fn pipe_serves_its_caller_and_holds_its_name() {
    let name = name("serve");
    let router = Router::new().route("/", get(|Extension(caller): Extension<Caller<String>>| async move { format!("{caller:?}") }));
    let server = PipeServer::bind(&name).expect("bind");
    assert_eq!(PipeServer::bind(&name).err().map(|error| error.kind()), Some(ErrorKind::AddrInUse));
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(server.serve(router, Caller::Custom("me".to_owned()), async {
        let _ = stopped.await;
    }));
    for _ in 0..3 {
        assert!(request(&name).await.ends_with(r#"Custom("me")"#));
    }
    stop.send(()).expect("stop");
    serving.await.expect("server task").expect("served");
    assert_eq!(connect(&name).await.err().map(|error| error.kind()), Some(ErrorKind::NotFound));
    drop(PipeServer::bind(&name).expect("the name is free again"));
}
