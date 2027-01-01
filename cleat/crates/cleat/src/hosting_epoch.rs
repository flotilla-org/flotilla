//! Session hosting epoch storage. Callers must serialize increments under their
//! exclusive session authority; this is storage, not an ownership election.
use std::{fs, io, path::Path};
pub const EPOCH_FILE_NAME: &str = "epoch";

pub fn read(session_dir: &Path) -> io::Result<u64> {
    let text = match fs::read_to_string(session_dir.join(EPOCH_FILE_NAME)) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(1),
        Err(err) => return Err(err),
    };
    // A full disk or a crash left the file empty as it was made, for the first epoch.
    if text.is_empty() {
        return Ok(1);
    }
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|epoch| *epoch > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid hosting epoch"))
}

/// Write the next epoch as [`write`] does, and return it.
pub fn increment(session_dir: &Path) -> io::Result<u64> {
    let next = read(session_dir)?.checked_add(1).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "hosting epoch overflow"))?;
    write(session_dir, next)?;
    Ok(next)
}

/// Write and sync a temporary file, then atomically replace epoch. A failed
/// write leaves the old epoch intact. The session directory must already exist.
pub(crate) fn write(session_dir: &Path, epoch: u64) -> io::Result<()> {
    use std::io::Write;
    let temporary = session_dir.join(format!(".epoch-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        writeln!(file, "{epoch}")?;
        file.sync_all()?;
        fs::rename(&temporary, session_dir.join(EPOCH_FILE_NAME))?;
        // Windows opens no directory as a file.
        #[cfg(unix)]
        fs::File::open(session_dir)?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result
}
