#![cfg(unix)]

mod common;

use std::time::Duration;

use common::*;
use http::{Request, StatusCode};
use purser::drive::Driver;
use purser_types::{Action, Binding, Credential, Form, Header, Material};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, timeout},
};

const PATIENCE: Duration = Duration::from_secs(10);

fn token(generation: u64, material: &str) -> Credential {
    Credential {
        destinations: vec![],
        header: Header { name: "authorization".into(), form: Form::Bearer },
        material: Material(material.into()),
        generation,
        expires_at: None,
    }
}

/// A TCP server echoing whatever it reads.
async fn echo_server() -> (String, tokio::task::JoinHandle<()>) {
    let (address, task) = tcp_server(|mut stream| async move {
        let (mut reader, mut writer) = stream.split();
        let _ = tokio::io::copy(&mut reader, &mut writer).await;
    })
    .await;
    (format!("localhost:{}", address.port()), task)
}

async fn echoes(stream: &mut TcpStream) -> bool {
    if stream.write_all(b"ping").await.is_err() {
        return false;
    }
    let mut reply = [0; 4];
    matches!(timeout(Duration::from_secs(1), stream.read_exact(&mut reply)).await, Ok(Ok(_))) && &reply == b"ping"
}

/// Waits for the proxy to close `stream`, and says how long it took.
async fn closed(stream: &mut TcpStream) -> Duration {
    let started = Instant::now();
    let mut buffer = [0; 16];
    loop {
        match timeout(PATIENCE, stream.read(&mut buffer)).await.expect("closed in time") {
            Ok(0) | Err(_) => return started.elapsed(),
            Ok(_) => {}
        }
    }
}

#[tokio::test]
async fn a_new_generation_is_used_by_the_next_request_on_an_open_connection() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");
    let first = Credential { destinations: vec![upstream.authority()], ..token(1, "one") };
    lab.control.put_credential("token", &first).await.expect("first generation");
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let mut sender = http1(tls).await;
    let request = || Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
    let before = json(sender.send_request(request()).await.expect("response")).await;

    let second = Credential { destinations: vec![upstream.authority()], ..token(2, "two") };
    lab.control.put_credential("token", &second).await.expect("second generation");
    let after = json(sender.send_request(request()).await.expect("response")).await;

    assert_eq!(header_values(&before, "authorization"), ["Bearer one"]);
    assert_eq!(header_values(&after, "authorization"), ["Bearer two"]);
}

#[tokio::test]
async fn a_credential_put_must_be_identical_or_of_a_newer_generation() {
    let lab = Lab::start().await;
    lab.control.put_credential("token", &token(2, "two")).await.expect("first put");

    let identical = lab.control.put_credential("token", &token(2, "two")).await;
    let same_generation = lab.control.put_credential("token", &token(2, "other")).await;
    let older = lab.control.put_credential("token", &token(1, "one")).await;

    assert!(identical.is_ok());
    assert_eq!(same_generation.expect_err("refused").status(), Some(409));
    assert_eq!(older.expect_err("refused").status(), Some(409));
}

#[tokio::test]
async fn a_lapsed_lease_refuses_new_connections_and_closes_open_ones_after_the_grace() {
    let lab = Lab::start_with(|config| config.grace_seconds = 1).await;
    let (tunnelled, _server) = echo_server().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let destinations = vec![destination(&tunnelled, Action::Tunnel), terminate(&upstream.authority())];
    let mut leased = client(destinations, vec![tunnelled.clone(), upstream.authority()]);
    leased.lease_seconds = Some(1);
    lab.control.put_client("harness", &leased).await.expect("client");
    let (head, mut tunnel) = lab.connect(&tunnelled, Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let (head, mut terminated) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);

    sleep(Duration::from_millis(1300)).await;
    let (refused, _) = lab.connect(&tunnelled, Some(("harness", SECRET))).await;
    let open_in_grace = echoes(&mut tunnel).await;
    let tunnel_closed = closed(&mut tunnel).await;
    let terminated_closed = closed(&mut terminated).await;

    assert_eq!(refused.status, 407);
    assert!(open_in_grace);
    assert!(tunnel_closed < Duration::from_secs(3), "{tunnel_closed:?}");
    assert!(terminated_closed < Duration::from_secs(3), "{terminated_closed:?}");
}

#[tokio::test]
async fn deleting_a_client_closes_its_open_connections_after_the_grace() {
    let lab = Lab::start_with(|config| config.grace_seconds = 1).await;
    let (tunnelled, _server) = echo_server().await;
    lab.client("harness", vec![destination(&tunnelled, Action::Tunnel)]).await;
    let (head, mut tunnel) = lab.connect(&tunnelled, Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);

    lab.control.delete_client("harness").await.expect("deleted");
    let open_in_grace = echoes(&mut tunnel).await;
    let elapsed = closed(&mut tunnel).await;

    assert!(open_in_grace);
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[tokio::test]
async fn stopping_the_proxy_closes_open_connections_after_the_grace() {
    let lab = Lab::start_with(|config| config.grace_seconds = 1).await;
    let (tunnelled, _server) = echo_server().await;
    lab.client("harness", vec![destination(&tunnelled, Action::Tunnel)]).await;
    let (head, mut tunnel) = lab.connect(&tunnelled, Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);

    let started = Instant::now();
    timeout(PATIENCE, lab.proxy.stop()).await.expect("stopped in time").expect("stopped");
    let stopping = started.elapsed();
    let elapsed = closed(&mut tunnel).await;

    assert!(stopping >= Duration::from_millis(900), "{stopping:?}");
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
}

/// The driver's client id and secret, from the proxy URL it gives the harness.
fn driver_client(driver: &Driver) -> (String, String) {
    let url = &driver.env()["HTTPS_PROXY"];
    let userinfo = url.trim_start_matches("http://").split_once('@').expect("userinfo").0;
    let (id, secret) = userinfo.split_once(':').expect("id:secret");
    (id.into(), secret.into())
}

#[tokio::test]
async fn a_restarted_proxy_refuses_the_client_until_the_driver_puts_it_again() {
    let mut lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let work = private_dir(lab.dir.path(), "driver");
    std::fs::write(work.join("token"), "real-token").expect("material");
    let driver = Driver::start(drive_config(&lab, &upstream, &work.join("token"), "poll_seconds = 1")).await.expect("driver");
    let (id, secret) = driver_client(&driver);

    lab = lab.restart().await;
    let (refused, _) = lab.connect(&upstream.authority(), Some((&id, &secret))).await;
    let deadline = Instant::now() + PATIENCE;
    let readmitted = loop {
        let (head, _) = lab.connect(&upstream.authority(), Some((&id, &secret))).await;
        if head.status == 200 || Instant::now() > deadline {
            break head.status;
        }
        sleep(Duration::from_millis(100)).await;
    };
    driver.stop().await;

    assert_eq!(refused.status, 407);
    assert_eq!(readmitted, 200);
}

#[tokio::test]
async fn the_driver_puts_a_newer_generation_when_the_material_file_changes() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let work = private_dir(lab.dir.path(), "driver");
    std::fs::write(work.join("token"), "one").expect("material");
    let driver = Driver::start(drive_config(&lab, &upstream, &work.join("token"), "poll_seconds = 1")).await.expect("driver");
    let (id, secret) = driver_client(&driver);
    let injected = || async {
        let (head, stream) = lab.connect(&upstream.authority(), Some((&id, &secret))).await;
        assert_eq!(head.status, 200);
        let tls = tls_over(stream, lab.proxy_ca(), "localhost", &[b"http/1.1"]).await.expect("TLS");
        let request = Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
        let response = http1(tls).await.send_request(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        header_values(&json(response).await, "authorization")
    };
    let before = injected().await;

    std::fs::write(work.join("token"), "two").expect("new material");
    let deadline = Instant::now() + PATIENCE;
    let after = loop {
        let after = injected().await;
        if after != before || Instant::now() > deadline {
            break after;
        }
        sleep(Duration::from_millis(100)).await;
    };
    driver.stop().await;

    assert_eq!(before, ["Bearer one"]);
    assert_eq!(after, ["Bearer two"]);
}

#[tokio::test]
async fn the_driver_renews_its_clients_lease() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let work = private_dir(lab.dir.path(), "driver");
    std::fs::write(work.join("token"), "one").expect("material");
    let config = drive_config(&lab, &upstream, &work.join("token"), "poll_seconds = 1\nlease_seconds = 2");
    let driver = Driver::start(config).await.expect("driver");
    let (id, secret) = driver_client(&driver);

    sleep(Duration::from_millis(4500)).await;
    let (head, _) = lab.connect(&upstream.authority(), Some((&id, &secret))).await;
    driver.stop().await;

    assert_eq!(head.status, 200);
}

#[tokio::test]
async fn a_deleted_clients_open_connection_is_refused_even_after_its_id_is_put_again() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let mut old = http1(tls).await;
    let request = || Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");

    lab.control.delete_client("harness").await.expect("deleted");
    let after_delete = old.send_request(request()).await.expect("response").status();
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    let after_put = old.send_request(request()).await.expect("response").status();
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let fresh = http1(tls).await.send_request(request()).await.expect("response").status();

    assert_eq!(after_delete, StatusCode::FORBIDDEN);
    assert_eq!(after_put, StatusCode::FORBIDDEN);
    assert_eq!(fresh, StatusCode::OK);
}

/// Waits for the proxy to close `stream`, read through whatever layers it
/// has, and says how long it took.
async fn closed_through<IO: tokio::io::AsyncRead + Unpin>(stream: &mut IO) -> Duration {
    let started = Instant::now();
    let mut buffer = [0; 16];
    loop {
        match timeout(PATIENCE, stream.read(&mut buffer)).await.expect("closed in time") {
            Ok(0) | Err(_) => return started.elapsed(),
            Ok(_) => {}
        }
    }
}

// Every connection idles: no byte moves either way after it is set up, as
// with a harness waiting on a quiet server.
#[tokio::test]
async fn idle_connections_are_closed_on_the_clients_side_after_the_grace() {
    let lab = Lab::start_with(|config| config.grace_seconds = 1).await;
    let (address, _server) = tcp_server(|stream| async move {
        let _held = stream;
        std::future::pending::<()>().await;
    })
    .await;
    let silent = format!("localhost:{}", address.port());
    let upstream = lab.upstream(&[b"http/1.1"], upgrade_then_idle()).await;
    lab.client("harness", vec![destination(&silent, Action::Tunnel), terminate(&upstream.authority())]).await;
    let (head, mut tunnel) = lab.connect(&silent, Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let mut terminated = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let request = Request::get("/socket")
        .header("host", upstream.authority())
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .body(full(""))
        .expect("request");
    let mut switched = http1(tls).await.send_request(request).await.expect("response");
    assert_eq!(switched.status(), StatusCode::SWITCHING_PROTOCOLS);
    let mut upgraded = hyper_util::rt::TokioIo::new(hyper::upgrade::on(&mut switched).await.expect("client upgrade"));

    lab.control.delete_client("harness").await.expect("deleted");
    let (tunnel, terminated, upgraded) =
        tokio::join!(closed_through(&mut tunnel), closed_through(&mut terminated), closed_through(&mut upgraded));

    for (what, elapsed) in [("tunnel", tunnel), ("terminated", terminated), ("upgraded", upgraded)] {
        assert!(elapsed < Duration::from_secs(3), "{what}: {elapsed:?}");
    }
}

/// Switches an upgrade request and then holds the connection without a byte.
fn upgrade_then_idle() -> Handler {
    std::sync::Arc::new(|mut request: Request<hyper::body::Incoming>| {
        Box::pin(async move {
            let upgraded = hyper::upgrade::on(&mut request);
            tokio::spawn(async move {
                let _held = upgraded.await;
                std::future::pending::<()>().await;
            });
            http::Response::builder()
                .status(StatusCode::SWITCHING_PROTOCOLS)
                .header("upgrade", "websocket")
                .header("connection", "upgrade")
                .body(full(""))
                .expect("response")
        })
    })
}
