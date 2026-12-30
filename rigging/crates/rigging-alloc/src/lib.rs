//! The system allocator, counting what each thread allocates and frees.
//!
//! ```
//! #[global_allocator]
//! static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;
//!
//! let (held, made) = rigging_alloc::counted(|| vec![0_u8; 4096]);
//! assert_eq!((made.allocations, made.allocated_bytes), (1, 4096));
//! # drop(held);
//! ```
//!
//! A thread takes a [`Slot`] of a fixed table at its first allocation and is the only writer of
//! it, so counting is a load, an add and a store of its own cache line: no lock, no atomic
//! read-modify-write, and nothing here allocates. A slot is never reset. A thread that takes one
//! over from a thread that ended counts on from what it finds, so the process's totals are the sum
//! of the slots, whichever threads have come and gone.
//!
//! Each slot counts in two halves, and [`set_inside`] picks the one its thread counts in: work
//! somebody accounts for (a tracing layer, inside a span) and all the rest. Both are counted as
//! they happen, so neither is a remainder.
//!
//! A thread also keeps what it holds of what it allocated since a [`Stretch`] of its work began, and
//! the most that came to.
//!
//! [`sampling`] records which code allocates, when asked to. [`held`] is what each part of the
//! process holds of what is not freed.
//!
//! Sizes are those asked for, not what the system rounds them up to. A resize counts as a new
//! block and the old one freed. An allocation that fails counts nothing.

pub mod held;
pub mod sampling;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ops::{Add, AddAssign},
    ptr,
    sync::atomic::{AtomicI64, AtomicU64, Ordering},
};

/// Threads that can count in a slot of their own at once. Any more share [`SHARED`].
const SLOTS: usize = 1024;

/// What was allocated and freed, cumulative since the process started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub allocations: u64,
    pub allocated_bytes: u64,
    pub frees: u64,
    pub freed_bytes: u64,
}

impl Counts {
    /// What was counted after `earlier`.
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            allocations: self.allocations.saturating_sub(earlier.allocations),
            allocated_bytes: self.allocated_bytes.saturating_sub(earlier.allocated_bytes),
            frees: self.frees.saturating_sub(earlier.frees),
            freed_bytes: self.freed_bytes.saturating_sub(earlier.freed_bytes),
        }
    }

    /// Bytes allocated and not freed. A thread may free what another allocated, so this means
    /// something for the process, and for one thread only while it keeps to its own.
    pub fn live_bytes(&self) -> i64 {
        self.allocated_bytes.wrapping_sub(self.freed_bytes) as i64
    }

    /// Allocations not freed; see [`Self::live_bytes`].
    pub fn live_allocations(&self) -> i64 {
        self.allocations.wrapping_sub(self.frees) as i64
    }
}

impl AddAssign for Counts {
    fn add_assign(&mut self, other: Self) {
        self.allocations += other.allocations;
        self.allocated_bytes += other.allocated_bytes;
        self.frees += other.frees;
        self.freed_bytes += other.freed_bytes;
    }
}

impl Add for Counts {
    type Output = Self;

    fn add(mut self, other: Self) -> Self {
        self += other;
        self
    }
}

/// [`Counts`] by the half they were counted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// While [`set_inside`] was on for the thread.
    pub inside: Counts,
    pub outside: Counts,
}

impl Totals {
    pub fn sum(&self) -> Counts {
        self.inside + self.outside
    }
}

struct Counters {
    allocations: AtomicU64,
    allocated_bytes: AtomicU64,
    frees: AtomicU64,
    freed_bytes: AtomicU64,
    /// What allocated less freed bytes comes to when nothing of the thread's [`Stretch`] is held.
    /// It wraps, as they may.
    floor: AtomicU64,
    /// The most bytes held at once: inside, in the stretch the thread is in; outside, in any.
    most_held: AtomicU64,
}

impl Counters {
    const fn new() -> Self {
        Self {
            allocations: AtomicU64::new(0),
            allocated_bytes: AtomicU64::new(0),
            frees: AtomicU64::new(0),
            freed_bytes: AtomicU64::new(0),
            floor: AtomicU64::new(0),
            most_held: AtomicU64::new(0),
        }
    }

    /// Allocated less freed bytes.
    #[inline(always)]
    fn net(&self) -> u64 {
        self.allocated_bytes.load(Ordering::Relaxed).wrapping_sub(self.freed_bytes.load(Ordering::Relaxed))
    }

    /// What the thread holds of its stretch; negative once it has freed more than that.
    #[inline(always)]
    fn held(&self) -> i64 {
        self.net().wrapping_sub(self.floor.load(Ordering::Relaxed)) as i64
    }

    /// Starts a stretch that holds `held` bytes.
    fn hold(&self, held: u64) {
        self.floor.store(self.net().wrapping_sub(held), Ordering::Relaxed);
    }

    fn read(&self) -> Counts {
        Counts {
            allocations: self.allocations.load(Ordering::Relaxed),
            allocated_bytes: self.allocated_bytes.load(Ordering::Relaxed),
            frees: self.frees.load(Ordering::Relaxed),
            freed_bytes: self.freed_bytes.load(Ordering::Relaxed),
        }
    }
}

/// One thread's counters, on cache lines no other thread writes.
#[repr(align(64))]
struct Slot {
    inside: Counters,
    outside: Counters,
}

static TABLE: [Slot; SLOTS] = [const { Slot { inside: Counters::new(), outside: Counters::new() } }; SLOTS];
/// A bit for each slot a live thread holds.
static HELD: [AtomicU64; SLOTS / 64] = [const { AtomicU64::new(0) }; SLOTS / 64];
/// Where threads count that have no slot: those past [`SLOTS`], and one ending, once its slot is
/// given up.
static SHARED: Counters = Counters::new();

/// Only the thread whose counters these are writes them, so no increment can be lost between the
/// load and the store.
#[inline(always)]
fn add(calls: &AtomicU64, sizes: &AtomicU64, bytes: usize) {
    calls.store(calls.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    sizes.store(sizes.load(Ordering::Relaxed) + bytes as u64, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Holding {
    /// It has allocated nothing yet.
    Nothing,
    Slot(usize),
    Shared,
}

/// Constant and without a destructor, so the first use of it registers and allocates nothing.
struct Local {
    /// The half this thread counts in; null while it holds no slot.
    counters: Cell<*const Counters>,
    holding: Cell<Holding>,
    /// Until this thread's next sample, while a recording is made.
    countdown: Cell<sampling::Countdown>,
}

thread_local! {
    static LOCAL: Local = const {
        Local { counters: Cell::new(ptr::null()), holding: Cell::new(Holding::Nothing), countdown: Cell::new(sampling::Countdown::NONE) }
    };
}

impl Local {
    #[inline(always)]
    fn allocated(&self, bytes: usize) {
        // SAFETY: the pointer is null or to one half of a slot of `TABLE`, which is static.
        match unsafe { self.counters.get().as_ref() } {
            Some(counters) => {
                add(&counters.allocations, &counters.allocated_bytes, bytes);
                let held = counters.held();
                if held > counters.most_held.load(Ordering::Relaxed) as i64 {
                    counters.most_held.store(held as u64, Ordering::Relaxed);
                }
            }
            None => self.count_without_slot(|counters| (&counters.allocations, &counters.allocated_bytes), bytes),
        }
    }

    #[inline(always)]
    fn freed(&self, bytes: usize) {
        // SAFETY: as in `allocated`.
        match unsafe { self.counters.get().as_ref() } {
            Some(counters) => {
                add(&counters.frees, &counters.freed_bytes, bytes);
                if counters.held() < 0 {
                    counters.hold(0);
                }
            }
            None => self.count_without_slot(|counters| (&counters.frees, &counters.freed_bytes), bytes),
        }
    }

    /// The first call of a thread, or any of one that shares. It raises no [`Counters::most_held`]
    /// itself.
    #[cold]
    #[inline(never)]
    fn count_without_slot(&self, field: impl Fn(&Counters) -> (&AtomicU64, &AtomicU64), bytes: usize) {
        if self.holding.get() == Holding::Nothing {
            self.take_slot();
        }
        // SAFETY: as in `allocated`.
        let counters = unsafe { self.counters.get().as_ref() }.unwrap_or(&SHARED);
        let (calls, sizes) = field(counters);
        calls.fetch_add(1, Ordering::Relaxed);
        sizes.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    fn slot(&self) -> Option<usize> {
        match self.holding.get() {
            Holding::Slot(slot) => Some(slot),
            Holding::Nothing | Holding::Shared => None,
        }
    }

    fn take_slot(&self) {
        let taken = HELD.iter().enumerate().find_map(|(word, held)| {
            let mut bits = held.load(Ordering::Relaxed);
            while bits != u64::MAX {
                let bit = bits.trailing_ones() as usize;
                // Acquires what the slot's last holder counted before it gave the slot up.
                match held.compare_exchange_weak(bits, bits | 1 << bit, Ordering::Acquire, Ordering::Relaxed) {
                    Ok(_) => return Some(word * 64 + bit),
                    Err(now) => bits = now,
                }
            }
            None
        });
        match taken {
            Some(slot) => {
                self.holding.set(Holding::Slot(slot));
                self.counters.set(&raw const TABLE[slot].outside);
                TABLE[slot].outside.hold(0);
                exit::give_up_at_exit(slot);
            }
            None => self.holding.set(Holding::Shared),
        }
    }
}

/// Gives a thread's slot up as the thread ends. A thread-local with a destructor would do it too,
/// but registering one may allocate, and this runs inside an allocation. A `pthread` key does not:
/// glibc holds the values of a process's first 32 keys in the thread itself, and this key is made
/// at the process's first allocation, before `main`.
#[cfg(unix)]
mod exit {
    use std::{
        ffi::c_void,
        ptr,
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::{HELD, Holding, LOCAL, TABLE};

    /// The key plus one; zero until it is made.
    static KEY: AtomicU64 = AtomicU64::new(0);

    pub(super) fn give_up_at_exit(slot: usize) {
        if let Some(key) = key() {
            // SAFETY: `key` was made by `pthread_key_create` and is never deleted. The value is a
            // number carried as a pointer, never null and never read through.
            unsafe { libc::pthread_setspecific(key, ptr::without_provenance(slot + 1)) };
        }
    }

    /// Without a key, a slot stays with a thread that ended: its counts still stand, and only a
    /// later thread goes without.
    fn key() -> Option<libc::pthread_key_t> {
        let made = KEY.load(Ordering::Acquire);
        if made != 0 {
            return Some((made - 1) as libc::pthread_key_t);
        }
        let mut key = 0;
        // SAFETY: `key` is a valid place to write, and `ended` has the signature a destructor needs.
        if unsafe { libc::pthread_key_create(&mut key, Some(ended)) } != 0 {
            return None;
        }
        match KEY.compare_exchange(0, key as u64 + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Some(key),
            Err(other) => {
                // SAFETY: this thread made `key` just now and no other has seen it.
                unsafe { libc::pthread_key_delete(key) };
                Some((other - 1) as libc::pthread_key_t)
            }
        }
    }

    /// What the thread allocates and frees from here on, in other keys' destructors, is shared.
    extern "C" fn ended(slot: *mut c_void) {
        let slot = slot.addr() - 1;
        LOCAL.with(|local| {
            local.counters.set(ptr::null());
            local.holding.set(Holding::Shared);
        });
        TABLE[slot].inside.most_held.store(0, Ordering::Relaxed);
        HELD[slot / 64].fetch_and(!(1 << (slot % 64)), Ordering::Release);
    }
}

/// Elsewhere a slot stays with the thread that took it, so the process's first [`SLOTS`] threads
/// count in slots and later ones share.
#[cfg(not(unix))]
mod exit {
    pub(super) fn give_up_at_exit(_slot: usize) {}
}

/// What this thread has counted in its slot, with what earlier threads left there: compare two
/// readings with [`Counts::since`]. None for a thread without a slot, and unless
/// [`CountingAllocator`] is the global allocator the counts stay at zero.
pub fn thread() -> Option<Totals> {
    LOCAL.with(|local| {
        if local.holding.get() == Holding::Nothing {
            local.take_slot();
        }
        let Holding::Slot(slot) = local.holding.get() else { return None };
        Some(Totals { inside: TABLE[slot].inside.read(), outside: TABLE[slot].outside.read() })
    })
}

/// What `work` returns, and what it allocated and freed on this thread.
///
/// # Panics
///
/// In a program that does not allocate through [`CountingAllocator`], or on a thread without a slot.
pub fn counted<T>(work: impl FnOnce() -> T) -> (T, Counts) {
    let count = || thread().expect("this thread has counters of its own").sum();
    let start = count();
    drop(std::hint::black_box(Box::new(0_u8)));
    let before = count();
    assert_ne!(before, start, "the program's allocator is CountingAllocator");
    let out = work();
    (out, count().since(&before))
}

/// How often `work` allocated on this thread; panics as [`counted`] does.
pub fn allocations(work: impl FnOnce()) -> u64 {
    counted(work).1.allocations
}

/// Picks the half this thread counts in from here on: see [`Totals`]. A thread without a slot
/// always counts outside.
pub fn set_inside(inside: bool) {
    start_stretch(inside, 0);
}

/// What a thread held over a stretch of its work, of what it allocated in that stretch: a block
/// counts until this thread frees it, and freeing what was allocated before or by another thread
/// takes nothing below zero. A block being resized counts at both sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stretch {
    /// Bytes held at its end.
    pub held: u64,
    /// The most bytes held at once.
    pub most_held: u64,
}

/// Ends the stretch this thread was in and starts one that holds `held` bytes already, counted
/// inside or outside as [`set_inside`] has it. `most_held` of a stretch outside is that of every
/// one so far in this thread's slot. Without a slot a thread's stretches are not measured.
pub fn start_stretch(inside: bool, held: u64) -> Stretch {
    LOCAL.with(|local| {
        if local.holding.get() == Holding::Nothing {
            local.take_slot();
        }
        let Holding::Slot(slot) = local.holding.get() else { return Stretch::default() };
        let slot = &TABLE[slot];
        // SAFETY: with a slot, the pointer is to one of its halves, which are static.
        let counters = unsafe { &*local.counters.get() };
        let ended = Stretch { held: counters.held() as u64, most_held: counters.most_held.load(Ordering::Relaxed) };
        slot.inside.most_held.store(if inside { held } else { 0 }, Ordering::Relaxed);
        let counters = if inside { &slot.inside } else { &slot.outside };
        counters.hold(held);
        local.counters.set(counters);
        ended
    })
}

/// The most bytes one thread held at once, by the half it counted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MostHeld {
    /// In the stretches threads are in now.
    pub inside: u64,
    /// In any stretch so far.
    pub outside: u64,
}

pub fn most_held() -> MostHeld {
    TABLE.iter().fold(MostHeld::default(), |most, slot| MostHeld {
        inside: most.inside.max(slot.inside.most_held.load(Ordering::Relaxed)),
        outside: most.outside.max(slot.outside.most_held.load(Ordering::Relaxed)),
    })
}

/// What every thread so far has counted, ended ones included.
pub fn process() -> Totals {
    TABLE.iter().fold(Totals { inside: Counts::default(), outside: SHARED.read() }, |mut totals, slot| {
        totals.inside += slot.inside.read();
        totals.outside += slot.outside.read();
        totals
    })
}

/// The system allocator, counting: see the crate's documentation.
pub struct CountingAllocator;

#[inline(always)]
fn allocated(block: *mut u8, bytes: usize) {
    if !block.is_null() {
        LOCAL.with(|local| local.allocated(bytes));
        if sampling::on() {
            record_allocated(block, bytes);
        }
    }
}

// Calls of their own, by value, so that an allocation keeps nothing for them on its stack while no
// recording is made.

#[cold]
#[inline(never)]
fn record_allocated(block: *mut u8, bytes: usize) {
    LOCAL.with(|local| sampling::allocated(local.slot(), &local.countdown, block, bytes));
}

/// Before `block` goes back to the system, which may give it to another thread at once.
#[cold]
#[inline(never)]
fn record_freeing(block: *mut u8) {
    LOCAL.with(|local| sampling::freeing(local.slot(), block));
}

/// `CountingAllocator::dealloc` while a recording is made. The whole of it, so that the other
/// keeps nothing for a call in the middle.
#[cold]
#[inline(never)]
unsafe fn recorded_dealloc(block: *mut u8, layout: Layout) {
    record_freeing(block);
    // SAFETY: the caller's obligations are `System`'s.
    unsafe { System.dealloc(block, layout) };
    freed(layout.size());
}

#[inline(always)]
fn freed(bytes: usize) {
    LOCAL.with(|local| local.freed(bytes));
}

// Never inlined, so that each is one call into this crate however the program is optimized: a
// program built for size would otherwise make a call of every step in here.
//
// SAFETY: every call goes to `System` as it came, and counting neither allocates nor unwinds.
unsafe impl GlobalAlloc for CountingAllocator {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's obligations are `System`'s.
        let block = unsafe { System.alloc(layout) };
        allocated(block, layout.size());
        block
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let block = unsafe { System.alloc_zeroed(layout) };
        allocated(block, layout.size());
        block
    }

    #[inline(never)]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if sampling::on() {
            // SAFETY: as in `alloc`.
            return unsafe { recorded_dealloc(block, layout) };
        }
        // SAFETY: as in `alloc`.
        unsafe { System.dealloc(block, layout) };
        freed(layout.size());
    }

    #[inline(never)]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // A recording loses sight of a block whose resize fails.
        if sampling::on() {
            record_freeing(block);
        }
        // SAFETY: as in `alloc`.
        let resized = unsafe { System.realloc(block, layout, size) };
        if !resized.is_null() {
            allocated(resized, size);
            freed(layout.size());
        }
        resized
    }
}

/// [`CountingAllocator`], also keeping the most bytes the process held at once since
/// [`reset_peak`]. For tests: every thread writes the same two counters.
pub struct PeakAllocator;

static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

/// Starts [`peak_bytes`] over from what is held now.
pub fn reset_peak() {
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
}

pub fn peak_bytes() -> i64 {
    PEAK.load(Ordering::Relaxed)
}

fn grew(block: *mut u8, bytes: usize) {
    if !block.is_null() {
        let bytes = bytes as i64;
        PEAK.fetch_max(LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes, Ordering::Relaxed);
    }
}

// SAFETY: every call goes to `CountingAllocator` as it came, and what it returns is returned.
unsafe impl GlobalAlloc for PeakAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's obligations are `CountingAllocator`'s.
        let block = unsafe { CountingAllocator.alloc(layout) };
        grew(block, layout.size());
        block
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let block = unsafe { CountingAllocator.alloc_zeroed(layout) };
        grew(block, layout.size());
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        // SAFETY: as in `alloc`.
        unsafe { CountingAllocator.dealloc(block, layout) };
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let resized = unsafe { CountingAllocator.realloc(block, layout, size) };
        // Both blocks at once, as when it moves.
        grew(resized, size);
        if !resized.is_null() {
            LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        }
        resized
    }
}
