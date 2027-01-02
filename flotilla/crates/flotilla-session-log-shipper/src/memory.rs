//! A conversation's memory files in the store, as whole-file versions under its [`MemoryKey`].
//!
//! Each object is written once and never replaced: a one-line JSON header, then the file's bytes.
//! A file changed again is another version, and one its harness deleted has a version that says so,
//! so a later launch does not get it back. Older versions are kept.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_agent_connector::{MemoryKey, MemoryTree};
use futures::{stream, StreamExt, TryStreamExt};
use object_store::{Error, ObjectStore, PutMode, PutOptions, PutPayload};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    ahead::AT_ONCE,
    follow::{ListedKind, VesselFiles},
    read::ReadError,
    stream::{path as store_path, ShipError},
};

/// The header format this build writes and reads.
const FORMAT: u32 = 1;

/// The largest memory file shipped. A harness's memory is notes it reads back into a prompt.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Header {
    format: u32,
    /// The launch (AgentSession) that wrote this version, for a person tracing it.
    launch: String,
    /// The SHA-256 of the file's bytes, hex.
    sha256: String,
    /// The harness deleted the file: the version has no bytes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    deleted: bool,
}

/// The newest version of one memory file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFile {
    pub version: u64,
    /// The file whole; none where its harness deleted it.
    pub bytes: Option<Vec<u8>>,
    /// When the store took it.
    pub written: chrono::DateTime<chrono::Utc>,
}

/// The newest version of each memory file `store` holds under `key`, by its path under the
/// harness home, each checked against its hash. A version that does not read back whole is that
/// file's error, and does not stand for an older one.
pub async fn newest_memory(store: &dyn ObjectStore, key: &MemoryKey) -> Result<BTreeMap<String, Result<MemoryFile, ReadError>>, ReadError> {
    let files = stream::iter(newest_versions(store, key).await?).map(|(path, version)| async move {
        let file = fetch(store, key, &path, version).await;
        (path, file)
    });
    Ok(files.buffered(AT_ONCE).collect().await)
}

async fn newest_versions(store: &dyn ObjectStore, key: &MemoryKey) -> Result<BTreeMap<String, u64>, ReadError> {
    let prefix = store_path(&key.prefix()).map_err(|error| malformed(&key.prefix(), error.to_string()))?;
    let mut listing = store.list(Some(&prefix));
    let mut newest = BTreeMap::new();
    while let Some(meta) = listing.try_next().await? {
        let Some((path, version)) = key.parse_version(meta.location.as_ref()) else {
            tracing::warn!(key = %meta.location, "not a memory file's key: passed over");
            continue;
        };
        let held = newest.entry(path).or_insert(version);
        *held = version.max(*held);
    }
    Ok(newest)
}

async fn fetch(store: &dyn ObjectStore, key: &MemoryKey, path: &str, version: u64) -> Result<MemoryFile, ReadError> {
    let location = key.version(path, version).map_err(|reason| malformed(path, reason))?;
    let found = store.get(&store_path(&location).map_err(|error| malformed(&location, error.to_string()))?).await;
    let found = found.map_err(|error| ReadError::of_listed(&location, error))?;
    let written = found.meta.last_modified;
    let object = found.bytes().await?;
    let newline = object.iter().position(|byte| *byte == b'\n').ok_or_else(|| malformed(&location, "no header line".into()))?;
    let header: Header =
        serde_json::from_slice(&object[..newline]).map_err(|error| malformed(&location, format!("an unreadable header: {error}")))?;
    if header.format != FORMAT {
        return Err(malformed(&location, format!("header format {} is not {FORMAT}", header.format)));
    }
    let bytes = &object[newline + 1..];
    if header.sha256 != sha256(bytes) {
        return Err(malformed(&location, "the file does not match its hash".into()));
    }
    Ok(MemoryFile { version, bytes: (!header.deleted).then(|| bytes.to_vec()), written })
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn malformed(key: &str, reason: String) -> ReadError {
    ReadError::Malformed { key: key.to_owned(), reason }
}

/// What the store's newest version of a file is, as this writer last saw it.
struct Known {
    version: u64,
    /// The file's hash; none where the harness deleted it or the version does not read.
    sha256: Option<String>,
}

/// One launch's writer of its conversation's memory files. It ships what changed each time it is
/// asked to; it looks at nothing on its own.
pub struct Memory {
    store: Arc<dyn ObjectStore>,
    key: MemoryKey,
    launch: String,
    files: Arc<dyn VesselFiles>,
    home: PathBuf,
    trees: &'static [MemoryTree],
    known: BTreeMap<String, Known>,
    /// The files this writer has seen in the home. Only one of these that goes was deleted there:
    /// one it never saw may not have been restored.
    seen: BTreeSet<String>,
}

impl Memory {
    /// Opens `key` for `launch` from the store. The files are those of `trees` under `home`.
    pub async fn open(
        store: Arc<dyn ObjectStore>,
        key: MemoryKey,
        launch: &str,
        files: Arc<dyn VesselFiles>,
        home: impl Into<PathBuf>,
        trees: &'static [MemoryTree],
    ) -> Result<Self, ReadError> {
        let mut memory =
            Self { store, key, launch: launch.to_owned(), files, home: home.into(), trees, known: BTreeMap::new(), seen: BTreeSet::new() };
        memory.reload().await?;
        Ok(memory)
    }

    async fn reload(&mut self) -> Result<(), ReadError> {
        let (store, key) = (self.store.as_ref(), &self.key);
        let known = stream::iter(newest_versions(store, key).await?).map(|(path, version)| async move {
            let sha256 = match fetch(store, key, &path, version).await {
                Ok(file) => file.bytes.as_deref().map(sha256),
                Err(ReadError::Store(error)) => return Err(ReadError::Store(error)),
                Err(error) => {
                    tracing::warn!(%error, "a memory file's newest version does not read; the file is shipped again");
                    None
                }
            };
            Ok((path, Known { version, sha256 }))
        });
        self.known = known.buffered(AT_ONCE).try_collect().await?;
        Ok(())
    }

    /// Ships a version of each memory file that differs from the store's newest, and of each one
    /// deleted since this writer last looked. Returns how many it wrote. A file that cannot be
    /// read or written keeps no other from being shipped; the first such error is returned, and
    /// the next call tries that file again.
    pub async fn ship(&mut self) -> Result<usize, ShipError> {
        let present = memory_paths(self.files.as_ref(), &self.home, self.trees).await?;
        let (mut shipped, mut failed) = (0, None);
        for path in &present {
            let wrote = match self.files.read(&self.home.join(path), MAX_FILE_BYTES).await {
                Ok(Some(bytes)) => self.put(path, Some(&bytes)).await,
                // Gone since it was listed: the next call finds it deleted.
                Ok(None) => Ok(false),
                Err(error) => Err(error.into()),
            };
            match wrote {
                Ok(wrote) => shipped += usize::from(wrote),
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        let deleted: Vec<String> = self.seen.difference(&present).cloned().collect();
        self.seen.extend(present);
        for path in deleted {
            match self.put(&path, None).await {
                Ok(wrote) => {
                    shipped += usize::from(wrote);
                    self.seen.remove(&path);
                }
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        failed.map_or(Ok(shipped), Err)
    }

    /// Writes the file at `path` as its next version, or, without `bytes`, that it was deleted;
    /// false where the store's newest version already says so.
    async fn put(&mut self, path: &str, bytes: Option<&[u8]>) -> Result<bool, ShipError> {
        let hash = bytes.map(sha256);
        let known = self.known.get(path);
        if known.map_or(bytes.is_none(), |known| known.sha256 == hash) {
            return Ok(false);
        }
        let version = known.map_or(0, |known| known.version + 1);
        let body = bytes.unwrap_or_default();
        let header = Header { format: FORMAT, launch: self.launch.clone(), sha256: sha256(body), deleted: bytes.is_none() };
        let mut object = serde_json::to_vec(&header).expect("a header encodes");
        object.push(b'\n');
        object.extend_from_slice(body);
        let location = self.key.version(path, version).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let options = PutOptions { mode: PutMode::Create, ..PutOptions::default() };
        match self.store.put_opts(&store_path(&location)?, PutPayload::from(object), options).await {
            Ok(_) => {
                self.known.insert(path.to_owned(), Known { version, sha256: hash });
                Ok(true)
            }
            Err(Error::AlreadyExists { .. }) => {
                // Another launch of the conversation wrote it: the next call goes after that one.
                self.reload().await.map_err(|error| io::Error::other(error.to_string()))?;
                Err(ShipError::Raced)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// The memory files under `home`, by their paths there: links are not followed.
async fn memory_paths(files: &dyn VesselFiles, home: &Path, trees: &[MemoryTree]) -> io::Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut pending = vec![String::new()];
    while let Some(directory) = pending.pop() {
        let Some(entries) = files.list(&home.join(&directory)).await? else {
            if directory.is_empty() {
                // A home that is gone deleted none of its files.
                return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist", home.display())));
            }
            continue;
        };
        for entry in entries {
            let path = if directory.is_empty() { entry.name } else { format!("{directory}/{}", entry.name) };
            match entry.kind {
                ListedKind::Directory if trees.iter().any(|tree| tree.leads_to(&path)) => pending.push(path),
                ListedKind::File if trees.iter().any(|tree| tree.holds(&path)) => {
                    found.insert(path);
                }
                _ => {}
            }
        }
    }
    Ok(found)
}
