//! The Layout: the portable, versioned document of how a table is
//! presented, by the Table Source's IDs. It holds the View Spec, a partial
//! order of the items, the pinned items, Size Overrides and the Header
//! Band thicknesses, each part optional. A source ships one as its default
//! view, a user's saved layout is another, and [`Layout::layered`] lays the
//! second over the first. [`Layout::ladder`] lays the whole ladder of
//! [`Rungs`]: built-in, source, shared, area and instance.
//!
//! It also holds the table's charts, each a Chart Spec with an `id`
//! ([`chart`]).
//!
//! As JSON it is version 3 of the web's `Layout` (`web/src/layout.ts`),
//! byte for byte: the same fields, and numbers written as JavaScript writes
//! them. It reads and writes as CBOR too. Versions 1 (the same document
//! without `order` and `charts`) and 2 (without `charts`) still read. `layout.schema.json` beside this crate is
//! its JSON Schema, with IDs as [`JsonId`] has them.

pub mod chart;
mod grid;
mod id;
mod ids;
mod num;
pub mod view;

use std::fmt;

use schemars::JsonSchema;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use id::JsonId;
pub use ids::{IdMap, IdTable};
pub use view::ViewSpec;

/// The version a Layout is written as.
pub const LAYOUT_VERSION: u32 = 3;
const LAYOUT_VERSION_U64: u64 = LAYOUT_VERSION as u64;

/// How a table is presented, by the Table Source's IDs. A part left out is
/// not set: restoring leaves the Grid's own, and layering keeps the
/// default's. A field the document does not define is an error.
///
/// `RowId` and `ColId` name every item of their axis, as the Table Source
/// does: a grouped or pivoted axis's Group Items and Summary Items too,
/// which the View Spec's open groups (`expand.except`) name, and which may
/// be pinned or sized like any item. A source whose leaves have keys of
/// their own (a described table's primary keys) names its Group Items so
/// that no leaf shares an ID with one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "Layout")]
#[serde(deny_unknown_fields)]
#[serde(bound(
    serialize = "RowId: Serialize, ColId: Serialize",
    deserialize = "RowId: Deserialize<'de>, ColId: Deserialize<'de>"
))]
pub struct Layout<RowId, ColId> {
    pub version: Version,
    /// The View Spec: each axis's filter, sort and hidden items, and the
    /// grouping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub view: Option<ViewSpec<RowId, ColId>>,
    /// The items to place first on each axis, in this order; the rest
    /// follow in the Table Source's order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub order: Option<Order<RowId, ColId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub pins: Option<Pins<RowId, ColId>>,
    /// Size Overrides, as `[id, size]` pairs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub sizes: Option<Sizes<RowId, ColId>>,
    /// The thickness of the Header Band leading each axis: `rows` is the
    /// column header band along the top, `cols` the row header band down
    /// the left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub bands: Option<Bands>,
    /// The table's charts, each with an `id` unique among them; where a
    /// host places them is its own.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "charts_with_ids"
    )]
    #[schemars(transform = absent_not_null, transform = each_with_an_id)]
    pub charts: Option<Vec<chart::ChartSpec<ColId>>>,
}

/// A Layout's charts: each must have an `id`, and no two the same.
fn charts_with_ids<'de, D: Deserializer<'de>, Id: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Vec<chart::ChartSpec<Id>>>, D::Error> {
    let charts = Vec::<chart::ChartSpec<Id>>::deserialize(deserializer)?;
    let mut seen = std::collections::HashSet::new();
    for c in &charts {
        let id = c
            .id()
            .ok_or_else(|| de::Error::custom("a Layout's chart has no `id`"))?;
        if !seen.insert(id) {
            return Err(de::Error::custom(format_args!(
                "two of a Layout's charts have the id {id:?}"
            )));
        }
    }
    Ok(Some(charts))
}

/// A Layout's charts' schema: each with an `id`.
fn each_with_an_id(schema: &mut schemars::Schema) {
    if let Some(items) = schema.get_mut("items").and_then(|i| i.as_object_mut()) {
        items.insert("required".into(), serde_json::json!(["id"]));
    }
}

impl<RowId, ColId> Default for Layout<RowId, ColId> {
    fn default() -> Self {
        Layout {
            version: Version,
            view: None,
            order: None,
            pins: None,
            sizes: None,
            bands: None,
            charts: None,
        }
    }
}

/// A part's schema as a document holds it: left out when not set, never
/// `null`.
fn absent_not_null(schema: &mut schemars::Schema) {
    if let Some(serde_json::Value::Array(types)) = schema.get_mut("type") {
        types.retain(|t| t != "null");
        if let [only] = types.as_slice() {
            let only = only.clone();
            schema.insert("type".into(), only);
        }
    }
    let Some(any) = schema.remove("anyOf") else {
        return;
    };
    let set = (any.as_array().into_iter().flatten())
        .find(|s| s.get("type").is_none_or(|t| t != "null"))
        .cloned();
    if let Some(serde_json::Value::Object(set)) = set {
        schema
            .as_object_mut()
            .into_iter()
            .for_each(|o| o.extend(set.clone()));
    }
}

/// A Layout's version: written as [`LAYOUT_VERSION`], read as it, as 2
/// (the same less `charts`) or as 1 (less `order` too).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Version;

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(LAYOUT_VERSION)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Known;
        impl Visitor<'_> for Known {
            type Value = Version;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "Layout version 1, 2 or {LAYOUT_VERSION}")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Version, E> {
                match v {
                    1..=LAYOUT_VERSION_U64 => Ok(Version),
                    _ => Err(E::custom(format_args!("unknown Layout version {v}"))),
                }
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Version, E> {
                match u64::try_from(v) {
                    Ok(v) => self.visit_u64(v),
                    Err(_) => Err(E::custom(format_args!("unknown Layout version {v}"))),
                }
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Version, E> {
                match v {
                    1.0 | 2.0 | 3.0 => Ok(Version),
                    _ => Err(E::custom(format_args!("unknown Layout version {v}"))),
                }
            }
        }
        deserializer.deserialize_any(Known)
    }
}

impl JsonSchema for Version {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Version".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "The version the document is written as. Versions 1 (the same document less `order` and `charts`) and 2 (less `charts`) also read.",
            "enum": [1, 2, LAYOUT_VERSION],
        })
    }
}

/// Per axis, the items to place first, in this order; the rest follow in
/// the Table Source's order. An axis left out is not set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(
    serialize = "RowId: Serialize, ColId: Serialize",
    deserialize = "RowId: Deserialize<'de>, ColId: Deserialize<'de>"
))]
pub struct Order<RowId, ColId> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub rows: Option<Vec<RowId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = absent_not_null)]
    pub cols: Option<Vec<ColId>>,
}

impl<RowId, ColId> Default for Order<RowId, ColId> {
    fn default() -> Self {
        Order {
            rows: None,
            cols: None,
        }
    }
}

impl<RowId, ColId> Order<RowId, ColId> {
    /// Whether neither axis is set.
    pub fn is_unset(&self) -> bool {
        self.rows.is_none() && self.cols.is_none()
    }
}

/// Per axis, each edge's pinned items in pin order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(
    serialize = "RowId: Serialize, ColId: Serialize",
    deserialize = "RowId: Deserialize<'de>, ColId: Deserialize<'de>"
))]
pub struct Pins<RowId, ColId> {
    #[serde(default)]
    pub rows: EdgePins<RowId>,
    #[serde(default)]
    pub cols: EdgePins<ColId>,
}

impl<RowId, ColId> Default for Pins<RowId, ColId> {
    fn default() -> Self {
        Pins {
            rows: EdgePins::default(),
            cols: EdgePins::default(),
        }
    }
}

/// The items pinned to each edge of one axis, in pin order, and, while
/// the view places its one Grand Total after, whether it is pinned: it has
/// no ID of the host's, so it is not among the items. A Layout that does
/// not say restores it pinned by default, as a grouping placing it after
/// does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "Id: Serialize", deserialize = "Id: Deserialize<'de>"))]
pub struct EdgePins<Id> {
    #[serde(default)]
    pub leading: Vec<Id>,
    #[serde(default)]
    pub trailing: Vec<Id>,
    #[serde(
        default,
        rename = "grandTotal",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(transform = absent_not_null)]
    pub grand_total: Option<bool>,
}

impl<Id> Default for EdgePins<Id> {
    fn default() -> Self {
        EdgePins {
            leading: Vec::new(),
            trailing: Vec::new(),
            grand_total: None,
        }
    }
}

/// Per axis, Size Overrides as `[id, size]` pairs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(bound(
    serialize = "RowId: Serialize, ColId: Serialize",
    deserialize = "RowId: Deserialize<'de>, ColId: Deserialize<'de>"
))]
pub struct Sizes<RowId, ColId> {
    #[serde(default, with = "num::pairs")]
    pub rows: Vec<(RowId, f64)>,
    #[serde(default, with = "num::pairs")]
    pub cols: Vec<(ColId, f64)>,
}

impl<RowId, ColId> Default for Sizes<RowId, ColId> {
    fn default() -> Self {
        Sizes {
            rows: Vec::new(),
            cols: Vec::new(),
        }
    }
}

impl<RowId: JsonSchema, ColId: JsonSchema> JsonSchema for Sizes<RowId, ColId> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Sizes".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let rows = generator.subschema_for::<Vec<(RowId, f64)>>();
        let cols = generator.subschema_for::<Vec<(ColId, f64)>>();
        schemars::json_schema!({
            "description": "Per axis, Size Overrides as `[id, size]` pairs.",
            "type": "object",
            "properties": { "rows": rows, "cols": cols },
            "additionalProperties": false,
        })
    }
}

/// The thickness of the Header Band leading each axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bands {
    #[serde(with = "num")]
    #[schemars(with = "f64")]
    pub rows: f64,
    #[serde(with = "num")]
    #[schemars(with = "f64")]
    pub cols: f64,
}

impl<RowId: PartialEq, ColId: PartialEq> Layout<RowId, ColId> {
    /// `user` laid over `default`: each part `user` sets (the View Spec,
    /// the pins, the bands, the charts) replaces the default's whole part, each axis
    /// of the order `user` sets replaces the default's, and Size Overrides
    /// merge per ID, `user`'s winning, so one resized column keeps the
    /// default widths of the others. A part or order axis `user` leaves
    /// unset keeps the default's.
    pub fn layered(default: Self, user: Self) -> Self {
        let sizes = match (default.sizes, user.sizes) {
            (Some(d), Some(u)) => Some(Sizes {
                rows: merged(d.rows, u.rows),
                cols: merged(d.cols, u.cols),
            }),
            (d, u) => u.or(d),
        };
        let order = match (default.order, user.order) {
            (Some(d), Some(u)) => Some(Order {
                rows: u.rows.or(d.rows),
                cols: u.cols.or(d.cols),
            }),
            (d, u) => u.or(d),
        };
        Layout {
            version: Version,
            view: user.view.or(default.view),
            order,
            pins: user.pins.or(default.pins),
            sizes,
            bands: user.bands.or(default.bands),
            charts: user.charts.or(default.charts),
        }
    }
}

/// The rungs of the layering ladder, lowest first, each a partial Layout
/// or unset: the built-in one (a kind's or a Layout's), the source's
/// default view, the shared ones (a team's, then a project's), the area's
/// (a Presentation level's, or a user's saved layout) and the instance's
/// (one group's or item's own). [`Layout::ladder`] lays each over the ones
/// below it, field by field as [`Layout::layered`] does, so a higher rung
/// wins each part it sets and keeps the lower rungs' others.
#[derive(Clone, Debug, PartialEq)]
pub struct Rungs<RowId, ColId> {
    pub built_in: Option<Layout<RowId, ColId>>,
    pub source: Option<Layout<RowId, ColId>>,
    /// The team's, then the project's, each over the last.
    pub shared: Vec<Layout<RowId, ColId>>,
    pub area: Option<Layout<RowId, ColId>>,
    pub instance: Option<Layout<RowId, ColId>>,
}

impl<RowId, ColId> Default for Rungs<RowId, ColId> {
    fn default() -> Self {
        Rungs {
            built_in: None,
            source: None,
            shared: Vec::new(),
            area: None,
            instance: None,
        }
    }
}

impl<RowId, ColId> Rungs<RowId, ColId> {
    /// The rungs set, lowest first.
    pub fn into_layouts(self) -> impl Iterator<Item = Layout<RowId, ColId>> {
        (self.built_in.into_iter())
            .chain(self.source)
            .chain(self.shared)
            .chain(self.area)
            .chain(self.instance)
    }
}

impl<RowId: PartialEq, ColId: PartialEq> Layout<RowId, ColId> {
    /// The rungs laid each over the ones below, lowest first, field by
    /// field ([`Layout::layered`]): built-in, source, shared, area,
    /// instance. With no rung set it is the empty Layout. The two-rung
    /// [`Layout::layered`] is the ladder with only `source` and `area`.
    pub fn ladder(rungs: Rungs<RowId, ColId>) -> Self {
        rungs
            .into_layouts()
            .reduce(Layout::layered)
            .unwrap_or_default()
    }
}

/// `under`'s pairs with `over`'s sizes where they share an ID, then
/// `over`'s other pairs.
fn merged<Id: PartialEq>(under: Vec<(Id, f64)>, over: Vec<(Id, f64)>) -> Vec<(Id, f64)> {
    let mut over: Vec<Option<(Id, f64)>> = over.into_iter().map(Some).collect();
    let mut out: Vec<(Id, f64)> = (under.into_iter())
        .map(|(id, size)| {
            let mine = over
                .iter_mut()
                .find(|p| p.as_ref().is_some_and(|(o, _)| *o == id));
            match mine.and_then(Option::take) {
                Some(pair) => pair,
                None => (id, size),
            }
        })
        .collect();
    out.extend(over.into_iter().flatten());
    out
}

impl<RowId: Serialize, ColId: Serialize> Layout<RowId, ColId> {
    /// The Layout as JSON, as the web writes it.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a Layout with serialisable IDs writes as JSON")
    }

    /// The Layout as CBOR.
    pub fn to_cbor(&self) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(self, &mut out)
            .expect("a Layout with serialisable IDs writes as CBOR");
        out
    }
}

impl<RowId: for<'de> Deserialize<'de>, ColId: for<'de> Deserialize<'de>> Layout<RowId, ColId> {
    /// Reads a Layout from JSON. A document of an unknown version, or not a
    /// Layout, is an error.
    pub fn from_json(json: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(json)
    }

    /// Reads a Layout from CBOR, as [`Layout::from_json`] does from JSON.
    pub fn from_cbor(cbor: &[u8]) -> Result<Self, ciborium::de::Error<std::io::Error>> {
        ciborium::from_reader(cbor)
    }
}

/// The JSON Schema of a Layout whose IDs are [`JsonId`]s, as checked in at
/// `crates/binnacle-layout/layout.schema.json`: pretty-printed, with a
/// final newline, and each description one line per paragraph.
pub fn schema_json() -> String {
    let mut schema = serde_json::to_value(schemars::schema_for!(Layout<JsonId, JsonId>))
        .expect("a schema is JSON");
    unwrap_descriptions(&mut schema);
    let mut text = serde_json::to_string_pretty(&schema).expect("a schema writes as JSON");
    text.push('\n');
    text
}

/// Joins the lines a doc comment wraps within each paragraph of every
/// description under `value`.
fn unwrap_descriptions(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                match v {
                    serde_json::Value::String(text) if key == "description" => {
                        *text = (text.split("\n\n"))
                            .map(|p| p.split('\n').collect::<Vec<_>>().join(" "))
                            .collect::<Vec<_>>()
                            .join("\n\n");
                    }
                    _ => unwrap_descriptions(v),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(unwrap_descriptions),
        _ => {}
    }
}
