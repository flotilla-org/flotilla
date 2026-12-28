//! Load instrumentation (#3206): counters and latency histograms that
//! the store, controller loops and replication record into, and that a load
//! driver samples. Most recording uses relaxed atomics; read-retry lifecycle
//! tracking takes a short mutex only on refusal and completion. Metrics stay
//! on in production builds. Engine reads are counted per caller
//! ([`flotilla_schema::reads`]); each controller loop is one caller for its
//! passes and one for its watches.
//!
//! Counters are cumulative since start. Where supported, subtract an earlier
//! snapshot to measure one phase (`since`); peaks are high-water marks over
//! the whole run. Read-retry snapshots also expose explicitly current gauges.

use std::{
    collections::BTreeMap,
    marker::PhantomData,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

pub use flotilla_schema::reads::{
    attributed, caller, callers, carry, counts_since, inherit, inherit_or, measure, measure_now, operation, within, Attributed,
    CallerReads, KindReadCounts, ReadCounts,
};
use serde::Serialize;

/// Sixteen sub-buckets per power of two keep every quantile within 1/16
/// (6.25%) of the recorded value, over the whole `u64` range of microseconds.
const SUB_BITS: u32 = 4;
const SUB_BUCKETS: u32 = 1 << SUB_BITS;
const BUCKETS: usize = (SUB_BUCKETS + (64 - SUB_BITS) * SUB_BUCKETS) as usize;

fn bucket(micros: u64) -> usize {
    if micros < u64::from(SUB_BUCKETS) {
        return micros as usize;
    }
    let exponent = 63 - micros.leading_zeros();
    let sub = (micros >> (exponent - SUB_BITS)) & u64::from(SUB_BUCKETS - 1);
    (SUB_BUCKETS + (exponent - SUB_BITS) * SUB_BUCKETS) as usize + sub as usize
}

/// The largest value a bucket holds: quantiles report this conservative bound.
fn bucket_upper(index: usize) -> u64 {
    if index < SUB_BUCKETS as usize {
        return index as u64;
    }
    let exponent = (index as u32 - SUB_BUCKETS) / SUB_BUCKETS + SUB_BITS;
    let sub = (index as u64 - u64::from(SUB_BUCKETS)) % u64::from(SUB_BUCKETS);
    // The top bucket's bound is 2^64 - 1: compute in u128 so its shift cannot wrap.
    let upper = ((u128::from(SUB_BUCKETS) + u128::from(sub) + 1) << (exponent - SUB_BITS)) - 1;
    u64::try_from(upper).unwrap_or(u64::MAX)
}

/// The bounds, in microseconds, a histogram exports as Prometheus buckets. Each is an
/// inclusive `le`, counted exactly as values are recorded; values above the last
/// reach only `+Inf`. The bounds suit what the histogram measures, so a scrape carries
/// at most about 25 buckets per series rather than the 976 internal quantile buckets.
pub trait ExportBounds: Send + Sync + 'static {
    const MICROS: &'static [u64];
}

/// In-process histograms that only report quantiles export no buckets.
#[derive(Debug)]
pub enum NotExported {}
impl ExportBounds for NotExported {
    const MICROS: &'static [u64] = &[];
}

/// A controller's reconcile of one object: sub-millisecond keyed passes up to passes
/// that call out (Docker, a fetch) for tens of seconds; a minute is stuck.
#[derive(Debug)]
pub enum ReconcileTime {}
impl ExportBounds for ReconcileTime {
    const MICROS: &'static [u64] = &[
        500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000, 5_000_000, 10_000_000,
        30_000_000, 60_000_000,
    ];
}

/// An object's wait in a controller's work queue: near zero when the loop is idle, minutes
/// behind a backlog.
#[derive(Debug)]
pub enum ControllerQueueWait {}
impl ExportBounds for ControllerQueueWait {
    const MICROS: &'static [u64] = &[
        100,
        250,
        500,
        1_000,
        2_500,
        5_000,
        10_000,
        25_000,
        50_000,
        100_000,
        250_000,
        500_000,
        1_000_000,
        2_500_000,
        5_000_000,
        10_000_000,
        30_000_000,
        60_000_000,
        120_000_000,
    ];
}

/// A store read's or write's wait for the writer or a reader: microseconds normally; a
/// second is pathological.
#[derive(Debug)]
pub enum StoreQueueWait {}
impl ExportBounds for StoreQueueWait {
    const MICROS: &'static [u64] =
        &[5, 10, 25, 50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000];
}

/// A store read's or write's execution: microseconds for a keyed read, milliseconds to
/// seconds for scans and large transactions.
#[derive(Debug)]
pub enum StoreExecution {}
impl ExportBounds for StoreExecution {
    const MICROS: &'static [u64] =
        &[10, 25, 50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000];
}

/// A home's commit until the views hold it: well under a millisecond when the materialiser keeps
/// up; any lag a person could notice is a defect (#4662).
#[derive(Debug)]
pub enum ViewsLag {}
impl ExportBounds for ViewsLag {
    const MICROS: &'static [u64] =
        &[50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000];
}

/// An issue's wait from ready to its convoy: seconds to a day.
#[derive(Debug)]
pub enum DispatchWait {}
impl ExportBounds for DispatchWait {
    const MICROS: &'static [u64] = &[
        1_000_000,
        5_000_000,
        15_000_000,
        30_000_000,
        60_000_000,
        120_000_000,
        300_000_000,
        600_000_000,
        1_800_000_000,
        3_600_000_000,
        7_200_000_000,
        14_400_000_000,
        43_200_000_000,
        86_400_000_000,
    ];
}

/// A latency distribution recorded in microseconds: quantile buckets for in-process
/// summaries, and `B`'s exported buckets.
pub struct LatencyHistogram<B: ExportBounds = NotExported> {
    buckets: Box<[AtomicU64]>,
    /// One count per exported bound, then the records above the last: an export reads its
    /// `+Inf` from these alone, so a record landing while it reads cannot put a bucket
    /// above the total.
    exported: Box<[AtomicU64]>,
    sum_micros: AtomicU64,
    max_micros: AtomicU64,
    bounds: PhantomData<fn() -> B>,
}

impl<B: ExportBounds> Default for LatencyHistogram<B> {
    fn default() -> Self {
        Self {
            buckets: (0..BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            exported: (0..=B::MICROS.len()).map(|_| AtomicU64::new(0)).collect(),
            sum_micros: AtomicU64::new(0),
            max_micros: AtomicU64::new(0),
            bounds: PhantomData,
        }
    }
}

impl<B: ExportBounds> std::fmt::Debug for LatencyHistogram<B> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("LatencyHistogram").field(&self.snapshot().summary()).finish()
    }
}

impl<B: ExportBounds> LatencyHistogram<B> {
    pub fn record(&self, latency: Duration) {
        let micros = u64::try_from(latency.as_micros()).unwrap_or(u64::MAX);
        self.buckets[bucket(micros)].fetch_add(1, Ordering::Relaxed);
        self.exported[B::MICROS.partition_point(|bound| *bound < micros)].fetch_add(1, Ordering::Relaxed);
        self.sum_micros.fetch_add(micros, Ordering::Relaxed);
        self.max_micros.fetch_max(micros, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> HistogramSnapshot {
        HistogramSnapshot {
            buckets: self.buckets.iter().map(|bucket| bucket.load(Ordering::Relaxed)).collect(),
            exported: B::MICROS
                .iter()
                .copied()
                .chain([u64::MAX])
                .zip(&self.exported)
                .map(|(bound, count)| (bound, count.load(Ordering::Relaxed)))
                .collect(),
            sum_micros: self.sum_micros.load(Ordering::Relaxed),
            max_micros: self.max_micros.load(Ordering::Relaxed),
        }
    }
}

/// Cumulative bucket counts; [`HistogramSnapshot::summary`] reads quantiles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistogramSnapshot {
    buckets: Vec<u64>,
    /// Exported bounds in microseconds and the records in each, not cumulative, then
    /// `u64::MAX` and the records above the last bound.
    exported: Vec<(u64, u64)>,
    sum_micros: u64,
    max_micros: u64,
}

impl HistogramSnapshot {
    /// The exported inclusive bounds in microseconds and cumulative counts; records
    /// above the last bound are only in [`HistogramSnapshot::exported_count`].
    pub fn cumulative_buckets(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let mut total = 0;
        self.exported.split_last().map_or(&[][..], |(_, bounded)| bounded).iter().map(move |(bound, count)| {
            total += count;
            (*bound, total)
        })
    }

    pub fn sum_micros(&self) -> u64 {
        self.sum_micros
    }

    pub fn count(&self) -> u64 {
        self.buckets.iter().sum()
    }

    /// The records the exported buckets hold, those above the last bound included: the
    /// `+Inf` bucket and the count beside [`HistogramSnapshot::cumulative_buckets`].
    pub fn exported_count(&self) -> u64 {
        self.exported.iter().map(|(_, count)| count).sum()
    }

    /// Records made after `earlier`. Their maximum is bounded by the highest
    /// bucket they occupy (within 1/16 above the true value) and by the run's
    /// maximum, since individual values are not kept.
    pub fn since(&self, earlier: &Self) -> Self {
        let buckets = self
            .buckets
            .iter()
            .enumerate()
            .map(|(index, count)| count.saturating_sub(earlier.buckets.get(index).copied().unwrap_or(0)))
            .collect::<Vec<_>>();
        let highest = buckets.iter().rposition(|count| *count > 0).map_or(0, bucket_upper);
        let exported = self
            .exported
            .iter()
            .enumerate()
            .map(|(index, (bound, count))| (*bound, count.saturating_sub(earlier.exported.get(index).map_or(0, |(_, count)| *count))))
            .collect();
        Self { buckets, exported, sum_micros: self.sum_micros.saturating_sub(earlier.sum_micros), max_micros: highest.min(self.max_micros) }
    }

    /// The smallest bucket bound below which `quantile` of the records fall.
    pub fn quantile_micros(&self, quantile: f64) -> u64 {
        let count = self.count();
        if count == 0 {
            return 0;
        }
        let rank = ((quantile.clamp(0.0, 1.0) * count as f64).ceil() as u64).max(1);
        let mut seen = 0;
        for (index, bucket) in self.buckets.iter().enumerate() {
            seen += bucket;
            if seen >= rank {
                return bucket_upper(index).min(self.max_micros);
            }
        }
        self.max_micros
    }

    pub fn summary(&self) -> LatencySummary {
        let count = self.count();
        LatencySummary {
            count,
            mean_micros: self.sum_micros.checked_div(count).unwrap_or(0),
            p50_micros: self.quantile_micros(0.50),
            p90_micros: self.quantile_micros(0.90),
            p99_micros: self.quantile_micros(0.99),
            max_micros: self.max_micros,
        }
    }
}

/// Quantiles report the bound of the bucket they fall in, within 1/16 above
/// the recorded values. For a phase (`since`), `max_micros` is bounded the same way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LatencySummary {
    pub count: u64,
    pub mean_micros: u64,
    pub p50_micros: u64,
    pub p90_micros: u64,
    pub p99_micros: u64,
    pub max_micros: u64,
}

#[derive(Debug, Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub fn increment(&self) {
        self.add(1);
    }

    pub fn add(&self, value: u64) {
        self.0.fetch_add(value, Ordering::Relaxed);
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// The current value.
#[derive(Debug, Default)]
pub struct Gauge(AtomicU64);

impl Gauge {
    pub fn set(&self, value: u64) {
        self.0.store(value, Ordering::Relaxed);
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// The highest value observed.
#[derive(Debug, Default)]
pub struct Peak(AtomicU64);

impl Peak {
    pub fn observe(&self, value: u64) {
        self.0.fetch_max(value, Ordering::Relaxed);
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// One durable store's single writer and its reader pool.
#[derive(Debug, Default)]
pub struct StoreLoadMetrics {
    /// Reads refused as busy, once per refusal returned to a caller.
    pub read_contention: Counter,
    /// Time from a write's submission until the writer thread starts it.
    pub write_wait: LatencyHistogram<StoreQueueWait>,
    pub write_execution: LatencyHistogram<StoreExecution>,
    /// Writes queued behind the running one, observed as each write starts;
    /// a burst that drains between starts is not seen.
    pub write_queue_peak: Peak,
    pub read_wait: LatencyHistogram<StoreQueueWait>,
    pub read_execution: LatencyHistogram<StoreExecution>,
    /// Reads queued behind those running, observed as each read starts.
    pub read_queue_peak: Peak,
    /// Reads the reader skipped because their caller gave up or their
    /// deadline passed while they queued; counted once, when skipped.
    pub reads_shed: Counter,
    /// Each hold of the store's lock, summed by the caller that held it.
    callers: Mutex<BTreeMap<Arc<str>, Arc<CallerHolds>>>,
}

/// One caller's holds of a store's lock, reads and writes apart.
#[derive(Debug, Default)]
struct CallerHolds {
    read: HoldTotals,
    write: HoldTotals,
}

#[derive(Debug, Default)]
struct HoldTotals {
    holds: AtomicU64,
    wait_micros: AtomicU64,
    held_micros: AtomicU64,
}

impl HoldTotals {
    fn record(&self, wait: Duration, held: Duration) {
        self.holds.fetch_add(1, Ordering::Relaxed);
        self.wait_micros.fetch_add(u64::try_from(wait.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
        self.held_micros.fetch_add(u64::try_from(held.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn snapshot(&self) -> HoldSums {
        HoldSums {
            holds: self.holds.load(Ordering::Relaxed),
            wait_micros: self.wait_micros.load(Ordering::Relaxed),
            held_micros: self.held_micros.load(Ordering::Relaxed),
        }
    }
}

/// Holds of a store's lock, and the time they waited for it and held it, summed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct HoldSums {
    pub holds: u64,
    pub wait_micros: u64,
    pub held_micros: u64,
}

impl HoldSums {
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            holds: self.holds.saturating_sub(earlier.holds),
            wait_micros: self.wait_micros.saturating_sub(earlier.wait_micros),
            held_micros: self.held_micros.saturating_sub(earlier.held_micros),
        }
    }
}

/// One caller's holds of a store's lock as reads and as writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CallerHoldSums {
    pub read: HoldSums,
    pub write: HoldSums,
}

impl CallerHoldSums {
    pub fn since(&self, earlier: &Self) -> Self {
        Self { read: self.read.since(&earlier.read), write: self.write.since(&earlier.write) }
    }

    /// Time waited for the lock, reads and writes together.
    pub fn wait_micros(&self) -> u64 {
        self.read.wait_micros.saturating_add(self.write.wait_micros)
    }
}

impl StoreLoadMetrics {
    /// One released hold of the store's lock by `caller`: a write when it began a write
    /// transaction, `queued` the others that waited for the lock when it asked.
    pub fn hold(&self, caller: &Arc<str>, write: bool, wait: Duration, held: Duration, queued: u64) {
        let (wait_histogram, execution) =
            if write { (&self.write_wait, &self.write_execution) } else { (&self.read_wait, &self.read_execution) };
        if write {
            self.write_queue_peak.observe(queued);
        }
        wait_histogram.record(wait);
        execution.record(held);
        let totals = {
            let mut callers = self.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(callers.entry(Arc::clone(caller)).or_default())
        };
        if write { &totals.write } else { &totals.read }.record(wait, held);
    }

    pub fn snapshot(&self) -> StoreLoadSnapshot {
        let callers = self.callers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        StoreLoadSnapshot {
            callers: callers
                .iter()
                .map(|(caller, holds)| (caller.to_string(), CallerHoldSums { read: holds.read.snapshot(), write: holds.write.snapshot() }))
                .collect(),
            write_wait: self.write_wait.snapshot(),
            write_execution: self.write_execution.snapshot(),
            write_queue_peak: self.write_queue_peak.get(),
            read_wait: self.read_wait.snapshot(),
            read_execution: self.read_execution.snapshot(),
            read_queue_peak: self.read_queue_peak.get(),
            reads_shed: self.reads_shed.get(),
            read_contention: self.read_contention.get(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreLoadSnapshot {
    pub write_wait: HistogramSnapshot,
    pub write_execution: HistogramSnapshot,
    pub write_queue_peak: u64,
    pub read_wait: HistogramSnapshot,
    pub read_execution: HistogramSnapshot,
    pub read_queue_peak: u64,
    pub reads_shed: u64,
    pub read_contention: u64,
    /// Holds of the store's lock by caller.
    pub callers: BTreeMap<String, CallerHoldSums>,
}

impl StoreLoadSnapshot {
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            callers: self
                .callers
                .iter()
                .map(|(caller, holds)| (caller.clone(), earlier.callers.get(caller).map_or(*holds, |earlier| holds.since(earlier))))
                .filter(|(_, holds)| *holds != CallerHoldSums::default())
                .collect(),
            write_wait: self.write_wait.since(&earlier.write_wait),
            write_execution: self.write_execution.since(&earlier.write_execution),
            write_queue_peak: self.write_queue_peak,
            read_wait: self.read_wait.since(&earlier.read_wait),
            read_execution: self.read_execution.since(&earlier.read_execution),
            read_queue_peak: self.read_queue_peak,
            reads_shed: self.reads_shed.saturating_sub(earlier.reads_shed),
            read_contention: self.read_contention.saturating_sub(earlier.read_contention),
        }
    }
}

/// How far behind each home's commits the views are (#4662).
#[derive(Debug, Default)]
pub struct ViewsLoadMetrics {
    homes: Mutex<BTreeMap<String, Arc<LatencyHistogram<ViewsLag>>>>,
}

impl ViewsLoadMetrics {
    /// The views held a commit of `home` `lag` after it landed.
    pub fn lag(&self, home: &str, lag: Duration) {
        let histogram =
            Arc::clone(self.homes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(home.to_owned()).or_default());
        histogram.record(lag);
    }

    /// Each home's lag so far.
    pub fn snapshot(&self) -> BTreeMap<String, HistogramSnapshot> {
        let homes = self.homes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        homes.iter().map(|(home, histogram)| (home.clone(), histogram.snapshot())).collect()
    }
}

/// One controller loop (one resource kind).
#[derive(Debug, Default)]
pub struct ControllerLoadMetrics {
    /// Objects taken from the work queue.
    pub wakes: Counter,
    /// Objects asked for: each send to the work queue by a watch, a resync or a requeue. Those
    /// asked for while already queued are also counted as coalesced; every other one wakes.
    pub enqueued: Counter,
    pub enqueued_coalesced: Counter,
    /// The engine reads of the loop's passes, and of its watches.
    pub reads: Arc<CallerReads>,
    pub watch_reads: Arc<CallerReads>,
    /// Prepare plus reconcile and its writes, per reconciled object.
    pub reconcile: LatencyHistogram<ReconcileTime>,
    pub queue_wait: LatencyHistogram<ControllerQueueWait>,
    busy: Mutex<BusyTime>,
    /// Reconciles that asked to run again after a delay, and requeues
    /// absorbed because one was already scheduled for the object.
    pub requeues: Counter,
    pub requeues_coalesced: Counter,
    pub failures: Counter,
    /// Full resyncs (a change naming no resource, or an expired secondary watch) and the
    /// objects each enqueued.
    pub resyncs: Counter,
    pub resync_enqueued: Counter,
    /// Work queue length, observed as each wake starts.
    pub queue_peak: Peak,
    /// Objects whose retries ran out, held until they change.
    pub parked: Gauge,
    /// Objects a pass left out because a record they are read with is missing.
    pub skipped: Counter,
    /// The object the loop last took from its queue, and when.
    last_wake: Mutex<Option<(String, tokio::time::Instant)>>,
}

/// What one controller loop is doing now.
#[derive(Debug, Clone)]
pub struct ControllerActivity {
    /// The object the loop last woke for, and how long ago.
    pub last_wake: Option<(String, Duration)>,
    /// How long the loop has been in its current pass, when it is in one.
    pub busy_for: Option<Duration>,
}

#[derive(Debug, Default)]
struct BusyTime {
    elapsed: Duration,
    active: Option<tokio::time::Instant>,
}

/// Counts all work, including reads, finalizers and failed attempts. Dropping
/// on cancellation closes the interval; snapshots include a running interval.
pub struct ControllerBusyGuard<'a>(&'a ControllerLoadMetrics);
impl Drop for ControllerBusyGuard<'_> {
    fn drop(&mut self) {
        let mut busy = self.0.busy.lock().expect("busy time");
        if let Some(at) = busy.active.take() {
            busy.elapsed += at.elapsed();
        }
    }
}

impl ControllerLoadMetrics {
    /// The metrics of `kind`'s loop, whose passes and watches are callers named for it.
    pub fn named(kind: &str) -> Self {
        Self {
            reads: Arc::new(CallerReads::named(kind)),
            watch_reads: Arc::new(CallerReads::named(format!("{kind} watches"))),
            ..Self::default()
        }
    }

    pub fn busy(&self) -> ControllerBusyGuard<'_> {
        let mut busy = self.busy.lock().expect("busy time");
        assert!(busy.active.is_none(), "one loop per controller metrics object");
        busy.active = Some(tokio::time::Instant::now());
        ControllerBusyGuard(self)
    }

    /// Records the object a wake takes from the queue.
    pub fn woke(&self, name: &str) {
        *self.last_wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((name.to_owned(), tokio::time::Instant::now()));
    }

    pub fn activity(&self) -> ControllerActivity {
        let busy_for = self.busy.lock().expect("busy time").active.map(|at| at.elapsed());
        let last_wake = self.last_wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        ControllerActivity { last_wake: last_wake.map(|(name, at)| (name, at.elapsed())), busy_for }
    }

    fn busy_micros(&self) -> u64 {
        let busy = self.busy.lock().expect("busy time");
        u64::try_from((busy.elapsed + busy.active.map_or(Duration::ZERO, |at| at.elapsed())).as_micros()).unwrap_or(u64::MAX)
    }
    pub fn snapshot(&self) -> ControllerLoadSnapshot {
        ControllerLoadSnapshot {
            wakes: self.wakes.get(),
            enqueued: self.enqueued.get(),
            enqueued_coalesced: self.enqueued_coalesced.get(),
            reads: self.reads.snapshot(),
            watch_reads: self.watch_reads.snapshot(),
            queue_wait: self.queue_wait.snapshot(),
            busy_micros: self.busy_micros(),
            reconcile: self.reconcile.snapshot(),
            requeues: self.requeues.get(),
            requeues_coalesced: self.requeues_coalesced.get(),
            failures: self.failures.get(),
            resyncs: self.resyncs.get(),
            resync_enqueued: self.resync_enqueued.get(),
            queue_peak: self.queue_peak.get(),
            parked: self.parked.get(),
            skipped: self.skipped.get(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerLoadSnapshot {
    pub wakes: u64,
    pub enqueued: u64,
    pub enqueued_coalesced: u64,
    pub reads: ReadCounts,
    pub watch_reads: ReadCounts,
    pub queue_wait: HistogramSnapshot,
    pub busy_micros: u64,
    pub reconcile: HistogramSnapshot,
    pub requeues: u64,
    pub requeues_coalesced: u64,
    pub failures: u64,
    pub resyncs: u64,
    pub resync_enqueued: u64,
    pub queue_peak: u64,
    /// Current, not accumulated: `since` keeps the later value.
    pub parked: u64,
    pub skipped: u64,
}

impl ControllerLoadSnapshot {
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            wakes: self.wakes.saturating_sub(earlier.wakes),
            enqueued: self.enqueued.saturating_sub(earlier.enqueued),
            enqueued_coalesced: self.enqueued_coalesced.saturating_sub(earlier.enqueued_coalesced),
            reads: counts_since(&self.reads, &earlier.reads),
            watch_reads: counts_since(&self.watch_reads, &earlier.watch_reads),
            queue_wait: self.queue_wait.since(&earlier.queue_wait),
            busy_micros: self.busy_micros.saturating_sub(earlier.busy_micros),
            reconcile: self.reconcile.since(&earlier.reconcile),
            requeues: self.requeues.saturating_sub(earlier.requeues),
            requeues_coalesced: self.requeues_coalesced.saturating_sub(earlier.requeues_coalesced),
            failures: self.failures.saturating_sub(earlier.failures),
            resyncs: self.resyncs.saturating_sub(earlier.resyncs),
            resync_enqueued: self.resync_enqueued.saturating_sub(earlier.resync_enqueued),
            queue_peak: self.queue_peak,
            parked: self.parked,
            skipped: self.skipped.saturating_sub(earlier.skipped),
        }
    }
}

/// Every controller loop of one daemon, by resource kind.
#[derive(Debug, Default)]
pub struct ControllerMetricsRegistry {
    kinds: Mutex<BTreeMap<String, Arc<ControllerLoadMetrics>>>,
}

impl ControllerMetricsRegistry {
    /// The kind's metrics, shared by every restart of its loop.
    pub fn for_kind(&self, kind: &str) -> Arc<ControllerLoadMetrics> {
        let mut kinds = self.kinds.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(kinds.entry(kind.to_string()).or_insert_with(|| Arc::new(ControllerLoadMetrics::named(kind))))
    }

    pub fn snapshot(&self) -> BTreeMap<String, ControllerLoadSnapshot> {
        let kinds = self.kinds.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        kinds.iter().map(|(kind, metrics)| (kind.clone(), metrics.snapshot())).collect()
    }

    pub fn activity(&self) -> BTreeMap<String, ControllerActivity> {
        let kinds = self.kinds.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        kinds.iter().map(|(kind, metrics)| (kind.clone(), metrics.activity())).collect()
    }
}

/// One daemon's following of its peers' change streams, directly or relayed.
#[derive(Debug, Default)]
pub struct ReplicationLoadMetrics {
    /// Rounds that installed a snapshot of a home.
    pub snapshots: Counter,
    /// Rounds that failed and were retried from the committed prefix.
    pub stream_failures: Counter,
    /// Log entries rounds applied after the cursor.
    pub events_applied: Counter,
}

impl ReplicationLoadMetrics {
    pub fn snapshot(&self) -> ReplicationLoadSnapshot {
        ReplicationLoadSnapshot {
            snapshots: self.snapshots.get(),
            stream_failures: self.stream_failures.get(),
            events_applied: self.events_applied.get(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ReplicationLoadSnapshot {
    pub snapshots: u64,
    pub stream_failures: u64,
    pub events_applied: u64,
}

impl ReplicationLoadSnapshot {
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            snapshots: self.snapshots.saturating_sub(earlier.snapshots),
            stream_failures: self.stream_failures.saturating_sub(earlier.stream_failures),
            events_applied: self.events_applied.saturating_sub(earlier.events_applied),
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;

    // Behaviour: every value lands in a bucket whose bound is at least the
    // value and within 1/16 of it, and buckets are ordered. The generator spans
    // zero, the exact sub-bucket boundaries and the whole u64 range.
    #[hegel::test]
    fn buckets_bound_their_values_within_a_sixteenth(tc: hegel::TestCase) {
        let exponent = tc.draw(gs::integers::<u32>().min_value(0).max_value(63));
        let offset = tc.draw(gs::integers::<u64>().min_value(0).max_value(u64::MAX));
        let value = if exponent == 0 { offset % u64::from(SUB_BUCKETS) } else { (1u64 << exponent) | (offset >> (64 - exponent)) };
        let index = bucket(value);
        let upper = bucket_upper(index);
        assert!(index < BUCKETS);
        assert!(upper >= value, "bucket {index} bound {upper} below {value}");
        assert!(upper - value <= value / 16 + 1, "bucket {index} bound {upper} too far above {value}");
        if index > 0 {
            assert!(bucket_upper(index - 1) < value, "{value} belongs in an earlier bucket than {index}");
        }
    }

    // The top bucket's bound must not wrap: values near u64::MAX microseconds
    // (as_micros saturating) land there.
    #[test]
    fn the_top_bucket_bounds_the_largest_values() {
        for value in [u64::MAX, u64::MAX - 1, (1 << 63) | (15 << 59)] {
            assert_eq!(bucket(value), BUCKETS - 1, "{value}");
            assert_eq!(bucket_upper(bucket(value)), u64::MAX);
        }
        let histogram = <LatencyHistogram>::default();
        histogram.record(Duration::MAX);
        assert_eq!(histogram.snapshot().summary().p99_micros, u64::MAX);
    }

    // Behaviour: quantiles of recorded latencies are bounded by the recorded
    // values (within the bucket precision), and `since` keeps only later records.
    #[hegel::test]
    fn quantiles_and_phases_follow_the_records(tc: hegel::TestCase) {
        // Latencies from zero to an hour, as lists that may be empty.
        let before = tc.draw(gs::vecs(gs::integers::<u64>().min_value(0).max_value(3_600_000_000)).max_size(40));
        let during = tc.draw(gs::vecs(gs::integers::<u64>().min_value(0).max_value(3_600_000_000)).max_size(40));
        let histogram = <LatencyHistogram>::default();
        for micros in &before {
            histogram.record(Duration::from_micros(*micros));
        }
        let earlier = histogram.snapshot();
        for micros in &during {
            histogram.record(Duration::from_micros(*micros));
        }
        let phase = histogram.snapshot().since(&earlier).summary();
        assert_eq!(phase.count, during.len() as u64);
        let mut sorted = during.clone();
        sorted.sort_unstable();
        if let (Some(first), Some(last)) = (sorted.first(), sorted.last()) {
            let median = sorted[sorted.len().div_ceil(2) - 1];
            assert!(
                phase.p50_micros >= median && phase.p50_micros <= median + median / 4 + 1,
                "p50 {} for median {median}",
                phase.p50_micros
            );
            assert!(phase.p99_micros >= phase.p50_micros && phase.p99_micros <= phase.max_micros);
            assert!(phase.max_micros >= *last && phase.max_micros <= last + last / 16 + 1, "phase max {} for {last}", phase.max_micros);
            assert_eq!(phase.mean_micros, during.iter().sum::<u64>() / during.len() as u64);
            assert!(phase.p50_micros >= *first);
        } else {
            assert_eq!((phase.p50_micros, phase.mean_micros), (0, 0));
        }
    }

    // Behaviour: exported buckets count each record once, at the first bound not below
    // it, and a phase keeps only its own records.
    #[test]
    fn exported_buckets_count_records_at_their_bound() {
        let histogram = LatencyHistogram::<ReconcileTime>::default();
        histogram.record(Duration::from_micros(500));
        let earlier = histogram.snapshot();
        for micros in [501, 1_000, 60_000_000, 60_000_001] {
            histogram.record(Duration::from_micros(micros));
        }
        let cumulative = |snapshot: &HistogramSnapshot| snapshot.cumulative_buckets().take(3).collect::<Vec<_>>();
        assert_eq!(cumulative(&histogram.snapshot()), [(500, 1), (1_000, 3), (2_500, 3)]);
        let phase = histogram.snapshot().since(&earlier);
        assert_eq!(cumulative(&phase), [(500, 0), (1_000, 2), (2_500, 2)]);
        assert_eq!(phase.cumulative_buckets().last(), Some((60_000_000, 3)));
        assert_eq!(phase.count(), 4);
        assert_eq!(<LatencyHistogram>::default().snapshot().cumulative_buckets().count(), 0);
    }

    // Behaviour: a snapshot taken while records land still exports cumulative buckets that
    // never exceed its own total.
    #[test]
    fn a_snapshot_beside_landing_records_exports_buckets_within_its_total() {
        let histogram = Arc::new(LatencyHistogram::<ReconcileTime>::default());
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let recorder = std::thread::spawn({
            let (histogram, done) = (histogram.clone(), done.clone());
            move || {
                while !done.load(Ordering::Relaxed) {
                    histogram.record(Duration::from_micros(500));
                }
            }
        });
        for _ in 0..100_000 {
            let snapshot = histogram.snapshot();
            let (_, last) = snapshot.cumulative_buckets().last().expect("exported bounds");
            assert!(last <= snapshot.exported_count(), "a bucket holds {last} of {} records", snapshot.exported_count());
        }
        done.store(true, Ordering::Relaxed);
        recorder.join().unwrap();
    }

    #[test]
    fn a_registry_shares_one_metrics_object_per_kind() {
        let registry = ControllerMetricsRegistry::default();
        registry.for_kind("Convoy").wakes.increment();
        registry.for_kind("Convoy").requeues.add(2);
        registry.for_kind("Vessel").resyncs.increment();
        let snapshot = registry.snapshot();
        assert_eq!((snapshot["Convoy"].wakes, snapshot["Convoy"].requeues), (1, 2));
        assert_eq!(snapshot["Vessel"].resyncs, 1);
        let later = registry.snapshot();
        assert_eq!(later["Convoy"].since(&snapshot["Convoy"]).wakes, 0);
    }
}

#[cfg(test)]
mod busy_tests {
    use super::*;

    // Snapshots clip active work at both window boundaries; idle time is excluded,
    // including after a cancelled/failed reconcile drops its guard.
    #[tokio::test(start_paused = true)]
    async fn busy_fraction_clips_work_crossing_the_window() {
        let metrics = ControllerLoadMetrics::default();
        let guard = metrics.busy();
        tokio::time::advance(Duration::from_secs(2)).await;
        let start = metrics.snapshot();
        tokio::time::advance(Duration::from_secs(3)).await;
        let end = metrics.snapshot();
        assert_eq!(end.since(&start).busy_micros, 3_000_000);
        drop(guard);
        tokio::time::advance(Duration::from_secs(7)).await;
        assert_eq!(metrics.snapshot().since(&end).busy_micros, 0);
        let _guard = metrics.busy();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(metrics.snapshot().since(&end).busy_micros, 1_000_000);
    }
}
