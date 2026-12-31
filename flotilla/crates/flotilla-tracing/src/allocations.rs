//! What each operation allocates, all the time.
//!
//! [`layer`] reads the thread's allocation counters (`rigging-alloc`) each time a span is entered
//! or left, and gives what was counted in between to the span that was innermost. A task enters
//! its span at each poll, so what it allocates adds up over every thread that polls it. What is
//! allocated in no span is counted as [`Report::outside`], and what the spans being run now have
//! allocated since they were last entered or left as [`Report::running`]; with the operations,
//! they make up the process's total.
//!
//! The most one run held at once goes by what it allocated and has not freed itself. What another
//! operation or thread frees stays counted for the run until its span closes, and freeing what
//! others allocated takes nothing below zero. What a span still holds as it closes passes to the
//! span it is in. Work that never ends, a scope of [`OPERATION_TARGET`] and what is in no span,
//! would add up for ever what it hands on, so there a run is one turn on a thread: from entering
//! the scope to leaving it, or from leaving one span to entering the next.
//!
//! An operation is every span of one name, or, for a span with a field `operation`, every span
//! with that value of it. A `task` or `kind` field is part of the name: `periodic image inventory`.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, OnceLock, PoisonError, RwLock,
    },
};

use opentelemetry::{trace::TraceContextExt, KeyValue};
use rigging_alloc::{start_stretch, Counts};
use serde::{Deserialize, Serialize};
use tracing::{
    callsite::Identifier,
    dispatcher::WeakDispatch,
    field::{Field, Visit},
    span::{Attributes, Id},
    Dispatch, Metadata, Subscriber,
};
use tracing_subscriber::{layer::Context, registry::LookupSpan, Layer};

/// The target of a span that only names an operation, for work with no trace of its own, such as
/// a loop that runs as long as the daemon does. See [`traced`].
pub const OPERATION_TARGET: &str = flotilla_schema::reads::OPERATION_TARGET;

/// Whether a trace exporter or a log should see `metadata`'s span or event. An exported span that
/// never ends would hold every span under it in one endless trace.
pub fn traced(metadata: &Metadata<'_>) -> bool {
    metadata.target() != OPERATION_TARGET
}

/// Operations told apart by a field's value; past this many, a span counts under its name alone.
const MAX_OPERATIONS: usize = 2048;

#[derive(Debug, Default)]
struct Cost {
    allocations: AtomicU64,
    allocated_bytes: AtomicU64,
    frees: AtomicU64,
    freed_bytes: AtomicU64,
}

impl Cost {
    fn add(&self, counts: &Counts) {
        // Released after the thread wrote its own counters, which [`report`] reads later: it never
        // sees an operation hold more than the process counted.
        self.allocations.fetch_add(counts.allocations, Ordering::Release);
        self.allocated_bytes.fetch_add(counts.allocated_bytes, Ordering::Release);
        self.frees.fetch_add(counts.frees, Ordering::Release);
        self.freed_bytes.fetch_add(counts.freed_bytes, Ordering::Release);
    }

    fn read(&self) -> Counts {
        Counts {
            allocations: self.allocations.load(Ordering::Acquire),
            allocated_bytes: self.allocated_bytes.load(Ordering::Acquire),
            frees: self.frees.load(Ordering::Acquire),
            freed_bytes: self.freed_bytes.load(Ordering::Acquire),
        }
    }
}

struct Operation {
    name: Box<str>,
    runs: AtomicU64,
    cost: Cost,
    most_held: AtomicU64,
}

impl Operation {
    fn held(&self, bytes: u64) {
        // Threads share it, and it seldom moves.
        if bytes > self.most_held.load(Ordering::Relaxed) {
            self.most_held.fetch_max(bytes, Ordering::Relaxed);
        }
    }
}

/// One span's cost: its own, and that of the spans under it that have closed.
struct SpanCost {
    operation: &'static Operation,
    own: Cost,
    under: Cost,
    /// What it holds between the times it is entered; zero for a scope that starts over each time.
    held: AtomicU64,
    starts_over: bool,
}

#[derive(Default)]
struct Operations {
    by_name: HashMap<Box<str>, &'static Operation>,
    /// The same operations by where their spans are made, so that a span finds its own without
    /// building its name.
    by_callsite: HashMap<Identifier, Callsite>,
}

#[derive(Default)]
struct Callsite {
    plain: Option<&'static Operation>,
    by_value: HashMap<Box<str>, &'static Operation>,
}

impl Callsite {
    fn get(&self, value: Option<&str>) -> Option<&'static Operation> {
        match value {
            Some(value) => self.by_value.get(value).copied(),
            None => self.plain,
        }
    }
}

static OPERATIONS: LazyLock<RwLock<Operations>> = LazyLock::new(RwLock::default);

/// The value of the field that tells a span's operation from others of its name.
#[derive(Default)]
struct Distinguished(Option<(&'static str, String)>);

impl Distinguished {
    fn wants(&self, field: &Field) -> bool {
        self.0.is_none() && matches!(field.name(), "operation" | "task" | "kind")
    }
}

impl Visit for Distinguished {
    fn record_str(&mut self, field: &Field, value: &str) {
        if self.wants(field) {
            self.0 = Some((field.name(), value.to_owned()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if self.wants(field) {
            self.0 = Some((field.name(), format!("{value:?}")));
        }
    }
}

fn operation(attributes: &Attributes<'_>) -> &'static Operation {
    let metadata = attributes.metadata();
    let mut distinguished = Distinguished::default();
    attributes.record(&mut distinguished);
    let value = distinguished.0.as_ref().map(|(_, value)| value.as_str());
    let callsite = metadata.callsite();
    {
        let operations = OPERATIONS.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = operations.by_callsite.get(&callsite).and_then(|callsite| callsite.get(value)) {
            return known;
        }
    }
    let mut operations = OPERATIONS.write().unwrap_or_else(PoisonError::into_inner);
    let distinguished = distinguished.0.filter(|_| operations.by_name.len() < MAX_OPERATIONS);
    let name = match &distinguished {
        Some(("operation", value)) => value.clone(),
        Some((_, value)) => format!("{} {value}", metadata.name()),
        None => metadata.name().to_owned(),
    };
    let operation = *operations.by_name.entry(name.clone().into()).or_insert_with(|| {
        Box::leak(Box::new(Operation { name: name.into(), runs: AtomicU64::new(0), cost: Cost::default(), most_held: AtomicU64::new(0) }))
    });
    let callsite = operations.by_callsite.entry(callsite).or_default();
    match distinguished {
        Some((_, value)) => {
            callsite.by_value.insert(value.into(), operation);
        }
        None => callsite.plain = Some(operation),
    }
    operation
}

/// A span this thread is in.
struct Inside {
    id: Id,
    cost: Arc<SpanCost>,
    /// What it held as this thread entered it.
    began: u64,
    /// What it held when a span was last entered inside it. The allocator has it for the innermost.
    held: u64,
}

/// The spans this thread is in, innermost last.
#[derive(Default)]
struct Entered {
    spans: Vec<Inside>,
    /// What the thread had counted inside spans when it was last given to one.
    given: Counts,
}

thread_local! {
    static ENTERED: RefCell<Entered> = RefCell::default();
}

impl Entered {
    /// Gives what the thread counted since the last time to the innermost span.
    fn give(&mut self) {
        let Some(counted) = rigging_alloc::thread().map(|totals| totals.inside) else { return };
        if let Some(Inside { cost: innermost, .. }) = self.spans.last() {
            let made = counted.since(&self.given);
            // Threads share these counters, and most polls allocate nothing.
            if made != Counts::default() {
                innermost.own.add(&made);
                innermost.operation.cost.add(&made);
            }
        }
        self.given = counted;
    }

    /// Ends the innermost span's stretch, or the one outside, and starts one that holds `held`.
    fn turn(&mut self, inside: bool, held: u64) {
        let ended = start_stretch(inside, held);
        if let Some(innermost) = self.spans.last_mut() {
            innermost.held = ended.held;
            innermost.cost.operation.held(ended.most_held);
        }
    }

    fn enter(&mut self, id: &Id, cost: Arc<SpanCost>) {
        // What making room allocates belongs to the span this thread is still in.
        self.spans.reserve(1);
        self.give();
        let held = cost.held.load(Ordering::Relaxed);
        self.turn(true, held);
        self.spans.push(Inside { id: id.clone(), cost, began: held, held });
    }

    fn exit(&mut self, id: &Id) {
        let Some(at) = self.spans.iter().rposition(|entered| entered.id == *id) else { return };
        self.give();
        self.turn(self.spans.len() > 1, 0);
        let left = self.spans.remove(at);
        if !left.cost.starts_over && left.held != left.began {
            // By the difference: another thread may be in the span too.
            let now = |held: u64| Some(held.saturating_add(left.held).saturating_sub(left.began));
            let _ = left.cost.held.try_update(Ordering::Relaxed, Ordering::Relaxed, now);
        }
        drop(left);
        if let Some(innermost) = self.spans.last() {
            start_stretch(true, innermost.held);
        }
    }

    /// Adds `held`, which a span in `parent` held as it closed, to what `parent` holds.
    fn pass(&mut self, parent: &Arc<SpanCost>, held: u64) {
        match self.spans.iter().rposition(|entered| Arc::ptr_eq(&entered.cost, parent)) {
            Some(at) => {
                self.turn(true, 0);
                self.spans[at].held += held;
                parent.operation.held(self.spans[at].held);
                start_stretch(true, self.spans.last().map_or(0, |innermost| innermost.held));
            }
            None if parent.starts_over => {}
            None => parent.operation.held(parent.held.fetch_add(held, Ordering::Relaxed) + held),
        }
    }
}

/// Counts what each span allocates. Add it before the layer that exports spans: a span's cost is
/// put on the exported one, as `alloc.bytes` and `alloc.count` with the spans under it, and
/// `alloc.self_bytes` and `alloc.self_count` without, before that layer ends it.
pub fn layer() -> AllocationLayer {
    AllocationLayer(OnceLock::new())
}

pub struct AllocationLayer(OnceLock<WeakDispatch>);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for AllocationLayer {
    fn on_register_dispatch(&self, dispatch: &Dispatch) {
        let _ = self.0.set(dispatch.downgrade());
    }

    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let Some(span) = context.span(id) else { return };
        let operation = operation(attributes);
        // A span begun in one of its own operation, with no other named scope between, is part of that run.
        let same = |at: &&Inside| std::ptr::eq(at.cost.operation, operation);
        let again = |entered: &RefCell<Entered>| {
            entered.borrow().spans.iter().rev().find(|at| at.cost.starts_over || same(at)).as_ref().is_some_and(same)
        };
        if !ENTERED.try_with(again).unwrap_or(false) {
            operation.runs.fetch_add(1, Ordering::Relaxed);
        }
        span.extensions_mut().insert(Arc::new(SpanCost {
            operation,
            own: Cost::default(),
            under: Cost::default(),
            held: AtomicU64::new(0),
            starts_over: !traced(attributes.metadata()),
        }));
    }

    fn on_enter(&self, id: &Id, context: Context<'_, S>) {
        let Some(cost) = context.span(id).and_then(|span| span.extensions().get::<Arc<SpanCost>>().cloned()) else { return };
        // A thread ending has no stack of spans any more; what it still allocates is outside.
        let _ = ENTERED.try_with(|entered| entered.borrow_mut().enter(id, cost));
    }

    fn on_exit(&self, id: &Id, _context: Context<'_, S>) {
        let _ = ENTERED.try_with(|entered| entered.borrow_mut().exit(id));
    }

    fn on_close(&self, id: Id, context: Context<'_, S>) {
        let Some(span) = context.span(&id) else { return };
        let Some(cost) = span.extensions_mut().remove::<Arc<SpanCost>>() else { return };
        let own = cost.own.read();
        let total = own + cost.under.read();
        if let Some(parent) = span.parent().and_then(|parent| parent.extensions().get::<Arc<SpanCost>>().cloned()) {
            parent.under.add(&total);
            let held = cost.held.load(Ordering::Relaxed);
            if held > 0 {
                let _ = ENTERED.try_with(|entered| entered.borrow_mut().pass(&parent, held));
            }
        }
        if !traced(span.metadata()) {
            return;
        }
        let exported =
            self.0.get().and_then(WeakDispatch::upgrade).and_then(|dispatch| tracing_opentelemetry::get_otel_context(&id, &dispatch));
        if let Some(exported) = exported.as_ref().map(|exported| exported.span()).filter(|exported| exported.is_recording()) {
            exported.set_attributes([
                KeyValue::new("alloc.bytes", total.allocated_bytes as i64),
                KeyValue::new("alloc.count", total.allocations as i64),
                KeyValue::new("alloc.self_bytes", own.allocated_bytes as i64),
                KeyValue::new("alloc.self_count", own.allocations as i64),
            ]);
        }
    }
}

/// What was allocated and freed in one line of a [`Report`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allocated {
    pub bytes: u64,
    pub allocations: u64,
    pub freed_bytes: u64,
    pub frees: u64,
    /// The most bytes one run held at once, of what it allocated itself. None for the whole
    /// process, and from a daemon that does not count it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_held_bytes: Option<u64>,
}

impl Allocated {
    fn new(counts: Counts, most_held: u64) -> Self {
        Self { most_held_bytes: Some(most_held), ..counts.into() }
    }
}

impl From<Counts> for Allocated {
    fn from(counts: Counts) -> Self {
        Self {
            bytes: counts.allocated_bytes,
            allocations: counts.allocations,
            freed_bytes: counts.freed_bytes,
            frees: counts.frees,
            most_held_bytes: None,
        }
    }
}

/// What one operation has allocated itself, the spans under it not counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationCost {
    pub operation: String,
    /// Spans started, less those begun in a span of the same operation.
    pub runs: u64,
    #[serde(flatten)]
    pub allocated: Allocated,
}

/// What the process has allocated since it started, by operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Most bytes first.
    pub operations: Vec<OperationCost>,
    /// In no span.
    pub outside: Allocated,
    /// In spans being run now, since they were last entered or left.
    pub running: Allocated,
    /// The whole process: the sum of all the lines above.
    pub total: Allocated,
}

pub fn report() -> Report {
    let mut given = Counts::default();
    let mut operations = Vec::new();
    for operation in OPERATIONS.read().unwrap_or_else(PoisonError::into_inner).by_name.values() {
        let cost = operation.cost.read();
        given += cost;
        operations.push(OperationCost {
            operation: operation.name.to_string(),
            runs: operation.runs.load(Ordering::Relaxed),
            allocated: Allocated::new(cost, operation.most_held.load(Ordering::Relaxed)),
        });
    }
    // Read after the operations, so what they hold is part of it.
    let process = rigging_alloc::process();
    operations.sort_by(|a, b| b.allocated.bytes.cmp(&a.allocated.bytes).then_with(|| a.operation.cmp(&b.operation)));
    let most_held = rigging_alloc::most_held();
    Report {
        operations,
        outside: Allocated::new(process.outside, most_held.outside),
        running: Allocated::new(process.inside.since(&given), most_held.inside),
        total: process.sum().into(),
    }
}
