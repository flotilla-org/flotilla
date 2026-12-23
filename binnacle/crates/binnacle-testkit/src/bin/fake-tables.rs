//! `fake-tables`: serves fake described tables until stopped.
//!
//! ```text
//! fake-tables [--fixture <path>]... [--generate <name>:<rows>]...
//!             [--script <path>] [--listen <addr>] [--socket <path>]
//!             [--page <rows>] [--heartbeat <ms>] [--person <address>] [--stdin]
//! ```
//!
//! With `--person` it says who is reading, as flotillad does at its root.
//!
//! With `--stdin` it also reads script steps from standard input, one JSON
//! line each (blank and `#` lines skipped), and adds each to the script as
//! it comes. A bad line is reported and skipped; the end of the input stops
//! the reading, not the server.

use std::io::BufRead;
use std::time::Duration;

use binnacle_testkit::fake_tables::{FakeTables, Step, parse_script};

fn main() {
    if let Err(message) = run() {
        eprintln!("fake-tables: {message}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut fake = FakeTables::new().tcp(([127, 0, 0, 1], 7777).into());
    let mut stdin = false;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        fake = match flag.as_str() {
            "--fixture" => fake.fixture(value()?)?,
            "--generate" => {
                let spec = value()?;
                let (name, rows) = (spec.split_once(':'))
                    .and_then(|(n, r)| Some((n.to_owned(), r.parse().ok()?)))
                    .ok_or_else(|| format!("--generate wants <name>:<rows>, not {spec}"))?;
                fake.generate(name, rows)
            }
            "--script" => {
                let path = value()?;
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                fake.script(parse_script(&text)?)
            }
            "--listen" => {
                let addr = value()?;
                fake.tcp(addr.parse().map_err(|e| format!("{addr}: {e}"))?)
            }
            #[cfg(unix)]
            "--socket" => fake.unix(value()?),
            "--person" => {
                let root = format!("{{\"person\":{:?}}}", value()?);
                fake.route("GET", "/", move |_| (200, root.clone().into_bytes()))
            }
            "--page" => fake.page(value()?.parse().map_err(|e| format!("--page: {e}"))?),
            "--heartbeat" => {
                let ms = value()?.parse().map_err(|e| format!("--heartbeat: {e}"))?;
                fake.heartbeat(Duration::from_millis(ms))
            }
            "--stdin" => {
                stdin = true;
                fake
            }
            "-h" | "--help" => {
                println!(
                    "fake-tables [--fixture <path>]... [--generate <name>:<rows>]... [--script <path>] [--listen <addr>] [--socket <path>] [--page <rows>] [--heartbeat <ms>] [--person <address>] [--stdin]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown flag {other}")),
        };
    }
    let running = fake.start().map_err(|e| e.to_string())?;
    println!("fake-tables listening on {}", running.addr());
    if stdin {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match Step::from_json_line(line) {
                Ok(step) => running.push(step),
                Err(e) => eprintln!("fake-tables: {e}"),
            }
        }
    }
    loop {
        std::thread::park();
    }
}
