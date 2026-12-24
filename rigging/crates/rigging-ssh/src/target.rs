//! How a [`Target`] and the session options every backend shares become `ssh`
//! arguments.
use crate::{Target, invalid, validate_destination};
use std::{ffi::OsString, io, path::Path, time::Duration};
use tokio::fs;

/// `ssh` arguments naming the destination and how to authenticate to it, and
/// the destination itself, which goes last. A pinned target's host key is
/// written to `known_hosts`, which must outlive the connection's setup.
pub(crate) async fn arguments(target: Target, known_hosts: &Path) -> io::Result<(Vec<OsString>, String)> {
    match target {
        Target::Ambient { destination } => {
            validate_destination(&destination)?;
            Ok((Vec::new(), destination))
        }
        Target::Pinned { host, port, user, host_key, identity_file } => {
            validate_destination(&host)?;
            validate_destination(&user)?;
            if host.contains('@') || user.contains('@') || port == 0 {
                return Err(invalid("invalid pinned SSH destination"));
            }
            let host_key = validate_host_key(&host_key)?;
            // OpenSSH ignores a nonexistent -i path and may try default
            // identities instead. Fail fast here; this is not a TOCTOU
            // guarantee, because ssh reopens the file. The caller must keep
            // the configured identity path stable through authentication.
            if !fs::metadata(&identity_file).await?.is_file() {
                return Err(invalid("SSH identity must be a regular file"));
            }
            let _identity = fs::File::open(&identity_file).await?;
            fs::write(known_hosts, format!("rigging-target {host_key}\n")).await?;
            // ssh splits the option's value at spaces, and reads a backslash
            // as an escape; Windows reads forward slashes the same.
            let known_hosts = known_hosts.to_string_lossy().into_owned();
            let known_hosts = if cfg!(windows) { known_hosts.replace('\\', "/") } else { known_hosts };
            let mut arguments: Vec<OsString> = Vec::new();
            for option in [
                "IdentitiesOnly=yes".to_owned(),
                "IdentityAgent=none".to_owned(),
                "StrictHostKeyChecking=yes".to_owned(),
                "HostKeyAlias=rigging-target".to_owned(),
                format!("GlobalKnownHostsFile=\"{known_hosts}\""),
                format!("UserKnownHostsFile=\"{known_hosts}\""),
            ] {
                arguments.extend(["-o".into(), option.into()]);
            }
            arguments.extend(["-F".into(), "none".into()]);
            arguments.extend(["-i".into(), identity_file.into_os_string()]);
            arguments.extend(["-p".into(), port.to_string().into(), "-l".into(), user.into()]);
            Ok((arguments, host))
        }
    }
}

/// Never prompt, and notice a connection that has gone silent after about 45
/// seconds.
pub(crate) fn liveness(timeout: Duration) -> Vec<OsString> {
    let connect = timeout.as_secs().saturating_add(u64::from(timeout.subsec_nanos() != 0));
    ["BatchMode=yes", "LogLevel=ERROR", "ServerAliveInterval=15", "ServerAliveCountMax=3", &format!("ConnectTimeout={connect}")]
        .into_iter()
        .flat_map(|option| ["-o".into(), option.into()])
        .collect()
}

/// The key's type and body, without its comment, if a [`Target::Pinned`] can
/// name it.
pub fn validate_host_key(key: &str) -> io::Result<String> {
    let mut fields = key.split_whitespace();
    let kind = fields.next().unwrap_or_default();
    let supported = matches!(kind, "ssh-ed25519" | "ssh-rsa" | "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521");
    let blob = fields.next().unwrap_or_default();
    if !supported
        || blob.is_empty()
        || !blob.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        || key.contains(['\n', '\r'])
    {
        return Err(invalid("SSH reach requires a raw OpenSSH host public key, not known-hosts options or markers"));
    }
    Ok(format!("{kind} {blob}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Host-key comments do not participate in pinning or the known-hosts record.
    #[test]
    fn host_key_comments_are_normalized() {
        assert_eq!(validate_host_key("ssh-ed25519 AAAA operator comment").unwrap(), "ssh-ed25519 AAAA");
    }
}
