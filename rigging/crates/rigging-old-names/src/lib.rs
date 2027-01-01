//! What a renamed thing was called before, kept beside its definition while both names work.
//!
//! [`Was`] is that one declaration: the old name, and the version of each interface that brought
//! the new one. Readers take either name. A writer that knows which version the other side speaks
//! sends the name that side knows ([`spoken_to`]); one that writes through a serializer, which has
//! no room for the version, is run within [`speaking`]. Each use of an old name is counted for the
//! life of the process ([`used`], [`uses`]) and told as a tracing event.

use std::{
    cell::Cell,
    collections::BTreeMap,
    fmt,
    sync::{Mutex, MutexGuard, PoisonError},
};

/// The version of each interface that brought a name; an interface not named never knew the old one.
pub type Since = &'static [(&'static str, u32)];

/// A name something had before the one it has now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Was {
    pub name: &'static str,
    pub since: Since,
}

impl Was {
    /// Whether a side that speaks `version` of `interface`, and no newer, knows this name and not
    /// the one after it.
    pub fn needed_by(&self, interface: &str, version: u32) -> bool {
        needed_by(self.since, interface, version)
    }
}

/// Whether `version` of `interface` is from before `since`.
pub fn needed_by(since: Since, interface: &str, version: u32) -> bool {
    since.iter().any(|(named, brought)| *named == interface && version < *brought)
}

/// The name by which a side that speaks `version` of `interface` knows what is now `name`.
pub fn spoken_to<'a>(name: &'a str, was: &'a [Was], interface: &str, version: u32) -> &'a str {
    let known = was.iter().filter(|was| was.needed_by(interface, version));
    let brought = |was: &&Was| was.since.iter().find(|(named, _)| *named == interface).map(|(_, version)| *version);
    known.min_by_key(brought).map_or(name, |was| was.name)
}

thread_local! {
    static PEER: Cell<Option<(&'static str, u32)>> = const { Cell::new(None) };
}

/// Runs `write`, in which [`spoken`] gives the names a side that speaks `version` of `interface` knows.
pub fn speaking<R>(interface: &'static str, version: u32, write: impl FnOnce() -> R) -> R {
    struct Restore(Option<(&'static str, u32)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PEER.set(self.0);
        }
    }
    let _restore = Restore(PEER.replace(Some((interface, version))));
    write()
}

/// The name to write for what is now `name`: the one the side written to knows, within
/// [`speaking`], and the current one elsewhere.
pub fn spoken<'a>(name: &'a str, was: &'a [Was]) -> &'a str {
    if was.is_empty() {
        return name;
    }
    PEER.get().map_or(name, |(interface, version)| spoken_to(name, was, interface, version))
}

/// What sort of thing has an old name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// One of the values a message's field may have, such as a command.
    Variant,
    Field,
    Verb,
    Parameter,
    Column,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Variant => "variant",
            Self::Field => "field",
            Self::Verb => "verb",
            Self::Parameter => "parameter",
            Self::Column => "column",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An old name that is still read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldName {
    pub kind: Kind,
    /// What it is a name in: the type, record, verb or table. Empty for a verb.
    pub of: String,
    pub name: &'static str,
    /// What it is called now; none where it was removed.
    pub now: Option<String>,
    pub since: Since,
}

impl OldName {
    /// Those of `was`, each a name of what is now `now`.
    pub fn each(kind: Kind, of: &str, now: &str, was: &[Was]) -> impl Iterator<Item = Self> {
        was.iter().map(move |was| Self { kind, of: of.to_owned(), name: was.name, now: Some(now.to_owned()), since: was.since })
    }

    /// How often it was used since this process started.
    pub fn uses(&self) -> u64 {
        uses(self.kind, &self.of, self.name)
    }
}

type Uses = BTreeMap<(Kind, String, String), u64>;

static USES: Mutex<Uses> = Mutex::new(BTreeMap::new());

fn counts() -> MutexGuard<'static, Uses> {
    USES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts one use of the old name `name` in `of`.
pub fn used(kind: Kind, of: &str, name: &str) {
    *counts().entry((kind, of.to_owned(), name.to_owned())).or_default() += 1;
    tracing::info!(%kind, of, name, "an old name was used");
}

/// How often the old name `name` in `of` was used since this process started.
pub fn uses(kind: Kind, of: &str, name: &str) -> u64 {
    counts().get(&(kind, of.to_owned(), name.to_owned())).copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAS: &[Was] = &[Was { name: "second", since: &[("hosts", 9), ("client", 4)] }, Was { name: "first", since: &[("hosts", 7)] }];

    // Behaviour: each version is sent the name it knows, of several a thing had in turn, and only
    // where it is being written to.
    #[test]
    fn a_side_is_sent_the_name_its_version_knows() {
        let names = [6, 7, 8, 9].map(|version| spoken_to("third", WAS, "hosts", version));
        assert_eq!(names, ["first", "second", "second", "third"]);
        assert_eq!(spoken_to("third", WAS, "client", 3), "second");
        assert_eq!(spoken_to("third", WAS, "vessel", 1), "third");
        let within = speaking("hosts", 6, || (spoken("third", WAS), speaking("hosts", 8, || spoken("third", WAS)), spoken("third", WAS)));
        assert_eq!(within, ("first", "second", "first"));
        assert_eq!(spoken("third", WAS), "third");
    }

    // Behaviour: uses are counted for each name in each thing by itself.
    #[test]
    fn uses_are_counted_by_name() {
        used(Kind::Field, "a record", "was");
        used(Kind::Field, "a record", "was");
        used(Kind::Column, "a record", "was");
        assert_eq!((uses(Kind::Field, "a record", "was"), uses(Kind::Field, "another", "was")), (2, 0));
    }
}
