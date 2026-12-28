//! Where a subscription's flotillad is read from on this machine: its own
//! socket, or what it publishes through Tender.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use binnacle_described_http::{Endpoint, Opener};
use tender_client::Tender;
use tender_types::{paths, PublicationId};

/// What a subscription to a daemon reached over ssh shows: Wheelhouse no
/// longer reads one.
pub const OVER_SSH: &str =
    "a daemon reached over ssh isn't read any more: subscribe to its host's Tender publication, tender/<fingerprint>:flotilla/http/<fleet>/<home>, instead";
/// What a subscription to Flotilla's own daemon shows where none runs.
pub const NO_LOCAL: &str =
    "no flotillad runs on this machine: subscribe to a host's Tender publication, tender/<fingerprint>:flotilla/http/<fleet>/<home>, instead";
/// What it shows when there is no home to find the local flotillad's socket in.
pub const NO_HOME: &str = "no home to find the local flotillad's socket in";

/// Where a subscription's flotillad is read from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Flotilla's own on this machine, at its socket.
    Local(Endpoint),
    Binding(Binding),
}

/// The one place that decides where a subscription's tables are read: its
/// `publication` through Tender, whatever else it names; Flotilla's own
/// daemon with neither; and never a `daemon` (an ssh endpoint), which
/// saved subscriptions may still name. `env` finds the local socket;
/// `tender` gives Tender's runtime directory, asked only for a publication.
pub fn route(
    daemon: &str,
    publication: &str,
    env: impl Fn(&str) -> Option<OsString>,
    tender: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Route, String> {
    if !publication.is_empty() {
        let runtime = tender().map_err(|e| format!("failed: no Tender runtime directory here ({e})"))?;
        return Binding::new(publication, &runtime).map(Route::Binding);
    }
    if !daemon.is_empty() {
        return Err(OVER_SSH.to_owned());
    }
    if !cfg!(unix) {
        return Err(NO_LOCAL.to_owned());
    }
    local_daemon_socket(env).map(|socket| Route::Local(Endpoint::Unix(socket))).ok_or_else(|| NO_HOME.to_owned())
}

/// The local flotillad's socket: `FLOTILLA_DAEMON_SOCKET`, else
/// `run/flotilla.sock` in its config directory (`$FLOTILLA_ROOT/config`,
/// else `$XDG_CONFIG_HOME/flotilla`, else `~/.config/flotilla`).
fn local_daemon_socket(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(socket) = env("FLOTILLA_DAEMON_SOCKET").filter(|s| !s.is_empty()) {
        return Some(socket.into());
    }
    let config = match (env("FLOTILLA_ROOT"), env("XDG_CONFIG_HOME"), env("HOME")) {
        (Some(root), _, _) => PathBuf::from(root).join("config"),
        (None, Some(config), _) => PathBuf::from(config).join("flotilla"),
        (None, None, Some(home)) => PathBuf::from(home).join(".config/flotilla"),
        (None, None, None) => return None,
    };
    Some(config.join("run/flotilla.sock"))
}

/// A flotillad's HTTP front door as a Tender publication: what opens
/// connections to it, and Tender's control API, whose change feed says how
/// this machine's Binding of it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub publication: PublicationId,
    pub endpoint: Endpoint,
    pub control: Endpoint,
}

impl Binding {
    /// The Binding of `publication`, written `<scope>:<name>` as `tender
    /// bindings` prints it (`tender/<fingerprint>:flotilla/http/<fleet>/<home>`), under
    /// Tender's runtime directory `runtime`.
    pub fn new(publication: &str, runtime: &Path) -> Result<Binding, String> {
        let publication: PublicationId = publication.parse().map_err(|error| format!("failed: {error}"))?;
        let tender = Tender::at(runtime).map_err(|error| format!("failed: {error}"))?;
        let opener = Opener::new(publication.to_string(), Arc::new(tender.publication(publication.clone())));
        Ok(Binding { publication, endpoint: Endpoint::Open(opener), control: control(runtime) })
    }
}

/// Tender's control API under its runtime directory `runtime`.
pub(crate) fn control(runtime: &Path) -> Endpoint {
    local(paths::control_socket(runtime))
}

/// A Local Endpoint: a Unix socket, or a named pipe on Windows.
fn local(path: PathBuf) -> Endpoint {
    match cfg!(windows) {
        true => Endpoint::Pipe(path),
        false => Endpoint::Unix(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn the_local_daemon_socket_is_found_as_flotilla_finds_it() {
        const ALL: [(&str, &str); 4] =
            [("FLOTILLA_DAEMON_SOCKET", "/s.sock"), ("FLOTILLA_ROOT", "/r"), ("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")];
        assert_eq!(local_daemon_socket(env(&ALL)), Some("/s.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[1..])), Some("/r/config/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[2..])), Some("/x/flotilla/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[3..])), Some("/h/.config/flotilla/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&[])), None);
    }

    fn runtime() -> Result<PathBuf, String> {
        Ok(PathBuf::from("/run/user/1000/tender"))
    }

    fn unused() -> Result<PathBuf, String> {
        unreachable!("only a publication asks for Tender's runtime directory")
    }

    /// A publication is read through its Binding; Flotilla's own daemon at
    /// its socket on Unix, and nowhere else; a daemon over ssh never.
    #[test]
    fn a_subscription_routes_to_its_binding_its_own_daemon_or_nowhere() {
        let home = [("HOME", "/h")];
        let id = PublicationId::new("tender/ab12", "flotilla/http");
        let route = route("", "tender/ab12:flotilla/http", env(&home), runtime).unwrap();
        let Route::Binding(binding) = route else { panic!("{route:?}") };
        assert_eq!(binding.publication, id);
        assert!(matches!(binding.endpoint, Endpoint::Open(_)), "{:?}", binding.endpoint);
        assert_eq!(binding.control, local("/run/user/1000/tender/control".into()));
        assert_eq!(super::route("ssh://feta", "", env(&home), unused), Err(OVER_SSH.to_owned()));
        let both = super::route("ssh://feta", "tender/ab12:flotilla/http", env(&home), runtime);
        assert!(matches!(both, Ok(Route::Binding(ref b)) if b.publication == id), "a publication wins: {both:?}");
        let own = super::route("", "", env(&home), unused);
        match cfg!(unix) {
            true => {
                assert_eq!(own, Ok(Route::Local(Endpoint::Unix("/h/.config/flotilla/run/flotilla.sock".into()))));
                assert_eq!(super::route("", "", env(&[]), unused), Err(NO_HOME.to_owned()));
            }
            false => assert_eq!(own, Err(NO_LOCAL.to_owned())),
        }
        let none = || Err("no runtime".to_owned());
        assert_eq!(
            super::route("", "tender/ab12:flotilla/http", env(&home), none),
            Err("failed: no Tender runtime directory here (no runtime)".to_owned())
        );
        for bad in ["tender/ab12", ":flotilla/http", "tender/ab12:"] {
            assert!(super::route("", bad, env(&home), runtime).unwrap_err().starts_with("failed: "), "{bad}");
        }
    }
}
