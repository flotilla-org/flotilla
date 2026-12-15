//! What a schema says about a field's data, for charts: whether it is a
//! measure and how it aggregates, its natural range and thresholds, its
//! categories' levels and colours, how a time field's rows are spaced, and
//! the start field an end field pairs with. Choices for one chart are the
//! Chart Spec's; these are facts about the data, the same for every chart.

use crate::interval::Step;
use crate::palette::{Color, Level};

/// A field's chart facts. The default says nothing: a dimension, with no
/// range, thresholds, levels or spacing.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FieldFacts {
    /// The default aggregate, which makes the field a measure.
    pub aggregate: Option<DefaultAggregate>,
    /// It only goes up: charts show its rate.
    pub counter: bool,
    /// Its natural range, for gauges and axes: soft, so values outside it
    /// still show.
    pub range: Option<NaturalRange>,
    /// Values from which a level holds, in any order.
    pub thresholds: Vec<Threshold>,
    /// Its categories' levels and colours, in their declared order.
    pub categories: Vec<CategoryFacts>,
    /// A time field's expected spacing between rows.
    pub interval: Option<Step>,
    /// A time field whose rows come when they come: lines never break on
    /// spacing.
    pub irregular: bool,
    /// For an `end` field, the start field it pairs with.
    pub start: Option<String>,
    /// The `color`-role field whose value is this one's colour, where the
    /// field names one: each series or category of it takes the colour
    /// its rows carry.
    pub color: Option<String>,
}

impl FieldFacts {
    /// Whether the field is a measure: it has a default aggregate.
    pub fn measure(&self) -> bool {
        self.aggregate.is_some()
    }

    /// Whether an axis of the field starts at zero: its default aggregate
    /// is `sum` or `count`.
    pub fn from_zero(&self) -> bool {
        (self.aggregate.as_ref()).is_some_and(|a| matches!(a.name.as_str(), "sum" | "count"))
    }

    /// The level `value` is at: the highest threshold at or below it, the
    /// last declared of two at the same value. `None` below every
    /// threshold, or with none.
    pub fn level_at(&self, value: f64) -> Option<Level> {
        // A NaN value passes no threshold, and a schema's are finite.
        (self.thresholds.iter())
            .filter(|t| t.value <= value)
            .max_by(|a, b| a.value.total_cmp(&b.value))
            .map(|t| t.level)
    }

    /// The colour category `value` declares, if any.
    pub fn category_color(&self, value: &str) -> Option<Color> {
        (self.categories.iter()).find(|c| c.value == value)?.color
    }

    /// The level category `value` declares, if any.
    pub fn category_level(&self, value: &str) -> Option<Level> {
        (self.categories.iter()).find(|c| c.value == value)?.level
    }
}

/// An aggregate with its parameters, as `aggregate` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultAggregate {
    pub name: String,
    pub params: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NaturalRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// From `value` up (to the next threshold), the data is at `level`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Threshold {
    pub value: f64,
    pub level: Level,
}

/// One category's facts: the value that compares, and the level and colour
/// it declares, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryFacts {
    pub value: String,
    pub level: Option<Level>,
    pub color: Option<Color>,
}
