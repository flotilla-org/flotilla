//! What every system's watcher tells of, and holds open.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use rigging_watch::{Told, Watcher};

struct Heard {
    watcher: Watcher,
    told: Receiver<Told>,
}

impl Heard {
    fn new() -> Self {
        let (tell, told) = channel();
        let watcher = Watcher::new(move |change| drop(tell.send(change))).expect("a watcher");
        Self { watcher, told }
    }

    fn watch(&mut self, path: &Path) {
        self.watcher.watch(path).expect("watched");
    }

    fn watch_below(&mut self, path: &Path) {
        self.watcher.watch_below(path).expect("watched");
    }

    /// Everything told up to `wanted`, which comes within ten seconds.
    #[track_caller]
    fn until(&self, wanted: &Told) -> Vec<Told> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut all = Vec::new();
        while let Ok(told) = self.told.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            all.push(told);
            if all.last() == Some(wanted) {
                return all;
            }
        }
        panic!("not told of {wanted:?}, only {all:?}");
    }

    /// Everything told until nothing has been for a while.
    fn rest(&self) -> Vec<Told> {
        std::iter::from_fn(|| self.told.recv_timeout(Duration::from_millis(500)).ok()).collect()
    }
}

fn name(path: impl Into<PathBuf>) -> Told {
    Told::Name(path.into())
}

fn content(path: impl Into<PathBuf>) -> Told {
    Told::Content(path.into())
}

/// A directory as the system itself names it.
fn directory() -> (tempfile::TempDir, PathBuf) {
    let made = tempfile::tempdir().expect("a directory");
    let path = made.path().canonicalize().expect("its path");
    (made, path)
}

/// Another file renamed over the one at `path`.
fn replace(path: &Path, contents: &str) {
    let next = path.with_extension("next");
    fs::write(&next, contents).expect("the replacement");
    fs::rename(next, path).expect("replaced");
}

/// The files this process holds open below `directory`.
#[cfg(target_os = "macos")]
fn open_below(directory: &Path) -> Vec<String> {
    let listed = std::process::Command::new("/usr/sbin/lsof").args(["-w", "-Fn", "-p", &std::process::id().to_string()]).output();
    let listed = String::from_utf8(listed.expect("lsof").stdout).expect("text");
    let names = listed.lines().filter_map(|line| line.strip_prefix('n'));
    names.filter(|name| Path::new(name).starts_with(directory)).map(str::to_owned).collect()
}

// #6230: a home directory is written to all day, and each write had a neighbour's whole folder opened.
#[cfg(target_os = "macos")]
#[test]
fn a_busy_directorys_other_folders_are_not_opened() {
    let (_made, home) = directory();
    for folder in ["editor", "music", "library"] {
        fs::create_dir_all(home.join(folder).join("deep/er")).expect("a populated folder");
        for file in 0..20 {
            fs::write(home.join(folder).join(format!("deep/er/{file}")), "").expect("its file");
        }
    }
    let charter = home.join("charter");
    fs::create_dir(&charter).expect("the charter");
    fs::write(charter.join("project"), "").expect("its file");
    let mut heard = Heard::new();
    heard.watch(&home);
    heard.watch_below(&charter);
    heard.rest();
    let before = open_below(&home);
    assert!(before.iter().any(|open| Path::new(open) == home), "lsof lists what a watch holds open: {before:?}");

    let (mut made, mut told) = (Vec::new(), Vec::new());
    for round in 0..5 {
        let (file, folder) = (home.join(format!("file{round}")), home.join(format!("folder{round}")));
        fs::write(&file, "").expect("a file in it");
        told.extend(heard.rest());
        replace(&file, "replaced");
        fs::create_dir(&folder).expect("a folder in it");
        told.extend(heard.rest());
        fs::remove_dir(&folder).expect("the folder goes");
        told.extend(heard.rest());
        made.extend([name(file), name(folder)]);
    }

    let after = open_below(&home);
    assert_eq!(after, before, "{} files held open before the writes and {} after", before.len(), after.len());
    assert_eq!(made.iter().find(|made| !told.contains(made)), None, "not told of: {told:?}");
    let others = ["editor", "music", "library"].map(|folder| home.join(folder));
    let of_another = |told: &&Told| matches!(told, Told::Name(path) if others.iter().any(|other| path.starts_with(other)));
    assert_eq!(told.iter().find(of_another), None, "told of a folder nothing happened to");
}

#[test]
fn a_name_that_comes_goes_and_is_replaced_is_told_of() {
    let (_made, root) = directory();
    let file = root.join("file");
    let mut heard = Heard::new();
    heard.watch(&root);
    fs::write(&file, "one").expect("it comes");
    heard.until(&name(&file));
    heard.rest();
    replace(&file, "two");
    heard.until(&name(&file));
    heard.rest();
    fs::remove_file(&file).expect("it goes");
    heard.until(&name(&file));
}

#[test]
fn a_path_not_there_yet_is_followed_from_the_nearest_directory() {
    let (_made, root) = directory();
    let file = root.join("later/on/file");
    let mut heard = Heard::new();
    assert!(heard.watcher.watch(&file).is_err(), "nothing is there to watch");
    for part in [root.join("later"), root.join("later/on"), file.clone()] {
        heard.watch(part.parent().expect("a directory"));
        if part == file {
            fs::write(&part, "").expect("made")
        } else {
            fs::create_dir(&part).expect("made")
        }
        heard.until(&name(&part));
    }
    heard.watch(&file);
    heard.rest();
    fs::write(&file, "written").expect("written");
    heard.until(&content(&file));
}

// What replaces it is watched by watching the path again, whether or not the watch on what it named has ended.
#[test]
fn a_replaced_file_is_told_of_and_watched_again() {
    let (_made, root) = directory();
    let file = root.join("file");
    fs::write(&file, "one").expect("made");
    let mut heard = Heard::new();
    for round in ["two", "three"] {
        heard.watch(&root);
        heard.watch(&file);
        heard.rest();
        replace(&file, round);
        heard.until(&name(&file));
        heard.watch(&file);
        heard.rest();
        fs::OpenOptions::new().append(true).open(&file).expect("open").write_all(b"more").expect("appended");
        heard.until(&content(&file));
    }
}

// A session's log stays open for as long as the session, and is read as it grows.
#[test]
fn a_write_to_a_watched_file_is_told_of_before_it_is_closed() {
    let (_made, root) = directory();
    let path = root.join("log");
    let mut file = fs::File::create(&path).expect("made");
    let mut heard = Heard::new();
    heard.watch(&path);
    for _ in 0..3 {
        heard.rest();
        file.write_all(b"line\n").expect("appended");
        heard.until(&content(&path));
    }
}

#[test]
fn a_directory_removed_and_made_again_is_told_of_and_watched_again() {
    let (_made, root) = directory();
    let (watched, aside) = (root.join("watched"), root.join("aside"));
    fs::create_dir(&watched).expect("made");
    for below in [false, true] {
        let mut heard = Heard::new();
        for removed in [false, true] {
            heard.watch(&root);
            if below {
                heard.watch_below(&watched)
            } else {
                heard.watch(&watched)
            }
            heard.rest();
            if removed {
                fs::remove_dir_all(&watched).expect("removed");
            } else {
                fs::rename(&watched, &aside).expect("renamed");
                fs::remove_dir_all(&aside).expect("removed");
            }
            heard.until(&name(&watched));
            heard.rest();
            fs::create_dir(&watched).expect("made again");
            heard.until(&name(&watched));
            if below {
                heard.watch_below(&watched)
            } else {
                heard.watch(&watched)
            }
            heard.rest();
            let file = watched.join("file");
            fs::write(&file, "").expect("a file in it");
            heard.until(&name(&file));
        }
    }
}

#[test]
fn only_what_was_asked_about_is_told_of() {
    let (_made, root) = directory();
    let (asked, sibling) = (root.join("asked"), root.join("sibling"));
    for made in [&asked, &sibling] {
        fs::create_dir_all(made.join("deep")).expect("made");
    }
    let mut heard = Heard::new();
    heard.watch_below(&asked);
    heard.rest();
    fs::write(sibling.join("file"), "").expect("written beside it");
    fs::write(root.join("file"), "").expect("written above it");
    assert_eq!(heard.rest(), []);

    heard.watcher.unwatch(&asked);
    heard.watch(&root);
    heard.rest();
    fs::write(asked.join("deep/file"), "").expect("written below an entry");
    assert_eq!(heard.rest(), []);
    let file = root.join("another");
    fs::write(&file, "").expect("written in it");
    heard.until(&name(&file));
    let others = heard.rest().into_iter().filter(|told| !matches!(told, Told::Name(path) | Told::Content(path) if *path == file));
    assert_eq!(others.collect::<Vec<_>>(), []);
}

// The paths told of are below the one given, though the system may name them without the link.
#[test]
#[cfg(unix)]
fn everything_below_is_told_of_by_the_path_given() {
    let (_made, root) = directory();
    let (real, given) = (root.join("real"), root.join("given"));
    fs::create_dir_all(real.join("deep")).expect("made");
    std::os::unix::fs::symlink(&real, &given).expect("linked");
    fs::write(real.join("deep/file"), "one").expect("made");
    let mut heard = Heard::new();
    heard.watch_below(&given);
    heard.rest();
    fs::write(given.join("deep/file"), "two").expect("written in place");
    heard.until(&content(given.join("deep/file")));
    heard.rest();
    replace(&given.join("deep/file"), "three");
    heard.until(&name(given.join("deep/file")));
    fs::create_dir(given.join("new")).expect("a folder");
    heard.until(&name(given.join("new")));
    heard.rest();
    fs::write(given.join("new/file"), "").expect("a file in it");
    heard.until(&name(given.join("new/file")));
}

#[test]
#[cfg(unix)]
fn a_socket_being_bound_is_told_of() {
    use std::os::unix::net::UnixListener;
    let made = tempfile::tempdir_in("/tmp").expect("a directory");
    let socket = made.path().join("s");
    let mut heard = Heard::new();
    heard.watch(made.path());
    for _ in 0..2 {
        let bound = UnixListener::bind(&socket).expect("bound");
        heard.until(&name(&socket));
        drop(bound);
        fs::remove_file(&socket).expect("removed");
        heard.until(&name(&socket));
    }
}
