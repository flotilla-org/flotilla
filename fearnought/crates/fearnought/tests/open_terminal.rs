//! `fearnought open` as a program: what it does to the terminal it is run in.
#![cfg(unix)]
mod common;

use std::env::current_exe;
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::zeroed;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::ptr::null_mut;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Instant;

use common::{test_feeder, Served, SERVER, WITHIN};
use fearnought_tui::{run, Choice, Source};
use libc::{fcntl, ioctl, openpty, setsid, tcgetattr, termios, winsize, FD_CLOEXEC, F_SETFD, TIOCSCTTY};

/// A program in a terminal of its own.
struct InTerminal {
    keyboard: File,
    /// Held so the terminal outlives the program.
    _terminal: File,
    before: termios,
    child: Child,
    output: Receiver<Vec<u8>>,
    written: String,
}

/// A terminal's modes, asked at the keyboard's end: macOS takes the other from
/// all who hold it once the program exits.
fn modes(terminal: &File) -> termios {
    // SAFETY: termios is plain data, and the descriptor is this file's.
    unsafe {
        let mut modes = zeroed();
        assert_eq!(tcgetattr(terminal.as_raw_fd(), &mut modes), 0);
        modes
    }
}

impl Drop for InTerminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl InTerminal {
    fn run(command: &mut Command) -> InTerminal {
        let (mut master, mut slave) = (0, 0);
        let mut size = winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: openpty fills in the two descriptors, which these files own.
        let (master, terminal) = unsafe {
            assert_eq!(openpty(&mut master, &mut slave, null_mut(), null_mut(), &raw mut size), 0);
            // The program would hold its own terminal open.
            assert!([master, slave].iter().all(|&end| fcntl(end, F_SETFD, FD_CLOEXEC) == 0));
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        let before = modes(&master);
        let stream = || Stdio::from(terminal.try_clone().unwrap());
        command.stdin(stream()).stdout(stream()).stderr(stream()).env("TERM", "xterm-256color");
        // SAFETY: both calls are async-signal-safe, and make the child's
        // standard input its controlling terminal.
        unsafe {
            command.pre_exec(|| {
                if setsid() < 0 || ioctl(0, TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        let (sender, output) = channel();
        let mut screen = master.try_clone().unwrap();
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(n) = screen.read(&mut bytes) {
                if n == 0 || sender.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        InTerminal { keyboard: master, _terminal: terminal, before, child, output, written: String::new() }
    }

    fn until(&mut self, text: &str) {
        let deadline = Instant::now() + WITHIN;
        while !self.written.contains(text) {
            let left = deadline.saturating_duration_since(Instant::now());
            let bytes = self.output.recv_timeout(left).unwrap_or_else(|_| panic!("no {text:?} in {:?}", self.written));
            self.written.push_str(&String::from_utf8_lossy(&bytes));
        }
    }

    fn press(&mut self, keys: &str) {
        self.keyboard.write_all(keys.as_bytes()).unwrap();
    }

    /// Waits for the program to end, and checks it undid what it did.
    fn ends_as_it_began(mut self) -> String {
        self.until("\x1b[?1049l");
        self.until("\x1b[?25h");
        let status = self.child.wait().unwrap();
        for mode in ["1049", "2004", "1000", "1006"] {
            let last = |on: char| self.written.rfind(&format!("\x1b[?{mode}{on}"));
            assert!(last('h').is_some() && last('l') > last('h'), "mode {mode} is left on: {:?}", self.written);
        }
        assert!(self.written.rfind("\x1b[<1u") > self.written.rfind("\x1b[>1u"), "the keyboard's mode is left on");
        assert!(self.written.rfind("\x1b]7501;state=clear") > self.written.rfind("\x1b]7501;state=idle"), "its state is left on");
        let (now, before) = (modes(&self.keyboard), self.before);
        assert_eq!((now.c_lflag, now.c_iflag, now.c_oflag), (before.c_lflag, before.c_iflag, before.c_oflag));
        format!("{status} {}", self.written)
    }
}

#[test]
fn it_reports_its_state_and_leaves_the_terminal_as_it_was() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads/t1/events?before=9000000000000000", "its status", |v| v.to_string().contains("\"idle\""));
    let mut open = InTerminal::run(Command::new(SERVER).arg("open").arg(&served.socket));
    open.until("state=idle:app=fearnought:title=VGhyZWFkIHQx\x1b\\");
    open.press("ask\r");
    open.until("state=blocked:kind=permission");
    open.press("\t\r");
    // Alone, as a space that is there already isn't written again.
    open.until("allow");
    open.press("\x03");
    assert!(open.ends_as_it_began().starts_with("exit status: 0"));
}

#[test]
fn told_to_end_it_leaves_the_terminal_as_it_was() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads/t1/events?before=9000000000000000", "its status", |v| v.to_string().contains("\"idle\""));
    // As a closed terminal does, too.
    for signal in ["-TERM", "-HUP"] {
        let mut open = InTerminal::run(Command::new(SERVER).args(["open", "--thread", "t1"]).arg(&served.socket));
        open.until("state=idle");
        assert!(Command::new("kill").arg(signal).arg(open.child.id().to_string()).status().unwrap().success());
        open.ends_as_it_began();
    }
}

#[test]
fn a_panic_leaves_the_terminal_as_it_was_and_says_why() {
    let mut open =
        InTerminal::run(Command::new(current_exe().unwrap()).args(["--exact", "panics_in_a_terminal", "--ignored", "--nocapture"]));
    open.until("the one to pick");
    open.press("\r");
    open.until("it went wrong");
    let written = open.ends_as_it_began();
    let (_, after) = written.split_once("\x1b[?1049l").unwrap();
    assert!(after.contains("it went wrong"), "{after}");
}

/// Run by the test above, in the terminal it makes.
#[test]
#[ignore]
fn panics_in_a_terminal() {
    let choice = Choice { name: "the one to pick".to_owned(), detail: String::new() };
    let _ = run(Source::Pick(vec![choice], Box::new(|_| panic!("it went wrong"))));
}
