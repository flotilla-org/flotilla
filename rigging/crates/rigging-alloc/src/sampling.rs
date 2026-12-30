//! Which code allocates: stacks sampled between [`start`] and [`stop`].
//!
//! Off, an allocation costs one more load of a pointer no thread writes. On, each thread draws a
//! random number of bytes, about [`start`]'s `every`, and takes the stack of the allocation that
//! passes it. A block of `size` bytes is then sampled with probability `1 - exp(-size / every)`,
//! and counts for the inverse of that, so the totals estimate everything allocated.
//!
//! A sampled block is remembered until it is freed. What is not freed when the recording stops is
//! still held. Blocks from before the recording are not in it.
//!
//! The tables are made by [`start`] and their size does not change: taking a sample neither locks
//! nor allocates.

use std::{
    hint, ptr,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence},
    },
    thread,
};

use super::{
    SLOTS,
    held::{Claim, Figure},
};

/// Frames kept of one stack, innermost first; outer ones past it are lost.
const DEPTH: usize = 256;
const STACKS: usize = 1 << 16;
const FRAMES: usize = 1 << 22;
const BLOCKS: usize = 1 << 20;
/// How full the tables of stacks and of blocks may get, so that a search soon meets a free place.
const fn room(places: usize) -> usize {
    places / 4 * 3
}
/// Parts of an allocation that estimates are kept in, so that adding many does not drift.
const PARTS: f64 = 256.0;

/// Blocks and their bytes, estimated from samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub blocks: u64,
    pub bytes: u64,
}

/// What was allocated from one stack.
#[derive(Clone, Debug)]
pub struct Stack {
    /// An address in each call on it, innermost first. Empty for allocations whose stack there was
    /// no room for.
    pub calls: Vec<usize>,
    pub allocated: Estimate,
    /// Of `allocated`, what was not freed when the recording stopped.
    pub held: Estimate,
}

/// What [`stop`] returns.
#[derive(Clone, Debug)]
pub struct Recorded {
    /// Mean bytes between a thread's samples.
    pub every: u64,
    pub stacks: Vec<Stack>,
    /// Samples there was no room to follow to their end: counted as allocated, never as held.
    pub not_followed: u64,
}

/// Integer atomics, which are valid when all their bytes are zero.
trait Zero {}
impl Zero for AtomicUsize {}
impl Zero for StackEntry {}
impl Zero for BlockEntry {}

/// A table of zeroes. A large one comes from the system as untouched pages, so a place costs
/// memory once it is used.
fn zeroed<T: Zero>(places: usize) -> Box<[T]> {
    // SAFETY: `Zero` is only for types valid as zeroes.
    unsafe { Box::new_zeroed_slice(places).assume_init() }
}

#[derive(Default)]
struct Tally {
    parts: AtomicU64,
    bytes: AtomicU64,
}

impl Tally {
    fn add(&self, size: usize, every: u64) {
        let weight = weight(size, every);
        self.parts.fetch_add((weight * PARTS) as u64, Ordering::Relaxed);
        self.bytes.fetch_add((weight * size as f64) as u64, Ordering::Relaxed);
    }

    fn read(&self) -> (u64, u64) {
        (self.parts.load(Ordering::Relaxed), self.bytes.load(Ordering::Relaxed))
    }
}

/// How many allocations of `size` one sampled stands for.
fn weight(size: usize, every: u64) -> f64 {
    if every <= 1 {
        return 1.0;
    }
    1.0 / -(-(size as f64) / every as f64).exp_m1()
}

struct StackEntry {
    /// Zero while the place is free.
    hash: AtomicU64,
    /// Where its frames start in [`Recording::frames`], and how many there are.
    at: AtomicUsize,
    depth: AtomicUsize,
    allocated: Tally,
    freed: Tally,
}

const FREE: usize = 0;
/// A block was here and was freed: a search goes past it, and a new block may take the place.
const LEFT: usize = 1;

struct BlockEntry {
    address: AtomicUsize,
    size: AtomicUsize,
    stack: AtomicUsize,
}

struct Recording {
    every: u64,
    /// Tells a thread that its countdown is from an earlier recording.
    generation: u32,
    stacks: Box<[StackEntry]>,
    stacks_used: AtomicUsize,
    frames: Box<[AtomicUsize]>,
    frames_used: AtomicUsize,
    blocks: Box<[BlockEntry]>,
    blocks_used: AtomicUsize,
    /// Samples whose stack there was no room for.
    unplaced: Tally,
    not_followed: AtomicU64,
    /// Its own tables, which the process holds as it does the rest.
    _held: Claim,
}

/// The part a recording's own tables are, while one is made.
pub const PART: &str = "allocation recording";

/// The recording being made; null while there is none.
static RECORDING: AtomicPtr<Recording> = AtomicPtr::new(ptr::null_mut());
/// Held to start and to stop, never by an allocation.
static CONTROL: Mutex<u32> = Mutex::new(0);

/// Whether the holder of each slot is using [`RECORDING`], on a cache line of its own.
#[repr(align(64))]
struct Using(AtomicBool);
static USING: [Using; SLOTS] = [const { Using(AtomicBool::new(false)) }; SLOTS];
/// How many threads without a slot are.
static USING_SHARED: AtomicU32 = AtomicU32::new(0);

/// A thread's countdown to its next sample.
#[derive(Clone, Copy)]
pub(super) struct Countdown {
    generation: u32,
    bytes: i64,
    random: u64,
}

impl Countdown {
    pub(super) const NONE: Self = Self { generation: 0, bytes: 0, random: 0 };

    /// Whether an allocation of `size` is sampled.
    fn passes(&mut self, size: usize, recording: &Recording, thread: usize) -> bool {
        if self.generation != recording.generation {
            let random = mixed(thread as u64 ^ u64::from(recording.generation) << 48) | 1;
            *self = Self { generation: recording.generation, bytes: 0, random };
            self.bytes = self.draw(recording.every);
        }
        self.bytes -= size as i64;
        if self.bytes > 0 {
            return false;
        }
        self.bytes = self.draw(recording.every);
        true
    }

    /// Exponentially distributed, so that whether a byte is sampled does not depend on what was
    /// allocated before it.
    fn draw(&mut self, every: u64) -> i64 {
        if every <= 1 {
            return 0;
        }
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let fraction = ((self.random >> 11) + 1) as f64 / (1_u64 << 53) as f64;
        (-fraction.ln() * every as f64) as i64 + 1
    }
}

fn mixed(value: u64) -> u64 {
    let value = (value ^ value >> 32).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    value ^ value >> 29
}

#[inline]
pub(super) fn on() -> bool {
    !RECORDING.load(Ordering::Relaxed).is_null()
}

/// Runs `work` on the recording, if there still is one, which [`stop`] waits for.
fn with(slot: Option<usize>, work: impl FnOnce(&Recording)) {
    match slot {
        Some(slot) => USING[slot].0.store(true, Ordering::Relaxed),
        None => {
            USING_SHARED.fetch_add(1, Ordering::Relaxed);
        }
    }
    // With the one in `stop`: either this thread sees that the recording is gone, or `stop` sees
    // that this thread uses it.
    fence(Ordering::SeqCst);
    // SAFETY: a recording that is not null is freed only after `stop` sees no thread using it.
    if let Some(recording) = unsafe { RECORDING.load(Ordering::Acquire).as_ref() } {
        work(recording);
    }
    match slot {
        Some(slot) => USING[slot].0.store(false, Ordering::Release),
        None => {
            USING_SHARED.fetch_sub(1, Ordering::Release);
        }
    }
}

pub(super) fn allocated(slot: Option<usize>, countdown: &std::cell::Cell<Countdown>, block: *mut u8, size: usize) {
    with(slot, |recording| {
        let mut left = countdown.get();
        let passes = left.passes(size, recording, ptr::from_ref(countdown).addr());
        countdown.set(left);
        if passes {
            recording.sample(block.addr(), size);
        }
    });
}

/// Before `block` is given back: once it is, another thread may have it.
pub(super) fn freeing(slot: Option<usize>, block: *mut u8) {
    with(slot, |recording| recording.free(block.addr()));
}

impl Recording {
    fn sample(&self, block: usize, size: usize) {
        let mut calls = [0; DEPTH];
        let depth = unwind::calls(&mut calls);
        let Some(stack) = self.stack(&calls[..depth]) else {
            self.unplaced.add(size, self.every);
            self.not_followed.fetch_add(1, Ordering::Relaxed);
            return;
        };
        self.stacks[stack].allocated.add(size, self.every);
        if !self.follow(block, size, stack) {
            self.stacks[stack].freed.add(size, self.every);
            self.not_followed.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The place of a stack with these calls, taken if it is a new one.
    fn stack(&self, calls: &[usize]) -> Option<usize> {
        // Two stacks with one hash would count as one: at 64 bits, none do.
        let hash = calls.iter().fold(calls.len() as u64, |hash, call| mixed(hash.rotate_left(5) ^ *call as u64)).max(1);
        let mut place = hash as usize % STACKS;
        loop {
            let entry = &self.stacks[place];
            match entry.hash.load(Ordering::Relaxed) {
                0 if self.stacks_used.load(Ordering::Relaxed) >= room(STACKS) => return None,
                0 => match entry.hash.compare_exchange(0, hash, Ordering::Relaxed, Ordering::Relaxed) {
                    Ok(_) => {
                        self.stacks_used.fetch_add(1, Ordering::Relaxed);
                        self.write_calls(entry, calls);
                        return Some(place);
                    }
                    Err(taken) if taken == hash => return Some(place),
                    Err(_) => {}
                },
                known if known == hash => return Some(place),
                _ => {}
            }
            place = (place + 1) % STACKS;
        }
    }

    /// Without room for them all, the stack keeps none and is still counted.
    fn write_calls(&self, entry: &StackEntry, calls: &[usize]) {
        let at = self.frames_used.fetch_add(calls.len(), Ordering::Relaxed);
        let Some(places) = self.frames.get(at..at + calls.len()) else { return };
        places.iter().zip(calls).for_each(|(place, call)| place.store(*call, Ordering::Relaxed));
        entry.at.store(at, Ordering::Relaxed);
        entry.depth.store(calls.len(), Ordering::Relaxed);
    }

    fn places(&self, block: usize) -> impl Iterator<Item = &BlockEntry> {
        let first = mixed(block as u64) as usize;
        (0..BLOCKS).map(move |step| &self.blocks[(first + step) % BLOCKS])
    }

    fn follow(&self, block: usize, size: usize, stack: usize) -> bool {
        for entry in self.places(block) {
            let there = entry.address.load(Ordering::Relaxed);
            if there > LEFT || there == FREE && self.blocks_used.load(Ordering::Relaxed) >= room(BLOCKS) {
                if there == FREE {
                    return false;
                }
                continue;
            }
            if entry.address.compare_exchange(there, block, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
                if there == FREE {
                    self.blocks_used.fetch_add(1, Ordering::Relaxed);
                }
                // Read only by whoever frees the block, which has it from this thread.
                entry.size.store(size, Ordering::Relaxed);
                entry.stack.store(stack, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    fn free(&self, block: usize) {
        for entry in self.places(block) {
            match entry.address.load(Ordering::Relaxed) {
                FREE => return,
                there if there == block => {
                    self.stacks[entry.stack.load(Ordering::Relaxed)].freed.add(entry.size.load(Ordering::Relaxed), self.every);
                    entry.address.store(LEFT, Ordering::Relaxed);
                    return;
                }
                _ => {}
            }
        }
    }

    fn read(&self) -> Recorded {
        let stack = |calls: Vec<usize>, allocated: (u64, u64), freed: (u64, u64)| {
            let estimate = |parts: u64, bytes| Estimate { blocks: (parts as f64 / PARTS).round() as u64, bytes };
            Stack {
                calls,
                allocated: estimate(allocated.0, allocated.1),
                held: estimate(allocated.0.saturating_sub(freed.0), allocated.1.saturating_sub(freed.1)),
            }
        };
        let taken = self.stacks.iter().filter(|entry| entry.hash.load(Ordering::Relaxed) != 0);
        let mut stacks: Vec<_> = taken
            .map(|entry| {
                let at = entry.at.load(Ordering::Relaxed);
                let calls = &self.frames[at..at + entry.depth.load(Ordering::Relaxed)];
                let calls = calls.iter().map(|call| call.load(Ordering::Relaxed)).collect();
                stack(calls, entry.allocated.read(), entry.freed.read())
            })
            .collect();
        let unplaced = self.unplaced.read();
        if unplaced.1 > 0 {
            stacks.push(stack(Vec::new(), unplaced, unplaced));
        }
        Recorded { every: self.every, stacks, not_followed: self.not_followed.load(Ordering::Relaxed) }
    }
}

/// Starts a recording that samples each thread about once in `every` bytes; false if one is
/// already being made. Every allocation is sampled when `every` is 1.
pub fn start(every: u64) -> bool {
    let mut generation = CONTROL.lock().unwrap_or_else(PoisonError::into_inner);
    if on() {
        return false;
    }
    *generation += 1;
    let (stacks, frames, blocks) = (zeroed(STACKS), zeroed(FRAMES), zeroed(BLOCKS));
    let bytes = size_of::<Recording>() + size_of_val(&*stacks) + size_of_val(&*frames) + size_of_val(&*blocks);
    let recording = Box::new(Recording {
        every: every.max(1),
        generation: *generation,
        stacks,
        stacks_used: AtomicUsize::new(0),
        frames,
        frames_used: AtomicUsize::new(0),
        blocks,
        blocks_used: AtomicUsize::new(0),
        unplaced: Tally::default(),
        not_followed: AtomicU64::new(0),
        _held: Figure::new(PART).claim(bytes, 0),
    });
    // The first stack a process takes may load the unwinder.
    unwind::calls(&mut [0; DEPTH]);
    RECORDING.store(Box::into_raw(recording), Ordering::Release);
    true
}

/// Ends the recording and returns it; none if there was none.
pub fn stop() -> Option<Recorded> {
    let _control = CONTROL.lock().unwrap_or_else(PoisonError::into_inner);
    let recording = RECORDING.swap(ptr::null_mut(), Ordering::SeqCst);
    if recording.is_null() {
        return None;
    }
    fence(Ordering::SeqCst);
    while USING_SHARED.load(Ordering::Acquire) > 0 || USING.iter().any(|using| using.0.load(Ordering::Acquire)) {
        hint::spin_loop();
        thread::yield_now();
    }
    // SAFETY: `start` made it with `Box::into_raw`, only this call swapped it out, and no thread
    // uses it: one that began to since would have seen it gone.
    Some(unsafe { Box::from_raw(recording) }.read())
}

#[cfg(unix)]
mod unwind {
    use std::ffi::{c_int, c_void};

    // The unwinder the standard library links, which reads the tables every build carries for
    // panics: it needs no frame pointers and no debug information.
    unsafe extern "C-unwind" {
        fn _Unwind_Backtrace(each: extern "C-unwind" fn(*mut c_void, *mut c_void) -> c_int, state: *mut c_void) -> c_int;
        fn _Unwind_GetIP(context: *mut c_void) -> usize;
    }

    struct Taken<'a> {
        calls: &'a mut [usize],
        depth: usize,
    }

    /// Fills `calls` with an address in each call this thread is in, innermost first: how many.
    pub(super) fn calls(calls: &mut [usize]) -> usize {
        const GO_ON: c_int = 0;
        const END: c_int = 5;
        extern "C-unwind" fn each(context: *mut c_void, state: *mut c_void) -> c_int {
            // SAFETY: `state` is the `Taken` below, which nothing else uses until this ends.
            let taken = unsafe { &mut *state.cast::<Taken<'_>>() };
            // SAFETY: the unwinder's own context, valid during this call.
            let returns_to = unsafe { _Unwind_GetIP(context) };
            if returns_to == 0 || taken.depth == taken.calls.len() {
                return END;
            }
            // The call is before the address it returns to, which may be the next line's.
            taken.calls[taken.depth] = returns_to - 1;
            taken.depth += 1;
            GO_ON
        }
        let mut taken = Taken { calls, depth: 0 };
        // SAFETY: `each` has the signature the unwinder calls, does not unwind, and `taken`
        // outlives the call.
        unsafe { _Unwind_Backtrace(each, (&raw mut taken).cast()) };
        taken.depth
    }
}

/// Elsewhere a recording says how much was allocated and held, not where.
#[cfg(not(unix))]
mod unwind {
    pub(super) fn calls(_calls: &mut [usize]) -> usize {
        0
    }
}
