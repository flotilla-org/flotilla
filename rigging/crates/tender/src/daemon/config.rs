use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
#[cfg(unix)]
use std::{
    fs::{File, Permissions},
    os::unix::fs::PermissionsExt,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;
use toml::{from_str, to_string};

use crate::{Fingerprint, Scope, api::TrustedInstance};

/// `config.toml`, written by people and only read by the daemon.
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, rename = "publication")]
    pub publications: Vec<ConfiguredPublication>,
    #[serde(default, rename = "grant")]
    pub grants: Vec<ConfiguredGrant>,
    /// How long a Binding outlives its publication's withdrawal, or its loss
    /// of every copy, before it is removed. Default: a minute, which covers
    /// a vessel moving host.
    pub binding_grace_seconds: Option<u64>,
}

/// An endpoint published whenever the daemon runs, such as a hand-run
/// producer or a plain cleat daemon.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct ConfiguredPublication {
    /// Defaults to this instance's host scope, `tender/<fingerprint>`.
    pub scope: Option<String>,
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub display: String,
    pub endpoint: PathBuf,
    pub audience: Option<BTreeSet<Fingerprint>>,
}

/// Another instance, such as a helper with its own key, that may publish into
/// this one under a scope, for this instance's Trusted Group.
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConfiguredGrant {
    pub grantee: Fingerprint,
    pub scope: Scope,
}

/// A missing file is the empty default.
fn load<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read_to_string(path) {
        Ok(text) => from_str(&text).map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

impl Config {
    pub fn load(path: &Path) -> io::Result<Self> {
        load(path)
    }
}

/// `trusted.toml`: the Trusted Group. It is configuration, which people may
/// edit while the daemon is stopped; the daemon rewrites it as the group
/// changes through the control API.
#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct TrustedFile {
    #[serde(default, rename = "instance")]
    pub instances: Vec<TrustedInstance>,
}

impl TrustedFile {
    pub fn load(path: &Path) -> io::Result<Self> {
        load(path)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        save(path, &to_string(self).map_err(io::Error::other)?)
    }
}

/// Writes a file of this account's alone, whole or not at all.
pub(super) fn save(path: &Path, text: &str) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("the file needs a parent directory"))?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    temporary.as_file().set_permissions(Permissions::from_mode(0o600))?;
    temporary.write_all(text.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    // Windows cannot open a directory to sync it.
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PublicKey,
        api::{PeerRoute, PinnedSsh},
    };

    // A generation rolled back to one before `tender bridge` reads the file
    // this one wrote: that daemon will not start on a route with no `socket`.
    // One rolled forward reads the file that one wrote.
    #[test]
    fn routes_are_read_across_a_roll() {
        #[derive(Deserialize)]
        struct OlderRoute {
            ssh: Option<String>,
            socket: PathBuf,
        }
        #[derive(Deserialize)]
        struct OlderInstance {
            route: Option<OlderRoute>,
        }
        #[derive(Deserialize)]
        struct OlderFile {
            instance: Vec<OlderInstance>,
        }
        let pinned = PinnedSsh { identity_file: "/k".into(), host_key: "ssh-ed25519 AAAA".into() };
        let routes = [
            PeerRoute::local("/run/peer".into()),
            PeerRoute { pinned: Some(pinned), tender: Some("/opt/tender".into()), ..PeerRoute::ssh("f@b0:2222".into()) },
        ];
        let instances = routes.map(|route| TrustedInstance { key: PublicKey(String::new()), name: String::new(), route: Some(route) });
        let text = to_string(&TrustedFile { instances: instances.to_vec() }).expect("TOML");
        assert_eq!(from_str::<TrustedFile>(&text).expect("this version").instances, instances);
        let older: OlderFile = from_str(&text).expect("the older version");
        let older: Vec<_> = older.instance.into_iter().map(|instance| instance.route.map(|route| (route.ssh, route.socket))).collect();
        assert_eq!(older, [Some((None, "/run/peer".into())), Some((Some("f@b0:2222".into()), PathBuf::new()))]);

        let written = "[[instance]]\nkey = \"\"\n[instance.route]\nssh = \"feta\"\nsocket = \"/run/user/1000/tender/peer\"\n";
        let route = from_str::<TrustedFile>(written).expect("the older file").instances.remove(0).route.expect("route");
        assert_eq!(route, PeerRoute { socket: Some("/run/user/1000/tender/peer".into()), ..PeerRoute::ssh("feta".into()) });
    }
}
