//! `GET /v1/events`: the daemon's state, then each change to it, as one
//! long-lived sequence. The feed reads the whole state again whenever the
//! authority or the Bindings say it may have changed, and sends what
//! differs, so changes in quick succession may arrive as one. Events are
//! built only as the client reads, so a slow client holds no backlog: keep
//! it so, with no queue in front of the feed.

use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    sync::{Arc, Weak},
};

use futures_util::{Stream, stream};
use rigging_http_wire::Encoding;
use tokio::{select, sync::watch};

use super::Inner;
use crate::{
    Fingerprint, PublicationId,
    api::{BindingEntry, Event, PeerStatus, PublicationEntry},
};

/// Everything the feed reports, keyed as its events are.
#[derive(Default)]
pub(super) struct Snapshot {
    pub peers: BTreeMap<Fingerprint, PeerStatus>,
    pub publications: BTreeMap<PublicationId, PublicationEntry>,
    pub bindings: BTreeMap<PublicationId, BindingEntry>,
}

struct Feed {
    encoding: Encoding,
    inner: Weak<Inner>,
    epoch: String,
    /// Closed when the daemon stops, which ends the feed.
    stopped: watch::Receiver<()>,
    authority: watch::Receiver<()>,
    view: watch::Receiver<()>,
    /// What the client has been told; `None` before the current state.
    told: Option<Snapshot>,
    pending: VecDeque<Event>,
}

/// The feed holds the daemon only weakly, so an open feed never keeps a
/// stopped daemon alive.
pub(super) fn feed(inner: &Arc<Inner>, encoding: Encoding) -> impl Stream<Item = Result<Vec<u8>, Infallible>> + Send + 'static {
    // Followed from before the first read, so no change slips between.
    let feed = Feed {
        encoding,
        inner: Arc::downgrade(inner),
        epoch: inner.epoch.clone(),
        stopped: inner.stopped.clone(),
        authority: inner.policy().changes(),
        view: inner.bindings.changes(),
        told: None,
        pending: VecDeque::new(),
    };
    stream::unfold(feed, |mut feed| async move {
        let event = feed.next().await?;
        match feed.encoding.encode_item(&event) {
            Ok(bytes) => Some((Ok(bytes), feed)),
            // These types always encode; should one not, the feed ends
            // rather than send a gap.
            Err(error) => {
                tracing::warn!(%error, "cannot encode an event; ending the feed");
                None
            }
        }
    })
}

impl Feed {
    async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
            if self.told.is_some() {
                select! {
                    _ = self.stopped.changed() => return None,
                    changed = self.authority.changed() => changed.ok()?,
                    changed = self.view.changed() => changed.ok()?,
                }
            }
            if self.stopped.has_changed().is_err() {
                return None;
            }
            self.authority.mark_unchanged();
            self.view.mark_unchanged();
            let now = self.inner.upgrade()?.snapshot().await;
            match &self.told {
                None => {
                    self.pending.push_back(Event::Epoch { epoch: self.epoch.clone() });
                    changes(&Snapshot::default(), &now, &mut self.pending);
                    self.pending.push_back(Event::Current);
                }
                Some(told) => changes(told, &now, &mut self.pending),
            }
            self.told = Some(now);
        }
    }
}

/// The events that take a client from `told` to `now`: members, then hosted
/// publications, then Bindings.
fn changes(told: &Snapshot, now: &Snapshot, events: &mut VecDeque<Event>) {
    diff(&told.peers, &now.peers, events, |peer| Event::Peer { peer }, |fingerprint| Event::PeerRemoved { fingerprint });
    diff(&told.publications, &now.publications, events, |entry| Event::Publication { entry }, |id| Event::PublicationRemoved { id });
    diff(&told.bindings, &now.bindings, events, |binding| Event::Binding { binding }, |publication| Event::BindingRemoved { publication });
}

fn diff<K: Ord + Clone, V: PartialEq + Clone, T>(
    told: &BTreeMap<K, V>,
    now: &BTreeMap<K, V>,
    events: &mut VecDeque<T>,
    changed: impl Fn(V) -> T,
    removed: impl Fn(K) -> T,
) {
    events.extend(told.keys().filter(|key| !now.contains_key(*key)).cloned().map(removed));
    events.extend(now.iter().filter(|(key, value)| told.get(*key) != Some(*value)).map(|(_, value)| changed(value.clone())));
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    enum Change {
        Set(u8, u8),
        Removed(u8),
    }

    /// Each value names its key, as each event does.
    fn map(tc: &TestCase) -> BTreeMap<u8, (u8, u8)> {
        let count = tc.draw(gs::integers::<usize>().max_value(8));
        (0..count)
            .map(|_| {
                let key = tc.draw(gs::integers::<u8>().max_value(7));
                (key, (key, tc.draw(gs::integers::<u8>().max_value(3))))
            })
            .collect()
    }

    // Whatever the client was told and whatever holds now, the changes take
    // the one to the other, and say nothing of what stayed the same.
    #[hegel::test]
    fn changes_take_the_told_state_to_the_current_one(tc: TestCase) {
        let (told, now) = (map(&tc), map(&tc));
        let mut changes = VecDeque::new();
        diff(&told, &now, &mut changes, |(key, value)| Change::Set(key, value), Change::Removed);
        let mut applied = told.clone();
        for change in &changes {
            match *change {
                Change::Set(key, value) => assert_ne!(applied.insert(key, (key, value)), Some((key, value)), "an unchanged entry was sent"),
                Change::Removed(key) => assert!(applied.remove(&key).is_some(), "an absent entry was removed"),
            }
        }
        assert_eq!(applied, now);
    }
}
