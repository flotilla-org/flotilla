#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;

use common::*;
use http::{Request, StatusCode};
use purser_types::{Binding, Credential, Form, Header, Material};

async fn get(lab: &Lab, upstream: &Upstream, client: &str, authorization: Option<&str>) -> serde_json::Value {
    let tls = lab.tls(&upstream.authority(), client, "localhost", &[b"http/1.1"]).await;
    let mut sender = http1(tls).await;
    let mut request = Request::get("/v1/messages").header("host", upstream.authority());
    if let Some(value) = authorization {
        request = request.header("authorization", value);
    }
    let response = sender.send_request(request.body(full("")).expect("request")).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    json(response).await
}

#[tokio::test]
async fn a_bound_credential_replaces_the_header_the_client_sent() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    lab.credential("token", &upstream.authority(), Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    let echo = get(&lab, &upstream, "harness", Some("Bearer placeholder")).await;

    assert_eq!(header_values(&echo, "authorization"), ["Bearer real-token"]);
    assert_eq!(echo["path"], "/v1/messages");
}

#[tokio::test]
async fn nothing_is_injected_without_a_binding_or_for_another_destination() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let other = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority()), terminate(&other.authority())]).await;
    lab.client("unbound", vec![terminate(&upstream.authority())]).await;
    lab.credential("token", &upstream.authority(), Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    let unbound = get(&lab, &upstream, "unbound", Some("Bearer placeholder")).await;
    let elsewhere = get(&lab, &other, "harness", Some("Bearer placeholder")).await;

    assert_eq!(header_values(&unbound, "authorization"), ["Bearer placeholder"]);
    assert_eq!(header_values(&elsewhere, "authorization"), ["Bearer placeholder"]);
}

#[tokio::test]
async fn each_header_form_is_written_as_named() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    for (form, expected) in [
        (Form::Bearer, "Bearer s3cret"),
        (Form::Basic { username: "x-access-token".into() }, "Basic eC1hY2Nlc3MtdG9rZW46czNjcmV0"),
        (Form::Raw, "s3cret"),
    ] {
        let _ = lab.control.delete_credential("token").await;
        lab.credential("token", &upstream.authority(), form, "s3cret").await;
        let echo = get(&lab, &upstream, "harness", None).await;
        assert_eq!(header_values(&echo, "authorization"), [expected]);
    }
}

#[tokio::test]
async fn a_missing_or_wrong_client_credential_is_refused_with_407() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;

    for client in [None, Some(("harness", "wrong")), Some(("stranger", SECRET))] {
        let (head, _) = lab.connect(&upstream.authority(), client).await;
        assert_eq!(head.status, 407, "{client:?}");
        assert!(head.header("proxy-authenticate").is_some_and(|value| value.starts_with("Basic")));
        assert!(head.header("proxy-status").is_some_and(|value| value.contains("error=http_request_denied")));
    }
}

#[tokio::test]
async fn a_destination_the_client_does_not_name_is_refused_with_403() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate("localhost:1")]).await;

    let (head, _) = lab.connect(&upstream.authority(), Some(("harness", SECRET))).await;

    assert_eq!(head.status, 403);
    assert!(head.header("proxy-status").is_some_and(|value| value.contains("not named")));
}

#[tokio::test]
async fn a_failed_upstream_connect_is_answered_with_502() {
    let lab = Lab::start().await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("port").local_addr().expect("address").port();
    let authority = format!("localhost:{closed}");
    lab.client("harness", vec![terminate(&authority)]).await;

    let (head, _) = lab.connect(&authority, Some(("harness", SECRET))).await;

    assert_eq!(head.status, 502);
    assert!(head.header("proxy-status").is_some_and(|value| value.contains("error=connection_refused")));
}

#[tokio::test]
async fn material_with_a_line_break_is_refused_without_being_echoed() {
    let lab = Lab::start().await;
    let credential = Credential {
        destinations: vec!["localhost:443".into()],
        header: Header { name: "authorization".into(), form: Form::Bearer },
        material: Material("half\r\nX-Smuggled: yes".into()),
        generation: 1,
        expires_at: None,
    };

    let refused = lab.control.put_credential("token", &credential).await.expect_err("refused");

    assert_eq!(refused.status(), Some(400));
    assert!(!refused.to_string().contains("Smuggled"));
}

#[tokio::test]
async fn the_driver_points_a_harness_at_the_proxy_and_takes_its_objects_down() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let work = private_dir(lab.dir.path(), "driver");
    std::fs::write(work.join("token"), "real-token\n").expect("material");
    let config = drive_config(&lab, &upstream, &work.join("token"), "");
    let out = work.join("echo.json");
    let script = format!(
        r#"unset NO_PROXY no_proxy; curl -sS --fail --cacert "$NODE_EXTRA_CA_CERTS" -H "authorization: Bearer $CLAUDE_CODE_OAUTH_TOKEN" https://{}/ > {}"#,
        upstream.authority(),
        out.display()
    );

    let status = purser::drive::run(config, None, &["sh".into(), "-c".into(), script]).await.expect("driver runs");

    assert!(status.is_some_and(|status| status.success()));
    let echo: serde_json::Value = serde_json::from_slice(&std::fs::read(out).expect("echo")).expect("JSON");
    assert_eq!(header_values(&echo, "authorization"), ["Bearer real-token"]);
    assert_eq!(lab.control.delete_client("harness").await.expect_err("gone").status(), Some(404));
}

#[tokio::test]
async fn an_expired_credential_is_not_injected() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    let expired = Credential {
        destinations: vec![upstream.authority()],
        header: Header { name: "authorization".into(), form: Form::Bearer },
        material: Material("real-token".into()),
        generation: 1,
        expires_at: Some(time::OffsetDateTime::now_utc() - time::Duration::minutes(1)),
    };
    lab.control.put_credential("token", &expired).await.expect("credential");
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    let echo = get(&lab, &upstream, "harness", Some("Bearer placeholder")).await;

    assert_eq!(header_values(&echo, "authorization"), ["Bearer placeholder"]);
}

#[tokio::test]
async fn a_credential_may_not_be_written_as_a_header_that_frames_the_message() {
    let lab = Lab::start().await;

    for name in ["host", "Content-Length", "transfer-encoding", "proxy-authorization", "not a header"] {
        let credential = Credential {
            destinations: vec!["localhost:443".into()],
            header: Header { name: name.into(), form: Form::Raw },
            material: Material("value".into()),
            generation: 1,
            expires_at: None,
        };
        let refused = lab.control.put_credential("token", &credential).await.expect_err(name);
        assert_eq!(refused.status(), Some(400), "{name}");
    }
}

#[tokio::test]
async fn an_id_is_one_path_segment_whatever_it_holds() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    let id = "team/a b?c%d";
    lab.client(id, vec![terminate(&upstream.authority())]).await;

    let (head, _) = lab.connect(&upstream.authority(), Some((id, SECRET))).await;
    let deleted = lab.control.delete_client(id).await;

    assert_eq!(head.status, 200);
    assert!(deleted.is_ok());
}

#[tokio::test]
async fn the_ca_tool_makes_a_missing_directory_private() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let missing = dir.path().join("new/ca");

    purser::authority::generate(&missing, "Test CA").expect("CA written");

    let mode = std::fs::metadata(&missing).expect("directory").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(missing.join("ca.pem").is_file() && missing.join("ca.key").is_file());
}
