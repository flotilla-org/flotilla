//! Inference: the charts a schema suggests, ranked, with only what the
//! Table Source can answer; the same rules filling a spec's missing
//! channels; and which channels a spec names that the source cannot give.
//! Pure: it reads the schema and Grouping Support it is handed, and runs
//! only when someone asks for a chart.

use std::collections::BTreeMap;

use binnacle_core::{Aggregate, AggregateValue, BucketKind, Key};
use binnacle_format::Role;
use binnacle_format::units::{aggregate_unit, compatible};

use crate::chart::ChartField;
use crate::spec::{
    BarSpec, ChartSpec, Detail, GaugeSpec, HistogramSpec, StatSpec, StateTimelineSpec,
    TimeSeriesSpec, YChannel,
};

/// The categories a field may declare and still count as having few
/// values, for a bar of its counts.
pub(crate) const FEW_CATEGORIES: usize = 12;

/// What a field's values are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldKind {
    Time,
    Number,
    Text,
    #[default]
    Other,
}

/// One field of the schema a chart reads: its Key and name (its column
/// ID), how it is titled and written and what its schema says of it, what
/// its values are, and every role it has (a [`ChartField`] keeps one).
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaField {
    pub key: Key,
    pub name: String,
    pub field: ChartField,
    pub kind: FieldKind,
    pub roles: Vec<Role>,
}

impl SchemaField {
    pub fn has(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }
}

/// The fields of a Table Source as charts see them, and its primary key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartSchema {
    pub fields: Vec<SchemaField>,
    pub primary_key: Vec<Key>,
}

impl ChartSchema {
    pub fn field(&self, key: Key) -> Option<&SchemaField> {
        self.fields.iter().find(|f| f.key == key)
    }

    fn with(&self, role: Role) -> impl Iterator<Item = &SchemaField> {
        self.fields.iter().filter(move |f| f.has(role))
    }

    fn measures(&self) -> impl Iterator<Item = &SchemaField> {
        self.fields.iter().filter(|f| f.field.facts.measure())
    }

    /// The series a measure over `time` splits by: the primary key less
    /// `time`, where one field is left. Two or more left name no one
    /// series, and inference does not guess one.
    fn series_without(&self, time: Key) -> Option<Key> {
        match self
            .primary_key
            .iter()
            .filter(|&&k| k != time)
            .collect::<Vec<_>>()[..]
        {
            [&one] => Some(one),
            _ => None,
        }
    }

    /// The field a timeline's current run starts at: the `since` field,
    /// else the `time` field.
    fn run_start(&self) -> Option<Key> {
        (self.with(Role::Since).next())
            .or_else(|| self.with(Role::Time).next())
            .map(|f| f.key)
    }

    /// The `end` field paired with `start`.
    fn end_of(&self, start: Key) -> Option<Key> {
        let name = &self.field(start)?.name;
        let named = |f: &&SchemaField| f.field.facts.start.as_ref() == Some(name);
        self.with(Role::End).find(named).map(|f| f.key)
    }

    fn title(&self, key: Key) -> String {
        self.field(key)
            .map_or_else(|| format!("#{}", key.0), |f| f.field.title.clone())
    }
}

/// What a Table Source can do with one field: group the rows by it, pivot
/// the columns by it, and the aggregates and buckets it offers over it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldSupport {
    pub group: bool,
    pub pivot: bool,
    pub aggregates: Vec<Aggregate>,
    pub buckets: Vec<BucketKind>,
}

/// A Table Source's Grouping Support, by field. A count needs no field and
/// is always offered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupingSupport {
    pub fields: BTreeMap<Key, FieldSupport>,
}

impl GroupingSupport {
    fn of(&self, key: Key) -> Option<&FieldSupport> {
        self.fields.get(&key)
    }

    pub fn groups(&self, key: Key) -> bool {
        self.of(key).is_some_and(|s| s.group)
    }

    pub fn pivots(&self, key: Key) -> bool {
        self.of(key).is_some_and(|s| s.pivot)
    }

    /// Whether the source answers `value`: a count always.
    pub fn offers(&self, value: &AggregateValue) -> bool {
        match value.field {
            None => value.aggregate == "count",
            Some(key) => (self.of(key))
                .is_some_and(|s| s.aggregates.iter().any(|a| a.name == value.aggregate)),
        }
    }

    /// Whether pixel-wide buckets of `measure` over `time` can be read:
    /// an `interval` bucket over the time, and every figure M4 needs.
    pub fn answers_m4(&self, time: Key, measure: Key) -> bool {
        ["first", "last", "minimum", "maximum"]
            .iter()
            .all(|a| self.offers(&AggregateValue::of(measure, *a)))
            && self.buckets_by(time, "interval")
    }

    pub fn buckets_by(&self, key: Key, bucket: &str) -> bool {
        self.of(key)
            .is_some_and(|s| s.buckets.iter().any(|b| b.name == bucket))
    }
}

/// How well a suggestion fits its schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Score {
    Best,
    Good,
    Ok,
}

impl Score {
    pub fn name(self) -> &'static str {
        match self {
            Score::Best => "best",
            Score::Good => "good",
            Score::Ok => "ok",
        }
    }
}

/// A chart a schema suggests, how well it fits, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub spec: ChartSpec,
    pub score: Score,
    pub reason: String,
}

/// The default aggregate of measure `f`.
fn default_value(f: &SchemaField) -> Option<AggregateValue> {
    let a = f.field.facts.aggregate.as_ref()?;
    Some(AggregateValue::of(f.key, a.name.clone()).with_params(a.params.clone()))
}

/// The charts `schema` suggests, best first and in the order of the rules
/// within a score, each only where `support` can answer it:
///
/// | The table has | Suggest | Score |
/// |---|---|---|
/// | a `state` field (categories or levels) | `bar`: count by state | best |
/// | `state` plus a `time` or `since` field and a key | `state-timeline` | good |
/// | a `time` field plus a measure | `time-series`, bucketed when dense | best |
/// | a measure with a `range` | `gauge` of its default aggregate | good |
/// | a measure alone | `stat` of its default aggregate; `histogram` | ok |
/// | a category field with few values | `bar`: count by it | ok |
pub fn suggest(schema: &ChartSchema, support: &GroupingSupport) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut push = |spec: ChartSpec, score, reason: String| {
        out.push(Suggestion {
            spec,
            score,
            reason,
        })
    };
    let states: Vec<&SchemaField> = (schema.with(Role::State))
        .filter(|f| !f.field.facts.categories.is_empty())
        .collect();
    for state in &states {
        if support.groups(state.key) {
            let reason = format!("how many rows are in each {}", state.field.title);
            push(BarSpec::new(state.key).into(), Score::Best, reason);
        }
    }
    let start = schema.run_start();
    // The entity: the first key field that is no time.
    let entity = (schema.primary_key.iter())
        .find(|&&k| Some(k) != start && !schema.field(k).is_some_and(|f| f.has(Role::Time)));
    if let (Some(state), Some(start), Some(&row)) = (states.first(), start, entity) {
        let mut spec = StateTimelineSpec::new(row, state.key).time(start);
        spec.end = schema.end_of(start);
        let reason = format!(
            "each {}'s {} over time, from {}",
            schema.title(row),
            state.field.title,
            schema.title(start)
        );
        push(spec.into(), Score::Good, reason);
    }
    if let Some(time) = schema.with(Role::Time).next() {
        for m in schema.measures() {
            let mut spec = TimeSeriesSpec::new(time.key).y(vec![YChannel::field(m.key)]);
            spec.series = schema.series_without(time.key).filter(|&s| s != m.key);
            // Dense rows draw as pixel-wide buckets only where the source
            // answers them.
            if !support.answers_m4(time.key, m.key) {
                spec = spec.detail(Detail::Rows);
            }
            let reason = format!(
                "{} over {}, bucketed when dense",
                m.field.title, time.field.title
            );
            push(spec.into(), Score::Best, reason);
        }
    }
    for m in schema.measures() {
        let Some(value) = default_value(m).filter(|v| support.offers(v)) else {
            continue;
        };
        if let Some(range) = m.field.facts.range {
            let spec = GaugeSpec::new(vec![value.clone()]).range(range.min, range.max);
            let reason = format!("{} of {} within its range", value.aggregate, m.field.title);
            push(spec.into(), Score::Good, reason);
        }
    }
    for m in schema.measures() {
        if let Some(value) = default_value(m).filter(|v| support.offers(v)) {
            let reason = format!("the {} of {}", value.aggregate, m.field.title);
            push(StatSpec::new(value).into(), Score::Ok, reason);
        }
        if support.buckets_by(m.key, "width") {
            let reason = format!("how {} is spread", m.field.title);
            push(HistogramSpec::new(m.key).into(), Score::Ok, reason);
        }
    }
    for f in &schema.fields {
        let few = (1..=FEW_CATEGORIES).contains(&f.field.facts.categories.len());
        if few && !f.has(Role::State) && support.groups(f.key) {
            let reason = format!("how many rows have each {}", f.field.title);
            push(BarSpec::new(f.key).into(), Score::Ok, reason);
        }
    }
    // Stable, so the rules' order holds within a score.
    out.sort_by_key(|s| s.score);
    out
}

/// `spec` with the channels it leaves out filled by the same rules: a time
/// series's series from the primary key less its time, a gauge's range
/// from its field's, and a state timeline's start from its `since` field
/// (else its `time` field) and its end from the `end` field paired with
/// that start. A channel the spec names is kept.
pub fn fill(spec: ChartSpec, schema: &ChartSchema) -> ChartSpec {
    match spec {
        ChartSpec::TimeSeries(mut ts) => {
            let measures: Vec<Key> = ts.y.iter().filter_map(|y| y.value.field).collect();
            if ts.series.is_none() {
                ts.series = (schema.series_without(ts.x)).filter(|s| !measures.contains(s));
            }
            ChartSpec::TimeSeries(ts)
        }
        ChartSpec::Gauge(mut g) if g.min.is_none() && g.max.is_none() => {
            let range = (g.value.first())
                .and_then(|v| schema.field(v.field?))
                .and_then(|f| f.field.facts.range);
            if let Some(r) = range {
                (g.min, g.max) = (r.min, r.max);
            }
            ChartSpec::Gauge(g)
        }
        ChartSpec::StateTimeline(mut st) => {
            st.time = st.time.or_else(|| schema.run_start());
            if st.end.is_none() {
                st.end = st.time.and_then(|t| schema.end_of(t));
            }
            ChartSpec::StateTimeline(st)
        }
        other => other,
    }
}

/// A channel a spec names that the source cannot give: its name (`x`,
/// `y`, `series`, ...), the field, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub channel: &'static str,
    pub field: Option<Key>,
    pub why: String,
}

/// What of a spec the source can give. Any `unavailable` channel is a
/// required one: the chart shows unavailable, naming them, and draws
/// nothing. `not_applied` channels are optional, or a third unit's
/// measure: the chart draws without them. `applied` is the spec drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Availability {
    pub unavailable: Vec<Missing>,
    pub not_applied: Vec<Missing>,
    pub applied: ChartSpec,
}

/// The unit a measure's values are in: its aggregate's, by the fixed table.
pub(crate) fn measure_unit(value: &AggregateValue, field: Option<&ChartField>) -> Option<String> {
    let f = field?;
    aggregate_unit(&value.aggregate, f.unit.as_deref(), f.facts.counter)
}

/// Which of `units` share an axis: each measure's axis, `None` past two.
pub(crate) fn assign_axes(units: &[Option<String>]) -> Vec<Option<usize>> {
    let mut axes: Vec<Option<String>> = Vec::new();
    (units.iter())
        .map(|u| {
            if let Some(i) = axes
                .iter()
                .position(|a| compatible(a.as_deref(), u.as_deref()))
            {
                return Some(i);
            }
            (axes.len() < 2).then(|| {
                axes.push(u.clone());
                axes.len() - 1
            })
        })
        .collect()
}

/// What of `spec` the source with `schema` and `support` can give.
///
/// A required channel (a time series's `x` and `y`, a bar's `x` and `y`, a
/// stat's and gauge's `value`, a timeline's `time`, `row` and `state`, a
/// histogram's `value`) naming a field the schema lacks, or an aggregate
/// or bucket the source does not offer on it, is unavailable. An optional
/// one (`series`, `label`, `end`) is not applied, and neither is a measure
/// in a third unit, since a chart has at most two value axes.
pub fn check(spec: &ChartSpec, schema: &ChartSchema, support: &GroupingSupport) -> Availability {
    let mut unavailable = Vec::new();
    let mut not_applied = Vec::new();
    let known = |k: Key| schema.field(k).is_some();
    let missing = |channel, field: Key, why: &str| Missing {
        channel,
        field: Some(field),
        why: why.to_owned(),
    };
    let need = |channel, field: Key, out: &mut Vec<Missing>| {
        if !known(field) {
            out.push(missing(channel, field, "no such field"));
        }
    };
    let value = |channel, v: &AggregateValue, out: &mut Vec<Missing>| {
        if let Some(k) = v.field.filter(|&k| !known(k)) {
            out.push(missing(channel, k, "no such field"));
        } else if !support.offers(v) {
            out.push(Missing {
                channel,
                field: v.field,
                why: format!("the source does not offer {}", v.aggregate),
            });
        }
    };
    let mut applied = spec.clone();
    let optional = |field: &mut Option<Key>, channel, ok: bool, out: &mut Vec<Missing>| {
        if let Some(k) = *field
            && (!known(k) || !ok)
        {
            let why = if known(k) {
                "the source cannot split by it"
            } else {
                "no such field"
            };
            out.push(missing(channel, k, why));
            *field = None;
        }
    };
    match &mut applied {
        ChartSpec::Bar(bar) => {
            need("x", bar.x, &mut unavailable);
            if known(bar.x) && !support.groups(bar.x) {
                unavailable.push(missing("x", bar.x, "the source cannot group by it"));
            }
            for v in &bar.y {
                value("y", v, &mut unavailable);
            }
            let ok = bar.series.is_some_and(|s| support.pivots(s));
            optional(&mut bar.series, "series", ok, &mut not_applied);
        }
        ChartSpec::Stat(stat) => value("value", &stat.value, &mut unavailable),
        ChartSpec::Gauge(g) => {
            for v in &g.value {
                value("value", v, &mut unavailable);
            }
            let ok = g.label.is_some_and(|l| support.groups(l));
            optional(&mut g.label, "label", ok, &mut not_applied);
        }
        ChartSpec::TimeSeries(ts) => {
            need("x", ts.x, &mut unavailable);
            let raw = ts.raw();
            if let Some(b) = &ts.bucket
                && known(ts.x)
                && !support.buckets_by(ts.x, &b.name)
            {
                unavailable.push(missing("x", ts.x, "the source cannot bucket it so"));
            }
            for y in &ts.y {
                match raw {
                    true => {
                        if let Some(k) = y.value.field {
                            need("y", k, &mut unavailable);
                        }
                    }
                    false => value("y", &y.value, &mut unavailable),
                }
            }
            let ok = ts.series.is_some_and(|s| raw || support.pivots(s));
            optional(&mut ts.series, "series", ok, &mut not_applied);
            // Auto detail draws rows where the source cannot answer the
            // pixel-wide buckets it would switch to; pinned, it is kept.
            let m4 = (ts.y.iter())
                .filter_map(|y| y.value.field)
                .all(|m| support.answers_m4(ts.x, m));
            if raw && ts.detail == Detail::Auto && !m4 {
                ts.detail = Detail::Rows;
            }
        }
        ChartSpec::Histogram(h) => {
            need("value", h.value, &mut unavailable);
            if known(h.value) && !support.buckets_by(h.value, "width") {
                unavailable.push(missing("value", h.value, "the source cannot bin it"));
            }
            let ok = h.series.is_some_and(|s| support.pivots(s));
            optional(&mut h.series, "series", ok, &mut not_applied);
        }
        ChartSpec::StateTimeline(st) => {
            match st.time {
                Some(t) => need("time", t, &mut unavailable),
                None => unavailable.push(Missing {
                    channel: "time",
                    field: None,
                    why: "no field names when a run starts".to_owned(),
                }),
            }
            need("row", st.row, &mut unavailable);
            need("state", st.state, &mut unavailable);
            optional(&mut st.end, "end", true, &mut not_applied);
        }
    }
    // A measure in a third unit is left out, rather than mixing scales;
    // an unavailable chart draws nothing, so it leaves nothing out.
    // `values()` lists a spec's values in its channel's order (`y`, or a
    // gauge's `value`), so `kept` pairs with that channel by position.
    let values = applied.values().into_owned();
    let units: Vec<Option<String>> = (values.iter())
        .map(|v| measure_unit(v, v.field.and_then(|k| schema.field(k)).map(|f| &f.field)))
        .collect();
    let axes = assign_axes(&units);
    if axes.iter().any(Option::is_none) && unavailable.is_empty() {
        let keep: Vec<bool> = axes.iter().map(Option::is_some).collect();
        for (v, _) in values.iter().zip(&keep).filter(|(_, k)| !**k) {
            not_applied.push(Missing {
                channel: match applied {
                    ChartSpec::Gauge(_) => "value",
                    _ => "y",
                },
                field: v.field,
                why: "a third unit: a chart has two value axes at most".to_owned(),
            });
        }
        let mut kept = keep.iter();
        match &mut applied {
            ChartSpec::TimeSeries(ts) => ts.y.retain(|_| *kept.next().unwrap_or(&true)),
            ChartSpec::Bar(bar) => bar.y.retain(|_| *kept.next().unwrap_or(&true)),
            ChartSpec::Gauge(g) => g.value.retain(|_| *kept.next().unwrap_or(&true)),
            _ => {}
        }
    }
    Availability {
        unavailable,
        not_applied,
        applied,
    }
}
