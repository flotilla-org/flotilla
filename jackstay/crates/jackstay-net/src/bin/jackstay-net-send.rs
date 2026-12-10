//! Encodes a local Jackstay CPU publication in VP9 and sends it over a link.
//!
//! The publication is named by its Jackstay endpoint. With `--listen` the
//! sender serves one link at a time, attaching to the publication afresh for
//! each, until interrupted; with `--connect` it runs one link. Each run's
//! report is printed to stderr as JSON.
//!
//! The link runs over local stream sockets and has no authentication of its
//! own; Tender or `ssh -L` carries it between hosts.
//!
//! `--input` lets the far side control the source: whoever holds the link
//! can type into it. Leave it off for a view-only link.

#[cfg(unix)]
#[path = "common/mod.rs"]
mod common;

const USAGE: &str = "\
usage: jackstay-net-send --source <endpoint name> (--listen | --connect) <link name>
           [--chroma prefer444|require444|any] [--offer-444] [--input]
           [--bitrate-kbps <n>] [--speed <n>] [--keyframe-interval <frames>]";

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use jackstay_net::sender::{self, SenderConfig};

    common::main("jackstay-net-send", USAGE, || {
        let mut link = common::Link::new();
        let mut config = SenderConfig::default();
        let mut source = None;
        let mut args = std::env::args().skip(1);
        let number = |v: Option<String>, name: &str| -> Result<u32, String> {
            v.ok_or(format!("{name} needs a value"))?
                .parse()
                .map_err(|e| format!("{name}: {e}"))
        };
        while let Some(arg) = args.next() {
            if link.parse(&arg, &mut args)? {
                continue;
            }
            match arg.as_str() {
                "--source" => source = Some(common::endpoint(&args.next().ok_or("--source needs a name")?)?),
                "--offer-444" => config.encoder.offer_444 = true,
                "--input" => config.input = true,
                "--bitrate-kbps" => config.encoder.bitrate_kbps = number(args.next(), "--bitrate-kbps")?,
                "--speed" => {
                    let v = args.next().ok_or("--speed needs a number")?;
                    config.encoder.speed = v.parse().map_err(|_| format!("--speed: {v:?} is not a number"))?;
                }
                "--keyframe-interval" => config.encoder.keyframe_interval = number(args.next(), "--keyframe-interval")?,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        let source = source.ok_or("--source is required")?;
        config.encoder.validate().map_err(|e| e.to_string())?;
        config.chroma_policy = link.chroma_policy;
        link.serve(|control, media, stop| {
            common::report("jackstay-net-send", sender::run(&source, media, control, config.clone(), stop));
        })
    })
}

#[cfg(not(unix))]
fn main() {
    eprintln!("jackstay-net-send runs on Unix only for now");
    std::process::exit(1);
}
