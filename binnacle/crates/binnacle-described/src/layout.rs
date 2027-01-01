//! A Described Table's Layout: its IDs, its default presentation, and the
//! search that keeps Nested columns in reach of filters and find.

use binnacle_core::{Axis, FindQuery, Key, Searched, ViewSpec};
use binnacle_layout::view::AxisView;
use binnacle_layout::{EdgePins, IdMap, JsonId, Layout, Pins, Rungs, ViewSpec as LayoutView};
use serde_json::Value as Json;

use crate::message::FieldType;
use crate::source::{Column, DescribedSource};
use crate::wire::Wire;

/// A row is named by its primary-key tuple as a JSON array, a column by its
/// field's name as a JSON string. Group Items and Summary Items have no ID
/// here, so a saved Layout leaves them out. Nor do the rows of a table with
/// no primary key, whose Keys name only where each row came in its stream.
/// A row whose tuple JSON can't carry exactly (a NaN or infinity, or an
/// integer past `i64` and `u64`) has none either, as its ID would name
/// nothing, or another row.
impl IdMap<JsonId, JsonId> for DescribedSource {
    fn row_key(&self, id: &JsonId) -> Option<Key> {
        let Json::Array(items) = id.value() else {
            return None;
        };
        if !self.keyed() {
            return None;
        }
        let tuple: Vec<Wire> = items.iter().map(Wire::from_json).collect();
        DescribedSource::row_key(self, &tuple)
    }

    fn col_key(&self, id: &JsonId) -> Option<Key> {
        self.column_key(id.value().as_str()?)
    }

    fn row_id(&self, key: Key) -> Option<JsonId> {
        if !self.keyed() {
            return None;
        }
        let wire: Wire = ciborium::from_reader(self.row_identity(key)?).ok()?;
        let id = JsonId::new(wire.to_json())?;
        (IdMap::row_key(self, &id) == Some(key)).then_some(id)
    }

    fn col_id(&self, key: Key) -> Option<JsonId> {
        Some(JsonId::from(self.column(key)?.name()))
    }
}

impl DescribedSource {
    /// Whether the table has a primary key, so its rows have IDs.
    fn keyed(&self) -> bool {
        self.schema().is_some_and(|s| !s.primary_key.is_empty())
    }

    /// The Layout every Described Table starts from. Its caption columns
    /// lead, pinned, then its keys, then those with role `state`. Hidden,
    /// by what the description says of them, are the Nested columns
    /// (`object` and `array` fields), those of type `address`, the one that
    /// holds its subject's address, those with role `identity` (an ID or a
    /// version only programs read) and, where a caption names the row, its
    /// keys. A table left with nothing but those shows its keys, or else
    /// every column, so one with columns always shows some. A hidden column
    /// stays in the chooser and still feeds filters and find.
    pub fn default_layout(&self) -> Layout<JsonId, JsonId> {
        let columns = self.columns();
        let keys = self.schema().map_or(&[][..], |s| &s.primary_key);
        let has = |c: &Column, role: &str| c.field().has_role(role);
        let key = |c: &Column| has(c, "key") || keys.iter().any(|k| k == c.name());
        let captioned = columns.iter().any(|c| has(c, "caption"));
        let subject = self.schema().and_then(|s| s.subject.as_ref());
        let address = |c: &Column| is_address(c) || subject.is_some_and(|s| s.field == c.name());
        let hides = |c: &Column| {
            !has(c, "caption")
                && (c.nested() || address(c) || has(c, "identity") || (captioned && key(c)))
        };
        let hidden: Vec<&Column> = if !columns.iter().all(hides) {
            columns.iter().filter(|c| hides(c)).collect()
        } else if columns.iter().any(key) {
            columns.iter().filter(|c| !key(c)).collect()
        } else {
            Vec::new()
        };
        let place = |c: &Column| {
            [has(c, "caption"), key(c), has(c, "state")]
                .iter()
                .position(|&is| is)
        };
        let mut leading: Vec<(usize, &Column)> = (columns.iter())
            .filter(|c| !hidden.iter().any(|h| h.key() == c.key()))
            .filter_map(|c| Some((place(c)?, c)))
            .collect();
        leading.sort_by_key(|(place, _)| *place);
        let name = |c: &Column| JsonId::from(c.name());
        let hidden = hidden.into_iter().map(name).collect();
        let leading = leading.into_iter().map(|(_, c)| name(c)).collect();
        opening(hidden, leading)
    }

    /// The Layout for writing the table out as data, which a program reads by
    /// field name: only the Nested columns hidden, and the keys, then the
    /// columns with role `state`, leading.
    pub fn data_layout(&self) -> Layout<JsonId, JsonId> {
        let name = |c: &Column| JsonId::from(c.name());
        let has = |c: &Column, role: &str| c.field().has_role(role);
        let columns = self.columns();
        let hidden = (columns.iter()).filter(|c| c.nested()).map(name).collect();
        let leading = (columns.iter().filter(|c| has(c, "key")))
            .chain(columns.iter().filter(|c| !has(c, "key") && has(c, "state")))
            .map(name)
            .collect();
        opening(hidden, leading)
    }

    /// How the table is presented: the generic [`default_layout`], then
    /// the server's `default_view` for it, then the `user`'s Layout, each
    /// laid over the last with [`Layout::layered`]. A part a later Layout
    /// sets replaces the earlier one whole, Size Overrides merge per
    /// column, and the order layers per axis.
    ///
    /// A default view that sets `view` replaces the generic hidden columns,
    /// so it should list the Nested columns it wants hidden; those with role
    /// `identity` stay hidden unless its order names them
    /// ([`DescribedSource::under_view`]). One that sets
    /// `pins` replaces the generic pins the same way. A view that sets
    /// `order` but not `pins` keeps the generic pins, and as pinned columns
    /// lead, they lead its order; set `pins` (empty to unpin) to take the
    /// leading edge.
    ///
    /// The rows of a table with no primary key have no IDs, so a Layout
    /// read from the Grid has no row pins for them, and row pins in a
    /// default view or a user's Layout pin none of its rows.
    ///
    /// A default view names columns by field name, so it loads as it is
    /// written; names the table lacks are skipped on restore, and stay in
    /// the document for [`Layout::keeping`] to put back on save:
    ///
    /// ```
    /// # use binnacle_core::{Axis, AxisConfig, Grid};
    /// # use binnacle_described::{DescribedSource, Field, FieldType, Message, Schema, Scope, TableMessage};
    /// # use binnacle_layout::{JsonId, Layout};
    /// # let mut source = DescribedSource::new("hosts", Scope::new("lab"));
    /// # source.receive(Message::Table(TableMessage {
    /// #     schema: Schema {
    /// #         fields: vec![Field::new("name", FieldType::String), Field::new("spec", FieldType::Object)],
    /// #         primary_key: vec!["name".into()],
    /// #         foreign_keys: Vec::new(),
    /// #         subject: None,
    /// #         facets: Vec::new(),
    /// #         about: Vec::new(),
    /// #     },
    /// #     incarnation: None,
    /// #     table: None,
    /// #     sequence: None,
    /// # }));
    /// # let mut grid = Grid::new(AxisConfig::new(0, 1.0), AxisConfig::new(2, 10.0));
    /// # let user: Option<Layout<JsonId, JsonId>> = None;
    /// let bytes = br#"{"version":2,"order":{"cols":["spec","nosuch","name"]}}"#;
    /// let view = Layout::<JsonId, JsonId>::from_json(bytes)?;
    /// source.presentation(Some(&view), user.as_ref()).restore(&mut grid, &source);
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    ///
    /// [`default_layout`]: DescribedSource::default_layout
    pub fn presentation(
        &self,
        default_view: Option<&Layout<JsonId, JsonId>>,
        user: Option<&Layout<JsonId, JsonId>>,
    ) -> Layout<JsonId, JsonId> {
        self.presentation_ladder(Rungs {
            source: default_view.cloned(),
            area: user.cloned(),
            ..Rungs::default()
        })
    }

    /// How the table is presented through the whole ladder of `rungs`
    /// ([`Layout::ladder`]): built-in, source, shared, area and instance,
    /// each laid over the ones below field by field. The built-in rung is
    /// the generic [`default_layout`], with `rungs.built_in` (a kind's or a
    /// Layout's own) over it; the server's default view is the source rung,
    /// and a user's saved Layout the area rung. [`presentation`] is the
    /// ladder of those two alone.
    ///
    /// [`default_layout`]: DescribedSource::default_layout
    /// [`presentation`]: DescribedSource::presentation
    pub fn presentation_ladder(&self, mut rungs: Rungs<JsonId, JsonId>) -> Layout<JsonId, JsonId> {
        let generic = self.default_layout();
        rungs.source = rungs.source.take().map(|view| self.under_view(view));
        rungs.built_in = rungs.built_in.take().map(|view| self.under_view(view));
        rungs.built_in = Some(match rungs.built_in.take() {
            Some(own) => Layout::layered(generic, own),
            None => generic,
        });
        Layout::ladder(rungs)
    }

    /// `view`, a default view written for this table, with the columns of
    /// role `identity` hidden too, but for those its order names: a view
    /// need not list what no person reads.
    pub fn under_view(&self, mut view: Layout<JsonId, JsonId>) -> Layout<JsonId, JsonId> {
        let Some(spec) = &mut view.view else {
            return view;
        };
        let named = view.order.as_ref().and_then(|order| order.cols.as_ref());
        for column in self.columns() {
            let id = JsonId::from(column.name());
            if column.field().has_role("identity")
                && !named.is_some_and(|named| named.contains(&id))
                && !spec.cols.hidden.contains(&id)
            {
                spec.cols.hidden.push(id);
            }
        }
        view
    }

    /// `spec` with a quick filter on the rows that searches `Shown` made
    /// to search `Keys`: the columns shown and the Nested ones, hidden or
    /// not.
    pub(crate) fn widened(&self, spec: &ViewSpec) -> ViewSpec {
        let mut spec = spec.clone();
        let hidden = spec.axis(Axis::Cols).hidden.clone();
        if let Some(quick) = &mut spec.axis_mut(Axis::Rows).filter.quick
            && quick.searches == Searched::Shown
        {
            quick.searches = Searched::Keys(self.searched_keys(&hidden));
        }
        spec
    }

    /// `query` made to search the Nested columns as well as the shown.
    pub(crate) fn widened_find(&self, query: &FindQuery, hidden: &[Key]) -> FindQuery {
        let mut query = query.clone();
        if query.query.searches == Searched::Shown {
            query.query.searches = Searched::Keys(self.searched_keys(hidden));
        }
        query
    }

    fn searched_keys(&self, hidden: &[Key]) -> Vec<Key> {
        (self.columns().iter())
            .filter(|c| c.nested() || !hidden.contains(&c.key()))
            .map(Column::key)
            .collect()
    }

    /// `applied` with the quick filter as `asked` had it, where the source
    /// widened what it searches.
    pub(crate) fn unwidened(&self, asked: &ViewSpec, applied: &mut ViewSpec) {
        let asked = &asked.axis(Axis::Rows).filter.quick;
        let kept = &mut applied.axis_mut(Axis::Rows).filter.quick;
        if let (Some(asked), Some(kept)) = (asked, kept)
            && asked.searches == Searched::Shown
        {
            kept.searches = Searched::Shown;
        }
    }
}

/// The Layout with columns `hidden`, and `leading` pinned.
fn opening(hidden: Vec<JsonId>, leading: Vec<JsonId>) -> Layout<JsonId, JsonId> {
    Layout {
        view: Some(LayoutView {
            cols: AxisView {
                hidden,
                ..AxisView::default()
            },
            ..LayoutView::default()
        }),
        pins: Some(Pins {
            cols: EdgePins {
                leading,
                ..EdgePins::default()
            },
            ..Pins::default()
        }),
        ..Layout::default()
    }
}

fn is_address(column: &Column) -> bool {
    matches!(column.field_type(), FieldType::Other(name) if name == "address")
}
