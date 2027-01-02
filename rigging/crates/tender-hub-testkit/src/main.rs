//! Runs the suite against the hub at the address given: `tender-hub-cases 127.0.0.1:8080`.

use tender_hub_testkit::{CASES, run};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let address = std::env::args().nth(1).expect("the hub's address");
    for case in CASES {
        println!("{case}");
        run(case, &address).await;
    }
}
