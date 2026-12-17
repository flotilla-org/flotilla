#![cfg(unix)]

mod common;

use common::*;
use http::{Request, StatusCode};
use purser_types::{Action, Binding, Form};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn bound_client(lab: &Lab, destinations: Vec<purser_types::Destination>, credential_for: &str) {
    lab.client("harness", destinations).await;
    lab.credential("token", credential_for, Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");
}

#[tokio::test]
async fn one_destination_is_tunnelled_untouched_while_another_is_terminated() {
    let lab = Lab::start().await;
    let tunnelled = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let terminated = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let destinations = vec![destination(&tunnelled.authority(), Action::Tunnel), terminate(&terminated.authority())];
    lab.client("harness", destinations).await;
    for authority in [tunnelled.authority(), terminated.authority()] {
        lab.credential(&authority, &authority, Form::Bearer, "real-token").await;
        lab.control.put_binding(&authority, &Binding { client: "harness".into(), credential: authority.clone() }).await.expect("binding");
    }

    // Through the tunnel the client sees the upstream's own certificate.
    let (head, stream) = lab.connect(&tunnelled.authority(), Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let tls = tls_over(stream, &lab.upstream_certificate, "localhost", &[b"http/1.1"]).await.expect("upstream's own TLS");
    let request = Request::get("/").header("host", tunnelled.authority()).header("authorization", "Bearer placeholder");
    let untouched = json(http1(tls).await.send_request(request.body(full("")).expect("request")).await.expect("response")).await;

    let tls = lab.tls(&terminated.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let request = Request::get("/").header("host", terminated.authority()).header("authorization", "Bearer placeholder");
    let injected = json(http1(tls).await.send_request(request.body(full("")).expect("request")).await.expect("response")).await;

    assert_eq!(header_values(&untouched, "authorization"), ["Bearer placeholder"]);
    assert_eq!(header_values(&injected, "authorization"), ["Bearer real-token"]);
}

#[tokio::test]
async fn a_tunnel_reads_nothing_before_splicing_so_a_server_that_speaks_first_is_heard() {
    let lab = Lab::start().await;
    let (address, _server) = tcp_server(|mut stream| async move {
        let _ = stream.write_all(b"SSH-2.0-test\r\n").await;
        let mut reply = [0; 4];
        if stream.read_exact(&mut reply).await.is_ok() {
            let _ = stream.write_all(&reply).await;
        }
    })
    .await;
    let authority = format!("localhost:{}", address.port());
    lab.client("harness", vec![destination(&authority, Action::Tunnel)]).await;

    let (head, mut stream) = lab.connect(&authority, Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let mut banner = [0; 14];
    stream.read_exact(&mut banner).await.expect("banner before the client writes");
    stream.write_all(b"ping").await.expect("write");
    let mut echo = [0; 4];
    stream.read_exact(&mut echo).await.expect("echo");

    assert_eq!(&banner, b"SSH-2.0-test\r\n");
    assert_eq!(&echo, b"ping");
}

#[tokio::test]
async fn a_denied_destination_is_refused_with_403() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![destination(&upstream.authority(), Action::Deny)]).await;

    let (head, _) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;

    assert_eq!(head.status, 403);
    assert!(head.header("proxy-status").is_some_and(|value| value.contains("destination denied")));
}

#[tokio::test]
async fn a_private_address_is_refused_unless_the_client_names_it() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let named = vec![terminate(&upstream.authority())];
    lab.control.put_client("unnamed", &client(named.clone(), vec![])).await.expect("client");
    lab.control.put_client("named", &client(named, vec![upstream.authority()])).await.expect("client");

    let (refused, _) = lab.connect(&upstream.authority(), Some(("unnamed", SECRET))).await;
    let (allowed, _) = lab.connect(&upstream.authority(), Some(("named", SECRET))).await;

    assert_eq!(refused.status, 403);
    assert!(refused.header("proxy-status").is_some_and(|value| value.contains("error=destination_ip_prohibited")));
    assert_eq!(allowed.status, 200);
}

#[tokio::test]
async fn loopback_and_metadata_are_refused_even_when_named() {
    let lab = Lab::start_with(|config| config.allow_loopback = false).await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let metadata = "169.254.169.254:80";
    let destinations = vec![terminate(&upstream.authority()), destination(metadata, Action::Tunnel)];
    lab.control.put_client("harness", &client(destinations, vec![upstream.authority(), metadata.into()])).await.expect("client");

    for authority in [upstream.authority(), metadata.into()] {
        let (head, _) = lab.connect(&authority, Some(("harness", SECRET))).await;
        assert_eq!(head.status, 403, "{authority}");
        assert!(head.header("proxy-status").is_some_and(|value| value.contains("error=destination_ip_prohibited")));
    }
}

#[tokio::test]
async fn a_name_other_than_the_connect_authority_is_answered_with_421() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    bound_client(&lab, vec![terminate(&upstream.authority())], &upstream.authority()).await;

    // SNI names another host.
    let tls = lab.tls(&upstream.authority(), "harness", "elsewhere.test", &[b"http/1.1"]).await;
    let request = Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
    let by_sni = http1(tls).await.send_request(request).await.expect("response");
    // Host names another host.
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let request = Request::get("/").header("host", "elsewhere.test").body(full("")).expect("request");
    let by_host = http1(tls).await.send_request(request).await.expect("response");

    for response in [by_sni, by_host] {
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
        assert!(response.headers()["proxy-status"].to_str().is_ok_and(|value| value.contains("disagree")));
    }
}

#[tokio::test]
async fn each_request_inside_a_terminated_connection_is_checked_against_the_current_policy() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let other = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    bound_client(&lab, vec![terminate(&upstream.authority())], &upstream.authority()).await;
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let mut sender = http1(tls).await;
    let request = || Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
    let before = sender.send_request(request()).await.expect("response");
    assert_eq!(before.status(), StatusCode::OK);
    json(before).await;

    lab.client("harness", vec![terminate(&other.authority())]).await;
    let after = sender.send_request(request()).await.expect("response");

    assert_eq!(after.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_http2_request_whose_host_disagrees_with_its_authority_is_answered_with_421() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"h2", b"http/1.1"], echo_headers()).await;
    bound_client(&lab, vec![terminate(&upstream.authority())], &upstream.authority()).await;
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"h2"]).await;
    let mut sender = http2(tls).await;

    let agreeing = Request::get(format!("https://{}/", upstream.authority())).header("host", upstream.authority());
    let agreeing = sender.send_request(agreeing.body(full("")).expect("request")).await.expect("response");
    let disagreeing = Request::get(format!("https://{}/", upstream.authority())).header("host", "elsewhere.test");
    let disagreeing = sender.send_request(disagreeing.body(full("")).expect("request")).await.expect("response");

    assert_eq!(agreeing.status(), StatusCode::OK);
    assert_eq!(disagreeing.status(), StatusCode::MISDIRECTED_REQUEST);
}

#[tokio::test]
async fn connect_over_the_unix_listener_is_served_as_over_tcp() {
    let lab = Lab::start_with(|config| {
        config.listen = None;
        config.proxy_socket = Some(config.control_socket.with_file_name("proxy.sock"));
    })
    .await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    bound_client(&lab, vec![terminate(&upstream.authority())], &upstream.authority()).await;

    let socket = tokio::net::UnixStream::connect(lab.config.proxy_socket.as_ref().expect("socket")).await.expect("proxy reachable");
    let (head, stream) = connect_over(socket, &upstream.authority(), Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let tls = tls_over(stream, lab.proxy_ca(), "localhost", &[b"http/1.1"]).await.expect("TLS through the proxy");
    let request = Request::get("/").header("host", upstream.authority()).header("authorization", "Bearer placeholder");
    let response = http1(tls).await.send_request(request.body(full("")).expect("request")).await.expect("response");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_values(&json(response).await, "authorization"), ["Bearer real-token"]);
}

/// A client that names only `localhost:1`, and tunnels destinations it does
/// not name on `ports`, with `private` destinations allowed loopback.
async fn unnamed_client(lab: &Lab, ports: Vec<u16>, private: Vec<String>) {
    let mut unnamed = client(vec![terminate("localhost:1")], private);
    unnamed.unnamed = Some(purser_types::Unnamed { action: Action::Tunnel, ports });
    lab.control.put_client("harness", &unnamed).await.expect("client");
}

// Loopback stands in for a public host: the lab lets it count as private, so
// the destination is listed in `private` to pass the address check.
#[tokio::test]
async fn a_destination_the_client_does_not_name_is_tunnelled_when_the_client_allows_its_port() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    unnamed_client(&lab, vec![upstream.address.port()], vec![upstream.authority()]).await;

    let (head, stream) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;
    assert_eq!(head.status, 200);
    let tls = tls_over(stream, &lab.upstream_certificate, "localhost", &[b"http/1.1"]).await.expect("upstream's own TLS");
    let request = Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
    let response = http1(tls).await.send_request(request).await.expect("response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_destination_the_client_does_not_name_on_another_port_is_refused() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    unnamed_client(&lab, vec![443], vec![upstream.authority()]).await;

    let (head, _) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;

    assert_eq!(head.status, 403);
    assert!(head.header("proxy-status").is_some_and(|value| value.contains("not named")));
}

#[tokio::test]
async fn a_destination_the_client_does_not_name_is_refused_when_it_resolves_to_a_private_address() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    unnamed_client(&lab, vec![upstream.address.port()], vec![]).await;

    let (head, _) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;

    assert_eq!(head.status, 403);
    assert!(head.header("proxy-status").is_some_and(|value| value.contains("destination_ip_prohibited")));
}

#[tokio::test]
async fn unnamed_destinations_that_would_terminate_or_name_no_port_are_refused_at_put() {
    let lab = Lab::start().await;
    let lab = &lab;
    let put = |action, ports| {
        let mut unnamed = client(vec![], vec![]);
        unnamed.unnamed = Some(purser_types::Unnamed { action, ports });
        async move { lab.control.put_client("harness", &unnamed).await.expect_err("refused").status() }
    };

    assert_eq!(put(Action::Terminate, vec![443]).await, Some(400));
    assert_eq!(put(Action::Tunnel, vec![]).await, Some(400));
}
