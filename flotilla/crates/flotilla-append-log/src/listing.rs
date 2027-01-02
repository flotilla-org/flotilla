//! What a store holds of a stream, and reading it.

use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
    sync::Arc,
};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::{
    future::BoxFuture,
    stream::{self, FuturesOrdered},
    FutureExt, StreamExt, TryStreamExt,
};
use object_store::{path::Path, ObjectMeta, ObjectStore};

use crate::{
    error::{Error, Unread},
    file::{About, File},
};

const STREAMS: &str = "streams/";
const PADDED: usize = 20;
/// The most requests one read has with the store at once, which bounds what it holds before it is used.
pub(crate) const AT_ONCE: usize = 16;

/// Every key of `stream` starts with this.
fn prefix(stream: &str) -> Result<Path, Error> {
    path(format!("{STREAMS}{stream}"))
}

pub(crate) fn live(stream: &str, generation: u64, start: u64) -> Result<Path, Error> {
    path(format!("{STREAMS}{stream}/live/{generation:0PADDED$}/{start:0PADDED$}"))
}

pub(crate) fn rolled(stream: &str, generation: u64, start: u64, end: u64) -> Result<Path, Error> {
    path(format!("{STREAMS}{stream}/rolled/{generation:0PADDED$}/{start:0PADDED$}-{end:0PADDED$}"))
}

fn path(key: String) -> Result<Path, Error> {
    Path::parse(&key).map_err(|error| Error::refused(key, error.to_string()))
}

/// The stream, generation, start and, for a rolled file, end that a key names.
fn parse(key: &str) -> Option<(&str, u64, u64, Option<u64>)> {
    let padded = |text: &str| (text.len() == PADDED && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse().ok()).flatten();
    let mut segments = key.strip_prefix(STREAMS)?.rsplitn(4, '/');
    let (name, generation, kind, stream) = (segments.next()?, segments.next()?, segments.next()?, segments.next()?);
    let (start, end) = match kind {
        "live" => (padded(name)?, None),
        "rolled" => {
            let (start, end) = name.split_once('-')?;
            (padded(start)?, Some(padded(end)?))
        }
        _ => return None,
    };
    Some((stream, padded(generation)?, start, end))
}

/// A file as a listing gives it.
#[derive(Debug, Clone)]
pub(crate) struct Stored {
    pub key: Path,
    pub size: u64,
    modified: DateTime<Utc>,
    pub start: u64,
    /// Where a rolled file ends; a live one's name does not say.
    pub end: Option<u64>,
}

/// A file to read, from byte `from` of its generation.
#[derive(Debug, Clone)]
struct Wanted {
    stored: Stored,
    from: u64,
    /// Where it must end, for another file starts there; none for the last.
    until: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Generation {
    pub live: BTreeMap<u64, Stored>,
    /// By start and end.
    pub rolled: BTreeMap<(u64, u64), Stored>,
}

impl Generation {
    /// Where it starts: no generation is listed without a file.
    pub(crate) fn start(&self) -> u64 {
        let rolled = self.rolled.keys().next().map(|(start, _)| *start);
        self.live.keys().next().copied().into_iter().chain(rolled).min().expect("a generation with a file")
    }

    /// The rolled file holding byte `at` that reaches furthest.
    fn rolled_at(&self, at: u64) -> Option<&Stored> {
        self.rolled.range(..=(at, u64::MAX)).filter(|((_, end), _)| *end > at).max_by_key(|((_, end), _)| *end).map(|(_, stored)| stored)
    }

    /// Where the rolled files that follow each other from its start end.
    pub(crate) fn rolled_to(&self) -> u64 {
        let mut at = self.start();
        while let Some(end) = self.rolled_at(at).and_then(|rolled| rolled.end) {
            at = end;
        }
        at
    }

    /// The files that hold it, in order: rolled ones first at each place, then live ones not covered.
    fn files(&self) -> Result<Vec<Wanted>, Error> {
        let (mut at, mut files) = (self.start(), Vec::new());
        loop {
            if let Some(rolled) = self.rolled_at(at) {
                files.push(Wanted { stored: rolled.clone(), from: at, until: rolled.end });
                at = rolled.end.expect("a rolled file's end");
                continue;
            }
            let live = self.live.range(at + 1..).next().map(|(_, stored)| stored);
            let rolled = self.rolled.range((at + 1, 0)..).next().map(|(_, stored)| stored);
            let next = live.into_iter().chain(rolled).min_by_key(|stored| stored.start);
            // An empty rolled file holds a close alone.
            let here = self.live.get(&at).or_else(|| self.rolled.get(&(at, at)));
            match (here, next) {
                (Some(here), None) => files.push(Wanted { stored: here.clone(), from: at, until: None }),
                (Some(here), Some(next)) => {
                    files.push(Wanted { stored: here.clone(), from: at, until: Some(next.start) });
                    at = next.start;
                    continue;
                }
                (None, Some(next)) => return Err(Error::refused(&next.key, format!("nothing holds the bytes before it, from {at}"))),
                (None, None) => {}
            }
            if let Some(last) = files.last_mut() {
                last.until = None;
            }
            return Ok(files);
        }
    }
}

/// What comes after a [`Part`] in its generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    /// The store holds more of it.
    More,
    /// Nothing yet: its writer may add to it.
    Open,
    /// Nothing, for good.
    Closed,
}

/// Bytes of one generation that follow each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub generation: u64,
    /// Where `bytes` start in the generation.
    pub offset: u64,
    pub bytes: Vec<u8>,
    /// What their writer said of them.
    pub about: About,
    pub rest: Rest,
}

/// What a generation's newest file says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub about: About,
    /// Where the generation ends, so far or for good.
    pub end: u64,
    pub closed: bool,
}

/// What a store holds of one stream, as last listed. Reading through it lists the stream again where a
/// file was rolled up and deleted meanwhile.
#[derive(Debug)]
pub struct Listing {
    stream: String,
    generations: BTreeMap<u64, Generation>,
    recent: Recent,
}

/// The first and the last file and block of the read before: a reader going back or on from there wants
/// one of them again.
#[derive(Default)]
struct Recent {
    files: Vec<(Path, Arc<File>)>,
    blocks: Vec<(Path, usize, Bytes)>,
}

impl std::fmt::Debug for Recent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Recent")
    }
}

/// Every stream `store` holds whose name starts with `within`, a name's whole segments.
pub async fn list(store: &dyn ObjectStore, within: &str) -> Result<BTreeMap<String, Listing>, Error> {
    let mut listings = BTreeMap::new();
    let mut files = store.list(Some(&prefix(within)?));
    while let Some(meta) = files.try_next().await? {
        if let Some((stream, ..)) = parse(meta.location.as_ref()) {
            listings.entry(stream.to_owned()).or_insert_with(|| Listing::empty(stream)).add(&meta);
        }
    }
    Ok(listings)
}

impl Listing {
    /// Lists `stream`. One the store holds nothing of has no generations.
    pub async fn of(store: &dyn ObjectStore, stream: &str) -> Result<Self, Error> {
        let mut listings = list(store, stream).await?;
        Ok(listings.remove(stream).unwrap_or_else(|| Self::empty(stream)))
    }

    /// `stream` where the store holds nothing of it.
    pub fn empty(stream: &str) -> Self {
        Self { stream: stream.to_owned(), generations: BTreeMap::new(), recent: Recent::default() }
    }

    fn add(&mut self, meta: &ObjectMeta) {
        let Some((_, generation, start, end)) = parse(meta.location.as_ref()) else { return };
        let stored = Stored { key: meta.location.clone(), size: meta.size, modified: meta.last_modified, start, end };
        let generation = self.generations.entry(generation).or_default();
        match end {
            Some(end) => generation.rolled.insert((start, end), stored),
            None => generation.live.insert(start, stored),
        };
    }

    /// Each generation the store holds, with where it starts.
    pub fn generations(&self) -> impl DoubleEndedIterator<Item = (u64, u64)> + '_ {
        self.generations.iter().map(|(number, generation)| (*number, generation.start()))
    }

    /// Where `generation` starts; none where the store does not hold it.
    pub fn start(&self, generation: u64) -> Option<u64> {
        self.generations.get(&generation).map(Generation::start)
    }

    /// When the first and the last of its files there now were written; none where there is no file.
    pub fn written(&self) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let files = self.generations.values().flat_map(|generation| generation.live.values().chain(generation.rolled.values()));
        files.map(|file| (file.modified, file.modified)).reduce(|(first, last), (a, b)| (first.min(a), last.max(b)))
    }

    pub(crate) fn generation(&self, number: u64) -> Result<&Generation, Error> {
        let unheld = || Error::refused(format!("{STREAMS}{}", self.stream), format!("the store holds no generation {number} of it"));
        self.generations.get(&number).ok_or_else(unheld)
    }

    /// What the newest file of each of `generations` says of it, or why it did not say; several are asked
    /// at a time. A read of the end of one after this fetches nothing where what was fetched to open the file
    /// holds it.
    pub async fn latest(&mut self, store: &dyn ObjectStore, generations: &[u64]) -> Vec<Result<Latest, Error>> {
        let opening = stream::iter(generations.to_vec()).map(|generation| self.open_last(store, generation));
        let opened: Vec<_> = opening.buffered(AT_ONCE).collect().await;
        let (mut files, mut latest) = (Vec::new(), Vec::new());
        for (generation, mut opened) in generations.iter().zip(opened) {
            let file = loop {
                match opened {
                    Ok(file) => break Ok(file),
                    Err(Unread::Failed(error)) => break Err(error),
                    Err(Unread::Gone(key)) => match self.again(store, *generation, &key).await {
                        Ok(()) => opened = self.open_last(store, *generation).await,
                        Err(error) => break Err(error),
                    },
                }
            };
            latest.push(file.map(|(key, file)| {
                let run = &file.run;
                let latest = Latest { about: run.about.clone(), end: run.end, closed: run.closed };
                files.push((key, file));
                latest
            }));
        }
        self.recent.files = files;
        latest
    }

    async fn open_last(&self, store: &dyn ObjectStore, generation: u64) -> Result<(Path, Arc<File>), Unread> {
        let last = self.generation(generation)?.files()?.pop().expect("a generation with a file").stored;
        let file = self.open(store, generation, &last).await?;
        Ok((last.key, file))
    }

    /// Reads `ranges`, each of one generation, in order: whole where `room` allows, and otherwise whole
    /// blocks until they hold `room` bytes. A range that ends at [`u64::MAX`] goes to its generation's end,
    /// and one that starts before its generation does starts there. There is a part for each
    /// generation it came to, and another where what the writer says changes inside one.
    ///
    /// Files are fetched several at a time, and next to nothing that is not used. An error is told only
    /// where everything before it was read.
    pub async fn read(&mut self, store: &dyn ObjectStore, ranges: &[(u64, Range<u64>)], room: u64) -> Result<Vec<Part>, Error> {
        loop {
            match self.attempt(store, ranges, room).await {
                Ok((parts, recent)) => {
                    self.recent = recent;
                    return Ok(parts);
                }
                Err((generation, Unread::Gone(key))) => self.again(store, generation, &key).await?,
                Err((_, Unread::Failed(error))) => return Err(error),
            }
        }
    }

    /// Lists the stream again, for `gone`, a file of `generation`, is not there any more.
    async fn again(&mut self, store: &dyn ObjectStore, generation: u64, gone: &Path) -> Result<(), Error> {
        self.generations = Self::of(store, &self.stream).await?.generations;
        match self.generation(generation)?.files()?.iter().any(|wanted| wanted.stored.key == *gone) {
            true => Err(Error::refused(gone, "the store lists it and holds it no more")),
            false => Ok(()),
        }
    }

    async fn open(&self, store: &dyn ObjectStore, generation: u64, stored: &Stored) -> Result<Arc<File>, Unread> {
        if let Some((_, file)) = self.recent.files.iter().find(|(key, _)| *key == stored.key) {
            return Ok(Arc::clone(file));
        }
        Ok(Arc::new(open(store, &self.stream, generation, stored).await?))
    }

    /// The files that hold `range` of `generation`, in order, each from where it is wanted. A range to the
    /// end always takes the last one, which says whether the generation is closed.
    fn plan(&self, generation: u64, range: &Range<u64>) -> Result<Vec<Wanted>, Error> {
        let mut files = self.generation(generation)?.files()?;
        files.retain(|file| {
            let to_the_end = file.until.is_none() && range.end == u64::MAX;
            to_the_end || (file.end().is_none_or(|end| end > range.start) && file.from < range.end)
        });
        for file in &mut files {
            file.from = file.from.max(range.start);
        }
        Ok(files)
    }

    /// The whole blocks of `wanted`, until they hold `enough` bytes or reach `to`.
    async fn fetch(&self, store: &dyn ObjectStore, generation: u64, wanted: Wanted, to: u64, enough: u64) -> Result<Read, Unread> {
        let file = self.open(store, generation, &wanted.stored).await?;
        let to = to.min(wanted.from.saturating_add(enough));
        let spans: Vec<Range<u64>> = file.run.spans().collect();
        let (first, last) = (spans.partition_point(|span| span.end <= wanted.from), spans.partition_point(|span| span.start < to));
        let (mut from, mut until) = (first, last.max(first));
        let kept = |index: usize| {
            let kept = self.recent.blocks.iter().find(|(key, at, _)| *key == wanted.stored.key && *at == index);
            kept.map(|(_, _, bytes)| bytes.clone())
        };
        let (mut before, mut after) = (Vec::new(), VecDeque::new());
        while let Some(bytes) = (from < until).then(|| kept(from)).flatten() {
            before.push(bytes);
            from += 1;
        }
        while let Some(bytes) = (from < until).then(|| kept(until - 1)).flatten() {
            after.push_front(bytes);
            until -= 1;
        }
        let fetched = file.blocks(store, from..until).await?;
        let bytes = before.into_iter().chain(fetched).chain(after);
        let blocks = bytes.enumerate().map(|(index, bytes)| (first + index, spans[first + index].start, bytes)).collect();
        Ok(Read { wanted, file, blocks })
    }

    async fn attempt(
        &self,
        store: &dyn ObjectStore,
        ranges: &[(u64, Range<u64>)],
        room: u64,
    ) -> Result<(Vec<Part>, Recent), (u64, Unread)> {
        let room = room.max(1);
        // A generation is looked into only as the read comes to it, so what is wrong with a later one is told no sooner.
        let mut wanted = ranges.iter().flat_map(|(generation, range)| match self.plan(*generation, range) {
            Ok(files) => files.into_iter().map(|file| (*generation, range.end, Ok(file))).collect(),
            Err(error) => vec![(*generation, range.end, Err(error))],
        });
        let mut fetching: FuturesOrdered<BoxFuture<'_, Fetched>> = FuturesOrdered::new();
        let (mut expected, mut read) = (Expected::default(), 0);
        let (mut parts, mut recent): (Vec<Part>, Option<Recent>) = (Vec::new(), None);
        let mut closed = None;
        while read < room {
            while fetching.len() < AT_ONCE && (fetching.is_empty() || expected.about < room - read) {
                let Some((generation, to, file)) = wanted.next() else { break };
                let gives = file.as_ref().map_or_else(|_| Expected::default(), |file| file.gives(to));
                let enough = (room - read).saturating_sub(expected.surely);
                expected =
                    Expected { about: expected.about.saturating_add(gives.about), surely: expected.surely.saturating_add(gives.surely) };
                let fetch = async move {
                    let fetched = match file {
                        Ok(file) => self.fetch(store, generation, file, to, enough).await,
                        Err(error) => Err(error.into()),
                    };
                    Fetched { generation, to, gave: gives, read: fetched }
                };
                fetching.push_back(fetch.boxed());
            }
            let Some(Fetched { generation, to, gave, read: fetched }) = fetching.next().await else { break };
            expected = Expected { about: expected.about - gave.about, surely: expected.surely - gave.surely };
            let Read { wanted: Wanted { stored, from, until }, file, blocks } = fetched.map_err(|error| (generation, error))?;
            let (key, run) = (&stored.key, &file.run);
            let refused = |reason: String| (generation, Error::refused(key, reason).into());
            if from > run.end {
                return Err(refused(format!("the generation ends at {}, before byte {from}", run.end)));
            }
            if let Some(until) = until.filter(|until| *until != run.end) {
                return Err(refused(format!("it ends at {}, and the next file starts at {until}", run.end)));
            }
            // A close rolled up and its own file, not yet deleted, say the same.
            if closed == Some(generation) && !(run.closed && run.start == run.end) {
                return Err(refused("it follows its generation's close".into()));
            }
            closed = run.closed.then_some(generation);
            let recent = recent.get_or_insert_with(Recent::default);
            recent.keep(key, &file, &blocks);
            let goes_on = |part: &&mut Part| part.generation == generation && (part.about == run.about || run.start == run.end);
            let index = match parts.last_mut().filter(goes_on) {
                Some(_) => parts.len() - 1,
                None => {
                    parts.push(Part { generation, offset: from, bytes: Vec::new(), about: run.about.clone(), rest: Rest::Open });
                    parts.len() - 1
                }
            };
            let part = &mut parts[index];
            for (_, start, bytes) in &blocks {
                if read >= room {
                    break;
                }
                let bytes = &bytes[from.saturating_sub(*start) as usize..(to - start).min(bytes.len() as u64) as usize];
                part.bytes.extend_from_slice(bytes);
                read += bytes.len() as u64;
            }
            part.rest = match (part.offset + (part.bytes.len() as u64) < run.end || until.is_some(), run.closed) {
                (true, _) => Rest::More,
                (false, true) => Rest::Closed,
                (false, false) => Rest::Open,
            };
        }
        Ok((parts, recent.unwrap_or_default()))
    }
}

/// What came of fetching a file that was expected to give `gave`, for a range of `generation` that ends at `to`.
struct Fetched {
    generation: u64,
    to: u64,
    gave: Expected,
    read: Result<Read, Unread>,
}

/// Some of a file, read.
struct Read {
    wanted: Wanted,
    file: Arc<File>,
    /// Each block with its place in the file and where it starts in the generation.
    blocks: Vec<(usize, u64, Bytes)>,
}

/// How many bytes files being fetched will give.
#[derive(Clone, Copy, Default)]
struct Expected {
    /// A guess, where a file's name and the next one's do not say.
    about: u64,
    /// No more than they will give.
    surely: u64,
}

impl Wanted {
    /// Where it ends, as far as names say.
    fn end(&self) -> Option<u64> {
        self.stored.end.or(self.until)
    }

    fn gives(&self, to: u64) -> Expected {
        match self.end() {
            Some(end) => {
                let bytes = end.min(to).saturating_sub(self.from);
                Expected { about: bytes, surely: bytes }
            }
            None => Expected { about: self.stored.size, surely: 0 },
        }
    }
}

impl Recent {
    /// Keeps the first and the last of what one read is given.
    fn keep(&mut self, key: &Path, file: &Arc<File>, blocks: &[(usize, u64, Bytes)]) {
        self.files.truncate(1);
        self.files.push((key.clone(), Arc::clone(file)));
        for (index, _, bytes) in blocks.first().into_iter().chain(blocks.last()) {
            self.blocks.truncate(1);
            self.blocks.push((key.clone(), *index, bytes.clone()));
        }
    }
}

/// Opens `stored`, whose name must be what its index says.
pub(crate) async fn open(store: &dyn ObjectStore, stream: &str, generation: u64, stored: &Stored) -> Result<File, Unread> {
    let file = File::open(store, &stored.key, stored.size, stream, generation).await?;
    if file.run.start != stored.start || stored.end.is_some_and(|end| end != file.run.end) {
        return Err(Error::refused(
            &stored.key,
            format!("it holds [{}, {}), which is not what its name says", file.run.start, file.run.end),
        )
        .into());
    }
    Ok(file)
}
