//! Local Endpoints: a Unix socket, or on Windows a named pipe, that only this
//! account can open.

use std::{
    io,
    path::{Path, PathBuf},
};

use async_trait::async_trait;

use crate::{ByteStream, Open};

pub use self::platform::LocalListener;

/// Open a stream to the Local Endpoint at `path`. Nothing there is `NotFound`
/// on either platform.
pub async fn connect(path: &Path) -> io::Result<ByteStream> {
    platform::connect(path).await
}

/// The Local Endpoint at a path, opened afresh for each stream.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalEndpoint(pub PathBuf);

#[async_trait]
impl Open for LocalEndpoint {
    async fn open(&self) -> io::Result<ByteStream> {
        connect(&self.0).await
    }
}

#[cfg(unix)]
mod platform {
    use std::{
        fs::{self, Permissions},
        io,
        os::unix::fs::PermissionsExt,
        path::Path,
    };

    use tokio::net::{UnixListener, UnixStream};

    use crate::ByteStream;

    pub struct LocalListener(UnixListener);

    impl LocalListener {
        /// A socket at `path`, readable and writable by this user alone. Bind it
        /// in a private directory, so nobody reaches it before its mode is set.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let listener = UnixListener::bind(path)?;
            fs::set_permissions(path, Permissions::from_mode(0o600))?;
            Ok(Self(listener))
        }

        /// Cancellation-safe.
        pub async fn accept(&mut self) -> io::Result<ByteStream> {
            Ok(Box::new(self.0.accept().await?.0))
        }
    }

    pub(super) async fn connect(path: &Path) -> io::Result<ByteStream> {
        Ok(Box::new(UnixStream::connect(path).await?))
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        ffi::OsString,
        io, mem,
        path::Path,
        pin::Pin,
        ptr,
        task::{Context, Poll, ready},
        time::Duration,
    };

    use rigging_process::{current_user_sid, owner_sid};
    use tokio::{
        io::{AsyncRead, AsyncWrite, ReadBuf},
        net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
        select,
        time::{Instant, sleep},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, LocalFree},
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::SECURITY_IDENTIFICATION,
    };

    use crate::ByteStream;

    /// While every instance of a pipe is taken, a client tries again this
    /// often, for this long: a listener here has its next instance ready as
    /// soon as it hands one over. A pipe whose listener has gone is busy too,
    /// for as long as a connection it accepted stays open, so the limit is on
    /// the time and not the attempts: Windows' timer stretches each short sleep.
    const BUSY_RETRY: Duration = Duration::from_millis(10);
    const BUSY_LIMIT: Duration = Duration::from_secs(1);

    /// Grants this account, and nobody else, everything on the pipe, and
    /// names it the owner, which is what clients check.
    struct Security(PSECURITY_DESCRIPTOR);

    // SAFETY: the descriptor is read-only after creation and freed once.
    unsafe impl Send for Security {}
    // SAFETY: as above; only read through shared references.
    unsafe impl Sync for Security {}

    impl Security {
        fn own_account() -> io::Result<Self> {
            let sddl: Vec<u16> = {
                let sid = current_user_sid()?;
                format!("O:{sid}D:P(A;;GA;;;{sid})")
            }
            .encode_utf16()
            .chain(Some(0))
            .collect();
            let mut descriptor = ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated; the descriptor is allocated by the call.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, ptr::null_mut())
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }

        fn create(&self, name: &OsString, first: bool) -> io::Result<NamedPipeServer> {
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            };
            let mut options = ServerOptions::new();
            options.first_pipe_instance(first).reject_remote_clients(true);
            // SAFETY: the attributes and their descriptor outlive the call.
            let created = unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) };
            created.map_err(|error| {
                if first && error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                    io::Error::new(io::ErrorKind::AddrInUse, format!("{} is already in use", name.to_string_lossy()))
                } else {
                    error
                }
            })
        }
    }

    impl Drop for Security {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(self.0) };
        }
    }

    /// A named pipe that keeps two instances waiting, so a client that comes
    /// while one is handed over finds the other: not every client retries a
    /// busy pipe. The first holds the name, so later instances never join a
    /// pipe that someone else made.
    pub struct LocalListener {
        name: OsString,
        security: Security,
        waiting: [NamedPipeServer; 2],
    }

    impl LocalListener {
        /// The pipe named `path`, such as `\\.\pipe\name`, which this account
        /// alone may open, and never from another machine. A pipe of that
        /// name that already exists, whoever made it, is `AddrInUse`.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let name = path.as_os_str().to_owned();
            let security = Security::own_account()?;
            let first = security.create(&name, true)?;
            let waiting = [first, security.create(&name, false)?];
            Ok(Self { name, security, waiting })
        }

        /// Cancellation-safe: a client that connects while the caller is
        /// elsewhere waits on the same instance.
        pub async fn accept(&mut self) -> io::Result<ByteStream> {
            loop {
                let (index, connected) = select! {
                    connected = self.waiting[0].connect() => (0, connected),
                    connected = self.waiting[1].connect() => (1, connected),
                };
                match connected {
                    Ok(()) => {
                        let next = self.security.create(&self.name, false)?;
                        return Ok(Box::new(Pipe(Some(mem::replace(&mut self.waiting[index], next)))));
                    }
                    // A client that came and went before being accepted.
                    Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                        self.waiting[index] = self.security.create(&self.name, false)?;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    /// Only a pipe this account owns: another account could make the name
    /// first. The server may learn who connects, but never act as them.
    pub(super) async fn connect(path: &Path) -> io::Result<ByteStream> {
        let started = Instant::now();
        loop {
            match ClientOptions::new().security_qos_flags(SECURITY_IDENTIFICATION).open(path) {
                Ok(client) => {
                    let owner = owner_sid(&client)?;
                    if owner != current_user_sid()? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("{} belongs to another account, {owner}", path.display()),
                        ));
                    }
                    return Ok(Box::new(Pipe(Some(client))));
                }
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && started.elapsed() < BUSY_LIMIT => {}
                Err(error) => return Err(error),
            }
            sleep(BUSY_RETRY).await;
        }
    }

    /// One end of a pipe connection. A pipe has no half-close, so shutting
    /// down writes closes the end: otherwise the other end, such as a service
    /// behind a proxy whose client has gone, would never see one. Reads then
    /// find the end too.
    struct Pipe<T>(Option<T>);

    impl<T: AsyncRead + Unpin> AsyncRead for Pipe<T> {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            match self.0.as_mut() {
                Some(pipe) => Pin::new(pipe).poll_read(cx, buf),
                None => Poll::Ready(Ok(())),
            }
        }
    }

    impl<T: AsyncWrite + Unpin> AsyncWrite for Pipe<T> {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            match self.0.as_mut() {
                Some(pipe) => Pin::new(pipe).poll_write(cx, buf),
                None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            }
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.0.as_mut() {
                Some(pipe) => Pin::new(pipe).poll_flush(cx),
                None => Poll::Ready(Ok(())),
            }
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            if let Some(pipe) = self.0.as_mut() {
                ready!(Pin::new(pipe).poll_flush(cx))?;
            }
            self.0 = None;
            Poll::Ready(Ok(()))
        }
    }
}
