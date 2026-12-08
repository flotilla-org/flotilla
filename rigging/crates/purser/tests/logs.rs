#![cfg(unix)]
//! Alone in its binary: tracing caches whether a callsite is enabled
//! process-wide, so tests without a subscriber running beside this one could
//! hide the proxy's events from it.

mod common;

use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use common::*;
use http::{Request, StatusCode};
use purser_types::Binding;
use purser_types::Form;
use tracing_subscriber::fmt::{MakeWriter, format::FmtSpan};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

// The runtime runs every task on this thread, so the thread's subscriber sees
// the proxy's spans and events too.
#[tokio::test]
async fn neither_secret_appears_in_logs_or_spans() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(FmtSpan::FULL)
        .with_writer(captured.clone())
        .finish();
    let _default = tracing::subscriber::set_default(subscriber);
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    lab.credential("token", &upstream.authority(), Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let request = Request::get("/").header("host", upstream.authority()).header("authorization", "Bearer placeholder");
    let response = http1(tls).await.send_request(request.body(full("")).expect("request")).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_values(&json(response).await, "authorization"), ["Bearer real-token"]);

    let logs = String::from_utf8(captured.0.lock().expect("log").clone()).expect("UTF-8 logs");
    assert!(logs.contains("request answered"), "the proxy logged nothing: {logs}");
    assert!(!logs.contains("real-token"));
    assert!(!logs.contains(SECRET));
}
