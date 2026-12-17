//! Text a view holds: a shared handle to a string its home's [`Interner`] holds once (#4662).
//!
//! A record decoded while an interner is in use ([`interning`]) takes, for each of its strings,
//! the handle the interner already holds for that string: equal strings in one home share one
//! allocation. A `Text` made anywhere else allocates its own and still compares by content.

use std::{borrow::Borrow, cell::RefCell, collections::HashSet, fmt, ops::Deref, sync::Arc};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A shared, immutable string: cloning it shares it.
#[derive(Clone, Default)]
pub struct Text(Arc<str>);

impl Text {
    /// `text`, as the interner in use holds it, else on its own.
    pub fn interned(text: impl AsRef<str> + Into<Arc<str>>) -> Text {
        INTERNER.with(|interner| match interner.borrow_mut().as_mut() {
            Some(interner) => interner.intern(text),
            None => Text(text.into()),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Text {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Text) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for Text {}

impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Text) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    fn cmp(&self, other: &Text) -> std::cmp::Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            return std::cmp::Ordering::Equal;
        }
        self.0.cmp(&other.0)
    }
}

impl std::hash::Hash for Text {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state)
    }
}

impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl PartialEq<String> for Text {
    fn eq(&self, other: &String) -> bool {
        *self.0 == **other
    }
}

impl PartialEq<Text> for String {
    fn eq(&self, other: &Text) -> bool {
        **self == *other.0
    }
}

impl PartialEq<Text> for str {
    fn eq(&self, other: &Text) -> bool {
        self == &*other.0
    }
}

impl PartialEq<Text> for &str {
    fn eq(&self, other: &Text) -> bool {
        *self == &*other.0
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Text {
        Text(Arc::from(text))
    }
}

impl From<String> for Text {
    fn from(text: String) -> Text {
        Text(Arc::from(text))
    }
}

impl From<&String> for Text {
    fn from(text: &String) -> Text {
        Text(Arc::from(text.as_str()))
    }
}

impl From<&Text> for Text {
    fn from(text: &Text) -> Text {
        text.clone()
    }
}

impl From<Text> for String {
    fn from(text: Text) -> String {
        text.0.to_string()
    }
}

impl Serialize for Text {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Text, D::Error> {
        String::deserialize(deserializer).map(Text::interned)
    }
}

/// One home's strings, each held once and handed out as [`Text`]. Each holds a handle of its own,
/// so a string no record uses any more stays until [`Interner::sweep`] drops it.
#[derive(Default)]
pub struct Interner {
    held: HashSet<Text>,
    /// How many it held after its last sweep.
    swept: usize,
}

impl Interner {
    /// The handle held for `text`, held from now if none was.
    pub fn intern(&mut self, text: impl AsRef<str> + Into<Arc<str>>) -> Text {
        if let Some(held) = self.held.get(text.as_ref()) {
            return held.clone();
        }
        let held = Text(text.into());
        self.held.insert(held.clone());
        held
    }

    /// How many strings it holds.
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Drops the strings only it holds, once it holds twice as many as after its last sweep: the
    /// cost of a sweep is spread over the strings interned since.
    pub fn sweep(&mut self) {
        if self.held.len() < (self.swept * 2).max(64) {
            return;
        }
        self.held.retain(|text| Arc::strong_count(&text.0) > 1);
        self.swept = self.held.len();
    }
}

thread_local! {
    static INTERNER: RefCell<Option<Interner>> = const { RefCell::new(None) };
}

/// Runs `work` with `interner` in use on this thread: the [`Text`] it decodes is `interner`'s.
pub fn interning<T>(interner: &mut Interner, work: impl FnOnce() -> T) -> T {
    struct Restore<'a>(&'a mut Interner);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            if let Some(used) = INTERNER.with(|current| current.borrow_mut().take()) {
                *self.0 = used;
            }
        }
    }
    INTERNER.with(|current| *current.borrow_mut() = Some(std::mem::take(interner)));
    let _restore = Restore(interner);
    work()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: equal strings interned in one home share one allocation, and a Text made outside
    // any interner equals one interned by content; a sweep drops only the strings nothing else holds.
    #[test]
    fn equal_strings_share_one_handle_and_a_sweep_keeps_those_in_use() {
        let mut interner = Interner::default();
        let (first, second) = interning(&mut interner, || (Text::interned("convoy"), Text::interned(String::from("convoy"))));
        assert!(Arc::ptr_eq(&first.0, &second.0));
        assert_eq!(first, Text::from("convoy"));
        for n in 0..200 {
            interning(&mut interner, || drop(Text::interned(format!("gone-{n}"))));
        }
        interner.sweep();
        assert_eq!(interner.len(), 1, "only the string a handle outside it holds stays");
        assert!(Arc::ptr_eq(&interner.intern("convoy").0, &first.0));
    }
}
