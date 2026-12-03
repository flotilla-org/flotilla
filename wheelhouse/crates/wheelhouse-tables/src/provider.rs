//! Flotilla's Content Provider: one connection to a flotillad, whose
//! tables hold the whole fleet, replicas included. It reads the listing
//! (`GET /tables`), watches each subject and facet table the listing marks,
//! and wakes the host whenever something comes; the host takes what came
//! with [`Provider::poll`], as the patches [`Subjects`] gives. The listing
//! is read again when a watch comes back after losing its connection, as a
//! daemon that restarted may list other tables.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use binnacle_described::Listing;
use binnacle_described_http::{Endpoint, Event, Options};
use wheelhouse_core::MetadataPatch;

use crate::subjects::{Subjects, TableId};
use crate::watcher::{Came, Watcher};
use crate::Wake;

/// What a subscription shows when its daemon's tables can't be read here.
pub const UNREACHABLE: &str = "flotillad's tables aren't reachable from here yet";
/// What it shows when there is no home to find the local flotillad's socket in.
pub const NO_HOME: &str = "no home to find the local flotillad's socket in";

/// The slot the listing is read in; each table's watch has its own.
const LISTING: u64 = 0;

fn slot(table: TableId) -> u64 {
    table.0 + 1
}

/// Where the tables of a subscription's daemon are read: `daemon` empty
/// is Flotilla's own on this machine, at its socket as Flotilla's clients
/// find it. The provider reads only an endpoint that is local; any other
/// is [`UNREACHABLE`].
pub fn tables_endpoint(daemon: &str, env: impl Fn(&str) -> Option<OsString>) -> Result<Endpoint, &'static str> {
    if !daemon.is_empty() || !cfg!(unix) {
        return Err(UNREACHABLE);
    }
    local_daemon_socket(env).map(Endpoint::Unix).ok_or(NO_HOME)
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

/// How a table's watch stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch {
    /// Asked for, and nothing has come yet.
    Opening,
    Open,
    /// Ended, or failing to open, and being opened again.
    Retrying,
    /// Refused, and not opened again.
    Failed,
}

pub struct Provider {
    watcher: Watcher,
    subjects: Subjects,
    listed: bool,
    watches: BTreeMap<TableId, Watch>,
    /// A watch lost its connection since the listing was last read.
    lost: bool,
}

impl Provider {
    /// Reads the flotillad at `endpoint`; `wake` is called from another
    /// thread whenever something comes.
    pub fn start(endpoint: Endpoint, wake: Wake) -> std::io::Result<Provider> {
        let watcher = Watcher::start(Options::new(endpoint), wake)?;
        watcher.read(LISTING, "/tables");
        let subjects = Subjects::new(&Listing::default());
        Ok(Provider { watcher, subjects, listed: false, watches: BTreeMap::new(), lost: false })
    }

    /// Takes what came since the host last looked, opens the watches the
    /// sources ask for, and returns the patches that bring the core up to
    /// date.
    pub fn poll(&mut self) -> Vec<MetadataPatch> {
        for (slot, came) in self.watcher.take() {
            match came {
                Came::Read(body) => match Listing::from_json_bytes(&body) {
                    Ok(listing) => self.relist(&listing),
                    Err(error) => eprintln!("flotillad's listing isn't one ({error}); its tables aren't read"),
                },
                Came::Event(event) => {
                    let Some((&table, watch)) = self.watches.iter_mut().find(|(&table, _)| self::slot(table) == slot) else { continue };
                    match event {
                        Event::Message(message) => {
                            *watch = Watch::Open;
                            if std::mem::take(&mut self.lost) {
                                self.watcher.read(LISTING, "/tables");
                            }
                            self.subjects.receive(table, message);
                        }
                        Event::Ended => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                            self.subjects.ended(table);
                        }
                        Event::Retrying { .. } => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                        }
                        Event::Failed { .. } | Event::Unserved(_) => *watch = Watch::Failed,
                        _ => {}
                    }
                }
            }
        }
        for (table, request) in self.subjects.requests() {
            self.watcher.watch(slot(table), request);
            self.watches.insert(table, Watch::Opening);
        }
        self.subjects.changes()
    }

    fn relist(&mut self, listing: &Listing) {
        self.listed = true;
        for table in self.subjects.relist(listing) {
            self.watcher.close(slot(table));
            self.watches.remove(&table);
        }
    }

    /// Every fact given so far, as patches, for a core that has none.
    pub fn snapshot(&self) -> Vec<MetadataPatch> {
        self.subjects.snapshot()
    }

    /// The listing came and every listed table's watch is open. Until
    /// then what the provider gives isn't the whole fleet: a table not yet
    /// read, or one the server refused, is missing.
    pub fn connected(&self) -> bool {
        self.listed && self.watches.len() == self.subjects.tables().count() && self.watches.values().all(|w| *w == Watch::Open)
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

    #[cfg(unix)]
    #[test]
    fn only_flotillas_own_daemon_is_read_and_any_other_is_unreachable() {
        let home = [("HOME", "/h")];
        assert_eq!(tables_endpoint("", env(&home)), Ok(Endpoint::Unix("/h/.config/flotilla/run/flotilla.sock".into())));
        assert_eq!(tables_endpoint("ssh://feta", env(&home)), Err(UNREACHABLE));
        assert_eq!(tables_endpoint("", env(&[])), Err(NO_HOME));
    }
}
