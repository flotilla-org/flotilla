//! One connection to a flotillad for everything a page reads: each reader's
//! asks go on the shared surface socket or as requests beside it
//! (binnacle-surface), and what comes goes back to the reader that asked.
use std::collections::BTreeMap;
use std::time::Duration;

use binnacle_described::{Backoff, Follow};
use binnacle_surface::{Brought, Calls, Surface};
use wheelhouse_tables::{Ask, Came, Reads, Refused, Slot};

/// Who asks, among a page's readers: its slots are its own.
pub type Reader = u8;

/// The bits of a key that are its slot.
const SLOT: u32 = 56;

pub struct Hub {
    pub surface: Surface,
    pub calls: Calls,
    /// What came and its reader has not taken.
    came: BTreeMap<Reader, Vec<(Slot, Came)>>,
}

fn key(reader: Reader, slot: Slot) -> u64 {
    debug_assert!(slot >> SLOT == 0);
    u64::from(reader) << SLOT | slot
}

fn reader(key: u64) -> (Reader, Slot) {
    ((key >> SLOT) as Reader, key & ((1 << SLOT) - 1))
}

impl Hub {
    /// `seed` spreads its waits: any number, different for each page.
    pub fn new(seed: u64) -> Hub {
        let backoff = Backoff::default();
        Hub { surface: Surface::new(backoff, seed), calls: Calls::new(backoff, Follow::default(), seed), came: BTreeMap::new() }
    }

    /// Serves `ask` in `slot`, in place of what it served there before,
    /// nothing of which comes from here on.
    pub fn ask(&mut self, reader: Reader, slot: Slot, ask: Ask, now: Duration) {
        let key = key(reader, slot);
        self.surface.close(key);
        self.calls.close(key);
        if let Some(came) = self.came.get_mut(&reader) {
            came.retain(|(of, _)| *of != slot);
        }
        match ask {
            Ask::Watch(request) => self.surface.watch(key, request, now),
            Ask::Invoke(request) => self.calls.invoke(key, request, now),
            Ask::Read(path, wait) => self.calls.read(key, &path, wait, now),
            // Tender's feed, which a page has no Binding to follow.
            Ask::Follow(_) | Ask::Close => {}
        }
    }

    /// Sends what `reads` asks for.
    pub fn send(&mut self, reader: Reader, reads: &mut impl Reads, now: Duration) {
        while let Some((slot, ask)) = reads.poll_ask() {
            self.ask(reader, slot, ask, now);
        }
    }

    /// Gives `reads` what came for it, once what it has asked for since is
    /// sent: whether anything did.
    pub fn give(&mut self, reader: Reader, reads: &mut impl Reads, now: Duration) -> bool {
        self.send(reader, reads, now);
        let all = self.take(reader);
        let any = !all.is_empty();
        all.into_iter().for_each(|(slot, came)| reads.receive(slot, came));
        any
    }

    /// What came for `reader`.
    pub fn take(&mut self, reader: Reader) -> Vec<(Slot, Came)> {
        while let Some((key, event)) = self.surface.poll_event() {
            self.came_for(key, Came::Event(event));
        }
        while let Some((key, brought)) = self.calls.poll_brought() {
            let came = match brought {
                Brought::Event(event) => Came::Event(event),
                Brought::Read(body) => Came::Read(body),
                Brought::Refused { status, body } => Came::Refused(Refused::new(status, &body)),
            };
            self.came_for(key, came);
        }
        self.came.remove(&reader).unwrap_or_default()
    }

    /// Does what is due at `now`.
    pub fn tick(&mut self, now: Duration) {
        self.surface.tick(now);
        self.calls.tick(now);
    }

    /// When [`Hub::tick`] next has something to do, if nothing comes.
    pub fn due(&self) -> Option<Duration> {
        self.surface.due().into_iter().chain(self.calls.due()).min()
    }

    fn came_for(&mut self, key: u64, came: Came) {
        let (reader, slot) = reader(key);
        self.came.entry(reader).or_default().push((slot, came));
    }
}
