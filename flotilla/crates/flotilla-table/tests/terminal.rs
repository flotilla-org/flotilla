#![cfg(unix)]
//! `flotilla-table` on a terminal ends when it is told to, whatever its input does (#6099): by its
//! terminal going away, or by a signal. Each test waits on the exit, and hangs when none comes.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::OpenOptionsExt,
            process::{CommandExt, ExitStatusExt},
        },
    },
    process::{Child, Command, ExitStatus},
};

use flotilla_daemon_testkit::daemon::TestDaemon;

/// Whether the table's terminal is its controlling one, whose end the kernel sends it SIGHUP for.
#[derive(Clone, Copy)]
enum Controlling {
    Yes,
    No,
}

/// What asks a terminal where its cursor is.
const CURSOR: &str = "\x1b[6n";

/// `flotilla-table convoys` open on a terminal of its own.
struct Table {
    child: Child,
    /// The end a terminal program holds.
    master: File,
    /// The terminal's modes before the table ran.
    modes: libc::termios,
    /// What the table has written, and how far a test has looked and the cursor's place is answered.
    output: Vec<u8>,
    shown: usize,
    answered: usize,
}

impl Table {
    /// Runs the table until it has drawn and takes keys.
    fn open(mut command: Command, controlling: Controlling) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let none = std::ptr::null_mut();
        let mut size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: both descriptors are out parameters, and are ours alone once it succeeds.
        let (master, slave) = unsafe {
            assert_eq!(libc::openpty(&mut master, &mut slave, none, none.cast(), std::ptr::from_mut(&mut size)), 0, "a terminal");
            // A table holding the master would keep its own terminal open.
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        let modes = modes(&master);
        let end = || slave.try_clone().expect("the terminal");
        command.stdin(end()).stdout(end()).stderr(end());
        if let Controlling::Yes = controlling {
            // SAFETY: both calls are async-signal-safe; standard input is the terminal by then.
            unsafe {
                command.pre_exec(|| match libc::setsid() != -1 && libc::ioctl(0, libc::TIOCSCTTY as _, 0) != -1 {
                    true => Ok(()),
                    false => Err(std::io::Error::last_os_error()),
                });
            }
        }
        let child = command.spawn().expect("flotilla-table runs");
        // The table alone holds its end, so that reading the other fails once it has exited.
        drop((command, slave));
        let mut table = Self { child, master, modes, output: Vec::new(), shown: 0, answered: 0 };
        table.shows("\x1b[?1000h");
        // Full screen, so that it has read a key, down to the last line, after which it waits for more.
        table.types("f");
        table.shows("\x1b[?1049h");
        table.shows("inline");
        table
    }

    /// Reads what the table writes until `text`, answering each time it asks where the cursor is.
    fn shows(&mut self, text: &str) {
        let find = |output: &[u8], text: &str| output.windows(text.len()).position(|window| window == text.as_bytes());
        let mut buffer = [0; 4096];
        loop {
            while let Some(at) = find(&self.output[self.answered..], CURSOR) {
                self.answered += at + CURSOR.len();
                self.types("\x1b[1;1R");
            }
            if let Some(at) = find(&self.output[self.shown..], text) {
                self.shown += at + text.len();
                return;
            }
            match self.master.read(&mut buffer) {
                Ok(read) if read > 0 => self.output.extend_from_slice(&buffer[..read]),
                ended => panic!("{ended:?} before {text:?}: {}", String::from_utf8_lossy(&self.output)),
            }
        }
    }

    /// The end the table runs on, opened again.
    fn slave(&self) -> File {
        // SAFETY: the name is copied before anything else here asks for one.
        let name = unsafe { std::ffi::CStr::from_ptr(libc::ptsname(self.master.as_raw_fd())) };
        let path = name.to_str().expect("a path").to_owned();
        File::options().read(true).write(true).custom_flags(libc::O_NOCTTY).open(path).expect("the terminal")
    }

    fn types(&mut self, text: &str) {
        self.master.write_all(text.as_bytes()).expect("the table's input");
    }

    fn signal(&self, signal: libc::c_int) {
        // SAFETY: the child is ours and not waited for yet.
        assert_eq!(unsafe { libc::kill(self.child.id() as _, signal) }, 0, "signal {signal}");
    }

    /// Closes the end a terminal program holds, and waits for the table's exit.
    fn close(self) -> ExitStatus {
        let Self { mut child, master, .. } = self;
        drop(master);
        child.wait().expect("the exit")
    }
}

fn modes(terminal: &File) -> libc::termios {
    // SAFETY: termios is plain data the call fills.
    unsafe {
        let mut modes = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(terminal.as_raw_fd(), &mut modes), 0, "the terminal's modes");
        modes
    }
}

/// Runs `test` with the command that opens a table on a daemon's host. The daemon answers meanwhile.
async fn with_daemon(test: impl FnOnce(Command) + Send + 'static) {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla-table"));
    command.arg("--socket").arg(daemon.main_socket()).arg("convoys");
    let profile = std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile));
    command.env_clear().env("HOME", daemon.main_socket().parent().expect("its directory")).envs(profile);
    tokio::task::spawn_blocking(move || test(command)).await.expect("the table ends");
}

/// `signal` ended the table: it exits with the signal's status, or the signal ends the process where
/// it comes once the table has closed, as when the end of its input came first.
fn assert_ended_by(signal: libc::c_int, status: ExitStatus) {
    assert!(status.code() == Some(128 + signal) || status.signal() == Some(signal), "{status}, not signal {signal}");
}

#[tokio::test(start_paused = true)]
async fn a_table_ends_when_its_terminal_closes() {
    with_daemon(|command| assert_ended_by(libc::SIGHUP, Table::open(command, Controlling::Yes).close())).await;
}

#[tokio::test(start_paused = true)]
async fn a_table_ends_at_the_end_of_its_input_with_no_signal() {
    with_daemon(|command| assert_ended_by(libc::SIGHUP, Table::open(command, Controlling::No).close())).await;
}

#[tokio::test(start_paused = true)]
async fn sigterm_ends_a_table_whose_input_is_at_its_end() {
    with_daemon(|command| {
        let table = Table::open(command, Controlling::No);
        // Stopped, it finds both the signal and the end of its input when it goes on.
        table.signal(libc::SIGSTOP);
        let pid = table.child.id();
        let Table { mut child, master, .. } = table;
        drop(master);
        for signal in [libc::SIGTERM, libc::SIGCONT] {
            // SAFETY: the child is ours and not waited for yet.
            assert_eq!(unsafe { libc::kill(pid as _, signal) }, 0);
        }
        assert_ended_by(libc::SIGTERM, child.wait().expect("the exit"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn sigterm_ends_a_table_part_way_through_a_key_and_restores_the_terminal() {
    with_daemon(|command| {
        let mut table = Table::open(command, Controlling::No);
        // The start of an arrow key, and no more.
        table.types("\x1b[");
        let slave = table.slave();
        let mut unread = 1;
        while unread > 0 {
            std::thread::yield_now();
            // SAFETY: `unread` is the out parameter.
            assert_eq!(unsafe { libc::ioctl(slave.as_raw_fd(), libc::FIONREAD, &mut unread) }, 0);
        }
        table.signal(libc::SIGTERM);
        table.shows("\x1b[?1049l");
        table.shows("\x1b[?25h");
        // What it writes on the way out has to be read, or it waits for room.
        let mut output = table.master.try_clone().expect("the terminal");
        std::thread::spawn(move || std::io::copy(&mut output, &mut std::io::sink()));
        assert_eq!(table.child.wait().expect("the exit").code(), Some(128 + libc::SIGTERM));
        let (before, after) = (table.modes, modes(&slave));
        assert_eq!((before.c_lflag, before.c_iflag, before.c_oflag), (after.c_lflag, after.c_iflag, after.c_oflag));
    })
    .await;
}
