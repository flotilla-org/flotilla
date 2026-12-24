//! Directories that go when the test that made them ends.

use std::{
    io,
    ops::Deref,
    path::Path,
    thread,
    time::{Duration, Instant},
};

/// How long removal waits for something still writing in the directory, such as a child the test
/// killed but did not wait for.
const SETTLE: Duration = Duration::from_secs(2);

/// A test's directory: a [`tempfile::TempDir`] that goes whatever state the test leaves it in.
///
/// It is removed as this drops, so on a panic too. A `TempDir` gives up at the first entry it
/// cannot remove and says nothing; this also removes trees holding read-only directories, as
/// drydock's content store leaves them, tries again while a process the test left ending still
/// writes there, and removes the short `/tmp/flt-e-*` aliases a daemon made for state directories
/// inside it (flotilla-org/flotilla#4091).
///
/// The process removes it once more as it exits: a fixture in a static is never dropped, and a
/// daemon's task still running as its test ends can make the directory again.
pub struct TestDir(tempfile::TempDir);

impl TestDir {
    /// A directory under the system's temporary directory.
    pub fn new() -> io::Result<Self> {
        tempfile::tempdir().map(Self::own)
    }

    /// A directory directly beneath `/tmp`, whatever `TMPDIR` says, so sockets in it have short paths.
    pub fn short(prefix: &str) -> io::Result<Self> {
        tempfile::Builder::new().prefix(prefix).tempdir_in("/tmp").map(Self::own)
    }

    fn own(dir: tempfile::TempDir) -> Self {
        #[cfg(unix)]
        unix::remove_at_exit(dir.path());
        Self(dir)
    }
}

impl Deref for TestDir {
    type Target = tempfile::TempDir;

    fn deref(&self) -> &tempfile::TempDir {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Ok(dir) = self.0.path().canonicalize() {
            unix::remove_aliases_into(&[dir]);
        }
        remove_dir(self.0.path());
    }
}

/// Removes `dir`, if it is there, and what is in it, read-only directories included, as [`TestDir`]
/// does its own.
pub fn remove_dir(dir: &Path) {
    let deadline = Instant::now() + SETTLE;
    while let Err(error) = std::fs::remove_dir_all(dir) {
        if error.kind() == io::ErrorKind::NotFound && !dir.exists() {
            return;
        }
        if Instant::now() >= deadline {
            eprintln!("test directory {} is left behind: {error}", dir.display());
            return;
        }
        #[cfg(unix)]
        unix::make_writable(dir);
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
mod unix {
    use std::{
        fs::{self, Permissions},
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        sync::{Mutex, Once, PoisonError},
    };

    /// Gives the owner every permission on `dir` and the directories in it; links are not followed.
    pub(super) fn make_writable(dir: &Path) {
        let _ = fs::set_permissions(dir, Permissions::from_mode(0o700));
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                make_writable(&entry.path());
            }
        }
    }

    /// The canonical path of every [`super::TestDir`] this process made.
    static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn remove_at_exit(dir: &Path) {
        static REGISTERED: Once = Once::new();
        // SAFETY: `clear` is a plain function that does not unwind, as `atexit` asks.
        REGISTERED.call_once(|| unsafe {
            libc::atexit(clear);
        });
        let dir = dir.canonicalize().expect("the directory just made");
        MADE.lock().unwrap_or_else(PoisonError::into_inner).push(dir);
    }

    extern "C" fn clear() {
        let _ = std::panic::catch_unwind(|| {
            let made = std::mem::take(&mut *MADE.lock().unwrap_or_else(PoisonError::into_inner));
            remove_aliases_into(&made);
            made.iter().for_each(|dir| super::remove_dir(dir));
        });
    }

    /// Removes the environment-socket aliases that point into one of `dirs`, given canonically as
    /// an alias names its target. A daemon keeps them past its own shutdown, so a restart finds
    /// them (flotilla-org/flotilla#3287); once the test's directory goes they point at nothing.
    pub(super) fn remove_aliases_into(dirs: &[PathBuf]) {
        for entry in fs::read_dir("/tmp").into_iter().flatten().flatten() {
            if entry.file_name().as_encoded_bytes().starts_with(b"flt-e-")
                && fs::read_link(entry.path()).is_ok_and(|target| dirs.iter().any(|dir| target.starts_with(dir)))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs::{self, Permissions},
        os::unix::fs::{symlink, PermissionsExt},
        panic::{catch_unwind, AssertUnwindSafe},
        path::PathBuf,
        process::{Command, Stdio},
    };

    use super::TestDir;

    // flotilla-org/flotilla#4091: a test's directory goes when the test ends, whatever is in it: a
    // drydock store entry (read-only files in read-only directories), an alias into it, and links
    // out of it, whose targets stay. A failing test's goes too, and another directory's alias stays.
    #[test]
    fn a_directory_goes_with_its_test_passing_or_failing() {
        let elsewhere = TestDir::new().expect("directory");
        let kept = elsewhere.path().join("kept");
        fs::create_dir(&kept).expect("directory");
        fs::set_permissions(&kept, Permissions::from_mode(0o500)).expect("mode");
        let alias = |to: &TestDir| {
            let name = to.path().file_name().expect("name").to_string_lossy().into_owned();
            let alias = PathBuf::from(format!("/tmp/flt-e-test-{name}"));
            symlink(fs::canonicalize(to.path()).expect("canonical").join("env"), &alias).expect("alias");
            alias
        };
        let other = alias(&elsewhere);
        for failing in [false, true] {
            let dir = TestDir::short("flt-").expect("directory");
            let path = dir.path().to_path_buf();
            let entry = path.join("agent.store/artifacts/abc");
            fs::create_dir_all(&entry).expect("store");
            fs::write(entry.join("skill.md"), "skill").expect("entry");
            symlink(&kept, entry.join("out")).expect("link");
            for read_only in [&entry, &path.join("agent.store/artifacts")] {
                fs::set_permissions(read_only, Permissions::from_mode(0o555)).expect("mode");
            }
            let own = alias(&dir);
            let ended = catch_unwind(AssertUnwindSafe(move || {
                let _dir = dir;
                assert!(!failing, "the test fails");
            }));
            assert_eq!(ended.is_err(), failing);
            assert!(!path.exists() && fs::symlink_metadata(own).is_err());
            assert_eq!(fs::metadata(&kept).expect("the link's target").permissions().mode() & 0o777, 0o500);
        }
        assert!(fs::symlink_metadata(&other).is_ok());
        drop(elsewhere);
        assert!(fs::symlink_metadata(&other).is_err());
    }

    // A child still writing as the test ends doesn't keep the directory: removal goes on until it
    // is done. Real processes, as this is what a process does to a directory being removed.
    #[test]
    fn a_directory_goes_though_a_child_is_still_writing_in_it() {
        let dir = TestDir::new().expect("directory");
        let path = dir.path().to_path_buf();
        let mut child = Command::new("sh")
            .args(["-c", r#"echo; i=0; while [ $i -lt 20000 ]; do : > "$1/$i" || exit 0; i=$((i+1)); done"#, "sh"])
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("child");
        while fs::read_dir(&path).expect("directory").count() < 50 {
            std::thread::yield_now();
        }
        drop(dir);
        let removed = !path.exists();
        let _ = child.wait();
        assert!(removed && !path.exists());
    }

    /// The child of the next test: a fixture kept for the life of the process, never dropped.
    #[test]
    #[ignore = "run by a_directory_kept_in_a_static_goes_as_the_process_exits"]
    fn keeps_a_directory_in_a_static() {
        let dir: &'static TestDir = Box::leak(Box::new(TestDir::new().expect("directory")));
        fs::write(dir.path().join("store"), "held").expect("file");
        println!("kept={}", dir.path().display());
    }

    // A directory held in a static, which is never dropped, goes as the test process exits.
    #[test]
    fn a_directory_kept_in_a_static_goes_as_the_process_exits() {
        let child = Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", "dir::tests::keeps_a_directory_in_a_static", "--ignored", "--nocapture"])
            .output()
            .expect("the child runs");
        let said = String::from_utf8(child.stdout).expect("text");
        let kept = said.lines().find_map(|line| line.split_once("kept=")).expect("the directory it kept").1;
        assert!(child.status.success() && !PathBuf::from(kept).exists(), "{said}");
    }
}
