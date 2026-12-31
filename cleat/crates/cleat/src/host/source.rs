//! Where a session's terminal gets its bytes, and puts what is typed.
//!
//! A system PTY is one source ([`PtyChild`]). A program built into the app is
//! another, on a device that allows no other kind. Everything a session does
//! with its screen, input and recording needs only what [`ByteSource`] asks;
//! what is about processes, or moves a session between hosts, needs the PTY.
use std::io;
#[cfg(unix)]
use std::os::fd::RawFd;

use cleat_protocol::protocol::ChildExit;

use crate::{
    platform::pty::PtyChild,
    runtime::{AmbientSessionCoordinates, SessionMetadata},
};

pub(crate) trait ByteSource {
    /// Read what the program wrote. `WouldBlock` when there is nothing yet.
    fn read_output(&self, buffer: &mut [u8]) -> io::Result<usize>;
    fn write_all(&self, bytes: &[u8]) -> Result<(), String>;
    /// The program's screen, in cells and in pixels. Pixels are zero when not
    /// known.
    fn resize(&self, cols: u16, rows: u16, width_px: u32, height_px: u32) -> Result<(), String>;
    /// How the program ended, once it has. What it wrote before can still be
    /// read.
    fn exit_state(&self) -> Result<Option<ChildExit>, String>;
    /// Readable while there is output to read, and once the program has ended.
    /// The session's thread waits on it.
    #[cfg(unix)]
    fn readable_fd(&self) -> RawFd;
    /// The system PTY and its processes, if that is what this is.
    fn pty(&self) -> Option<&PtyChild> {
        None
    }
    #[cfg(unix)]
    fn pty_mut(&mut self) -> Option<&mut PtyChild> {
        None
    }
}

/// Starts a session's program, on the thread that will run its terminal.
pub(crate) type StartSource = Box<dyn FnOnce(&SessionMetadata) -> Result<Box<dyn ByteSource>, String> + Send>;

/// Start the session's program on a system PTY, telling it which session and
/// daemon it is in, if any.
pub(crate) fn system_pty(coordinates: Option<AmbientSessionCoordinates>) -> StartSource {
    Box::new(move |session| {
        let pty = PtyChild::spawn_with_ambient(session, coordinates.as_ref())?;
        pty.set_nonblocking()?;
        Ok(Box::new(pty))
    })
}

impl ByteSource for PtyChild {
    fn read_output(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_output(buffer)
    }

    fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
        self.write_all(bytes)
    }

    fn resize(&self, cols: u16, rows: u16, width_px: u32, height_px: u32) -> Result<(), String> {
        self.resize(cols, rows, width_px, height_px)
    }

    fn exit_state(&self) -> Result<Option<ChildExit>, String> {
        #[cfg(unix)]
        {
            self.exit_state()
        }
        #[cfg(not(unix))]
        {
            let status = self.exited()?;
            Ok(status.as_ref().map(|status| ChildExit::Code(crate::platform::pty::exit_code_from_wait_status(status))))
        }
    }

    #[cfg(unix)]
    fn readable_fd(&self) -> RawFd {
        self.master_fd()
    }

    fn pty(&self) -> Option<&PtyChild> {
        Some(self)
    }

    #[cfg(unix)]
    fn pty_mut(&mut self) -> Option<&mut PtyChild> {
        Some(self)
    }
}
