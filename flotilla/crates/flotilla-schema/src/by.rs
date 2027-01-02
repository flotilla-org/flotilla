//! Who asked for a change (#5696).
//!
//! What a call writes is asked for by its caller, whom the way in names once, around the call's
//! work: [`asking`] around async work, [`asked`] on the current thread. Every change opened inside
//! it says so ([`crate::NewChange::new`]). [`crate::reads::carry`] takes it onto a blocking thread,
//! and [`crate::reads::carry_task`] onto a task that is part of the same work. Any other task spawned
//! inside it does not have it unless it is spawned in an [`asking`] of its own: flotilla's own
//! loops do what they do unasked, whoever's call started them.

use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use flotilla_address::Address;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Text;

/// Who asked for a change: a person (`person:<name>`), a crew's session, a session flotilla did
/// not start, or an agent or service Muster lists, by address. A field of it is left out while
/// nobody asked, and null where someone did and it is not known who.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum By {
    /// Flotilla did it itself, or the change was written before changes said.
    #[default]
    Nobody,
    /// Someone asked, and it is not known who.
    NotKnown,
    /// An address, kept as its home wrote it: a later build may name one this build cannot parse.
    Known(Text),
}

/// What someone not known is shown as.
pub(crate) const NOT_KNOWN: &str = "not known";

thread_local! {
    static CURRENT: RefCell<By> = const { RefCell::new(By::Nobody) };
}

/// Puts the asker back as it was when dropped, unwinding included.
struct Restore(By);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|current| *current.borrow_mut() = std::mem::take(&mut self.0));
    }
}

/// `work` on this thread, as `by` asked for it.
pub fn asked<T>(by: By, work: impl FnOnce() -> T) -> T {
    let _restore = Restore(CURRENT.with(|current| current.replace(by)));
    work()
}

/// `work`, as `by` asked for it each time it is polled.
pub fn asking<F: Future>(by: By, work: F) -> Asking<F> {
    Asking { by, work: Box::pin(work) }
}

/// Work someone asked for: see [`asking`].
pub struct Asking<F> {
    by: By,
    work: Pin<Box<F>>,
}

impl<F: Future> Future for Asking<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.get_mut();
        asked(this.by.clone(), || this.work.as_mut().poll(context))
    }
}

impl By {
    /// Who it is to a reader: `person:<name>`, a session's address, `not known`, or `flotilla`.
    pub fn who(&self) -> &str {
        match self {
            By::Known(address) => address,
            By::NotKnown => NOT_KNOWN,
            By::Nobody => "flotilla",
        }
    }

    /// [`Self::who`], and nothing where nobody asked or the record does not say.
    pub fn shown(&self) -> Option<&str> {
        (!self.is_nobody()).then(|| self.who())
    }

    /// Who asked for the work running here.
    pub fn current() -> By {
        CURRENT.with(|current| current.borrow().clone())
    }

    pub fn known(address: &Address) -> By {
        By::Known(address.as_str().into())
    }

    /// `person:<name>`; not known where `name` cannot be an address's.
    pub fn person(name: &str) -> By {
        Address::root(flotilla_address::Kind::Person, name).map_or(By::NotKnown, |address| By::known(&address))
    }

    pub fn is_nobody(&self) -> bool {
        *self == By::Nobody
    }

    /// The address, where one is known.
    pub fn text(&self) -> Option<&str> {
        match self {
            By::Known(address) => Some(address),
            By::Nobody | By::NotKnown => None,
        }
    }

    /// The address, where one is known and this build can parse it.
    pub fn address(&self) -> Option<Address> {
        self.text()?.parse().ok()
    }
}

impl Serialize for By {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.text().serialize(serializer)
    }
}

/// A field present and null is someone not known; one left out is `By::default`.
impl<'de> Deserialize<'de> for By {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<Text>::deserialize(deserializer)?.map_or(By::NotKnown, By::Known))
    }
}
