//! Replacing a file whole: a reader sees the old contents or the new, never part of either.

#[cfg(unix)]
use std::fs;
use std::{io, io::Write, path::Path};

/// Starts the name of every temporary file [`write_atomic`] makes, for whoever clears a directory
/// of what a killed process left there. The name ends in `.tmp`.
pub const TEMPORARY_PREFIX: &str = ".atomic-";

/// What is on disk when [`write_atomic`] returns. A reader never sees part of a file either way;
/// this is about a machine that stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Nothing is flushed.
    Unsynced,
    /// The contents are flushed before they take the file's place.
    File,
    /// The contents, and then the directory entry that puts them in place (on Unix).
    FileAndDirectory,
}

/// Replace `path` with `contents` through a temporary file beside it, which is removed if any
/// step fails. The directory must exist.
///
/// `mode` is the file's exact Unix permissions; the temporary is private until it has them.
/// Without one the file gets what a newly created file gets under the process's umask. Other
/// systems ignore it.
pub fn write_atomic(path: &Path, contents: &[u8], mode: Option<u32>, durability: Durability) -> io::Result<()> {
    let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMPORARY_PREFIX).suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(if mode.is_some() { 0o600 } else { 0o666 }));
    }
    let mut temporary = builder.tempfile_in(directory)?;
    temporary.write_all(contents)?;
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        temporary.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    if durability != Durability::Unsynced {
        temporary.as_file().sync_all()?;
    }
    temporary.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    if durability == Durability::FileAndDirectory {
        fs::File::open(directory)?.sync_all()?;
    }
    Ok(())
}

/// [`write_atomic`] on the blocking pool, for async code. The write finishes even if the caller
/// stops waiting for it.
pub async fn write_atomic_async(path: &Path, contents: impl Into<Vec<u8>>, mode: Option<u32>, durability: Durability) -> io::Result<()> {
    let (path, contents) = (path.to_owned(), contents.into());
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(|| write_atomic(&path, &contents, mode, durability))).await?
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use hegel::generators as gs;

    use super::*;

    fn names(directory: &Path) -> Vec<String> {
        fs::read_dir(directory).expect("directory").map(|entry| entry.expect("entry").file_name().into_string().expect("name")).collect()
    }

    // The file holds exactly the last contents written, whatever it held before, with the mode
    // asked for or a new file's, and nothing else is left in the directory. Covers empty and
    // shrinking contents, an absent and an existing file, and every durability.
    #[hegel::test]
    fn a_write_replaces_the_whole_file_with_the_mode_asked_for(tc: hegel::TestCase) {
        let directory = tempfile::tempdir().expect("directory");
        let created = directory.path().join("created");
        fs::write(&created, "").expect("a plainly created file");
        let mode_of = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        let default_mode = mode_of(&created);
        fs::remove_file(created).expect("removed");

        let path = directory.path().join("state.json");
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4)) {
            let contents = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(64));
            let mode = [None, Some(0o600), Some(0o400), Some(0o755)][tc.draw(gs::integers::<usize>().max_value(3))];
            let durability =
                [Durability::Unsynced, Durability::File, Durability::FileAndDirectory][tc.draw(gs::integers::<usize>().max_value(2))];
            write_atomic(&path, &contents, mode, durability).expect("written");
            assert_eq!(fs::read(&path).expect("read"), contents);
            assert_eq!(mode_of(&path), mode.unwrap_or(default_mode));
            assert_eq!(names(directory.path()), ["state.json"]);
        }
    }

    // A write that cannot take the file's place fails and leaves no temporary behind; one
    // example is enough, as every failure after creation drops the same handle.
    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let directory = tempfile::tempdir().expect("directory");
        let occupied = directory.path().join("occupied");
        fs::create_dir(&occupied).expect("a directory where the file should go");
        write_atomic(&occupied, b"contents", None, Durability::Unsynced).expect_err("a directory is not replaced");
        assert_eq!(names(directory.path()), ["occupied"]);
    }
}
