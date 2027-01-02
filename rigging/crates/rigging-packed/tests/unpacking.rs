//! Packed programs run as they are on a machine they were copied to, and every way their unpacking
//! can fail. The program packed is this machine's shell. Linux only, as packed programs are.
#![cfg(target_os = "linux")]
use std::{
    fs, io,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::LazyLock,
};

use rigging_packed::{Packed, pack};
use sha2::{Digest, Sha256};

static UNPACKER: LazyLock<Vec<u8>> =
    LazyLock::new(|| fs::read(std::env::var_os("RIGGING_TEST_UNPACKER").expect("RIGGING_TEST_UNPACKER names the unpacker")).unwrap());
static PROGRAM: LazyLock<Vec<u8>> = LazyLock::new(|| fs::read("/bin/sh").unwrap());
static PACKED: LazyLock<Vec<u8>> = LazyLock::new(|| pack(&UNPACKER, &PROGRAM).unwrap());

/// A directory with `contents` in it as the program `shell`.
fn installed(contents: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shell");
    fs::write(&path, contents).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
    (directory, path)
}
/// The output of `command`, started again while another test's fork still holds the file just written.
fn output(command: &mut Command) -> Output {
    loop {
        match command.stdin(Stdio::null()).output() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::yield_now(),
            output => return output.unwrap(),
        }
    }
}
fn shell(path: &Path, script: &str) -> Command {
    let mut command = Command::new(path);
    command.args(["-c", script]);
    command
}
fn names(directory: &Path) -> Vec<String> {
    fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
}
/// That it refused to run, saying `why`, and left the packed file alone in its directory as it was.
fn refused(output: &Output, path: &Path, packed: &[u8], why: &str) {
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(126), "{said}");
    assert!(said.starts_with(&format!("{}: cannot unpack: ", path.display())) && said.contains(why), "{said}");
    assert!(fs::read(path).unwrap() == packed);
    assert_eq!(names(path.parent().unwrap()), ["shell"]);
}
/// `command` allowed files of `most` bytes: a write past that fails as on a full disk, or, with
/// `killed`, ends the process where it is.
fn limited(command: &mut Command, most: usize, killed: bool) -> &mut Command {
    let limit = libc::rlimit { rlim_cur: most as u64, rlim_max: most as u64 };
    // SAFETY: both calls may be made between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::signal(libc::SIGXFSZ, if killed { libc::SIG_DFL } else { libc::SIG_IGN });
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        })
    }
}

// The first start ends in the program: in its own file's place with its mode, in the same process,
// with the arguments and the environment given. What it turns into is known beforehand.
#[test]
fn a_packed_program_becomes_the_program() {
    let packed = Packed::of_end(&PACKED).unwrap();
    assert_eq!((packed.length(), packed.sha256()), (PROGRAM.len() as u64, format!("{:x}", Sha256::digest(&*PROGRAM)).as_str()));
    assert!(PACKED.len() < PROGRAM.len() + UNPACKER.len());
    let (directory, path) = installed(&PACKED);
    for _ in 0..2 {
        let script = "echo \"$0|$1|$GIVEN|$$|$PPID\"";
        let ran = output(shell(&path, script).args(["name", "two words"]).env_clear().env("GIVEN", "value"));
        let said = String::from_utf8(ran.stdout).unwrap();
        let fields: Vec<_> = said.trim().split('|').collect();
        assert_eq!(fields[..3], ["name", "two words", "value"], "{}", String::from_utf8_lossy(&ran.stderr));
        // No process between: the program's parent is this one.
        assert_eq!(fields[4], std::process::id().to_string());
        assert!(fs::read(&path).unwrap() == *PROGRAM);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o751);
        assert_eq!(names(directory.path()), ["shell"]);
    }
}

// Every one of several starts at once runs the program, and one whole program is left.
#[test]
fn starts_at_once_all_run_the_program() {
    let (directory, path) = installed(&PACKED);
    let ready = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                ready.wait();
                let ran = output(&mut shell(&path, "echo ran"));
                assert_eq!(ran.stdout, b"ran\n", "{}", String::from_utf8_lossy(&ran.stderr));
            });
        }
    });
    assert!(fs::read(&path).unwrap() == *PROGRAM);
    assert_eq!(names(directory.path()), ["shell"]);
}

// A file cut off anywhere after the unpacker, or with a byte changed in the program or what is said of
// it, is never run as the program nor taken for a whole one.
#[test]
fn a_damaged_file_is_refused() {
    let (start, end) = (UNPACKER.len(), PACKED.len());
    for length in [start, start + 1, (start + end) / 2, end - 80, end - 1] {
        let (_directory, path) = installed(&PACKED[..length]);
        refused(&output(&mut shell(&path, "echo ran")), &path, &PACKED[..length], "damaged or incomplete");
        assert_eq!(Packed::of_end(&PACKED[..length]), None);
    }
    // The compressed length, the length, the checksum, the filter; and the program.
    for at in [end - 80, end - 72, end - 32, end - 23, start + 1, (start + end) / 2, end - 81] {
        let mut damaged = PACKED.clone();
        damaged[at] ^= 0x55;
        let (_directory, path) = installed(&damaged);
        refused(&output(&mut shell(&path, "echo ran")), &path, &damaged, "damaged or incomplete");
    }
}

// A disk that fills up partway: nothing is left of the attempt, and the next one succeeds.
#[test]
fn a_full_disk_leaves_the_packed_file() {
    let (_directory, path) = installed(&PACKED);
    for most in [0, 1, PROGRAM.len() / 2, PROGRAM.len() - 1] {
        refused(&output(limited(&mut shell(&path, "echo ran"), most, false)), &path, &PACKED, "write the program");
    }
    assert_eq!(output(&mut shell(&path, "echo ran")).stdout, b"ran\n");
}

// Killed partway: the name still holds the packed file, what was written cannot be run, and the
// next start clears it away.
#[test]
fn a_start_killed_partway_is_made_good_by_the_next() {
    let (directory, path) = installed(&PACKED);
    let killed = output(limited(&mut shell(&path, "echo ran"), PROGRAM.len() / 2, true));
    assert_eq!(killed.status.signal(), Some(libc::SIGXFSZ));
    assert!(fs::read(&path).unwrap() == *PACKED);
    let staged = fs::metadata(directory.path().join(format!("shell.unpacking-{:x}", fs::metadata(&path).unwrap().ino()))).unwrap();
    assert_eq!((staged.len(), staged.mode() & 0o777), (PROGRAM.len() as u64 / 2, 0o600));
    assert_eq!(output(&mut shell(&path, "echo ran")).stdout, b"ran\n");
    assert!(fs::read(&path).unwrap() == *PROGRAM);
    assert_eq!(names(directory.path()), ["shell"]);
}

// Another packed file is put at the path while the first is being unpacked. Each start keeps to its own
// file, so what ends up there is the newer program, whole, and neither touches what the other
// writes. The first is held at its start by a lock the test has on its file.
#[test]
fn a_file_replaced_while_it_unpacks_is_left_to_its_own_start() {
    use std::os::fd::AsRawFd;
    let newer = {
        let mut newer = PROGRAM.clone();
        newer.extend_from_slice(b"newer");
        newer
    };
    let (directory, path) = installed(&PACKED);
    let held = fs::File::open(&path).unwrap();
    // SAFETY: the descriptor is open.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
    let first = loop {
        match shell(&path, "echo ran").stdin(Stdio::null()).stdout(Stdio::piped()).spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::yield_now(),
            child => break child.unwrap(),
        }
    };
    // What a start killed partway left for the first file: the newer file's start leaves it alone.
    let staged = directory.path().join(format!("shell.unpacking-{:x}", held.metadata().unwrap().ino()));
    fs::write(&staged, b"half").unwrap();
    let (_other, replacement) = installed(&pack(&UNPACKER, &newer).unwrap());
    let beside = directory.path().join("replacement");
    fs::copy(&replacement, &beside).unwrap();
    fs::rename(&beside, &path).unwrap();
    assert_eq!(output(&mut shell(&path, "echo ran")).stdout, b"ran\n");
    assert!(fs::read(&path).unwrap() == newer);
    assert_eq!(fs::read(&staged).unwrap(), b"half");
    drop(held);
    assert_eq!(first.wait_with_output().unwrap().stdout, b"ran\n");
    assert!(fs::read(&path).unwrap() == newer);
}

// A directory it may not write to, as on a read-only root: refused, naming what it could not do.
#[test]
fn a_directory_it_cannot_write_is_named() {
    let (directory, path) = installed(&PACKED);
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o555)).unwrap();
    // SAFETY: always sound. Root may write anywhere.
    if unsafe { libc::geteuid() } != 0 {
        refused(&output(&mut shell(&path, "echo ran")), &path, &PACKED, "write beside its own file: Permission denied");
    }
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn only_a_program_for_the_unpackers_processor_is_packed() {
    let mut other = PROGRAM.clone();
    other[18] ^= 1;
    for program in [&b"#!/bin/sh\n"[..], &PROGRAM[..40], &other] {
        assert_eq!(pack(&UNPACKER, program).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
    assert!(pack(&UNPACKER, &PROGRAM).unwrap() == *PACKED, "the same program packs to the same file");
}
