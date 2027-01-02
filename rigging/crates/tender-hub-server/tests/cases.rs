//! The suite that `tender-hub-testkit/durable/run.py` runs against the Cloudflare program.

use tender_hub_testkit::{CASES, run};
use tokio::{net::TcpListener, spawn};

#[tokio::test]
async fn it_does_what_every_hub_does() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("its address").to_string();
    let serving = spawn(tender_hub_server::serve(listener));
    for case in CASES {
        println!("{case}");
        run(case, &address).await;
    }
    serving.abort();
}
