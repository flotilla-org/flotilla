//! The suite that `tender-hub-testkit/durable/run.py` runs against the Cloudflare program.

use std::path::Path;

use tender_hub_server::Hub;
use tender_hub_testkit::{AFTER_A_RESTART, CASES, run, settings};
use tokio::{net::TcpListener, spawn};

async fn hub_does(state: &Path, cases: &[&str]) {
    let hub = Hub::open(state, settings()).expect("a hub");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("its address").to_string();
    let serving = spawn(hub.serve(listener));
    for case in cases {
        println!("{case}");
        run(case, &address).await;
    }
    serving.abort();
}

#[tokio::test]
async fn it_does_what_every_hub_does() {
    let state = tempfile::tempdir().expect("a directory");
    hub_does(state.path(), CASES).await;
    hub_does(state.path(), AFTER_A_RESTART).await;
}
