//! One directory of files this host can fetch again: read, written whole, and swept of what
//! nothing has used in a week.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use tokio::{task::JoinHandle, time::Instant};

/// A file nothing used for this long is removed; if it is wanted again it costs one request.
const KEPT_UNUSED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A use is written to the file's modification time once it is this old, so a file used every
/// few seconds is not written every few seconds.
const USE_RECORDED_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// Whatever this daemon uses is marked used before its first sweep can judge it by an old time.
const FIRST_SWEEP_AFTER: Duration = Duration::from_secs(60 * 60);
const SWEPT_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Clones share one sweep, so hold one of these for the daemon's life.
#[derive(Clone)]
pub struct CacheDirectory {
    path: Arc<Path>,
    next_sweep: Arc<Mutex<Instant>>,
}

impl From<PathBuf> for CacheDirectory {
    fn from(path: PathBuf) -> Self {
        Self { path: path.into(), next_sweep: Arc::new(Mutex::new(Instant::now() + FIRST_SWEEP_AFTER)) }
    }
}

impl CacheDirectory {
    fn file(&self, key: &str) -> PathBuf {
        self.path.join(format!("{:x}.json", Sha256::digest(key.as_bytes())))
    }

    /// What is stored under `key`; an error is a file that cannot be read or decoded.
    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, String> {
        let _ = self.sweep_when_due();
        match std::fs::read(self.file(key)) {
            Ok(bytes) => {
                self.used(key);
                serde_json::from_slice(&bytes).map(Some).map_err(|error| error.to_string())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Replace what is stored under `key`, durably and in one step.
    pub fn write(&self, key: &str, value: &impl Serialize) -> Result<(), String> {
        use std::{
            io::{BufWriter, Write},
            sync::atomic::{AtomicU64, Ordering},
        };
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let _ = self.sweep_when_due();
        std::fs::create_dir_all(&self.path).map_err(|e| e.to_string())?;
        let temporary = self.path.join(format!(".poll-{}-{}.tmp", std::process::id(), SERIAL.fetch_add(1, Ordering::Relaxed)));
        let result = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut writer = BufWriter::new(options.open(&temporary).map_err(|e| e.to_string())?);
            serde_json::to_writer(&mut writer, value).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            writer.get_ref().sync_all().map_err(|e| e.to_string())?;
            std::fs::rename(&temporary, self.file(key)).map_err(|e| e.to_string())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result
    }

    /// Keep `key`'s file from the sweep: something still uses what it holds.
    pub fn used(&self, key: &str) {
        let _ = self.sweep_when_due();
        let path = self.file(key);
        if unused_for(&path).is_some_and(|age| age > USE_RECORDED_EVERY) {
            let marked = std::fs::File::options().write(true).open(&path).and_then(|file| file.set_modified(SystemTime::now()));
            if let Err(error) = marked {
                tracing::debug!(path = %path.display(), %error, "could not mark a forge cache file used");
            }
        }
    }

    /// Start the sweep if it is due. Whoever asked does not wait for it.
    fn sweep_when_due(&self) -> Option<JoinHandle<()>> {
        {
            let mut next = self.next_sweep.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if Instant::now() < *next {
                return None;
            }
            *next = Instant::now() + SWEPT_EVERY;
        }
        let path = Arc::clone(&self.path);
        // Thousands of files may go at once: not on a thread that serves requests.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => Some(runtime.spawn_blocking(move || sweep(&path))),
            Err(_) => {
                sweep(&path);
                None
            }
        }
    }
}

fn unused_for(path: &Path) -> Option<Duration> {
    SystemTime::now().duration_since(std::fs::metadata(path).ok()?.modified().ok()?).ok()
}

/// Remove the files [`CacheDirectory::write`] leaves, and only those, once unused too long.
fn sweep(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    let mut removed = 0_usize;
    for path in entries.flatten().map(|entry| entry.path()) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let stored = name.strip_suffix(".json").is_some_and(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let abandoned = name.starts_with(".poll-") && name.ends_with(".tmp");
        if (stored || abandoned) && unused_for(&path).is_some_and(|age| age > KEPT_UNUSED) {
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(error) => tracing::debug!(path = %path.display(), %error, "could not remove an unused forge cache file"),
            }
        }
    }
    if removed > 0 {
        tracing::info!(directory = %directory.display(), removed, "removed forge cache files nothing used in a week");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(directory: &CacheDirectory, key: &str, days: u64) {
        let file = std::fs::File::options().write(true).open(directory.file(key)).expect("stored file");
        file.set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60)).expect("set age");
    }

    // #5149: a file nothing used in a week goes, and an abandoned temporary with it. One the
    // daemon still uses stays, however long ago it was written, and so does anything the cache
    // did not write. Nothing goes in the first hour, before the daemon has used what it uses.
    #[tokio::test(start_paused = true)]
    async fn the_sweep_removes_only_cache_files_nothing_uses() {
        let root = tempfile::tempdir().expect("directory");
        let cache = CacheDirectory::from(root.path().to_path_buf());
        for key in ["unused", "read", "held", "recent"] {
            cache.write(key, &key).expect("stored");
        }
        for key in ["unused", "read", "held"] {
            age(&cache, key, 8);
        }
        age(&cache, "recent", 6);
        let old = SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        for name in [".poll-1-1.tmp", "notes.json"] {
            std::fs::File::create(root.path().join(name)).and_then(|file| file.set_modified(old)).expect("other file");
        }
        assert_eq!(cache.read::<String>("read").expect("read").as_deref(), Some("read"));
        cache.used("held");
        assert!(cache.sweep_when_due().is_none(), "no sweep before the first hour");

        tokio::time::advance(FIRST_SWEEP_AFTER).await;
        cache.sweep_when_due().expect("the sweep is due").await.expect("swept");
        assert!(cache.sweep_when_due().is_none(), "one sweep a day");
        assert_eq!(cache.read::<String>("unused").expect("read"), None);
        assert!(!root.path().join(".poll-1-1.tmp").exists());
        for kept in ["read", "held", "recent"] {
            assert!(cache.file(kept).exists(), "{kept} is in use or recent");
        }
        assert!(root.path().join("notes.json").exists());
    }
}
