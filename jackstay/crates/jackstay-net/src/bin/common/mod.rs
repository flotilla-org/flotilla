//! What jackstay-net-send and jackstay-net-recv share: the main wrapper,
//! link options and the listen/connect loop.

use std::sync::{Arc, atomic::AtomicBool};

use jackstay::local::{Endpoint, Scope, Transport};
use jackstay_graph::ChromaPolicy;
use jackstay_net::{
    link::{self, LinkListener, Socket},
    scope::{INTERRUPTED, catch_interrupts},
};

/// Shared help for the link options.
pub const LINK_USAGE: &str = "\
  <link name> is a Jackstay local endpoint name: a local stream socket (a Unix
  socket; a named pipe on Windows) private to this user. A link is two
  connections to it, control then media. Between hosts, forward it with
  Tender or `ssh -L <local socket>:<remote socket>`; the link has no
  authentication of its own. The listening half prints its socket.";

/// Runs `run`, printing `usage` on `-h` (an empty error) or after an error.
pub fn main(name: &str, usage: &str, run: impl FnOnce() -> Result<(), String>) -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) if e.is_empty() => {
            println!("{usage}\n{LINK_USAGE}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{name}: {e}\n{usage}\n{LINK_USAGE}");
            std::process::ExitCode::FAILURE
        }
    }
}

pub enum Mode {
    Listen(Endpoint),
    Connect(Endpoint),
}

/// The options both halves take.
pub struct Link {
    pub mode: Option<Mode>,
    pub chroma_policy: ChromaPolicy,
}

impl Link {
    pub fn new() -> Self {
        Self {
            mode: None,
            chroma_policy: ChromaPolicy::Prefer444,
        }
    }

    /// Takes `arg` (and its value) if it is a link option; `Ok(false)` if not.
    pub fn parse(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> Result<bool, String> {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg {
            "--listen" => self.mode = Some(Mode::Listen(endpoint(&value()?)?)),
            "--connect" => self.mode = Some(Mode::Connect(endpoint(&value()?)?)),
            "--chroma" => {
                self.chroma_policy = match value()?.as_str() {
                    "prefer444" => ChromaPolicy::Prefer444,
                    "require444" => ChromaPolicy::Require444,
                    "any" => ChromaPolicy::Any,
                    other => return Err(format!("--chroma: {other:?}")),
                }
            }
            // An empty error asks main for the usage on stdout.
            "-h" | "--help" => return Err(String::new()),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Runs `half` on one link with `--connect`, or on each accepted link
    /// with `--listen` until interrupted.
    pub fn serve(self, mut half: impl FnMut(Socket, Socket, Arc<AtomicBool>)) -> Result<(), String> {
        let mode = self.mode.ok_or("--listen or --connect is required")?;
        catch_interrupts();
        let stop = || Arc::new(AtomicBool::new(false));
        match mode {
            Mode::Connect(endpoint) => {
                let (control, media) = link::connect(&endpoint).map_err(|e| e.to_string())?;
                half(control, media, stop());
            }
            Mode::Listen(endpoint) => {
                let listener = LinkListener::bind(&endpoint).map_err(|e| e.to_string())?;
                eprintln!("listening on {}", endpoint.render().map_err(|e| e.to_string())?);
                while let Some((control, media)) = listener.accept(&INTERRUPTED).map_err(|e| e.to_string())? {
                    half(control, media, stop());
                }
            }
        }
        Ok(())
    }
}

/// A Jackstay endpoint for this user by name.
pub fn endpoint(name: &str) -> Result<Endpoint, String> {
    Endpoint::new(Scope::User, name, Transport::LocalStream).map_err(|e| format!("endpoint {name:?}: {e}"))
}

/// Prints a run's report as JSON, or why it failed.
pub fn report<T: serde::Serialize>(name: &str, result: Result<T, link::Error>) {
    match result {
        Ok(report) => eprintln!("{}", serde_json::to_string(&report).unwrap_or_default()),
        Err(e) => eprintln!("{name}: link ended: {e}"),
    }
}
