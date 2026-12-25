//! Offline rendezvous. A switch retires both picks and outstanding work,
//! including a trip back to the same source at the same tick.
#[cfg(test)]
mod stall;

use super::*;
use std::sync::mpsc::{Receiver, SyncSender};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Generated,
    Recording,
}

struct Request {
    source: Source,
    tick: u64,
    generation: u64,
}

impl Request {
    fn render(self, take: &take::Recording, snapshot: &mut Snapshot) -> (u64, Snapshot) {
        let frame = match self.source {
            Source::Generated => signal(self.tick).playback(),
            Source::Recording => take.frame(self.tick),
        };
        snapshot.refresh(frame);
        (self.generation, snapshot.clone())
    }
}

pub(super) struct Feed {
    requests: SyncSender<Request>,
    replies: Receiver<(u64, Snapshot)>,
    source: Source,
    generation: u64,
    last: Option<u64>,
    pending: bool,
}

pub(super) fn run(take: &take::Recording, consume: impl FnOnce(&mut Feed)) {
    std::thread::scope(|scope| {
        let (requests, worker) = sync_channel::<Request>(0);
        let (publish, replies) = sync_channel(0);
        scope.spawn(move || {
            let mut snapshot = Snapshot::new(signal(114).playback());
            while let Ok(request) = worker.recv() {
                if publish.send(request.render(take, &mut snapshot)).is_err() {
                    break;
                }
            }
        });
        consume(&mut Feed {
            requests,
            replies,
            source: Source::Generated,
            generation: 0,
            last: None,
            pending: false,
        })
    })
}

impl Feed {
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn select(&mut self, source: Source) {
        if source != self.source {
            self.source = source;
            self.generation += 1;
            self.last = None;
        }
    }

    pub(super) fn issue(&mut self, tick: u64) {
        assert!(
            !self.pending,
            "drain the previous reply before another request"
        );
        if self.last.is_some_and(|last| tick < last) {
            self.generation += 1;
        }
        self.last = Some(tick);
        self.requests
            .send(Request {
                source: self.source,
                tick,
                generation: self.generation,
            })
            .unwrap();
        self.pending = true;
    }

    pub(super) fn receive(&mut self) -> Option<Snapshot> {
        assert!(std::mem::take(&mut self.pending));
        let (generation, sample) = self.replies.recv().unwrap();
        (generation == self.generation).then_some(sample)
    }

    pub(super) fn sample(&mut self, tick: u64) -> Snapshot {
        self.issue(tick);
        self.receive().unwrap()
    }
}

#[test]
fn returning_to_the_same_source_cannot_revive_a_reply() {
    let take = take::Recording::parse(include_str!("../../take.txt")).unwrap();
    let mut source = std::sync::Weak::new();
    run(&take, |feed| {
        let live = feed.sample(114);
        feed.issue(114);
        feed.select(Source::Recording);
        feed.select(Source::Generated);
        assert!(feed.receive().is_none());
        let resumed = feed.sample(114);
        assert!(Arc::ptr_eq(live.panel.source(), resumed.panel.source()));
        assert!(live.frame.readings() == resumed.frame.readings());
        feed.issue(122);
        source = Arc::downgrade(live.panel.source());
    });
    assert!(source.upgrade().is_none());
}

#[test]
fn only_a_changed_binding_or_rewind_retires_picks() {
    let take = take::Recording::parse(include_str!("../../take.txt")).unwrap();
    run(&take, |feed| {
        let live = feed.generation();
        feed.select(Source::Recording);
        assert_ne!(feed.generation(), live);
        let replay = feed.generation();
        feed.sample(114);
        feed.select(Source::Recording);
        feed.sample(138);
        assert_eq!(feed.generation(), replay);
        feed.sample(114);
        assert_ne!(feed.generation(), replay);
    });
}
