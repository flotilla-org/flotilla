//! The files a thread's resume needs, rebuilt from its stream: whole, or not at all.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use flotilla_agent_connector::{HomeFiles, SessionLog, StreamKey, ThreadId};
use object_store::ObjectStore;

use crate::read::{read, Generation, ReadError};

/// A thread's restore set: each file's path under the harness home and its bytes.
pub type Restored = BTreeMap<String, Vec<u8>>;

/// Why a store gave no restore set of a thread.
#[derive(Debug, PartialEq)]
pub enum NotRestored {
    /// The store did not answer: what it holds of the thread is not known, and may be read later.
    Unanswered(String),
    /// What the store holds is not the whole conversation.
    Damaged(String),
}

impl fmt::Display for NotRestored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Unanswered(reason) | Self::Damaged(reason)) = self;
        f.write_str(reason)
    }
}

impl From<ReadError> for NotRestored {
    fn from(error: ReadError) -> Self {
        match error.is_unanswered() {
            true => Self::Unanswered(error.to_string()),
            false => Self::Damaged(error.to_string()),
        }
    }
}

/// The restore set of `harness`'s `thread` as `store` holds it, read whole and checked against
/// each generation's hash chain, with the logs of any other thread its history is in. None where
/// the store holds nothing of the thread; an error says why there is no whole conversation, and
/// whether that is the store's answer.
pub async fn restore_set(
    store: &dyn ObjectStore,
    harness: &str,
    thread: &ThreadId,
    log: &dyn SessionLog,
) -> Result<Option<Restored>, NotRestored> {
    let mut home = Rebuilt::default();
    if !home.add(store, harness, thread).await? {
        return Ok(None);
    }
    // Each pass reads the logs the last one's history names: none is read twice.
    let mut read = BTreeSet::from([thread.to_string()]);
    loop {
        let missing = log.missing_history(thread, &home);
        if missing.is_empty() {
            break;
        }
        for id in missing {
            let held = match ThreadId::new(id.as_str()) {
                Ok(base) if read.insert(id.clone()) => home.add(store, harness, &base).await?,
                _ => false,
            };
            if !held {
                return Err(NotRestored::Damaged(format!("its history is in {harness}:{id}, whose shipped log does not hold it whole")));
            }
        }
    }
    let wanted = log.restore_set(thread, &home);
    if wanted.is_empty() {
        return Err(NotRestored::Damaged("its shipped log holds no transcript its harness resumes from".to_owned()));
    }
    Ok(Some(home.0.into_iter().filter(|(path, _)| wanted.contains(path)).collect()))
}

/// The files streams hold, as a harness home.
#[derive(Default)]
struct Rebuilt(Restored);

impl Rebuilt {
    /// Adds the files of `thread`'s stream; false where the store holds nothing of it.
    async fn add(&mut self, store: &dyn ObjectStore, harness: &str, thread: &ThreadId) -> Result<bool, NotRestored> {
        let key = StreamKey::new(harness, thread.clone()).map_err(NotRestored::Damaged)?;
        let generations = read(store, &key).await?;
        let held = !generations.is_empty();
        self.0.extend(files(generations).map_err(NotRestored::Damaged)?);
        Ok(held)
    }
}

impl HomeFiles for Rebuilt {
    fn paths(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    fn first_line(&self, path: &str) -> Option<Vec<u8>> {
        self.0.get(path)?.split(|byte| *byte == b'\n').next().map(<[u8]>::to_vec)
    }

    fn len(&self, path: &str) -> Option<u64> {
        self.0.get(path).map(|bytes| bytes.len() as u64)
    }
}

/// The files a stream's generations make, each generation taking over from where it starts in its file: at
/// the file's end, at its start where the file was replaced, or between, where the one before it wrote other
/// bytes from there.
fn files(generations: Vec<Generation>) -> Result<Restored, String> {
    let mut files = Restored::new();
    for generation in generations {
        if generation.file.split('/').any(|segment| matches!(segment, "" | "." | "..")) {
            return Err(format!("generation {} names `{}`, which is not a file under a harness home", generation.number, generation.file));
        }
        let file = files.entry(generation.file).or_default();
        if generation.start > file.len() as u64 {
            return Err(format!(
                "generation {} starts at byte {} of a file the ones before it leave at {}",
                generation.number,
                generation.start,
                file.len()
            ));
        }
        file.truncate(generation.start as usize);
        file.extend_from_slice(&generation.bytes);
    }
    Ok(files)
}
