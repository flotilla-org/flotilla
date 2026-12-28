//! Where an account's Tender Local Endpoints live, so a client finds its
//! daemon and computes a Binding's Local Endpoint without asking for it. On
//! Unix they are sockets in a directory; on Windows, named pipes whose names
//! share a prefix.

use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

#[cfg(all(feature = "local", unix))]
use libc::geteuid;
#[cfg(all(feature = "local", any(unix, windows)))]
use rigging_paths::runtime_dir as user_runtime_dir;
#[cfg(all(feature = "local", windows))]
use rigging_process::current_user_sid;
#[cfg(all(feature = "local", any(unix, windows)))]
use rigging_process::{EnvVars, ProcessEnvVars};
use sha2::{Digest, Sha256};

use crate::PublicationId;

/// The longest Unix socket path this rule produces, in bytes: `sun_path` holds
/// 104 bytes with its terminating NUL on macOS, and 108 on Linux.
pub const MAX_SOCKET_PATH: usize = 103;

/// The longest pipe name this rule produces on Windows, in characters.
pub const MAX_PIPE_NAME: usize = 256;

/// The longest Local Endpoint on this platform.
#[cfg(not(windows))]
pub const MAX_ENDPOINT: usize = MAX_SOCKET_PATH;
#[cfg(windows)]
pub const MAX_ENDPOINT: usize = MAX_PIPE_NAME;

/// The account's runtime directory: `rigging-paths`' per-user one for
/// `tender`, keyed on this process's effective uid, so the daemon, a cron job
/// and a `sudo -u` shell all find the same one.
#[cfg(all(feature = "local", unix))]
pub fn runtime_dir(env: &dyn EnvVars) -> Result<PathBuf, String> {
    // SAFETY: geteuid has no preconditions.
    user_runtime_dir("tender", unsafe { geteuid() }, env)
}

/// The account's pipe-name prefix: `rigging-paths`' one for `tender`, keyed
/// on this process's user SID, so every process of the account finds the
/// same one.
#[cfg(all(feature = "local", windows))]
pub fn runtime_dir(env: &dyn EnvVars) -> Result<PathBuf, String> {
    let sid = current_user_sid().map_err(|error| format!("this process's account: {error}"))?;
    user_runtime_dir("tender", &sid, env)
}

/// [`runtime_dir`] from this process's environment.
#[cfg(all(feature = "local", any(unix, windows)))]
pub fn runtime_dir_from_env() -> Result<PathBuf, String> {
    runtime_dir(&ProcessEnvVars)
}

/// The control API's Local Endpoint.
pub fn control_socket(runtime: &Path) -> PathBuf {
    runtime.join("control")
}

/// Where other instances reach this one's Tender protocol.
pub fn peer_socket(runtime: &Path) -> PathBuf {
    runtime.join("peer")
}

pub fn bindings_dir(runtime: &Path) -> PathBuf {
    runtime.join("b")
}

/// Where the daemon binds its own end of each connection it opens to a
/// published endpoint, one socket per connection, so the service can ask
/// who is calling (`api::caller_path`).
pub fn callers_dir(runtime: &Path) -> PathBuf {
    runtime.join("c")
}

/// A Binding's Local Endpoint: one name below [`bindings_dir`], which is
/// `<scope>,<name>` with every byte outside `[a-z0-9._-]` written as `%XX`, so
/// distinct identities never share a name, even where names fold case, as
/// pipe names and some filesystems do. When that would exceed
/// [`MAX_ENDPOINT`], a socket path on Unix and a pipe name on Windows, the
/// name is `~` and the first 32 hex digits of the SHA-256 of the scope's
/// length (8 bytes, big-endian), the scope and the name. A runtime directory
/// longer than 66 bytes on Unix, or 220 characters on Windows, cannot hold
/// every Binding.
pub fn binding_path(runtime: &Path, id: &PublicationId) -> PathBuf {
    let directory = bindings_dir(runtime);
    let mut readable = String::new();
    encode(&id.scope.0, &mut readable);
    readable.push(',');
    encode(&id.name, &mut readable);
    let path = directory.join(readable);
    if path.as_os_str().len() <= MAX_ENDPOINT {
        return path;
    }
    let mut hash = Sha256::new();
    hash.update((id.scope.0.len() as u64).to_be_bytes());
    hash.update(id.scope.0.as_bytes());
    hash.update(id.name.as_bytes());
    let digest = hash.finalize();
    let mut hashed = String::from("~");
    for byte in &digest[..16] {
        let _ = write!(hashed, "{byte:02x}");
    }
    directory.join(hashed)
}

fn encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        // Uppercase is escaped: scopes and names are case-sensitive, and some
        // filesystems are not.
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    fn decode(component: &str) -> Option<(String, String)> {
        fn unescape(text: &str) -> Option<String> {
            let bytes = text.as_bytes();
            let mut out = Vec::new();
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index] == b'%' {
                    out.push(u8::from_str_radix(text.get(index + 1..index + 3)?, 16).ok()?);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            String::from_utf8(out).ok()
        }
        let (scope, name) = component.split_once(',')?;
        Some((unescape(scope)?, unescape(name)?))
    }

    // Any scope and name, under any runtime directory short enough to hold
    // Bindings: one component below the Bindings directory, within the socket
    // limit, readable when it fits and then decoding back to the identity.
    #[hegel::test]
    fn binding_paths_are_single_bounded_components(tc: TestCase) {
        let scope = tc.draw(gs::text().max_size(80));
        let name = tc.draw(gs::text().max_size(80));
        let depth = tc.draw(gs::integers::<usize>().min_value(1).max_value(65));
        let runtime = PathBuf::from(format!("/{}", "r".repeat(depth)));
        let id = PublicationId::new(scope.clone(), name.clone());
        let path = binding_path(&runtime, &id);
        assert_eq!(path.parent(), Some(bindings_dir(&runtime).as_path()));
        assert!(path.as_os_str().len() <= MAX_ENDPOINT, "{path:?}");
        assert_eq!(binding_path(&runtime, &id), path);
        let component = path.file_name().and_then(|name| name.to_str()).expect("UTF-8 component");
        assert!(component != "." && component != ".." && !component.contains('/'));
        match component.strip_prefix('~') {
            Some(hashed) => assert_eq!(hashed.len(), 32),
            None => assert_eq!(decode(component), Some((scope, name))),
        }
    }

    // Identities that differ only in case keep distinct Binding paths where
    // the filesystem folds case.
    #[hegel::test]
    fn binding_paths_differ_under_case_folding(tc: TestCase) {
        let runtime = Path::new("/run/user/1000/tender");
        let scope = tc.draw(gs::text().max_size(40));
        let name = tc.draw(gs::text().max_size(40));
        let toggle = |text: &str| -> String {
            text.chars().map(|c| if c.is_ascii_alphabetic() && tc.draw(gs::booleans()) { (c as u8 ^ 0x20) as char } else { c }).collect()
        };
        let first = PublicationId::new(scope.clone(), name.clone());
        let second = PublicationId::new(toggle(&scope), toggle(&name));
        let folded = |id| binding_path(runtime, id).to_string_lossy().to_lowercase();
        if first != second {
            assert_ne!(folded(&first), folded(&second));
        }
    }

    // A short identity reads as itself; one past the limit is hashed.
    #[cfg(unix)]
    #[test]
    fn readable_until_the_limit() {
        let runtime = Path::new("/run/user/1000/tender");
        let path = binding_path(runtime, &PublicationId::new("vessel/abc", "cleat/default"));
        assert_eq!(path, Path::new("/run/user/1000/tender/b/vessel%2Fabc,cleat%2Fdefault"));
        let long = binding_path(runtime, &PublicationId::new("vessel/abc", "x".repeat(80)));
        assert!(long.file_name().unwrap().to_str().unwrap().starts_with('~'));
        assert_ne!(long, binding_path(runtime, &PublicationId::new("vessel/abc", "x".repeat(81))));
        // `~` is escaped, so a readable name never looks like a hashed one.
        let tilde = binding_path(runtime, &PublicationId::new("~", "~"));
        assert_eq!(tilde.file_name().unwrap(), "%7E,%7E");
        let upper = binding_path(runtime, &PublicationId::new("scope", "Build"));
        assert_eq!(upper.file_name().unwrap(), "scope,%42uild");
    }

    // The pipe-name form: below the account's prefix, readable while within a
    // pipe name's length, and hashed past it.
    #[cfg(windows)]
    #[test]
    fn pipe_names_readable_until_the_limit() {
        let runtime = Path::new(r"\\.\pipe\tender-S-1-5-21-1-2-3-1001");
        let path = binding_path(runtime, &PublicationId::new("vessel/abc", "cleat/default"));
        assert_eq!(path, Path::new(r"\\.\pipe\tender-S-1-5-21-1-2-3-1001\b\vessel%2Fabc,cleat%2Fdefault"));
        assert_eq!(control_socket(runtime), Path::new(r"\\.\pipe\tender-S-1-5-21-1-2-3-1001\control"));
        let long = binding_path(runtime, &PublicationId::new("vessel/abc", "x".repeat(220)));
        assert!(long.file_name().unwrap().to_str().unwrap().starts_with('~'));
        assert!(long.as_os_str().len() <= MAX_PIPE_NAME);
        let readable = binding_path(runtime, &PublicationId::new("vessel/abc", "x".repeat(80)));
        assert!(!readable.file_name().unwrap().to_str().unwrap().starts_with('~'));
    }
}
