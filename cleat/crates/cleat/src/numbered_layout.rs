//! Import of the layout that preceded one root per daemon (#439).
//!
//! The previous releases gave every process its own directory,
//! `<root>/<name>@N/`, with `<root>/<name>` a symlink (a text file on Windows)
//! to the newest. This module is the only code that knows it. It turns those
//! directories into entries in the list of older processes, moves what dead
//! ones left into the daemon's one `sessions/`, and removes the rest.
//!
//! Delete it, with [`follow`]'s one caller, when no host has a `<name>@N`
//! directory: the first update to this release empties them all, except where a
//! session stayed with its old process.
use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{platform::ipc::try_connect_session_stream, runtime::RuntimeLayout};

/// A process of a previous release, serving its own directory.
pub(crate) struct NumberedProcess {
    pub directory: PathBuf,
}

impl NumberedProcess {
    pub fn socket(&self) -> PathBuf {
        self.directory.join("socket")
    }
}

fn number(layout: &RuntimeLayout, file_name: &str) -> Option<u64> {
    file_name.strip_prefix(layout.daemon_name())?.strip_prefix('@')?.parse().ok()
}

/// Every numbered directory, oldest first. Links are not directories here.
fn directories(layout: &RuntimeLayout) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(layout.root()) else { return Vec::new() };
    let mut found: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((number(layout, entry.file_name().to_str()?)?, entry.path())))
        .collect();
    found.sort();
    found
}

pub(crate) fn live(layout: &RuntimeLayout) -> Vec<NumberedProcess> {
    directories(layout)
        .into_iter()
        .filter(|(_, directory)| try_connect_session_stream(&directory.join("socket")).is_ok())
        .map(|(_, directory)| NumberedProcess { directory })
        .collect()
}

/// Until the import, clients of this release still have to find what is in each
/// numbered directory. Newest first; empty from the import on. Reading through
/// these starts nothing: only a new process imports, and that is one-way.
pub(crate) fn before_import(layout: &RuntimeLayout) -> Vec<RuntimeLayout> {
    let path = layout.root().join(layout.daemon_name());
    if number(layout, layout.daemon_name()).is_some() || fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return Vec::new();
    }
    not_absorbed(layout)
}

/// Where the daemon's address leads. A new process changes it before it takes
/// over any session, and so does the import, which first replaces the alias.
pub(crate) fn address(layout: &RuntimeLayout) -> [Option<PathBuf>; 2] {
    let directory = layout.root().join(layout.daemon_name());
    [fs::read_link(directory.join("socket")).ok(), fs::read_link(directory).ok()]
}

/// Every numbered directory still there, newest first.
pub(crate) fn not_absorbed(layout: &RuntimeLayout) -> Vec<RuntimeLayout> {
    let numbered = directories(layout).into_iter().rev();
    numbered.map(|(number, _)| layout.numbered(format!("{}@{number}", layout.daemon_name()))).collect()
}

/// The daemon's layout once its root is imported, for a client that began with
/// a numbered directory. A daemon makes the processes it takes over drain. One
/// that still serves was started since, by a host that went back to the
/// previous release, and is spoken to directly until the next update.
pub(crate) fn current(layout: &RuntimeLayout) -> RuntimeLayout {
    let Some((name, _)) = layout.daemon_name().split_once('@') else { return layout.clone() };
    let daemon = layout.numbered(name.to_owned());
    let serves =
        || crate::server::SessionService::new(layout.clone()).daemon_build_status().is_ok_and(|status| status.drain_state == "serving");
    if before_import(&daemon).is_empty() && !serves() {
        return daemon;
    }
    layout.clone()
}

/// Make `<root>/<name>` a real directory. The caller holds the takeover lock;
/// this also takes the previous release's, so neither it nor one of its
/// commands is changing the layout at the time. The daemon stays reachable at
/// its address throughout: the directory that replaces the alias leads to the
/// same socket until the new process publishes its own.
pub(crate) fn adopt_root(layout: &RuntimeLayout) -> Result<(), String> {
    let path = layout.root().join(layout.daemon_name());
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_dir() => {
            // Before numbered directories, one process owned the plain one.
            // Its socket is a socket; ours and the import's are links.
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                let socket = path.join("socket");
                if fs::symlink_metadata(&socket).is_ok_and(|metadata| metadata.file_type().is_socket())
                    && try_connect_session_stream(&socket).is_ok()
                {
                    return Err(format!(
                        "daemon {} is served by a release too old to hand over; end its sessions, then start it again",
                        layout.daemon_name()
                    ));
                }
            }
            return layout.ensure_daemon_dirs();
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return layout.ensure_daemon_dirs(),
        Err(err) => return Err(format!("inspect {}: {err}", path.display())),
    }
    let failed = |err: std::io::Error| format!("replace {}: {err}", path.display());
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(old_lock(layout)).map_err(failed)?;
    lock.lock().map_err(failed)?;
    let current = follow_alias(path.clone());
    let import = layout.root().join(format!(".{}.import-{}", layout.daemon_name(), uuid::Uuid::new_v4()));
    fs::create_dir_all(import.join("sessions")).map_err(failed)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(current.join("socket"), import.join("socket")).map_err(failed)?;
    for file in ["socket", "daemon.pid"] {
        if fs::symlink_metadata(import.join(file)).is_err() {
            let _ = fs::copy(current.join(file), import.join(file));
        }
    }
    swap(&import, &path).map_err(failed)
}

/// Put the directory `new` at `path`, where an alias is, and remove the alias.
fn swap(new: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other);
        let (from, to) = (name(new)?, name(path)?);
        // SAFETY: both are live C strings; neither call keeps them.
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_EXCHANGE)
        };
        #[cfg(target_os = "macos")]
        let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
        if result == 0 {
            // The alias is at `new` now.
            return fs::remove_file(new);
        }
    }
    // No exchange on this system or file system: the address is missing for
    // the moment between these two.
    fs::remove_file(path)?;
    fs::rename(new, path)
}

/// The numbered directory an alias names. On Windows the alias is a text file;
/// elsewhere it is a link, and a relative one.
pub(crate) fn follow_alias(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    let target = if path.is_file() { fs::read_to_string(&path).ok().map(|name| PathBuf::from(name.trim())) } else { None };
    #[cfg(not(windows))]
    let target = fs::read_link(&path).ok();
    match (target, path.parent()) {
        (Some(target), Some(root)) => root.join(target),
        _ => path,
    }
}

fn old_lock(layout: &RuntimeLayout) -> PathBuf {
    layout.root().join(format!(".{}.generation.lock", layout.daemon_name()))
}

/// The name a process of a previous release has to be given for this daemon: it
/// transfers only to a numbered one, and moves the session's directory there
/// itself. A link of that name leads to the one root while sessions move.
#[cfg(unix)]
pub(crate) fn transfer_name(layout: &RuntimeLayout) -> Result<String, String> {
    if let Some(name) = links(layout).into_iter().next() {
        return Ok(name);
    }
    let next = directories(layout).last().map_or(0, |(number, _)| *number) + 1;
    let name = format!("{}@{next}", layout.daemon_name());
    std::os::unix::fs::symlink(layout.daemon_name(), layout.root().join(&name))
        .map_err(|err| format!("link {name} to the daemon directory: {err}"))?;
    Ok(name)
}

/// Processes on Windows do not transfer sessions.
#[cfg(not(unix))]
pub(crate) fn transfer_name(_layout: &RuntimeLayout) -> Result<String, String> {
    Err("sessions do not move between processes on this platform".into())
}

fn links(layout: &RuntimeLayout) -> Vec<String> {
    let Ok(entries) = fs::read_dir(layout.root()) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| number(layout, name).is_some())
        .collect()
}

/// Let a session that stays with its numbered process be found at the one
/// path. Files of a live session cannot move: its process reopens them by name.
pub(crate) fn link_session(layout: &RuntimeLayout, process: &NumberedProcess, id: &str) -> Result<(), String> {
    let name = crate::session_name::directory_for(id);
    let source = process.directory.join("sessions").join(&name);
    let link = layout.sessions_dir().join(&name);
    if !source.is_dir() {
        return Ok(());
    }
    if fs::symlink_metadata(&link).is_ok() {
        if follow(link.clone()) == source || fs::canonicalize(&link).ok() == fs::canonicalize(&source).ok() {
            return Ok(());
        }
        set_aside(layout, &link, id)?;
    }
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&source, &link);
    #[cfg(not(unix))]
    let linked = fs::write(&link, source.to_string_lossy().as_bytes());
    linked.map_err(|err| format!("link session {id}: {err}"))
}

/// Let what a numbered process has on disk but does not host be found too: an
/// ended session's recording, or that of a session whose move was cut short by
/// the end of the process it went to.
pub(crate) fn link_recordings(layout: &RuntimeLayout, process: &NumberedProcess, skip: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(process.directory.join("sessions")) else { return };
    for entry in entries.flatten() {
        let Some(id) = entry.file_name().to_str().and_then(crate::session_name::name_from_directory) else { continue };
        if skip(&id) || fs::symlink_metadata(layout.sessions_dir().join(entry.file_name())).is_ok() {
            continue;
        }
        if let Err(err) = link_session(layout, process, &id) {
            eprintln!("cleat: {err}");
        }
    }
}

/// Remove `id`'s link, and nothing else, before its directory moves in.
pub(crate) fn unlink_session(layout: &RuntimeLayout, id: &str) {
    let link = layout.sessions_dir().join(crate::session_name::directory_for(id));
    if fs::symlink_metadata(&link).is_ok_and(|metadata| !metadata.is_dir()) {
        let _ = fs::remove_file(link);
    }
}

/// Windows has no symlink every user may create, so a session's link there is
/// a file that holds the path. Everywhere else the filesystem follows links.
pub(crate) fn follow(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if path.is_file() {
        if let Ok(target) = fs::read_to_string(&path) {
            return PathBuf::from(target);
        }
    }
    path
}

/// Give the recording at `path` another id, so that `id` is free. Nothing a
/// session recorded is ever overwritten.
pub(crate) fn set_aside(layout: &RuntimeLayout, path: &Path, id: &str) -> Result<(), String> {
    for attempt in 1.. {
        let candidate = layout.sessions_dir().join(crate::session_name::directory_for(&format!("{id}.earlier-{attempt}")));
        if fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        return fs::rename(path, &candidate).map_err(|err| format!("keep the earlier recording of {id}: {err}"));
    }
    unreachable!("the counter does not end")
}

/// Whether the session at `path` ended, rather than its process under it. The
/// previous release left no note of that, only the recorded exit. The import
/// adds the note; this also reads what is still in a numbered directory.
pub(crate) fn has_ended(path: &Path) -> bool {
    let numbered = || {
        let path = fs::canonicalize(path).ok()?;
        let daemon = path.parent()?.parent()?.file_name()?.to_str()?;
        daemon.split_once('@')?.1.parse::<u64>().ok()
    };
    crate::recreate::has_ended(path) || (numbered().is_some() && recorded_exit(path))
}

/// Whether the recording's last activation has an exit. Output the program left
/// behind may follow it, so it need not be the last event.
fn recorded_exit(session_dir: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};

    use crate::asciicast::{decode_event, EventCode};
    const TAIL: u64 = 1024 * 1024;
    let tail = || {
        let mut file = fs::File::open(session_dir.join(crate::recording::CAST_FILE_NAME))?;
        let start = file.metadata()?.len().saturating_sub(TAIL);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        std::io::Result::Ok(bytes)
    };
    let bytes = tail().unwrap_or_default();
    let events = bytes.rsplit(|byte| *byte == b'\n').filter_map(|line| {
        let line = std::str::from_utf8(line).ok()?;
        decode_event(line, &mut std::time::Duration::default()).ok()
    });
    for event in events {
        match event.code {
            EventCode::Exit => return true,
            // An exit whose status is unknown.
            EventCode::Marker if event.data.contains(r#""event":"exit""#) => return true,
            EventCode::Custom('g') if event.data.contains("session-recreated") => return false,
            _ => {}
        }
    }
    false
}

/// Move what dead numbered processes left into the one root, newest first, so
/// the newest recording of an id keeps it. Then drop what is empty. Returns
/// what could not be moved; it is tried again on the next start or update.
pub(crate) fn absorb_dead(layout: &RuntimeLayout) -> Vec<String> {
    let mut problems = Vec::new();
    let live: Vec<PathBuf> = live(layout).into_iter().map(|process| process.directory).collect();
    let mut remaining = false;
    for (_, directory) in directories(layout).into_iter().rev() {
        if live.contains(&directory) {
            remaining = true;
            continue;
        }
        match absorb(layout, &directory) {
            Ok(()) => {}
            Err(problem) => {
                remaining = true;
                problems.push(problem);
            }
        }
    }
    if !remaining {
        for name in links(layout) {
            let _ = fs::remove_file(layout.root().join(name));
        }
        for file in [
            layout.root().join(format!(".{}.current", layout.daemon_name())),
            layout.root().join(format!(".{}.generations.json", layout.daemon_name())),
            old_lock(layout),
        ] {
            let _ = fs::remove_file(file);
        }
    }
    problems
}

fn absorb(layout: &RuntimeLayout, directory: &Path) -> Result<(), String> {
    let name = directory.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let failed = |what: &str, err: std::io::Error| format!("{name}: {what}: {err}");
    let sessions = directory.join("sessions");
    let mut held = Vec::new();
    match fs::read_dir(&sessions) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|err| failed("read sessions", err))?;
                let source = entry.path();
                let Some(id) = entry.file_name().to_str().and_then(crate::session_name::name_from_directory) else {
                    held.push(entry.file_name().to_string_lossy().into_owned());
                    continue;
                };
                // Another program still writes here and will return the session
                // from this path.
                #[cfg(unix)]
                if crate::embedded_transfer::held_elsewhere(&source) {
                    held.push(id);
                    continue;
                }
                if has_ended(&source) {
                    crate::recreate::note_end(&source).map_err(|err| failed("note a session's end", err))?;
                }
                unlink_session(layout, &id);
                let destination = layout.sessions_dir().join(entry.file_name());
                if destination.exists() {
                    set_aside(layout, &source, &id)?;
                } else {
                    fs::rename(&source, &destination).map_err(|err| failed("move a session", err))?;
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(failed("read sessions", err)),
    }
    if !held.is_empty() {
        return Err(format!("{name} keeps {}", held.join(", ")));
    }
    if let Ok(diagnostics) = fs::read(directory.join("termination.jsonl")) {
        use std::io::Write;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(layout.daemon_dir().join("termination.jsonl"))
            .and_then(|mut file| file.write_all(&diagnostics))
            .map_err(|err| failed("keep termination diagnostics", err))?;
    }
    fs::remove_dir_all(directory).map_err(|err| failed("remove the emptied directory", err))?;
    let _ = fs::remove_file(layout.root().join(format!(".{name}.lifetime.lock")));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root as the previous release leaves it: `default@1` to `default@N`,
    /// the alias, and its bookkeeping files. Nothing in it runs.
    fn previous_release(generations: &[&[(&str, &str)]]) -> (tempfile::TempDir, RuntimeLayout) {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        for (index, sessions) in generations.iter().enumerate() {
            let name = format!("default@{}", index + 1);
            let directory = temp.path().join(&name);
            fs::create_dir_all(directory.join("sessions")).unwrap();
            fs::write(directory.join("daemon.pid"), "999999999").unwrap();
            fs::write(directory.join("termination.jsonl"), format!("{name}\n")).unwrap();
            fs::write(temp.path().join(format!(".{name}.lifetime.lock")), "").unwrap();
            for (id, recording) in *sessions {
                let session = directory.join("sessions").join(id);
                fs::create_dir_all(&session).unwrap();
                fs::write(session.join("session.cast"), recording).unwrap();
            }
        }
        let current = format!("default@{}", generations.len());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&current, temp.path().join("default")).unwrap();
        #[cfg(windows)]
        fs::write(temp.path().join("default"), &current).unwrap();
        for file in [".default.current", ".default.generations.json", ".default.generation.lock"] {
            fs::write(temp.path().join(file), "").unwrap();
        }
        (temp, layout)
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn recording(layout: &RuntimeLayout, id: &str) -> String {
        fs::read_to_string(layout.session_dir(id).join("session.cast")).unwrap()
    }

    fn assert_imported(layout: &RuntimeLayout) {
        assert_eq!(names(layout.root()), ["default"]);
        assert_eq!(names(&layout.sessions_dir()), ["again", "again.earlier-1", "again.earlier-2", "first", "last"]);
        assert_eq!(recording(layout, "again"), "three");
        assert_eq!((recording(layout, "again.earlier-1"), recording(layout, "again.earlier-2")), ("two".into(), "one".into()));
        let diagnostics = fs::read_to_string(layout.daemon_dir().join("termination.jsonl")).unwrap();
        assert_eq!(diagnostics.lines().count(), 3, "{diagnostics}");
    }

    const THREE: &[&[(&str, &str)]] = &[&[("first", "f"), ("again", "one")], &[("again", "two")], &[("again", "three"), ("last", "l")]];

    #[test]
    fn an_import_keeps_every_recording_under_one_root() {
        let (_temp, layout) = previous_release(THREE);
        assert_eq!(before_import(&layout).len(), 3);
        adopt_root(&layout).unwrap();
        assert!(before_import(&layout).is_empty());
        assert!(absorb_dead(&layout).is_empty());
        assert_imported(&layout);
        // Another start finds nothing to do.
        adopt_root(&layout).unwrap();
        assert!(absorb_dead(&layout).is_empty());
        assert_imported(&layout);
    }

    // Each step leaves a root the next start can go on from.
    #[test]
    fn an_import_cut_short_is_finished_by_the_next_start() {
        let (_temp, layout) = previous_release(THREE);
        adopt_root(&layout).unwrap();
        // As if the process died between two moves.
        let newest = layout.root().join("default@3/sessions/again");
        fs::rename(newest, layout.session_dir("again")).unwrap();
        adopt_root(&layout).unwrap();
        assert!(absorb_dead(&layout).is_empty());
        assert_imported(&layout);
    }

    #[test]
    fn a_name_without_numbered_directories_is_left_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        fs::create_dir_all(temp.path().join("other@1/sessions")).unwrap();
        fs::create_dir_all(temp.path().join("default@legacy")).unwrap();
        adopt_root(&layout).unwrap();
        assert!(absorb_dead(&layout).is_empty());
        assert_eq!(names(temp.path()), ["default", "default@legacy", "other@1"]);
    }

    // The previous release noted an exit only in the recording.
    #[test]
    fn an_import_tells_ended_sessions_from_lost_ones() {
        let exit = "{}\n[0.1, \"o\", \"a\"]\n[0.1, \"x\", \"7\"]\n";
        let unknown = "{}\n[0.1, \"m\", \"{\\\"event\\\":\\\"exit\\\",\\\"status\\\":\\\"unknown\\\"}\"]\n";
        let trailing = format!("{exit}[0.0, \"o\", \"left over\"]\n");
        let again = format!("{exit}[0.0, \"g\", \"{{\\\"reason\\\":\\\"session-recreated\\\"}}\"]\n[0.1, \"o\", \"b\"]\n");
        let printed = "{}\n[0.1, \"o\", \"[0.1, \\\"x\\\", \\\"0\\\"]\"]\n";
        let sessions =
            [("exit", exit), ("unknown", unknown), ("trailing", &trailing), ("again", &again), ("printed", printed), ("cut", "{}\n")];
        let (_temp, layout) = previous_release(&[&sessions]);
        let expected = ["again", "cut", "printed"];
        let lost = || {
            let listed = crate::server::SessionService::new(layout.clone()).list().unwrap();
            listed.into_iter().filter(|session| session.error.is_some()).map(|session| session.id).collect::<Vec<_>>()
        };
        assert_eq!(lost(), expected, "before the import");
        adopt_root(&layout).unwrap();
        assert!(absorb_dead(&layout).is_empty());
        let noted = |id: &&str| layout.session_dir(id).join("ended").is_file();
        assert_eq!(sessions.map(|(id, _)| id).iter().copied().filter(|id| !noted(id)).collect::<Vec<_>>(), ["again", "printed", "cut"]);
        assert_eq!(lost(), expected, "after it");
    }

    // A session on its way out of a process that lives on is found by its one
    // name, and its directory is moved once that process is gone.
    #[test]
    fn a_link_leads_to_what_a_numbered_process_still_has() {
        let (_temp, layout) = previous_release(&[&[("kept", "k"), ("ended", "e")]]);
        adopt_root(&layout).unwrap();
        let process = NumberedProcess { directory: layout.root().join("default@1") };
        link_session(&layout, &process, "kept").unwrap();
        link_session(&layout, &process, "kept").unwrap();
        link_recordings(&layout, &process, |id| id == "kept");
        assert_eq!((recording(&layout, "kept"), recording(&layout, "ended")), ("k".into(), "e".into()));
        assert!(absorb_dead(&layout).is_empty());
        assert_eq!(names(&layout.sessions_dir()), ["ended", "kept"]);
        assert!(fs::symlink_metadata(layout.sessions_dir().join("kept")).unwrap().is_dir());
        assert_eq!(recording(&layout, "kept"), "k");
        assert_eq!(names(layout.root()), ["default"]);
    }
}
