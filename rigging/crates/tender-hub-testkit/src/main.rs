//! The suite against a hub that is running: `tender-hub-cases settings` gives what
//! its settings must be, and `tender-hub-cases first 127.0.0.1:8080` runs it. Once
//! the hub has started again, `again` in place of `first` runs the rest. `tenders` says
//! `restart` when the hub must start again, and reads its new address.

use std::{env::args, io::stdin};

use tender_hub_testkit::{AFTER_A_RESTART, CASES, SECRET, first_homes, run, tenders};

#[tokio::main]
async fn main() {
    let args: Vec<String> = args().skip(1).collect();
    let (cases, address) = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["settings"] => {
            println!("{SECRET}\n{}", first_homes().map(|home| home.0).collect::<Vec<_>>().join(" "));
            return;
        }
        ["first", address] => (CASES, address),
        ["again", address] => (AFTER_A_RESTART, address),
        ["tenders", address] => {
            let restart = async || {
                println!("restart");
                let mut address = String::new();
                stdin().read_line(&mut address).expect("the new address");
                address.trim().to_owned()
            };
            return tenders(address, restart).await;
        }
        _ => panic!("settings, or one of first, again and tenders with an address"),
    };
    for case in cases {
        println!("{case}");
        run(case, address).await;
    }
}
