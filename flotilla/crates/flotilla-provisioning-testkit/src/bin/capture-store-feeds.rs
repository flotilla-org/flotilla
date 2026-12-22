//! The decided store's part of the stored-record corpus, for `scripts/capture-stored-corpus`
//! ([`flotilla_provisioning_testkit::store_corpus`]):
//!
//!     capture-store-feeds COPY.sqlite    each resource of a copied decided store as a feed,
//!                                        one `{"kind": .., "feed": ..}` JSON line each; the
//!                                        kinds this build does not register are reported on
//!                                        standard error. Unmasked: never commit this output.
//!     capture-store-feeds --replay       for each feed read as a JSON line, `ok` when it
//!                                        replays through this build, otherwise `error: ..`, one
//!                                        line each, flushed, so the script masks only what the
//!                                        build does not need verbatim.

use std::io::{BufRead, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match &args[..] {
        [_, flag] if flag == "--replay" => replay(),
        [_, copy] if !copy.starts_with('-') => capture(std::path::Path::new(copy)),
        _ => {
            eprintln!("usage: capture-store-feeds COPY.sqlite | capture-store-feeds --replay");
            std::process::exit(2);
        }
    }
}

fn capture(copy: &std::path::Path) {
    let captured = flotilla_provisioning_testkit::store_corpus::capture(copy).unwrap_or_else(|error| {
        eprintln!("capture-store-feeds: {error}");
        std::process::exit(1);
    });
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for (kind, feeds) in &captured.feeds {
        for feed in feeds {
            writeln!(out, "{}", serde_json::json!({"kind": kind, "feed": feed})).expect("write standard output");
        }
    }
    out.flush().expect("write standard output");
    for (kind, count) in &captured.unregistered {
        eprintln!("capture-store-feeds: {count} resources of kind code {kind}, which this build does not register, left out");
    }
}

fn replay() {
    let registry = flotilla_provisioning_testkit::store_corpus::registry();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("read standard input");
        let verdict = serde_json::from_str::<serde_json::Value>(&line)
            .map_err(|error| error.to_string())
            .and_then(|feed| flotilla_provisioning_testkit::store_corpus::replay(&feed, &registry).map(drop));
        match verdict {
            Ok(()) => writeln!(out, "ok"),
            Err(error) => writeln!(out, "error: {}", error.replace('\n', " ")),
        }
        .expect("write standard output");
        out.flush().expect("write standard output");
    }
}
