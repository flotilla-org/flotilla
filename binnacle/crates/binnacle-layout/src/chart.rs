//! The Chart Spec as a document holds it: by the Table Source's column
//! IDs (a described table's field names), its channels as JSON objects
//! naming a field, its drawing choices in `options`. A Layout keeps a
//! list of them as its `charts` part, each with an `id`, and one also
//! stands alone, for a chart a host or agent opens from it.
//!
//! Every channel may be left out, so `{"type": "bar"}` is a spec: opening
//! one ([`ChartSpec::open`]) fills its required channels and value lists
//! from the best of the schema's suggestions of its type, the Chart fills
//! its optional ones ([`binnacle_chart::fill`]), and saving the Chart's
//! spec ([`ChartSpec::from_spec`]) writes back every channel it was given,
//! so the saved chart keeps its meaning when the rules change.

use binnacle_chart as chart;
use binnacle_chart::{ChartSchema, GroupingSupport};
use binnacle_core::{self as core, Key};
use binnacle_format::Timestamp;
use binnacle_format::interval::Step;
use binnacle_format::palette::Level as PaintLevel;
use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::IdMap;
use crate::num;
use crate::view::{AggregateValue, Bucket, FilterSpec, filter_ids, filter_keys};

/// What a chart shows: its `type`, its channels by column ID, an optional
/// `filter` in the View Spec's filter form, and its `options`. The types
/// and channels are a closed list: one the document does not define is
/// an error, and a new one is a new Layout version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
#[schemars(title = "ChartSpec")]
pub enum ChartSpec<Id> {
    Bar(BarSpec<Id>),
    Stat(StatSpec<Id>),
    Gauge(GaugeSpec<Id>),
    TimeSeries(TimeSeriesSpec<Id>),
    Histogram(HistogramSpec<Id>),
    StateTimeline(StateTimelineSpec<Id>),
}

/// A channel naming a field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct Field<Id> {
    pub field: Id,
}

impl<Id> Field<Id> {
    pub fn new(field: Id) -> Self {
        Field { field }
    }
}

/// A bar chart: aggregates `y` of each category `x`, split by an
/// optional `series`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct BarSpec<Id> {
    /// The chart's identity in its Layout: unique there, keying its live
    /// state and a host's placement. A spec that stands alone needs none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub x: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub y: Vec<AggregateValue<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub series: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "Options::is_unset")]
    pub options: Options,
}

/// One number: an aggregate, or the `last` value by a time field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct StatSpec<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub value: Option<AggregateValue<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "Options::is_unset")]
    pub options: Options,
}

/// Aggregates against a range, one gauge each or one per `label`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct GaugeSpec<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value: Vec<AggregateValue<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub label: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "GaugeOptions::is_unset")]
    pub options: GaugeOptions,
}

/// Measures `y` over a time `x`, bucketed or raw, split by an optional
/// `series`, over a `window`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct TimeSeriesSpec<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub x: Option<TimeChannel<Id>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub y: Vec<YChannel<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub series: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub window: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "TimeSeriesOptions::is_unset")]
    pub options: TimeSeriesOptions,
}

/// A time series's time channel, and the bucket its rows group by (none
/// reads them raw).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct TimeChannel<Id> {
    pub field: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub bucket: Option<Bucket>,
}

/// A time series measure: an aggregate (`null` field for a count), and
/// how a bucket with no rows draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct YChannel<Id> {
    pub field: Option<Id>,
    pub aggregate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub params: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub fill: Option<Fill>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Fill {
    Zero,
    Gap,
    Previous,
}

/// The counts of a number `value`'s bins, split by an optional `series`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct HistogramSpec<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub value: Option<BinnedChannel<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub series: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "Options::is_unset")]
    pub options: Options,
}

/// A histogram's number channel and its bins (ten, unless it says).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct BinnedChannel<Id> {
    pub field: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub bins: Option<Bins>,
}

/// Bins of a width, or about a count of them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Bins {
    Width(
        #[serde(with = "num")]
        #[schemars(with = "f64")]
        f64,
    ),
    Count(u32),
}

/// Each entity `row`'s `state` over time: its current run starting at
/// `time`, an optional `end`, over a `window`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct StateTimelineSpec<Id> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub time: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub row: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub state: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub end: Option<Field<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub window: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub filter: Option<FilterSpec<Id>>,
    #[serde(default, skip_serializing_if = "Options::is_unset")]
    pub options: Options,
}

/// The time a chart shows by default: the last duration up to now
/// (`{"last": "PT6H"}`, an ISO 8601 duration), or a fixed range in
/// milliseconds since the Unix epoch (`{"from", "to"}`). Left out, all
/// rows.
/// A range must run forwards: one whose `to` is not past its `from` is
/// an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields, try_from = "RawWindow")]
pub enum Window {
    Last { last: Duration },
    Range { from: i64, to: i64 },
}

// A window as written, before its range is checked; schemars reads it
// for `Window`'s schema, so its doc is the schema's description.
/// The time a chart shows by default: the last ISO 8601 duration up to
/// now (`{"last": "PT6H"}`), or a fixed range in milliseconds since the
/// Unix epoch (`{"from", "to"}`, `to` after `from`). Left out, all rows.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(rename = "Window")]
enum RawWindow {
    Last { last: Duration },
    Range { from: i64, to: i64 },
}

impl TryFrom<RawWindow> for Window {
    type Error = String;

    fn try_from(raw: RawWindow) -> Result<Window, String> {
        match raw {
            RawWindow::Last { last } => Ok(Window::Last { last }),
            RawWindow::Range { from, to } if to > from => Ok(Window::Range { from, to }),
            RawWindow::Range { from, to } => Err(format!(
                "a window's range runs forwards: {to} is not after {from}"
            )),
        }
    }
}

/// An ISO 8601 duration ([`Step::parse`] reads it): a fixed length
/// (`PT6H`, `PT0.25S`) or one calendar unit (`P1D`, `P2W`, `P1M`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Duration(pub Step);

impl Serialize for Duration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.iso())
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Step::parse(&text)
            .map(Duration)
            .ok_or_else(|| de::Error::custom(format_args!("not an ISO 8601 duration: {text}")))
    }
}

impl JsonSchema for Duration {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Duration".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "An ISO 8601 duration: a fixed length (`PT6H`, `PT0.25S`) or one calendar unit (`P1D`, `P2W`, `P1M`, `P1Y`).",
            "type": "string",
            "pattern": "^P",
        })
    }
}

/// The drawing choices every type takes: `colors`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    #[serde(default, skip_serializing_if = "Colors::is_empty")]
    pub colors: Colors,
}

impl Options {
    pub fn is_unset(&self) -> bool {
        *self == Options::default()
    }
}

/// A gauge's drawing choices: its `style`, its range, and `colors`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GaugeOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub style: Option<GaugeStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "num::option")]
    #[schemars(with = "Option<f64>", transform = crate::absent_not_null)]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "num::option")]
    #[schemars(with = "Option<f64>", transform = crate::absent_not_null)]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Colors::is_empty")]
    pub colors: Colors,
}

impl GaugeOptions {
    pub fn is_unset(&self) -> bool {
        *self == GaugeOptions::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GaugeStyle {
    Gauge,
    BarGauge,
}

/// A time series's drawing choices: its `style`, whether its series
/// `stack`, its `detail`, and `colors`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimeSeriesOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub style: Option<SeriesStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub stack: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::absent_not_null)]
    pub detail: Option<Detail>,
    #[serde(default, skip_serializing_if = "Colors::is_empty")]
    pub colors: Colors,
}

impl TimeSeriesOptions {
    pub fn is_unset(&self) -> bool {
        *self == TimeSeriesOptions::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SeriesStyle {
    Line,
    Area,
    Points,
    Bars,
}

/// How a time series reads its rows: as the source can (`auto`), always
/// raw (`rows`), or always bucketed (`buckets`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    Auto,
    Rows,
    Buckets,
}

/// Colours by label (the Stable Text a legend shows): `#rrggbb` for both
/// themes, `{"light", "dark"}`, a level's name (`ok`, `warn`,
/// `critical`, `neutral`) or a palette index from 0 to 5. An entry that
/// does not read is an error; a label no mark has is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Colors(pub chart::Colors);

impl Colors {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    light: String,
    dark: String,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "a colour: `#rrggbb`, `{\"light\", \"dark\"}`, a level's name or a palette index from 0 to 5"
)]
enum Choice {
    Text(String),
    Index(u64),
    Pair(Pair),
}

struct Written(chart::ColorChoice);

impl Serialize for Written {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            chart::ColorChoice::Color(c) if c.light == c.dark => {
                serializer.serialize_str(&c.light.hex())
            }
            chart::ColorChoice::Color(c) => Pair {
                light: c.light.hex(),
                dark: c.dark.hex(),
            }
            .serialize(serializer),
            chart::ColorChoice::Level(level) => serializer.serialize_str(level.name()),
            chart::ColorChoice::Palette(i) => serializer.serialize_u8(i),
            _ => Err(serde::ser::Error::custom(
                "a colour choice this document does not hold",
            )),
        }
    }
}

impl Serialize for Colors {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (label, choice) in self.0.iter() {
            map.serialize_entry(label, &Written(choice))?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Colors {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = Colors;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("colours by label")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Colors, A::Error> {
                let mut colors = chart::Colors::default();
                while let Some((label, choice)) = map.next_entry::<String, Choice>()? {
                    let choice = match choice {
                        Choice::Text(text) => chart::ColorChoice::parse(&text),
                        Choice::Index(i) => chart::ColorChoice::palette(i),
                        Choice::Pair(p) => chart::ColorChoice::pair(&p.light, &p.dark),
                    };
                    colors = colors.with(label, choice.map_err(de::Error::custom)?);
                }
                Ok(Colors(colors))
            }
        }
        deserializer.deserialize_map(Entries)
    }
}

impl JsonSchema for Colors {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Colors".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let hex = "^#[0-9A-Fa-f]{6}$";
        let levels: Vec<&str> = PaintLevel::ALL.iter().map(|l| l.name()).collect();
        schemars::json_schema!({
            "description": "Colours by label: `#rrggbb` for both themes, a light and a dark one, a level's name, or a palette index from 0 to 5.",
            "type": "object",
            "additionalProperties": {
                "anyOf": [
                    { "type": "string", "pattern": hex },
                    { "enum": levels },
                    { "type": "integer", "minimum": 0, "maximum": binnacle_format::palette::SERIES.len() - 1 },
                    {
                        "type": "object",
                        "properties": {
                            "light": { "type": "string", "pattern": hex },
                            "dark": { "type": "string", "pattern": hex },
                        },
                        "required": ["light", "dark"],
                        "additionalProperties": false,
                    },
                ],
            },
        })
    }
}

/// A channel of a spec that does not resolve: its name (`x`, `y`,
/// `filter`, ...) and the ID it names, or none where the spec left a
/// required channel out and no suggestion of its type fills it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved<Id> {
    pub channel: &'static str,
    pub field: Option<Id>,
}

/// A spec opened: the Chart Spec by Keys, and the channels left out of it
/// because they name a field the source does not have (an optional
/// channel, one of several values, a filter's condition). The chart draws
/// the rest.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened<Id> {
    pub spec: chart::ChartSpec,
    pub not_applied: Vec<Unresolved<Id>>,
}

/// Resolves a spec's IDs to Keys, keeping what does not resolve.
struct Resolve<'a, RowId, Id, M> {
    ids: &'a M,
    unavailable: Vec<Unresolved<Id>>,
    not_applied: Vec<Unresolved<Id>>,
    row: std::marker::PhantomData<RowId>,
}

impl<RowId, Id: Clone, M: IdMap<RowId, Id>> Resolve<'_, RowId, Id, M> {
    /// A required channel's Key, if it names a field the source has.
    fn required(&mut self, channel: &'static str, field: &Id) -> Option<Key> {
        let key = self.ids.col_key(field);
        if key.is_none() {
            (self.unavailable).push(Unresolved {
                channel,
                field: Some(field.clone()),
            });
        }
        key
    }

    /// An optional channel's Key, if it names one.
    fn optional(&mut self, channel: &'static str, field: Option<&Id>) -> Option<Key> {
        let field = field?;
        let key = self.ids.col_key(field);
        if key.is_none() {
            (self.not_applied).push(Unresolved {
                channel,
                field: Some(field.clone()),
            });
        }
        key
    }

    /// A list of values, each one naming no field left out; a list none
    /// of which resolves is a required channel that does not.
    fn values<T>(
        &mut self,
        channel: &'static str,
        values: &[T],
        field: impl Fn(&T) -> Option<&Id>,
        value: impl Fn(&T, Option<Key>) -> core::AggregateValue,
    ) -> Vec<(core::AggregateValue, usize)> {
        let mut missing = Vec::new();
        let out: Vec<(core::AggregateValue, usize)> = (values.iter().enumerate())
            .filter_map(|(i, v)| match field(v) {
                None => Some((value(v, None), i)),
                Some(id) => match self.ids.col_key(id) {
                    Some(k) => Some((value(v, Some(k)), i)),
                    None => {
                        missing.push(Unresolved {
                            channel,
                            field: Some(id.clone()),
                        });
                        None
                    }
                },
            })
            .collect();
        match (out.is_empty(), values.is_empty()) {
            (true, false) => self.unavailable.extend(missing),
            _ => self.not_applied.extend(missing),
        }
        out
    }

    /// The filter by Keys, a condition naming a field the source does not
    /// have left out and listed.
    fn filter(&mut self, filter: Option<&FilterSpec<Id>>) -> core::FilterSpec {
        let Some(filter) = filter else {
            return core::FilterSpec::default();
        };
        for c in &filter.conditions {
            if self.ids.col_key(&c.id).is_none() {
                (self.not_applied).push(Unresolved {
                    channel: "filter",
                    field: Some(c.id.clone()),
                });
            }
        }
        filter_keys(filter, |id| self.ids.col_key(id))
    }
}

fn aggregate(v: &AggregateValue<impl Sized>, field: Option<Key>) -> core::AggregateValue {
    core::AggregateValue::new(field, v.aggregate.clone())
        .with_params(v.params.clone().unwrap_or_default())
}

fn aggregate_id<Id>(
    v: &core::AggregateValue,
    id: impl Fn(Key) -> Option<Id>,
) -> Option<AggregateValue<Id>> {
    let field = match v.field {
        Some(f) => Some(id(f)?),
        None => None,
    };
    Some(AggregateValue {
        field,
        aggregate: v.aggregate.clone(),
        params: (!v.params.is_empty()).then(|| v.params.clone()),
    })
}

fn window_of(window: &Window) -> chart::TimeWindow {
    match *window {
        Window::Last { last } => chart::TimeWindow::Last(last.0),
        Window::Range { from, to } => chart::TimeWindow::Range {
            from: Timestamp::from_unix_millis(from),
            to: Timestamp::from_unix_millis(to),
        },
    }
}

fn window_doc(window: chart::TimeWindow) -> Window {
    match window {
        chart::TimeWindow::Last(step) => Window::Last {
            last: Duration(step),
        },
        chart::TimeWindow::Range { from, to } => Window::Range {
            from: from.unix_millis(),
            to: to.unix_millis(),
        },
    }
}

/// The best of `schema`'s suggestions `pick` takes, in rank order.
fn suggested<T>(
    schema: &ChartSchema,
    support: &GroupingSupport,
    pick: impl Fn(&chart::ChartSpec) -> Option<T>,
) -> Option<T> {
    (chart::suggest(schema, support).iter()).find_map(|s| pick(&s.spec))
}

impl<Id> ChartSpec<Id> {
    /// The chart's identity in its Layout, if it has one.
    pub fn id(&self) -> Option<&str> {
        match self {
            ChartSpec::Bar(s) => s.id.as_deref(),
            ChartSpec::Stat(s) => s.id.as_deref(),
            ChartSpec::Gauge(s) => s.id.as_deref(),
            ChartSpec::TimeSeries(s) => s.id.as_deref(),
            ChartSpec::Histogram(s) => s.id.as_deref(),
            ChartSpec::StateTimeline(s) => s.id.as_deref(),
        }
    }
}

impl<Id: Clone> ChartSpec<Id> {
    /// The Chart Spec by Keys, `ids` naming each column, to open a Chart
    /// with. Channels the spec leaves out that a chart cannot do without
    /// (a bar's `x`, a stat's `value`, a time series's `x`, a histogram's
    /// `value`, a timeline's `row` and `state`), and its value lists
    /// (`y`, a gauge's `value`), come from the best of `schema`'s
    /// suggestions of its type that agrees with the required channels it
    /// names. The Chart fills its optional ones from `schema` itself.
    ///
    /// A required channel naming a field the source does not have, or
    /// one left out that no suggestion fills, is an error, listing each:
    /// the host shows the chart unavailable, naming them, and keeps the
    /// spec, to open again when the field returns. An optional channel,
    /// one of several values, or a filter's condition naming one is left
    /// out and listed in [`Opened::not_applied`].
    pub fn open<RowId>(
        &self,
        ids: &impl IdMap<RowId, Id>,
        schema: &ChartSchema,
        support: &GroupingSupport,
    ) -> Result<Opened<Id>, Vec<Unresolved<Id>>> {
        let mut r = Resolve {
            ids,
            unavailable: Vec::new(),
            not_applied: Vec::new(),
            row: std::marker::PhantomData,
        };
        let spec = self.resolve(&mut r, schema, support);
        match (spec, r.unavailable.is_empty()) {
            (Some(spec), true) => Ok(Opened {
                spec,
                not_applied: r.not_applied,
            }),
            _ => Err(r.unavailable),
        }
    }

    fn resolve<RowId, M: IdMap<RowId, Id>>(
        &self,
        r: &mut Resolve<'_, RowId, Id, M>,
        schema: &ChartSchema,
        support: &GroupingSupport,
    ) -> Option<chart::ChartSpec> {
        // A required channel the spec leaves out, from the best agreeing
        // suggestion; none is unavailable.
        fn absent<Id>(r: &mut Vec<Unresolved<Id>>, channel: &'static str) {
            r.push(Unresolved {
                channel,
                field: None,
            });
        }
        let spec = match self {
            ChartSpec::Bar(s) => {
                let x = s.x.as_ref().map(|x| r.required("x", &x.field));
                let y = r.values("y", &s.y, |v| v.field.as_ref(), aggregate);
                let series = r.optional("series", s.series.as_ref().map(|f| &f.field));
                let filter = r.filter(s.filter.as_ref());
                let pick = suggested(schema, support, |spec| match spec {
                    chart::ChartSpec::Bar(b) if x.is_none_or(|x| x == Some(b.x)) => {
                        Some((b.x, b.y.clone()))
                    }
                    _ => None,
                });
                let x = match (x, &pick) {
                    (Some(x), _) => x?,
                    (None, Some((x, _))) => *x,
                    (None, None) => {
                        absent(&mut r.unavailable, "x");
                        return None;
                    }
                };
                let y = match (y.is_empty() && s.y.is_empty(), pick) {
                    (true, Some((_, y))) => y,
                    _ => y.into_iter().map(|(v, _)| v).collect(),
                };
                let mut bar = chart::BarSpec::new(x).y(y).filter(filter);
                bar.series = series;
                bar.colors = s.options.colors.0.clone();
                chart::ChartSpec::Bar(bar)
            }
            ChartSpec::Stat(s) => {
                let value = (s.value.as_ref()).map(|v| {
                    let field = match &v.field {
                        Some(f) => Some(r.required("value", f)?),
                        None => None,
                    };
                    Some(aggregate(v, field))
                });
                let filter = r.filter(s.filter.as_ref());
                let value = match value {
                    Some(v) => v?,
                    None => match suggested(schema, support, |spec| match spec {
                        chart::ChartSpec::Stat(st) => Some(st.value.clone()),
                        _ => None,
                    }) {
                        Some(v) => v,
                        None => {
                            absent(&mut r.unavailable, "value");
                            return None;
                        }
                    },
                };
                let mut stat = chart::StatSpec::new(value).filter(filter);
                stat.colors = s.options.colors.0.clone();
                chart::ChartSpec::Stat(stat)
            }
            ChartSpec::Gauge(s) => {
                let value = r.values("value", &s.value, |v| v.field.as_ref(), aggregate);
                let label = r.optional("label", s.label.as_ref().map(|f| &f.field));
                let filter = r.filter(s.filter.as_ref());
                let value = match value.is_empty() && s.value.is_empty() {
                    true => suggested(schema, support, |spec| match spec {
                        chart::ChartSpec::Gauge(g) => Some(g.value.clone()),
                        _ => None,
                    })
                    .unwrap_or_default(),
                    false => value.into_iter().map(|(v, _)| v).collect(),
                };
                let mut gauge = chart::GaugeSpec::new(value)
                    .range(s.options.min, s.options.max)
                    .style(match s.options.style {
                        Some(GaugeStyle::BarGauge) => chart::GaugeStyle::Bar,
                        Some(GaugeStyle::Gauge) | None => chart::GaugeStyle::Gauge,
                    })
                    .filter(filter);
                gauge.label = label;
                gauge.colors = s.options.colors.0.clone();
                chart::ChartSpec::Gauge(gauge)
            }
            ChartSpec::TimeSeries(s) => {
                let x = s.x.as_ref().map(|x| r.required("x", &x.field));
                let y = r.values(
                    "y",
                    &s.y,
                    |v| v.field.as_ref(),
                    |v, field| {
                        core::AggregateValue::new(field, v.aggregate.clone())
                            .with_params(v.params.clone().unwrap_or_default())
                    },
                );
                let series = r.optional("series", s.series.as_ref().map(|f| &f.field));
                let filter = r.filter(s.filter.as_ref());
                let pick = suggested(schema, support, |spec| match spec {
                    chart::ChartSpec::TimeSeries(t) if x.is_none_or(|x| x == Some(t.x)) => {
                        Some((t.x, t.bucket.clone(), t.y.clone()))
                    }
                    _ => None,
                });
                let (x, bucket) = match (x, &s.x, &pick) {
                    (Some(x), Some(doc), _) => (
                        x?,
                        (doc.bucket.as_ref())
                            .map(|b| core::Bucket::new(b.name.clone(), b.params.clone())),
                    ),
                    (_, _, Some((x, bucket, _))) => (*x, bucket.clone()),
                    _ => {
                        absent(&mut r.unavailable, "x");
                        return None;
                    }
                };
                let y: Vec<chart::YChannel> = match (y.is_empty() && s.y.is_empty(), pick) {
                    (true, Some((_, _, y))) => y,
                    _ => (y.into_iter())
                        .map(|(v, i)| {
                            let mut y = chart::YChannel::new(v);
                            y.fill = s.y[i].fill.map(|f| match f {
                                Fill::Zero => chart::Fill::Zero,
                                Fill::Gap => chart::Fill::Gap,
                                Fill::Previous => chart::Fill::Previous,
                            });
                            y
                        })
                        .collect(),
                };
                let o = &s.options;
                let mut ts = chart::TimeSeriesSpec::new(x)
                    .y(y)
                    .style(match o.style {
                        None | Some(SeriesStyle::Line) => chart::SeriesStyle::Line,
                        Some(SeriesStyle::Area) => chart::SeriesStyle::Area,
                        Some(SeriesStyle::Points) => chart::SeriesStyle::Points,
                        Some(SeriesStyle::Bars) => chart::SeriesStyle::Bars,
                    })
                    .stack(o.stack.unwrap_or(false))
                    .detail(match o.detail {
                        None | Some(Detail::Auto) => chart::Detail::Auto,
                        Some(Detail::Rows) => chart::Detail::Rows,
                        Some(Detail::Buckets) => chart::Detail::Buckets,
                    })
                    .filter(filter);
                ts.bucket = bucket;
                ts.series = series;
                ts.window = s.window.as_ref().map(window_of);
                ts.colors = o.colors.0.clone();
                chart::ChartSpec::TimeSeries(ts)
            }
            ChartSpec::Histogram(s) => {
                let value = s.value.as_ref().map(|v| r.required("value", &v.field));
                let series = r.optional("series", s.series.as_ref().map(|f| &f.field));
                let filter = r.filter(s.filter.as_ref());
                let (value, bins) = match (value, &s.value) {
                    (Some(k), Some(doc)) => (
                        k?,
                        match doc.bins {
                            Some(Bins::Width(w)) => chart::Bins::Width(w),
                            Some(Bins::Count(n)) => chart::Bins::Count(n),
                            None => chart::Bins::DEFAULT,
                        },
                    ),
                    _ => match suggested(schema, support, |spec| match spec {
                        chart::ChartSpec::Histogram(h) => Some((h.value, h.bins)),
                        _ => None,
                    }) {
                        Some(pick) => pick,
                        None => {
                            absent(&mut r.unavailable, "value");
                            return None;
                        }
                    },
                };
                let mut h = chart::HistogramSpec::new(value).bins(bins).filter(filter);
                h.series = series;
                h.colors = s.options.colors.0.clone();
                chart::ChartSpec::Histogram(h)
            }
            ChartSpec::StateTimeline(s) => {
                let row = s.row.as_ref().map(|f| r.required("row", &f.field));
                let state = s.state.as_ref().map(|f| r.required("state", &f.field));
                let time = r.optional("time", s.time.as_ref().map(|f| &f.field));
                let end = r.optional("end", s.end.as_ref().map(|f| &f.field));
                let filter = r.filter(s.filter.as_ref());
                let agrees =
                    |want: Option<Option<Key>>, have: Key| want.is_none_or(|w| w == Some(have));
                let pick = suggested(schema, support, |spec| match spec {
                    chart::ChartSpec::StateTimeline(t)
                        if agrees(row, t.row) && agrees(state, t.state) =>
                    {
                        Some((t.row, t.state))
                    }
                    _ => None,
                });
                let mut chosen = |doc: Option<Option<Key>>, picked: Option<Key>, channel| match doc
                {
                    Some(k) => k,
                    None if picked.is_some() => picked,
                    None => {
                        absent(&mut r.unavailable, channel);
                        None
                    }
                };
                let row = chosen(row, pick.map(|p| p.0), "row");
                let state = chosen(state, pick.map(|p| p.1), "state");
                let mut st = chart::StateTimelineSpec::new(row?, state?).filter(filter);
                st.time = time;
                st.end = end;
                st.window = s.window.as_ref().map(window_of);
                st.colors = s.options.colors.0.clone();
                chart::ChartSpec::StateTimeline(st)
            }
        };
        Some(spec)
    }

    /// `spec` as a document, `ids` naming each Key, with identity `id`:
    /// every channel it has, which a Chart's spec has filled
    /// ([`binnacle_chart::Chart::spec`]), so a saved chart keeps its
    /// meaning when the inference rules change; and its options where
    /// they are not the type's defaults. A channel naming a Key `ids`
    /// does not know is left out, as [`ViewSpec::from_keys`] leaves one
    /// out, and so is a type this document does not hold.
    ///
    /// [`ViewSpec::from_keys`]: crate::ViewSpec::from_keys
    pub fn from_spec<RowId>(
        id: Option<String>,
        spec: &chart::ChartSpec,
        ids: &impl IdMap<RowId, Id>,
    ) -> Option<Self> {
        let col = |k: Key| ids.col_id(k);
        let field = |k: Option<Key>| Some(Field::new(col(k?)?));
        let filter =
            |f: &core::FilterSpec| (*f != core::FilterSpec::default()).then(|| filter_ids(f, col));
        let colors = |c: &chart::Colors| Colors(c.clone());
        let values = |vs: &[core::AggregateValue]| -> Vec<AggregateValue<Id>> {
            vs.iter().filter_map(|v| aggregate_id(v, col)).collect()
        };
        Some(match spec {
            chart::ChartSpec::Bar(s) => ChartSpec::Bar(BarSpec {
                id,
                x: field(Some(s.x)),
                y: values(&s.y),
                series: field(s.series),
                filter: filter(&s.filter),
                options: Options {
                    colors: colors(&s.colors),
                },
            }),
            chart::ChartSpec::Stat(s) => ChartSpec::Stat(StatSpec {
                id,
                value: aggregate_id(&s.value, col),
                filter: filter(&s.filter),
                options: Options {
                    colors: colors(&s.colors),
                },
            }),
            chart::ChartSpec::Gauge(s) => ChartSpec::Gauge(GaugeSpec {
                id,
                value: values(&s.value),
                label: field(s.label),
                filter: filter(&s.filter),
                options: GaugeOptions {
                    style: match s.style {
                        chart::GaugeStyle::Gauge => None,
                        chart::GaugeStyle::Bar => Some(GaugeStyle::BarGauge),
                    },
                    min: s.min,
                    max: s.max,
                    colors: colors(&s.colors),
                },
            }),
            chart::ChartSpec::TimeSeries(s) => ChartSpec::TimeSeries(TimeSeriesSpec {
                id,
                x: col(s.x).map(|field| TimeChannel {
                    field,
                    bucket: s.bucket.as_ref().map(|b| Bucket {
                        name: b.name.clone(),
                        params: b.params.clone(),
                    }),
                }),
                y: (s.y.iter())
                    .filter_map(|y| {
                        let v = aggregate_id(&y.value, col)?;
                        Some(YChannel {
                            field: v.field,
                            aggregate: v.aggregate,
                            params: v.params,
                            fill: y.fill.map(|f| match f {
                                chart::Fill::Zero => Fill::Zero,
                                chart::Fill::Gap => Fill::Gap,
                                chart::Fill::Previous => Fill::Previous,
                            }),
                        })
                    })
                    .collect(),
                series: field(s.series),
                window: s.window.map(window_doc),
                filter: filter(&s.filter),
                options: TimeSeriesOptions {
                    style: match s.style {
                        chart::SeriesStyle::Line => None,
                        chart::SeriesStyle::Area => Some(SeriesStyle::Area),
                        chart::SeriesStyle::Points => Some(SeriesStyle::Points),
                        chart::SeriesStyle::Bars => Some(SeriesStyle::Bars),
                    },
                    stack: s.stack.then_some(true),
                    detail: match s.detail {
                        chart::Detail::Auto => None,
                        chart::Detail::Rows => Some(Detail::Rows),
                        chart::Detail::Buckets => Some(Detail::Buckets),
                    },
                    colors: colors(&s.colors),
                },
            }),
            chart::ChartSpec::Histogram(s) => ChartSpec::Histogram(HistogramSpec {
                id,
                value: col(s.value).map(|field| BinnedChannel {
                    field,
                    bins: Some(match s.bins {
                        chart::Bins::Width(w) => Bins::Width(w),
                        chart::Bins::Count(n) => Bins::Count(n),
                    }),
                }),
                series: field(s.series),
                filter: filter(&s.filter),
                options: Options {
                    colors: colors(&s.colors),
                },
            }),
            chart::ChartSpec::StateTimeline(s) => ChartSpec::StateTimeline(StateTimelineSpec {
                id,
                time: field(s.time),
                row: field(Some(s.row)),
                state: field(Some(s.state)),
                end: field(s.end),
                window: s.window.map(window_doc),
                filter: filter(&s.filter),
                options: Options {
                    colors: colors(&s.colors),
                },
            }),
            _ => return None,
        })
    }
}

impl<Id: Serialize> ChartSpec<Id> {
    /// The spec as JSON, numbers written as JavaScript writes them.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a Chart Spec always serialises")
    }
}

impl<Id: for<'de> Deserialize<'de>> ChartSpec<Id> {
    /// A spec from JSON: a type, channel or option the document does not
    /// define is an error, as is a `colors` entry that does not read.
    pub fn from_json(json: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(json)
    }
}
