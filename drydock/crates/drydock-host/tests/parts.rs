//! Providers from files, through drydock-host's own interface: the reference provider as a native
//! library and as WebAssembly. conformance.rs has what they do when nothing goes wrong.
use drydock::api::{ConfigUpdate, ProviderApi};
use drydock_protocol::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "support/binary.rs"]
mod binary;
#[path = "support/local.rs"]
mod local;
use binary::{Binary, forms, native, part};

/// Providers `a` and `b`, run as `run` says.
fn configuration(run: &Run) -> Configuration {
    let provider = ProviderConfiguration {
        module: "reference".into(),
        run: run.clone(),
        settings: serde_json::from_value(serde_json::json!({"fixture": true})).unwrap(),
        ..Default::default()
    };
    Configuration { providers: [("a".into(), provider.clone()), ("b".into(), provider)].into() }
}
async fn configure(host: &Binary, run: &Run) -> Result<(), String> {
    host.client.configure(ConfigUpdate::Replace(configuration(run))).await.map_err(|error| error.to_string())
}
async fn start(run: &Run) -> Binary {
    let host = Binary::start().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.client.hello().await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    configure(&host, run).await.unwrap();
    host
}
async fn provision(host: &Binary) -> String {
    let size = Size { cpus: 1., memory_bytes: 1024, disk_bytes: None };
    let request = serde_json::json!({"size": size, "image_digest": "image", "tools_digest": "tools"});
    let prepared = host.client.prepare("a", &serde_json::from_value(request).unwrap()).await.unwrap();
    let request = serde_json::json!({"label": "parts", "prepared": prepared, "size": size});
    host.client.provision("a", &serde_json::from_value(request).unwrap()).await.unwrap().into_inner().id
}
async fn fixture(host: &Binary, id: &str, action: &str) -> String {
    let request = ExecRequest { command: vec!["drydock-fixture".into(), action.into()], user: None };
    host.client.exec("a", id, &request).await.err().expect("the call fails").to_string()
}
async fn echoes(relay: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin), text: &[u8]) {
    relay.write_all(text).await.unwrap();
    let mut back = vec![0; text.len()];
    relay.read_exact(&mut back).await.unwrap();
    assert_eq!(back, text);
}

#[tokio::test]
async fn a_file_with_other_records_is_refused() {
    let host = start(&Run::Compiled).await;
    for (run, ..) in forms() {
        // What one more field in a record does to the text: drydock-part's hash.rs tests that.
        let mut file = std::fs::read(host.file(&run)).unwrap();
        let mark = b", records ";
        let mut found = 0;
        for at in 0..file.len() - 64 {
            if file[at..].starts_with(b"drydock provider, calls ") {
                let hash = at + file[at..at + 64].windows(mark.len()).position(|bytes| bytes == mark).unwrap() + mark.len();
                file[hash..hash + 16].copy_from_slice(b"0123456789abcdef");
                found += 1;
            }
        }
        assert!(found > 0);
        std::fs::write(host.file(&run), file).unwrap();
        let error = configure(&host, &run).await.unwrap_err();
        assert!(error.contains("records 0123456789abcdef"), "{error}");
        assert_eq!(error.matches("drydock provider, calls ").count(), 2, "it names both sides: {error}");
    }
    // The settings that ran before still do.
    host.client.list("a").await.unwrap();
}
#[tokio::test]
async fn settings_name_a_file_in_the_folder_that_holds_their_module() {
    let host = start(&Run::Compiled).await;
    std::fs::write(host.dir.path().join("outside"), part("DRYDOCK_TEST_PART")).unwrap();
    for (file, reason) in [("../outside", "not the name of a file"), ("", "not the name"), ("..", "not the name"), ("absent", "absent")] {
        let error = configure(&host, &Run::Native { file: file.into() }).await.unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let mut other = configuration(&native());
    other.providers.get_mut("a").unwrap().module = "sprites".into();
    let error = host.client.configure(ConfigUpdate::Replace(other)).await.unwrap_err().to_string();
    assert!(error.contains("holds the reference provider, not sprites"), "{error}");
}
#[tokio::test]
async fn a_panic_ends_its_calls_with_a_reason_and_the_next_call_works() {
    for (run, ..) in forms() {
        let host = start(&run).await;
        let id = provision(&host).await;
        let mut relay = host.client.relay("a", &id).await.unwrap();
        echoes(&mut relay, b"before").await;
        let error = fixture(&host, &id, "panic").await;
        assert!(error.contains("this copy has gone") && error.contains("outcome is unknown"), "{error}");
        if matches!(run, Run::Native { .. }) {
            assert!(!matches!(relay.read(&mut [0; 8]).await, Ok(1..)), "the relay ended with the copy it was in");
        } else {
            echoes(&mut relay, b"in a copy of its own").await;
        }
        assert!(host.client.list("a").await.unwrap().is_empty(), "a new copy, which knows none of the last one's environments");
        let id = provision(&host).await;
        echoes(&mut host.client.relay("a", &id).await.unwrap(), b"after").await;
    }
}
#[tokio::test]
async fn a_new_version_takes_new_calls_while_an_open_relay_carries_on() {
    for (run, _, second) in forms() {
        let host = start(&run).await;
        let workspace = async || host.client.provider("a").await.unwrap().capabilities.workspace_root;
        let first = workspace().await;
        let id = provision(&host).await;
        let mut relay = host.client.relay("a", &id).await.unwrap();
        echoes(&mut relay, b"first").await;
        // The same file again is no change.
        configure(&host, &run).await.unwrap();
        assert_eq!(host.client.list("a").await.unwrap().len(), 1);

        std::fs::write(host.file(&run), part(second)).unwrap();
        configure(&host, &run).await.unwrap();
        assert_ne!(workspace().await, first);
        assert!(host.client.list("a").await.unwrap().is_empty());
        echoes(&mut relay, b"still the first").await;
        relay.shutdown().await.unwrap();
        assert_eq!(relay.read(&mut [0; 8]).await.unwrap(), 0);
    }
}
#[cfg(not(windows))]
#[tokio::test]
async fn a_provider_that_never_yields_is_stopped_and_another_is_unaffected() {
    let mut run = binary::wasm();
    let Run::Wasm { limit_ms, .. } = &mut run else { unreachable!() };
    // Real time: only a clock outside the copy can stop it.
    *limit_ms = 2_000;
    let host = start(&run).await;
    let id = provision(&host).await;
    let started = std::time::Instant::now();
    let spinning = fixture(&host, &id, "spin");
    tokio::pin!(spinning);
    let mut answered = 0;
    let error = loop {
        tokio::select! {
            error = &mut spinning => break error,
            environments = host.client.list("b") => { environments.unwrap(); answered += 1; }
        }
    };
    assert!(started.elapsed() >= Duration::from_secs(1) && answered > 10, "{answered} in {:?}", started.elapsed());
    assert!(error.contains("this copy has gone"), "{error}");
    host.client.list("a").await.unwrap();
}
