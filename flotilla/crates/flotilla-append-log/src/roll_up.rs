//! Rolls a generation's live files up into one.

use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use futures::{stream, StreamExt, TryStreamExt};
use object_store::{path::Path, ObjectStore};
use tokio::time::{sleep_until, Instant};

use crate::{
    error::{Error, Unread},
    file::{encode, pack, File, Run},
    listing::{open, rolled, Generation, Listing, Stored, AT_ONCE},
    writer::create,
};

/// A rolled file is written once and kept, so it is compressed hard.
const LEVEL: i32 = 19;
/// How long live files outlast the check of the rolled file that covers them, for readers that listed
/// them before.
const KEPT: Duration = Duration::from_secs(60 * 60);

/// A generation whose rolled files are checked.
#[must_use = "its live files stay until they are deleted"]
pub struct RolledUp {
    store: Arc<dyn ObjectStore>,
    live: Vec<Path>,
    checked: Instant,
}

/// A file and its bytes, a block at a time.
struct Whole {
    key: Path,
    run: Run,
    blocks: Vec<Bytes>,
}

/// Rolls up the live files of `stream`'s `generation` that are not rolled up, and checks each rolled file
/// that has live files yet against them. Done again after it stopped anywhere, it does what was left.
pub async fn roll_up(store: Arc<dyn ObjectStore>, stream: &str, generation: u64) -> Result<RolledUp, Error> {
    let mut before = None;
    loop {
        match attempt(&store, stream, generation).await {
            Err(Unread::Gone(key)) if before.as_ref() == Some(&key) => {
                return Err(Error::refused(key, "the store lists it and holds it no more"));
            }
            // Another roll-up deleted it, having checked what covers it.
            Err(Unread::Gone(key)) => before = Some(key),
            Err(Unread::Failed(error)) => return Err(error),
            Ok(live) => return Ok(RolledUp { store, live, checked: Instant::now() }),
        }
    }
}

impl RolledUp {
    /// Deletes the live files the rolled ones cover, an hour after those were checked.
    pub async fn delete_live(self) -> Result<(), Error> {
        sleep_until(self.checked + KEPT).await;
        let store = self.store.as_ref();
        let deleted = stream::iter(self.live).map(|key| async move {
            match store.delete(&key).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
                Err(error) => Err(error.into()),
            }
        });
        deleted.buffered(AT_ONCE).try_collect().await
    }
}

/// The live files that checked rolled files cover.
async fn attempt(store: &Arc<dyn ObjectStore>, stream: &str, generation: u64) -> Result<Vec<Path>, Unread> {
    let store = store.as_ref();
    let listing = Listing::of(store, stream).await?;
    let held = listing.generation(generation)?;
    let live = whole(store, stream, generation, held.live.values()).await?;
    write(store, stream, held, &live).await?;

    let listing = Listing::of(store, stream).await?;
    let mut covered = Vec::new();
    for stored in listing.generation(generation)?.rolled.values() {
        let end = stored.end.expect("a rolled file's end");
        let under: Vec<&Whole> = live.iter().filter(|live| stored.start <= live.run.start && live.run.end <= end).collect();
        if under.is_empty() {
            continue;
        }
        match check(store, stream, generation, stored, &under).await {
            Ok(closed) => covered.extend(under.into_iter().filter(|live| closed || !live.run.closed).map(|live| live.key.clone())),
            Err(Unread::Failed(Error::Refused { key, reason })) => {
                // It would be read before the live files. Where those hold all of it, it goes.
                let held: u64 = under.iter().map(|live| live.run.end - live.run.start).sum();
                if held == end - stored.start {
                    store.delete(&stored.key).await.map_err(Error::from)?;
                }
                return Err(Error::Refused { key, reason: format!("rolled up, it does not read back: {reason}") }.into());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(covered)
}

/// Writes what `live` holds past the rolled files of `held`: one file, or one for each change in what the
/// writer says.
async fn write(store: &dyn ObjectStore, stream: &str, held: &Generation, live: &[Whole]) -> Result<(), Unread> {
    let mut end = held.rolled_to();
    let first = live.partition_point(|live| live.run.start < end);
    for live in &live[first..] {
        if live.run.start != end {
            return Err(Error::refused(&live.key, format!("nothing holds the bytes before it, from {end}")).into());
        }
        end = live.run.end;
    }
    let mut left = &live[first..];
    if let [Whole { run, .. }] = left {
        // A close alone, which the last rolled file may hold.
        for last in held.rolled.values().filter(|_| run.start == run.end).filter(|last| last.end == Some(run.end)) {
            if open(store, stream, run.generation, last).await?.run.closed {
                left = &[];
            }
        }
    }
    for live in left.chunk_by(|one, next| one.run.about == next.run.about) {
        let (first, last) = (&live[0].run, &live[live.len() - 1].run);
        let run = Run { end: last.end, closed: last.closed, blocks: Vec::new(), ..first.clone() };
        let blocks: Vec<Bytes> = live.iter().flat_map(|live| live.blocks.iter().cloned()).collect();
        let key = rolled(stream, run.generation, run.start, run.end)?;
        let file = encode(run, blocks.concat().into(), pack(blocks.iter().map(Bytes::len)), LEVEL).await?;
        // One taken is another roll-up's of the same files, and is checked as this one's would be.
        create(store, &key, file).await?;
    }
    Ok(())
}

/// That the rolled file `stored` holds what the live files `under` it do; whether it closes the generation.
async fn check(store: &dyn ObjectStore, stream: &str, generation: u64, stored: &Stored, under: &[&Whole]) -> Result<bool, Unread> {
    let file = open(store, stream, generation, stored).await?;
    let bytes = file.whole(store).await?.concat();
    for live in under {
        let from = (live.run.start - stored.start) as usize;
        let (mut at, mut same) = (from, true);
        for block in &live.blocks {
            same &= bytes[at..].starts_with(block);
            at += block.len();
        }
        if !same {
            return Err(Error::refused(&stored.key, format!("it is not what {} holds", live.key)).into());
        }
    }
    Ok(file.run.closed)
}

/// Each of `files` read whole.
async fn whole(store: &dyn ObjectStore, stream: &str, generation: u64, files: impl Iterator<Item = &Stored>) -> Result<Vec<Whole>, Unread> {
    let files: Vec<Stored> = files.cloned().collect();
    let read = stream::iter(files).map(|stored| async move {
        let file: File = open(store, stream, generation, &stored).await?;
        let blocks = file.whole(store).await?;
        Ok(Whole { key: stored.key, run: file.run, blocks })
    });
    read.buffered(AT_ONCE).try_collect().await
}
