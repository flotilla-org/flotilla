//! An application's per-user runtime directory, for its Local Endpoints. On
//! Unix, unlike [`PathPolicy`](crate::PathPolicy), this looks at the
//! filesystem: which candidate exists and who owns it decides the place, so
//! every process acting for one user, however it was started, finds the same
//! one. On Windows it is a prefix of named pipes, keyed on the account.

use std::path::PathBuf;
#[cfg(unix)]
use std::{fs, os::unix::fs::MetadataExt, path::Path};

use rigging_process::EnvVars;
#[cfg(windows)]
use sha2::{Digest, Sha256};

use crate::{check_app, root_variable};

/// Where `app`'s sockets live for the user `uid`, the first of:
///
/// 1. `<APP>_ROOT/runtime`, when the root override is set; it must be absolute.
/// 2. `$XDG_RUNTIME_DIR/<app>`, when that is absolute and owned by `uid`, so a
///    `sudo -u` shell still carrying another user's variable passes it by.
/// 3. `/run/user/<uid>/<app>`, when `uid` owns that directory, which a cron
///    job or `sudo -u` shell reaches without the variable.
/// 4. `<tmp>/<app>-<uid>`, the temporary directory being `$TMPDIR` when it is
///    absolute, else `/tmp`.
#[cfg(unix)]
pub fn runtime_dir(app: &str, uid: u32, env: &dyn EnvVars) -> Result<PathBuf, String> {
    resolve(app, uid, env, |path| fs::metadata(path).ok().filter(|metadata| metadata.is_dir()).map(|metadata| metadata.uid()))
}

/// `owner` reports who owns a directory, if it is one.
#[cfg(unix)]
fn resolve(app: &str, uid: u32, env: &dyn EnvVars, owner: impl Fn(&Path) -> Option<u32>) -> Result<PathBuf, String> {
    check_app(app)?;
    if let Some(root) = env.get_os(&root_variable(app)) {
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            return Err("application root override must be an absolute path".into());
        }
        return Ok(root.join("runtime"));
    }
    let owned = |path: &Path| owner(path) == Some(uid);
    if let Some(base) = env.get_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|base| base.is_absolute() && owned(base)) {
        return Ok(base.join(app));
    }
    let session = PathBuf::from(format!("/run/user/{uid}"));
    if owned(&session) {
        return Ok(session.join(app));
    }
    let temporary = env.get_os("TMPDIR").map(PathBuf::from).filter(|path| path.is_absolute()).unwrap_or_else(|| "/tmp".into());
    Ok(temporary.join(format!("{app}-{uid}")))
}

/// Where `app`'s Local Endpoints live for the Windows account `sid`, such as
/// `S-1-5-21-…-1001`. Named pipes have no directories and one namespace per
/// machine, so this is a prefix of pipe names that the account's SID keeps
/// apart from every other account's; each endpoint's name follows it after a
/// backslash:
///
/// 1. `\\.\pipe\<app>-<sid>-<root>`, when the root override is set; it must
///    be absolute. `<root>` is the first 16 hex digits of the SHA-256 of the
///    override's UTF-16LE, so each root has its own endpoints.
/// 2. `\\.\pipe\<app>-<sid>`.
#[cfg(windows)]
pub fn runtime_dir(app: &str, sid: &str, env: &dyn EnvVars) -> Result<PathBuf, String> {
    use std::{fmt::Write, os::windows::ffi::OsStrExt};

    check_app(app)?;
    let mut prefix = format!(r"\\.\pipe\{app}-{sid}");
    if let Some(root) = env.get_os(&root_variable(app)) {
        if !PathBuf::from(&root).is_absolute() {
            return Err("application root override must be an absolute path".into());
        }
        let bytes: Vec<u8> = root.encode_wide().flat_map(u16::to_le_bytes).collect();
        prefix.push('-');
        for byte in &Sha256::digest(bytes)[..8] {
            let _ = write!(prefix, "{byte:02x}");
        }
    }
    Ok(prefix.into())
}

#[cfg(all(test, windows))]
mod pipe_tests {
    use std::collections::HashMap;

    use super::*;

    struct Env(HashMap<String, String>);
    impl EnvVars for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn host_os(&self) -> &str {
            "windows"
        }
    }

    // The account names the prefix; each absolute root has its own, and a
    // relative one is refused.
    #[test]
    fn pipe_prefix_per_account_and_root() {
        let env = |pairs: &[(&str, &str)]| Env(pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect());
        let sid = "S-1-5-21-1-2-3-1001";
        assert_eq!(runtime_dir("tender", sid, &env(&[])), Ok(r"\\.\pipe\tender-S-1-5-21-1-2-3-1001".into()));
        let first = runtime_dir("tender", sid, &env(&[("TENDER_ROOT", r"C:\roots\a")])).expect("first root");
        let second = runtime_dir("tender", sid, &env(&[("TENDER_ROOT", r"C:\roots\b")])).expect("second root");
        let name = first.to_str().expect("UTF-8");
        assert!(
            name.starts_with(r"\\.\pipe\tender-S-1-5-21-1-2-3-1001-") && name.len() == r"\\.\pipe\tender-S-1-5-21-1-2-3-1001-".len() + 16
        );
        assert_ne!(first, second);
        assert!(runtime_dir("tender", sid, &env(&[("TENDER_ROOT", "relative")])).is_err());
        assert!(runtime_dir("../x", sid, &env(&[])).is_err());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::*;

    struct Env(HashMap<String, String>);
    impl EnvVars for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn host_os(&self) -> &str {
            "linux"
        }
    }

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env(pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect())
    }

    // Each candidate counts only when it belongs to the user; the root
    // override wins and must be absolute.
    #[test]
    fn candidates_in_order() {
        let owners = BTreeMap::from([("/run/user/1000", 1000), ("/xdg/mine", 1000), ("/xdg/theirs", 1001)]);
        let owner = |path: &Path| owners.get(path.to_str().expect("UTF-8")).copied();
        let at = |pairs: &[(&str, &str)], uid| resolve("tender", uid, &env(pairs), owner);
        assert_eq!(at(&[("TENDER_ROOT", "/root"), ("XDG_RUNTIME_DIR", "/xdg/mine")], 1000), Ok("/root/runtime".into()));
        assert!(at(&[("TENDER_ROOT", "relative")], 1000).is_err());
        assert_eq!(at(&[("XDG_RUNTIME_DIR", "/xdg/mine")], 1000), Ok("/xdg/mine/tender".into()));
        assert_eq!(at(&[("XDG_RUNTIME_DIR", "/xdg/theirs")], 1000), Ok("/run/user/1000/tender".into()), "another user's variable");
        assert_eq!(at(&[], 1000), Ok("/run/user/1000/tender".into()), "cron: no variable");
        assert_eq!(at(&[("TMPDIR", "/var/tmp")], 1001), Ok("/var/tmp/tender-1001".into()));
        assert_eq!(at(&[("TMPDIR", "relative")], 1001), Ok("/tmp/tender-1001".into()));
        assert!(resolve("../x", 1000, &env(&[]), owner).is_err());
    }
}
