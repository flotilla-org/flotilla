//! The files a thread's resume needs, rebuilt from its stream: whole, or not at all.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_agent_connector::{HomeFiles, SessionLog, StreamKey, ThreadId};
use object_store::ObjectStore;

use crate::read::{read, Generation};

/// A thread's restore set: each file's path under the harness home and its bytes.
pub type Restored = BTreeMap<String, Vec<u8>>;

/// The restore set of `harness`'s `thread` as `store` holds it, read whole and checked against
/// each generation's hash chain, with the logs of any other thread its history is in. None where
/// the store holds nothing of the thread; an error says why what it holds is not the whole
/// conversation.
pub async fn restore_set(
    store: &dyn ObjectStore,
    harness: &str,
    thread: &ThreadId,
    log: &dyn SessionLog,
) -> Result<Option<Restored>, String> {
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
                return Err(format!("its history is in {harness}:{id}, whose shipped log does not hold it whole"));
            }
        }
    }
    let wanted = log.restore_set(thread, &home);
    if wanted.is_empty() {
        return Err("its shipped log holds no transcript its harness resumes from".to_owned());
    }
    Ok(Some(home.0.into_iter().filter(|(path, _)| wanted.contains(path)).collect()))
}

/// The files streams hold, as a harness home.
#[derive(Default)]
struct Rebuilt(Restored);

impl Rebuilt {
    /// Adds the files of `thread`'s stream; false where the store holds nothing of it.
    async fn add(&mut self, store: &dyn ObjectStore, harness: &str, thread: &ThreadId) -> Result<bool, String> {
        let generations = read(store, &StreamKey::new(harness, thread.clone())?).await.map_err(|error| error.to_string())?;
        let held = !generations.is_empty();
        self.0.extend(files(generations)?);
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

/// The files a stream's generations make, each generation taking over where its file ended, or
/// writing the file anew from its start.
fn files(generations: Vec<Generation>) -> Result<Restored, String> {
    let mut files = Restored::new();
    for generation in generations {
        if generation.file.split('/').any(|segment| matches!(segment, "" | "." | "..")) {
            return Err(format!("generation {} names `{}`, which is not a file under a harness home", generation.number, generation.file));
        }
        let file = files.entry(generation.file).or_default();
        match generation.start {
            0 => *file = generation.bytes,
            start if start == file.len() as u64 => file.extend_from_slice(&generation.bytes),
            start => {
                return Err(format!(
                    "generation {} starts at byte {start} of a file the ones before it leave at {}",
                    generation.number,
                    file.len()
                ))
            }
        }
    }
    Ok(files)
}
