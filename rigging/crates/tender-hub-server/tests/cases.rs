//! The suite that `tender-hub-testkit/durable/run.py` runs against the Cloudflare program.

use std::path::Path;

use tender_hub_server::Hub;
use tender_hub_testkit::{AFTER_A_RESTART, CASES, run, settings, tenders};
use tokio::{net::TcpListener, spawn, task::AbortHandle};

async fn start(state: &Path) -> (String, AbortHandle) {
    let hub = Hub::open(state, settings()).expect("a hub");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("its address").to_string();
    (address, spawn(hub.serve(listener)).abort_handle())
}

async fn hub_does(state: &Path, cases: &[&str]) {
    let (address, serving) = start(state).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn tenders_reach_each_other_through_it() {
    let state = tempfile::tempdir().expect("a directory");
    let (address, mut serving) = start(state.path()).await;
    let restart = async || {
        serving.abort();
        let (address, again) = start(state.path()).await;
        serving = again;
        address
    };
    tenders(&address, restart).await;
}
