use std::{
    ffi::OsString,
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
/// A dedicated run directory belongs to the agent's effective user. Refuse
/// symlinks and sticky/shared directories rather than changing their protection.
pub fn private_directory(path: &Path) -> io::Result<()> {
    owned_directory(path, None)
}
/// As [`private_directory`], for a socket that admits `user`: a directory
/// already admitting that user's group, as [`admit`] leaves it for another
/// forward, is kept as it is rather than closed to that forward's user.
pub fn socket_directory(path: &Path, user: Option<drydock_protocol::User>) -> io::Result<()> {
    owned_directory(path, user.map(|user| user.gid))
}
fn owned_directory(path: &Path, admitted: Option<u32>) -> io::Result<()> {
    let result = (|| {
        match std::fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o1000 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "run directory must be an owned, non-sticky directory"));
        }
        if admitted.is_some_and(|gid| metadata.gid() == gid && metadata.mode() & 0o7777 == 0o710) {
            return Ok(());
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    })();
    result.map_err(|e| crate::error::context("socket.directory", path.display(), e))
}
/// Lets `user`, and no other user but root, connect to the socket at `path`
/// in a directory [`private_directory`] made: the socket becomes the user's,
/// mode 0600, and the directory, still the agent's, lets only the user's group
/// search it. Without a user, both are the agent's alone again.
pub fn admit(path: &Path, user: Option<drydock_protocol::User>) -> io::Result<()> {
    let result = (|| {
        let directory = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket requires a run directory"))?;
        let (uid, gid, mode) = match user {
            // chown takes -1 to mean "unchanged", which would leave the socket the agent's.
            Some(user) if user.uid == u32::MAX || user.gid == u32::MAX => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "a user's uid and gid must each be below 4294967295"));
            }
            Some(user) => (user.uid, user.gid, 0o710),
            None => (rustix::process::geteuid().as_raw(), rustix::process::getegid().as_raw(), 0o700),
        };
        let narrow = || std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode));
        // Narrow the directory before anything else and widen it last, so no
        // step leaves it open to more than either user.
        if user.is_none() {
            narrow()?;
        }
        std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
        std::os::unix::fs::lchown(directory, None, Some(gid))?;
        narrow()
    })();
    result.map_err(|e| crate::error::context("socket.user", path.display(), e))
}
pub fn protect(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| crate::error::context("socket.permissions", path.display(), e))
}

/// Joins a byte channel to the agent listening at `path`: `drydock-agent
/// --bridge` on a command channel's stdin and stdout, for providers whose only
/// way into a vessel is a command (Namespace's SSH gateway refuses Unix-socket
/// forwards). The end of `input` half-closes the socket; the agent closing its
/// side ends the bridge, whether or not `input` has ended.
pub async fn bridge<R, W>(path: &Path, mut input: R, mut output: W) -> io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt;
    let stream = tokio::net::UnixStream::connect(path).await.map_err(|e| crate::error::context("socket.connect", path.display(), e))?;
    let (mut from_agent, mut to_agent) = stream.into_split();
    {
        let outbound = tokio::io::copy(&mut from_agent, &mut output);
        tokio::pin!(outbound);
        let inbound = async {
            tokio::io::copy(&mut input, &mut to_agent).await?;
            to_agent.shutdown().await
        };
        tokio::select! {
            done = &mut outbound => { done?; }
            done = inbound => { done?; outbound.await?; }
        }
    }
    output.flush().await
}

/// The supervised socket, which comes last: every process of a vessel's
/// agent ends its argv with `--socket PATH`, so a host can find them all by
/// it. Options before it (`--store DIR`, `--reserved DIR`,
/// `--tcp ADDR:PORT`, `--tcp-token-file PATH`) are the agent's, passed on to every agent the
/// supervisor starts.
pub fn supervised(args: &[OsString]) -> io::Result<PathBuf> {
    const OPTIONS: &[&str] = &["--store", "--reserved", "--tcp", "--tcp-token-file"];
    let usage = || {
        io::Error::other(
            "usage: drydock-agent --supervise [--store DIR] [--reserved DIR] [--tcp ADDR:PORT --tcp-token-file PATH] --socket PATH",
        )
    };
    let [options @ .., flag, path] = args else { return Err(usage()) };
    let names: Vec<_> = options.chunks(2).map(|pair| &pair[0]).collect();
    if flag != "--socket"
        || options.len() % 2 != 0
        || !names.iter().all(|name| OPTIONS.iter().any(|option| name == option))
        || (1..names.len()).any(|i| names[..i].contains(&names[i]))
    {
        return Err(usage());
    }
    if let Some(pair) = args.chunks(2).find(|pair| pair[1].as_encoded_bytes().starts_with(b"--")) {
        return Err(io::Error::other(format!(
            "{} takes a value, not {:?}; name a path beginning with -- as ./--…",
            pair[0].display(),
            pair[1]
        )));
    }
    Ok(path.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Bytes cross both ways unchanged, the end of input reaches the agent as
    // EOF, and the bridge ends once the agent closes, with input still open.
    #[tokio::test]
    async fn bridge_carries_bytes_and_half_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let agent = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            stream.read_to_end(&mut received).await.unwrap();
            stream.write_all(&received.iter().rev().copied().collect::<Vec<_>>()).await.unwrap();
            received
        });
        let payload: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
        let (mut input, bridge_input) = tokio::io::duplex(4096);
        let (bridge_output, mut output) = tokio::io::duplex(4096);
        let running = tokio::spawn({
            let path = path.clone();
            async move { bridge(&path, bridge_input, bridge_output).await }
        });
        let written = payload.clone();
        tokio::spawn(async move {
            input.write_all(&written).await.unwrap();
            input.shutdown().await.unwrap();
        });
        let mut echoed = Vec::new();
        output.read_to_end(&mut echoed).await.unwrap();
        running.await.unwrap().unwrap();
        assert_eq!(agent.await.unwrap(), payload);
        assert_eq!(echoed, payload.iter().rev().copied().collect::<Vec<_>>());

        // An agent that closes first ends the bridge while input stays open.
        let listener = tokio::net::UnixListener::bind(dir.path().join("closing.sock")).unwrap();
        tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
        let (_open_input, bridge_input) = tokio::io::duplex(64);
        let (bridge_output, _output) = tokio::io::duplex(64);
        bridge(&dir.path().join("closing.sock"), bridge_input, bridge_output).await.unwrap();

        let missing = bridge(&dir.path().join("missing.sock"), tokio::io::empty(), tokio::io::sink()).await.unwrap_err();
        assert!(missing.to_string().contains("missing.sock"), "{missing}");
    }

    #[test]
    fn supervised_takes_the_trailing_socket_and_refuses_malformed_argv() {
        let argv = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(supervised(&argv(&["--store", "d", "--socket", "/s"])).unwrap(), PathBuf::from("/s"));
        assert_eq!(supervised(&argv(&["--socket", "/s"])).unwrap(), PathBuf::from("/s"));
        for bad in [
            &["--socket"][..],
            &["--store", "d"],
            &["--store", "a", "--store", "b", "--socket", "/s"],
            &["--bogus", "x", "--socket", "/s"],
            &["--store", "--x", "--socket", "/s"],
            &["--socket", "--x"],
        ] {
            assert!(supervised(&argv(bad)).is_err(), "{bad:?}");
        }
    }
}
