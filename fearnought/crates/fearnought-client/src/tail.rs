use std::sync::Arc;
use std::time::Instant;

use conversation_events::{Capabilities, Event, Page};

use crate::{Connection, Endpoint, Standing, Subject, Update, Watch};

/// A thread from its newest page on, for a host that waits on it: each event
/// once, in order, and where the thread stands after it.
pub struct Tail {
    watch: Watch,
    subject: Subject,
    page: Page,
    standing: Standing,
    /// The newest event taken.
    seen: u64,
    /// A producer that started over restates the thread up to here, and what
    /// it stands at before that is long past.
    until: u64,
    /// `until` is still to be asked for.
    restating: bool,
    capabilities: Option<Capabilities>,
    finished: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Boxed, as events are large.
    Event(Box<Event>),
    Opened,
    /// Dropped or refused for now, and why; it connects again by itself.
    Lost(String),
    /// The session has ended, and nothing more comes. With `cut_short`, its end
    /// wasn't kept.
    Finished {
        cut_short: bool,
    },
    /// The deadline passed.
    TimedOut,
}

impl Tail {
    /// Reads `subject`'s newest page, of up to `limit` items, and follows it. A
    /// session is one that has ended, as [`Endpoint::page`] says.
    pub fn open(endpoint: &Endpoint, subject: impl Into<Subject>, limit: u32) -> Result<Tail, String> {
        let subject = subject.into();
        let page = endpoint.page(&subject, None, limit)?;
        let seen = newest(&page);
        let mut standing = Standing::default();
        page.events.iter().for_each(|event| standing.push(event));
        let watch = endpoint.watch_after(&subject, seen, Arc::new(|| {}));
        Ok(Tail { watch, subject, page, standing, seen, until: seen, restating: false, capabilities: None, finished: false })
    }

    /// The page it started from.
    pub fn page(&self) -> &Page {
        &self.page
    }

    /// None while the producer restates a past the thread has moved on from.
    pub fn standing(&self) -> Option<&Standing> {
        (!self.restating && self.seen >= self.until).then_some(&self.standing)
    }

    /// What the thread takes, once a [`Step::Opened`] has come.
    pub fn capabilities(&self) -> Option<&Capabilities> {
        self.capabilities.as_ref()
    }

    /// Whether [`Step::Finished`] has come.
    pub fn finished(&self) -> bool {
        self.finished
    }

    /// The next step, waited for until `deadline`, if there is one; an error
    /// when the producer refused the thread for good.
    pub fn next(&mut self, deadline: Option<Instant>) -> Result<Step, String> {
        loop {
            match self.watch.next(deadline) {
                None => return Ok(Step::TimedOut),
                Some(Update::Hello(hello)) => {
                    self.capabilities = Some(hello.capabilities.unwrap_or_default());
                    if let Some(snapshot) = hello.snapshot {
                        if snapshot.oldest_seq > self.seen + 1 {
                            self.standing.restart();
                        }
                        self.restating = true;
                        self.look_ahead();
                    }
                }
                Some(Update::Event(event)) => {
                    // A snapshot restates what was already taken.
                    if event.seq() <= self.seen {
                        continue;
                    }
                    self.seen = event.seq();
                    self.standing.push(&event);
                    if self.restating {
                        self.look_ahead();
                    }
                    return Ok(Step::Event(Box::new(event)));
                }
                Some(Update::Connection(Connection::Open)) => return Ok(Step::Opened),
                Some(Update::Connection(Connection::Retrying { why, .. })) => return Ok(Step::Lost(why)),
                Some(Update::Connection(Connection::Failed(why))) => return Err(why),
                Some(Update::Connection(Connection::Finished { cut_short })) => {
                    self.finished = true;
                    return Ok(Step::Finished { cut_short });
                }
                Some(Update::Page(_)) => {}
            }
        }
    }

    /// Finds how far the producer has got. A producer lost again meanwhile
    /// says so on the watch, and the next event asks again.
    fn look_ahead(&mut self) {
        if let Ok(page) = self.watch.endpoint().page(&self.subject, None, 1) {
            self.until = self.until.max(newest(&page));
            self.restating = false;
        }
    }
}

/// The last event in `page`, or the place before its first where it has none.
fn newest(page: &Page) -> u64 {
    page.events.iter().map(Event::seq).max().unwrap_or(page.oldest_seq.saturating_sub(1))
}
