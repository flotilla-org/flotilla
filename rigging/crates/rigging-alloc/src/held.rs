//! What each part of the process holds in memory.
//!
//! A part that keeps data beyond one operation implements [`Holds`] where the data is and is
//! [`register`]ed; [`report`] asks each one still there. A part with little data measures it when
//! asked ([`HeapBytes`]). One with much keeps a [`Figure`] beside it, moved as the data moves.
//!
//! Sizes are those the allocator was asked for, as [`process`] counts them: spare capacity and
//! tree nodes included. Shared data is claimed by one part, its owner.

use std::{
    borrow::{Borrow, Cow},
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hash::Hash,
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

pub use rigging_alloc_derive::HeapBytes;

use crate::{Counts, process, thread};

/// Says what it holds, taking no lock for longer than an ordinary read does.
pub trait Holds: Send + Sync {
    fn held(&self, parts: &mut Parts);
}

/// The figures given so far, added up by part.
#[derive(Default)]
pub struct Parts(BTreeMap<Cow<'static, str>, (i64, Option<i64>)>);

impl Parts {
    /// `part` holds `bytes` more, in `items` more of its own things.
    pub fn add(&mut self, part: impl Into<Cow<'static, str>>, bytes: usize, items: usize) {
        self.claim(part.into(), signed(bytes), Some(signed(items)));
    }

    /// As [`Self::add`], for a part that has no things to count.
    pub fn bytes(&mut self, part: impl Into<Cow<'static, str>>, bytes: usize) {
        self.claim(part.into(), signed(bytes), None);
    }

    fn claim(&mut self, part: Cow<'static, str>, bytes: i64, items: Option<i64>) {
        let (held, counted) = self.0.entry(part).or_insert((0, None));
        *held += bytes;
        *counted = items.map(|items| counted.unwrap_or(0) + items).or(*counted);
    }
}

fn signed(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// Every part there is, for as long as it is there.
static PARTS: Mutex<Vec<Weak<dyn Holds>>> = Mutex::new(Vec::new());

/// Has [`report`] ask `part` until it is dropped.
pub fn register<T: Holds + 'static>(part: &Arc<T>) {
    let part: Weak<T> = Arc::downgrade(part);
    let mut parts = PARTS.lock().unwrap_or_else(PoisonError::into_inner);
    parts.retain(|part| part.strong_count() > 0);
    parts.push(part);
}

/// What one part holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub bytes: i64,
    /// How many of its own things, where it counts them.
    pub items: Option<i64>,
}

/// What the process holds, by part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Most bytes first.
    pub parts: Vec<Part>,
    /// Bytes allocated and not freed; none in a process that does not allocate through
    /// [`CountingAllocator`](crate::CountingAllocator).
    pub total: Option<i64>,
}

impl Report {
    pub fn claimed(&self) -> i64 {
        self.parts.iter().map(|part| part.bytes).sum()
    }

    /// What no part claims; below zero where the parts claim more than is held.
    pub fn unclaimed(&self) -> Option<i64> {
        Some(self.total? - self.claimed())
    }
}

/// What every registered part holds now.
pub fn report() -> Report {
    // Before what the report itself allocates.
    let total = process().sum();
    let registered: Vec<Arc<dyn Holds>> = PARTS.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(Weak::upgrade).collect();
    let mut parts = Parts::default();
    registered.iter().for_each(|part| part.held(&mut parts));
    let part = |(name, (bytes, items)): (Cow<'static, str>, _)| Part { name: name.into_owned(), bytes, items };
    let mut parts: Vec<Part> = parts.0.into_iter().map(part).collect();
    parts.sort_by_key(|part| Reverse(part.bytes));
    Report { parts, total: (total != Counts::default()).then(|| total.live_bytes()) }
}

/// A part's figure, kept beside its data and moved with it, so that asking reads two numbers.
#[derive(Debug)]
pub struct Figure {
    part: Cow<'static, str>,
    bytes: AtomicI64,
    items: AtomicI64,
}

impl Figure {
    /// A figure of nothing yet, registered.
    pub fn new(part: impl Into<Cow<'static, str>>) -> Arc<Self> {
        let figure = Arc::new(Self { part: part.into(), bytes: AtomicI64::new(0), items: AtomicI64::new(0) });
        register(&figure);
        figure
    }

    /// The bytes claimed now.
    pub fn bytes(&self) -> i64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Moves the figure by `bytes` and `items`.
    pub fn add(&self, bytes: i64, items: i64) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.items.fetch_add(items, Ordering::Relaxed);
    }

    /// Does `work`, which takes in values that hold `given` bytes: moves the figure by what of them
    /// is kept, less what is freed. `work` changes only this part's data, on this thread alone.
    pub fn take_in<T>(&self, given: usize, work: impl FnOnce() -> T) -> T {
        let (out, grown) = grown(work);
        self.add(signed(given) + grown, 0);
        out
    }

    pub fn set(&self, bytes: usize, items: usize) {
        self.bytes.store(signed(bytes), Ordering::Relaxed);
        self.items.store(signed(items), Ordering::Relaxed);
    }

    /// Adds `bytes` and `items` until the claim is dropped: keep it with the data it is for.
    pub fn claim(self: &Arc<Self>, bytes: usize, items: usize) -> Claim {
        let claim = Claim { figure: Arc::clone(self), bytes: signed(bytes), items: signed(items) };
        self.add(claim.bytes, claim.items);
        claim
    }
}

impl Holds for Figure {
    fn held(&self, parts: &mut Parts) {
        parts.claim(self.part.clone(), self.bytes.load(Ordering::Relaxed), Some(self.items.load(Ordering::Relaxed)));
    }
}

/// See [`Figure::claim`].
#[derive(Debug)]
pub struct Claim {
    figure: Arc<Figure>,
    bytes: i64,
    items: i64,
}

impl Claim {
    /// The bytes it claims now.
    pub fn bytes(&self) -> i64 {
        self.bytes
    }

    /// Claims `bytes` in place of what it claimed.
    pub fn set(&mut self, bytes: usize) {
        self.add(signed(bytes) - self.bytes);
    }

    /// Claims `bytes` less.
    pub fn less(&mut self, bytes: usize) {
        self.add(-signed(bytes));
    }

    fn add(&mut self, bytes: i64) {
        self.bytes += bytes;
        self.figure.add(bytes, 0);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.figure.add(-self.bytes, -self.items);
    }
}

/// What `work` returns, and how many more bytes this thread holds after it: what `work` built and
/// kept, where it runs on this thread alone and frees nothing from before. Zero in a process whose
/// allocations are not counted.
pub fn grown<T>(work: impl FnOnce() -> T) -> (T, i64) {
    let live = || thread().map_or(0, |totals| totals.sum().live_bytes());
    let before = live();
    let out = work();
    (out, live().wrapping_sub(before))
}

/// `work`'s value, and a claim of `part` on the bytes making it left allocated.
pub fn made<T>(part: impl Into<Cow<'static, str>>, work: impl FnOnce() -> T) -> (T, Claim) {
    let (made, bytes) = grown(work);
    (made, Figure::new(part).claim(usize::try_from(bytes).unwrap_or(0), 0))
}

/// A value built once and not changed after, and the bytes building it left allocated.
pub struct Built<T> {
    value: T,
    _claim: Claim,
}

impl<T> Built<T> {
    /// `build`'s value, which `part` holds, in as many things as `items` counts.
    pub fn new(part: impl Into<Cow<'static, str>>, items: impl FnOnce(&T) -> usize, build: impl FnOnce() -> T) -> Self {
        let (value, bytes) = grown(build);
        let _claim = Figure::new(part).claim(usize::try_from(bytes).unwrap_or(0), items(&value));
        Self { value, _claim }
    }
}

impl<T> Deref for Built<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

/// What a value holds on the heap; the value itself is counted by what holds it.
pub trait HeapBytes {
    fn heap_bytes(&self) -> usize;
}

/// What a vector of values that hold nothing themselves holds, for a field's `with`.
pub fn flat<T: Copy>(values: &Vec<T>) -> usize {
    values.capacity() * size_of::<T>()
}

macro_rules! nothing {
    ($($type:ty),* $(,)?) => {
        $(impl HeapBytes for $type {
            fn heap_bytes(&self) -> usize {
                0
            }
        })*
    };
}

nothing!((), bool, char, u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64);
nothing!(&'static str, Duration, Instant, SystemTime, AtomicU64, AtomicI64);

#[cfg(feature = "chrono")]
impl<Z: chrono::TimeZone> HeapBytes for chrono::DateTime<Z> {
    /// Every offset is held in place.
    fn heap_bytes(&self) -> usize {
        0
    }
}

impl HeapBytes for String {
    fn heap_bytes(&self) -> usize {
        self.capacity()
    }
}

impl HeapBytes for PathBuf {
    fn heap_bytes(&self) -> usize {
        self.capacity()
    }
}

impl HeapBytes for Box<str> {
    fn heap_bytes(&self) -> usize {
        self.len()
    }
}

/// The two counts before what an [`Arc`] points to.
const COUNTS: usize = 2 * size_of::<usize>();

fn shared(size: usize, align: usize) -> usize {
    let align = align.max(align_of::<usize>());
    (COUNTS.next_multiple_of(align) + size).next_multiple_of(align)
}

impl HeapBytes for Arc<str> {
    fn heap_bytes(&self) -> usize {
        shared(self.len(), 1)
    }
}

/// Counted whole: for the part that owns it, and for no other.
impl<T: HeapBytes> HeapBytes for Arc<T> {
    fn heap_bytes(&self) -> usize {
        shared(size_of::<T>(), align_of::<T>()) + T::heap_bytes(self)
    }
}

impl<T: HeapBytes> HeapBytes for Box<T> {
    fn heap_bytes(&self) -> usize {
        size_of::<T>() + T::heap_bytes(self)
    }
}

impl<T: HeapBytes> HeapBytes for Option<T> {
    fn heap_bytes(&self) -> usize {
        self.as_ref().map_or(0, HeapBytes::heap_bytes)
    }
}

impl<T: HeapBytes, E: HeapBytes> HeapBytes for Result<T, E> {
    fn heap_bytes(&self) -> usize {
        self.as_ref().map_or_else(HeapBytes::heap_bytes, HeapBytes::heap_bytes)
    }
}

impl<T: HeapBytes> HeapBytes for Reverse<T> {
    fn heap_bytes(&self) -> usize {
        self.0.heap_bytes()
    }
}

impl<A: HeapBytes, B: HeapBytes> HeapBytes for (A, B) {
    fn heap_bytes(&self) -> usize {
        self.0.heap_bytes() + self.1.heap_bytes()
    }
}

impl<A: HeapBytes, B: HeapBytes, C: HeapBytes> HeapBytes for (A, B, C) {
    fn heap_bytes(&self) -> usize {
        self.0.heap_bytes() + self.1.heap_bytes() + self.2.heap_bytes()
    }
}

/// What `items` hold, each itself not counted.
pub fn contents<'a, T: HeapBytes + 'a>(items: impl IntoIterator<Item = &'a T>) -> usize {
    items.into_iter().map(HeapBytes::heap_bytes).sum()
}

impl<T: HeapBytes, const N: usize> HeapBytes for [T; N] {
    fn heap_bytes(&self) -> usize {
        contents(self)
    }
}

impl<T: HeapBytes> HeapBytes for Vec<T> {
    fn heap_bytes(&self) -> usize {
        self.capacity() * size_of::<T>() + contents(self)
    }
}

impl<T: HeapBytes> HeapBytes for VecDeque<T> {
    fn heap_bytes(&self) -> usize {
        self.capacity() * size_of::<T>() + contents(self)
    }
}

impl<T: HeapBytes> HeapBytes for Box<[T]> {
    fn heap_bytes(&self) -> usize {
        size_of_val::<[T]>(self) + contents(self)
    }
}

/// What a hash table with room for `capacity` of `T` takes: a power of two of places, a byte for
/// each beside it, and a group of those bytes again.
pub fn table<T>(capacity: usize) -> usize {
    let group = if cfg!(target_arch = "x86_64") { 16 } else { 8 };
    let places = match capacity {
        0 => return 0,
        1..4 => 4,
        4..8 => 8,
        _ => (capacity * 8 / 7).next_power_of_two(),
    };
    (places * size_of::<T>()).next_multiple_of(group.max(align_of::<T>())) + places + group
}

impl<K: HeapBytes, V: HeapBytes, S> HeapBytes for HashMap<K, V, S> {
    fn heap_bytes(&self) -> usize {
        table::<(K, V)>(self.capacity()) + contents(self.keys()) + contents(self.values())
    }
}

impl<T: HeapBytes, S> HeapBytes for HashSet<T, S> {
    fn heap_bytes(&self) -> usize {
        table::<T>(self.capacity()) + contents(self)
    }
}

/// The most entries in one node of the standard library's trees.
const NODE: usize = 11;

/// The fields of the standard library's leaf node, for its size.
struct Leaf<K, V> {
    _parent: usize,
    _keys: [K; NODE],
    _values: [V; NODE],
    _place: (u16, u16),
}

/// What the nodes of a tree of `len` entries take. The standard library does not say how many
/// there are: one up to [`NODE`] entries, and past that as many as entries added in no order leave
/// on average, each some 7.6 full. A large tree keeps its own count: see [`Tree`].
pub fn nodes<K, V>(len: usize) -> usize {
    let leaf = size_of::<Leaf<K, V>>();
    if len <= NODE {
        return if len == 0 { 0 } else { leaf };
    }
    let every = (len * 10 / 76).max(3);
    // A node above has as many below it as entries, and one more.
    let above = every.div_ceil(9);
    every * leaf + above * (NODE + 1) * size_of::<usize>()
}

impl<K: HeapBytes, V: HeapBytes> HeapBytes for BTreeMap<K, V> {
    fn heap_bytes(&self) -> usize {
        nodes::<K, V>(self.len()) + contents(self.keys()) + contents(self.values())
    }
}

impl<T: HeapBytes> HeapBytes for BTreeSet<T> {
    fn heap_bytes(&self) -> usize {
        nodes::<T, ()>(self.len()) + contents(self)
    }
}

/// A map or set that keeps what it holds as it changes, its nodes and spare capacity counted by the
/// allocator as they come and go.
#[derive(Debug)]
pub struct Counted<C> {
    entries: C,
    bytes: i64,
}

/// See [`Counted`].
pub type Tree<K, V> = Counted<BTreeMap<K, V>>;
pub type TreeSet<T> = Counted<BTreeSet<T>>;
pub type Table<K, V> = Counted<HashMap<K, V>>;

impl<C: Default> Default for Counted<C> {
    fn default() -> Self {
        Self { entries: C::default(), bytes: 0 }
    }
}

impl<C> Deref for Counted<C> {
    type Target = C;

    fn deref(&self) -> &C {
        &self.entries
    }
}

macro_rules! counted_map {
    ($map:ident, $($bound:tt)*) => {
        impl<K: $($bound)* + HeapBytes, V: HeapBytes> Counted<$map<K, V>> {
            pub fn insert(&mut self, key: K, value: V) -> Option<V> {
                let (key_bytes, value_bytes) = (signed(key.heap_bytes()), signed(value.heap_bytes()));
                let (before, grown) = grown(|| self.entries.insert(key, value));
                self.bytes += value_bytes;
                match &before {
                    // The key held stays, and the one given is dropped.
                    Some(before) => self.bytes -= signed(before.heap_bytes()),
                    None => self.bytes += grown + key_bytes,
                }
                before
            }

            pub fn remove<Q: $($bound)* + ?Sized>(&mut self, key: &Q) -> Option<V>
            where
                K: Borrow<Q>,
            {
                let (removed, grown) = grown(|| self.entries.remove_entry(key));
                self.bytes += grown;
                let (key, value) = removed?;
                self.bytes -= signed(key.heap_bytes() + value.heap_bytes());
                Some(value)
            }

            /// Changes the value at `key`, where there is one.
            pub fn change<Q: $($bound)* + ?Sized, T>(&mut self, key: &Q, change: impl FnOnce(&mut V) -> T) -> Option<T>
            where
                K: Borrow<Q>,
            {
                let value = self.entries.get_mut(key)?;
                let before = signed(value.heap_bytes());
                let out = change(value);
                self.bytes += signed(value.heap_bytes()) - before;
                Some(out)
            }

            /// Changes the value at `key`, a new one where there is none.
            pub fn change_or_new<T>(&mut self, key: K, change: impl FnOnce(&mut V) -> T) -> T
            where
                V: Default,
            {
                if !self.entries.contains_key(&key) {
                    let mut value = V::default();
                    let out = change(&mut value);
                    self.insert(key, value);
                    return out;
                }
                self.change(&key, change).expect("held")
            }
        }
    };
}

counted_map!(BTreeMap, Ord);
counted_map!(HashMap, Eq + Hash);

impl<K: Ord + HeapBytes, V: HeapBytes> Tree<K, V> {
    /// Takes in many at once, into fuller nodes than one at a time would leave.
    pub fn load(&mut self, mut entries: Vec<(K, V)>) {
        let given = signed(contents(&entries));
        self.bytes += given + grown(|| self.entries.append(&mut entries.drain(..).collect())).1;
    }
}

impl<T: Ord + HeapBytes> TreeSet<T> {
    pub fn insert(&mut self, value: T) -> bool {
        let bytes = signed(value.heap_bytes());
        let (new, grown) = grown(|| self.entries.insert(value));
        if new {
            self.bytes += grown + bytes;
        }
        new
    }

    /// Takes in many at once, into fuller nodes than one at a time would leave.
    pub fn load(&mut self, mut values: Vec<T>) {
        let given = signed(contents(&values));
        self.bytes += given + grown(|| self.entries.append(&mut values.drain(..).collect())).1;
    }

    pub fn remove<Q: Ord + ?Sized>(&mut self, value: &Q) -> bool
    where
        T: Borrow<Q>,
    {
        let (taken, grown) = grown(|| self.entries.take(value));
        self.bytes += grown - signed(taken.heap_bytes());
        taken.is_some()
    }
}

impl<C> HeapBytes for Counted<C> {
    fn heap_bytes(&self) -> usize {
        usize::try_from(self.bytes).unwrap_or(0)
    }
}

#[cfg(feature = "serde_json")]
impl HeapBytes for serde_json::Value {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::String(text) => text.heap_bytes(),
            Self::Array(values) => values.heap_bytes(),
            Self::Object(fields) => fields.heap_bytes(),
            Self::Null | Self::Bool(_) | Self::Number(_) => 0,
        }
    }
}

/// A tree, as `serde_json` is built without `preserve_order`.
#[cfg(feature = "serde_json")]
impl HeapBytes for serde_json::Map<String, serde_json::Value> {
    fn heap_bytes(&self) -> usize {
        nodes::<String, serde_json::Value>(self.len()) + contents(self.keys()) + contents(self.values())
    }
}
