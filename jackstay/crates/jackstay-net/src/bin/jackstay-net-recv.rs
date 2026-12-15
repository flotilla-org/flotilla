//! Receives a VP9 link from jackstay-net-send and republishes it as a local
//! Jackstay CPU source.
//!
//! The source is published at a Jackstay endpoint once the first codec
//! configuration arrives, and withdrawn when the link ends. With `--listen`
//! the receiver serves one link at a time until interrupted; with
//! `--connect` it runs one link. Each run's report is printed to stderr as
//! JSON.
//!
//! The link runs over local stream sockets and has no authentication of its
//! own; Tender or `ssh -L` carries it between hosts.

#[cfg(unix)]
#[path = "common/mod.rs"]
mod common;

const USAGE: &str = "\
usage: jackstay-net-recv --publish <endpoint name> (--listen | --connect) <link name>
           [--chroma prefer444|require444|any] [--no-444] [--no-input]";

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use jackstay_net::receiver::{self, ReceiverConfig};

    common::main("jackstay-net-recv", USAGE, || {
        let mut link = common::Link::new();
        let mut publish = None;
        let mut accept_444 = true;
        let mut input = true;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if link.parse(&arg, &mut args)? {
                continue;
            }
            match arg.as_str() {
                "--publish" => publish = Some(common::endpoint(&args.next().ok_or("--publish needs a name")?)?),
                "--no-444" => accept_444 = false,
                "--no-input" => input = false,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        let mut config = ReceiverConfig::new(publish.ok_or("--publish is required")?);
        config.accept_444 = accept_444;
        config.input = input;
        config.chroma_policy = link.chroma_policy;
        link.serve(|control, media, stop| {
            let ready = Box::new(|endpoint: &jackstay::local::Endpoint| {
                eprintln!("jackstay-net-recv: publishing as {}", endpoint.name());
            });
            common::report("jackstay-net-recv", receiver::run(media, control, config.clone(), stop, ready));
        })
    })
}

#[cfg(not(unix))]
fn main() {
    eprintln!("jackstay-net-recv runs on Unix only for now");
    std::process::exit(1);
}
