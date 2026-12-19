//! The In-Memory Table Source under the grouping layer: an aggregate backend
//! over rows held in memory, and [`GroupedMemory`], a `MemorySource` that
//! groups.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use binnacle_core::{
    Aggregate, AggregateValue, Axis, AxisView, Bucket, BucketKind, ChangeNotice, Compared,
    Comparison, Condition, ConditionKind, ConditionTree, Distinct, DistinctQuery, FilterSpec,
    FindDirection, FindMatch, FindQuery, GRAND_TOTAL, Grouping, ItemKind, Key, Level, Located,
    MoveRefusal, Outline, Placement, Placements, Position, Scalar, SortColumn, SortDirection,
    SortSpec, Support, TextSupport, Totals, Value, ViewSpec,
};
use binnacle_memory::{
    FindCount, FindStep, MemorySource, MovePolicy, Moved, PumpSource, TextMatcher, Viewed,
    compare_f64,
};

use crate::bucket::{Bucketing, Zones};
use crate::layer::{GroupingLayer, SUMMARY_KEY_BIT, Summary, SummaryId, settle};
use crate::query::{
    AggregateBackend, Answer, Batch, Body, GroupRow, Path, PathKey, Scope, Stamp, Want, having,
};

/// An aggregate as the In-Memory Table Source computes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Figure {
    Count(u64),
    Number(f64),
    /// An aggregate this source does not compute, or of no values.
    Blank,
}

impl Figure {
    /// The figure as a number to sort by; `None` for a blank.
    pub fn number(self) -> Option<f64> {
        match self {
            Figure::Count(n) => Some(n as f64),
            Figure::Number(n) => Some(n),
            Figure::Blank => None,
        }
    }
}

/// One group of rows, and the groups of the next level within it.
#[derive(Default)]
struct Group {
    value: Option<Value>,
    /// The rows in the group, as indices into the rows in view.
    rows: Vec<usize>,
    /// The first of them.
    first: usize,
    leaves: Vec<Key>,
    kids: Vec<Group>,
    index: HashMap<Value, usize>,
    figures: Vec<Figure>,
    /// On a pivot, the rows of a row group under each column group, by its
    /// path, until their figures are worked out into `cells`.
    crossed: HashMap<Path, Vec<usize>>,
    cells: Vec<(Path, Vec<Figure>)>,
}

impl Group {
    /// The group of `value` among this one's kids, made if new.
    fn kid(&mut self, value: Value, row: usize) -> &mut Group {
        let at = match self.index.get(&value) {
            Some(&at) => at,
            None => {
                self.index.insert(value.clone(), self.kids.len());
                self.kids.push(Group {
                    value: Some(value),
                    first: row,
                    ..Group::default()
                });
                self.kids.len() - 1
            }
        };
        &mut self.kids[at]
    }
}

/// What a grouped source reads its rows by, beyond their values: the zones
/// its `interval` buckets name, and the field `first` and `last` order by
/// where a value names none (the `time`-role field, say).
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub zones: Zones,
    pub time: Option<Key>,
}

/// How the rows are read while grouping: `value(field, i)` is row `i`'s
/// value in a field, which counts count and an unbucketed level groups by,
/// and `scalar(field, i)` its number or date there, which sums take and a
/// bucket buckets; each row and column level's bucket, parsed.
pub(crate) struct Read<'a> {
    pub(crate) value: &'a dyn Fn(Key, usize) -> Value,
    pub(crate) scalar: &'a dyn Fn(Key, usize) -> Option<Scalar>,
    pub(crate) levels: &'a [Option<Bucketing>],
    pub(crate) columns: &'a [Option<Bucketing>],
    pub(crate) time: Option<Key>,
}

impl Read<'_> {
    fn number(&self, field: Key, i: usize) -> Option<f64> {
        match (self.scalar)(field, i)? {
            Scalar::Number(n) => Some(n),
            Scalar::Date(_) => None,
        }
    }

    /// The group row `i` is in at a level on `field` that `bucket` buckets.
    fn group(&self, bucket: Option<&Option<Bucketing>>, field: Key, i: usize) -> Value {
        match bucket {
            Some(Some(b)) => b.group((self.scalar)(field, i)),
            _ => (self.value)(field, i),
        }
    }
}

/// Each level's bucket parsed, `None` for an unbucketed one or one this
/// source can't bucket by (which [`GroupedMemory`] leaves out).
fn bucketings(buckets: &[Option<Bucket>], len: usize, zones: &Zones) -> Vec<Option<Bucketing>> {
    (0..len)
        .map(|i| (buckets.get(i)?.as_ref()).and_then(|b| Bucketing::parse(b, zones)))
        .collect()
}

/// The percentile `p` (0 to 100) of `numbers`, interpolating between the
/// closest ranks.
fn percentile(mut numbers: Vec<f64>, p: f64) -> Figure {
    numbers.retain(|x| !x.is_nan());
    if numbers.is_empty() {
        return Figure::Blank;
    }
    numbers.sort_by(|a, b| compare_f64(*a, *b));
    let rank = p / 100.0 * (numbers.len() - 1) as f64;
    let (lo, hi) = (rank.floor() as usize, rank.ceil() as usize);
    let (a, b) = (numbers[lo], numbers[hi]);
    Figure::Number(a + (b - a) * (rank - lo as f64))
}

/// `p` of a `percentile` value: a number from 0 to 100.
fn percent(params: &[String]) -> Option<f64> {
    let p: f64 = params.first()?.parse().ok()?;
    (0.0..=100.0).contains(&p).then_some(p)
}

/// The field a `first` or `last` value orders by: its parameter, a field's
/// Key, else `time`.
fn ordering(params: &[String], time: Option<Key>) -> Option<Key> {
    match params {
        [] => time,
        [key] => key.parse().ok().map(Key),
        _ => None,
    }
}

/// The aggregate `value` of the rows `rows`, read by `read`.
pub(crate) fn figure(aggregate: &AggregateValue, rows: &[usize], read: &Read<'_>) -> Figure {
    let Some(field) = aggregate.field else {
        return match aggregate.aggregate.as_str() {
            "count" => Figure::Count(rows.len() as u64),
            _ => Figure::Blank,
        };
    };
    let numbers = || rows.iter().filter_map(|&i| read.number(field, i));
    let present = || {
        rows.iter()
            .map(|&i| (read.value)(field, i))
            .filter(|v| *v != Value::Blank)
    };
    // The first or last of the numbers, by the order field's values and
    // then the rows' order; rows with no number or no order value skip.
    let by_order = |last: bool| {
        let Some(order) = ordering(&aggregate.params, read.time) else {
            return Figure::Blank;
        };
        let ordered =
            (rows.iter()).filter_map(|&i| Some(((read.scalar)(order, i)?, read.number(field, i)?)));
        let pick = ordered.reduce(|a, b| {
            let later = b.0.order(&a.0).unwrap_or(Ordering::Equal);
            match (last, later) {
                (false, Ordering::Less) | (true, Ordering::Greater | Ordering::Equal) => b,
                _ => a,
            }
        });
        pick.map_or(Figure::Blank, |(_, n)| Figure::Number(n))
    };
    let fold = |f: fn(f64, f64) -> f64| numbers().reduce(f).map_or(Figure::Blank, Figure::Number);
    match aggregate.aggregate.as_str() {
        "count" => Figure::Count(present().count() as u64),
        "distinct count" => Figure::Count(present().collect::<HashSet<_>>().len() as u64),
        "sum" => fold(|a, b| a + b),
        "minimum" => fold(f64::min),
        "maximum" => fold(f64::max),
        "average" => {
            let (sum, n) = numbers().fold((0.0, 0u64), |(s, n), x| (s + x, n + 1));
            match n {
                0 => Figure::Blank,
                n => Figure::Number(sum / n as f64),
            }
        }
        "first" => by_order(false),
        "last" => by_order(true),
        "median" => percentile(numbers().collect(), 50.0),
        "percentile" => match percent(&aggregate.params) {
            Some(p) => percentile(numbers().collect(), p),
            None => Figure::Blank,
        },
        _ => Figure::Blank,
    }
}

/// Orders `a` and `b` as a sort column does: blanks lowest, and descending
/// reverses all of it.
fn by_figure(a: Figure, b: Figure, direction: SortDirection) -> Ordering {
    let ascending = match (a.number(), b.number()) {
        (Some(a), Some(b)) => compare_f64(a, b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    };
    match direction {
        SortDirection::Ascending => ascending,
        SortDirection::Descending => ascending.reverse(),
    }
}

/// The aggregate backend over a table in memory: every group of the rows in
/// view, worked out once with its aggregates, answering any request about
/// them.
///
/// The rows come sorted by the levels' fields first, so groups first come
/// in the order of their first row, and Leaves in row order. Siblings are
/// then ordered by the scope's Sort Spec, one rule at every level: by a
/// sort column on the level's own field, the order the rows gave them; by
/// a sort column on a value's field, that value's aggregate (the first
/// such value); unsorted, or on a tie, the order the rows gave them.
pub struct MemoryAggregates {
    stamp: Stamp,
    scope: Scope,
    levels: usize,
    root: Group,
    /// On a pivot, the column groups, by the column levels.
    cols: Group,
    /// Where each Leaf is: its group's path and its index there.
    places: HashMap<Key, (Path, u64)>,
    /// The rows grouped, the Leaves of groups left out included: the only
    /// rows an edit refigures over.
    grouped: HashSet<Key>,
    /// Each row and column level's bucket, parsed.
    buckets: [Vec<Option<Bucketing>>; 2],
    time: Option<Key>,
}

impl MemoryAggregates {
    /// The groups of `rows`, the Leaf Keys in view order, for `batch`'s
    /// scope: `value(field, i)` is row `i`'s value in `field`, which groups
    /// it and which counts count, and `scalar(field, i)` its number or date
    /// there, which sums and averages take and a bucket buckets, in the
    /// zones `reading` resolves. The slicers, the scope's filter but its
    /// comparisons read after aggregating ([`having`]), the hidden Keys and
    /// the sort are the caller's to have applied to `rows`; those
    /// comparisons leave out the groups whose figures fail them here.
    pub fn new(
        batch: &Batch,
        rows: &[Key],
        value: impl Fn(Key, usize) -> Value,
        scalar: impl Fn(Key, usize) -> Option<Scalar>,
        reading: &Reading,
    ) -> Self {
        let scope = &batch.scope;
        let levels = scope.levels.len();
        let buckets = [
            bucketings(&scope.buckets, levels, &reading.zones),
            bucketings(&scope.column_buckets, scope.columns.len(), &reading.zones),
        ];
        let read = Read {
            value: &value,
            scalar: &scalar,
            levels: &buckets[0],
            columns: &buckets[1],
            time: reading.time,
        };
        let (mut root, mut cols) = bucket(rows, scope, &read);
        finish(&mut root, 0, scope, &read);
        finish_columns(&mut cols, &mut Vec::new(), &root, scope, &read);
        let mut aggregates = MemoryAggregates {
            stamp: batch.stamp,
            scope: scope.clone(),
            levels,
            root: Group::default(),
            cols: Group::default(),
            places: HashMap::new(),
            grouped: rows.iter().copied().collect(),
            buckets: buckets.clone(),
            time: reading.time,
        };
        aggregates.root = root;
        aggregates.cols = cols;
        let mut path = Vec::new();
        place(
            &aggregates.root,
            &scope.levels,
            &mut path,
            &mut aggregates.places,
        );
        aggregates
    }

    /// Works out every group's aggregates again over `rows`, as
    /// [`MemoryAggregates::new`] takes them, after the user edited some,
    /// keeping the groups and their Leaves as they were: a group the rows
    /// no longer fill has the aggregates of no rows, and one they would
    /// newly form is not shown until the next View Spec. Only the rows
    /// grouped then count: one an edit brought past the filter waits for
    /// the next View Spec too, and a group whose figures now fail a
    /// comparison stays.
    pub fn refigure(
        &mut self,
        rows: &[Key],
        value: impl Fn(Key, usize) -> Value,
        scalar: impl Fn(Key, usize) -> Option<Scalar>,
    ) {
        let kept: Vec<usize> = (0..rows.len())
            .filter(|&i| self.grouped.contains(&rows[i]))
            .collect();
        let keys: Vec<Key> = kept.iter().map(|&i| rows[i]).collect();
        let value = |field, j: usize| value(field, kept[j]);
        let scalar = |field, j: usize| scalar(field, kept[j]);
        let read = Read {
            value: &value,
            scalar: &scalar,
            levels: &self.buckets[0],
            columns: &self.buckets[1],
            time: self.time,
        };
        // Every group shown keeps its place, so no figure leaves one out now.
        let scope = Scope {
            filter: FilterSpec::default(),
            col_filter: FilterSpec::default(),
            ..self.scope.clone()
        };
        let (mut fresh, mut cols) = bucket(&keys, &scope, &read);
        finish(&mut fresh, 0, &scope, &read);
        finish_columns(&mut cols, &mut Vec::new(), &fresh, &scope, &read);
        let empty = self.empty();
        // A group's figures and its cells, of no rows where none are left.
        fn copy(old: &mut Group, new: Option<&Group>, empty: &[Figure]) {
            old.figures = new.map_or_else(|| empty.to_vec(), |b| b.figures.clone());
            old.cells = new.map_or_else(Vec::new, |b| b.cells.clone());
            for kid in &mut old.kids {
                let value = kid.value.clone().unwrap_or(Value::Blank);
                let new = new.and_then(|b| b.index.get(&value).map(|&i| &b.kids[i]));
                copy(kid, new, empty);
            }
        }
        copy(&mut self.root, Some(&fresh), &empty);
        copy(&mut self.cols, Some(&cols), &empty);
    }

    /// Each column group's figures over all the rows, by its path, at
    /// every column level: the Grand Total's cells.
    fn column_cells(&self) -> Vec<(Path, Vec<Figure>)> {
        fn walk(
            bucket: &Group,
            path: &mut Path,
            fields: &[Key],
            out: &mut Vec<(Path, Vec<Figure>)>,
        ) {
            let Some((&field, rest)) = fields.split_first() else {
                return;
            };
            for kid in &bucket.kids {
                path.push((field, kid.value.clone().unwrap_or(Value::Blank)));
                out.push((path.clone(), kid.figures.clone()));
                walk(kid, path, rest, out);
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.cols, &mut Vec::new(), &self.scope.columns, &mut out);
        out
    }

    /// The Leaf Keys of the group at `path`, in order.
    pub fn leaves(&self, path: &Path) -> Option<&[Key]> {
        Some(&self.bucket(path)?.leaves)
    }

    /// The path of the group holding the Leaf `key`.
    pub fn path_of(&self, key: Key) -> Option<&Path> {
        self.places.get(&key).map(|(path, _)| path)
    }

    /// Whether the Leaf `key` no longer belongs in the group holding it:
    /// `value` gives its value now in each level's field, and `scalar` its
    /// number or date there, which a bucketed level buckets.
    pub fn regrouped(
        &self,
        key: Key,
        value: impl Fn(Key) -> Value,
        scalar: impl Fn(Key) -> Option<Scalar>,
    ) -> bool {
        let Some(path) = self.path_of(key) else {
            return false;
        };
        (path.iter().enumerate()).any(|(depth, (f, v))| {
            let now = match self.buckets[0].get(depth) {
                Some(Some(b)) => b.group(scalar(*f)),
                _ => value(*f),
            };
            now != *v
        })
    }

    /// The Group Item Keys above the item with `key`, outermost first, open
    /// or not, that must open to show it: a Leaf's group and its ancestors,
    /// a Subtotal's group and its ancestors (only its ancestors in header
    /// form, where a closed group shows its Subtotal), a Group Item's
    /// ancestors.
    pub fn ancestors(&self, layer: &mut GroupingLayer<Figure>, key: Key) -> Vec<Key> {
        let path = match layer.identity(key) {
            Some(SummaryId::Group(path)) => &path[..path.len().saturating_sub(1)],
            // In header form a Subtotal shows with its group closed too.
            Some(SummaryId::Subtotal(path)) if layer.shape().header => {
                &path[..path.len().saturating_sub(1)]
            }
            Some(SummaryId::Subtotal(path)) => &path[..],
            // A value's Subtotal: its group's, past the value's step.
            Some(SummaryId::ValueSubtotal(path)) => &path[..path.len().saturating_sub(1)],
            Some(SummaryId::GrandTotal | SummaryId::ValueTotal(_)) => return Vec::new(),
            None => match self.path_of(key) {
                Some(path) => &path[..],
                None => return Vec::new(),
            },
        }
        .to_vec();
        (1..=path.len())
            .map(|d| layer.key_of(SummaryId::Group(path[..d].to_vec())))
            .collect()
    }

    /// Where among the rows not grouped a move of the Leaves `keys` to
    /// before Position `to` of the grouped `axis` lands, or why it is
    /// refused: `base` gives a Leaf's Position among those rows.
    pub fn place_move(
        &self,
        layer: &GroupingLayer<Figure>,
        axis: Axis,
        keys: &[Key],
        to: Position,
        mut base: impl FnMut(Key) -> Option<Position>,
    ) -> Result<Position, MoveRefusal> {
        if keys.iter().any(|k| k.0 & crate::SUMMARY_KEY_BIT != 0) {
            return Err(MoveRefusal::Summary);
        }
        let between = MoveRefusal::BetweenGroups;
        let paths: Option<Vec<&Path>> = keys.iter().map(|&k| self.path_of(k)).collect();
        let path = (paths.as_deref())
            .and_then(|p| p.first().filter(|first| p.iter().all(|q| q == *first)))
            .ok_or(between)?;
        let index = layer.place_move(axis, path, to).ok_or(between)?;
        let leaves = self.leaves(path).unwrap_or_default();
        let to = match (leaves.get(index as usize), leaves.last()) {
            (Some(&k), _) => base(k),
            (None, Some(&last)) => base(last).map(|p| p + 1),
            (None, None) => None,
        };
        to.ok_or(MoveRefusal::BetweenGroups)
    }

    /// The aggregates of no rows.
    fn empty(&self) -> Vec<Figure> {
        let read = Read {
            value: &|_, _| Value::Blank,
            scalar: &|_, _| None,
            levels: &[],
            columns: &[],
            time: None,
        };
        (self.scope.values.iter())
            .map(|v| figure(v, &[], &read))
            .collect()
    }

    /// The stamp of the batch these groups were worked out for.
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    fn bucket(&self, path: &Path) -> Option<&Group> {
        walk(&self.root, path)
    }

    fn row(&self, bucket: &Group, depth: usize) -> GroupRow<Figure> {
        GroupRow {
            value: bucket.value.clone().unwrap_or(Value::Blank),
            children: match depth < self.levels {
                true => bucket.kids.len() as u64,
                false => bucket.leaves.len() as u64,
            },
            aggregates: bucket.figures.clone(),
            cells: bucket.cells.clone(),
        }
    }
}

/// The groups of `rows` by the scope's levels, every group holding its
/// rows' indices and Leaf Keys in order, and on a pivot the column groups
/// by the column levels, each row group holding the rows it shares with
/// each column group.
fn bucket(rows: &[Key], scope: &Scope, read: &Read<'_>) -> (Group, Group) {
    let mut root = Group::default();
    let mut cols = Group::default();
    for (i, &row) in rows.iter().enumerate() {
        // On a pivot: each column group the row is in, outermost first.
        let mut across: Vec<Path> = Vec::new();
        let mut col = &mut cols;
        col.rows.push(i);
        for (c, &field) in scope.columns.iter().enumerate() {
            let v = read.group(read.columns.get(c), field, i);
            let mut path = across.last().cloned().unwrap_or_default();
            path.push((field, v.clone()));
            across.push(path);
            col = col.kid(v, i);
            col.rows.push(i);
        }
        let mut bucket = &mut root;
        bucket.rows.push(i);
        for (depth, &field) in scope.levels.iter().enumerate() {
            bucket = bucket.kid(read.group(read.levels.get(depth), field, i), i);
            bucket.rows.push(i);
            for path in &across {
                bucket.crossed.entry(path.clone()).or_default().push(i);
            }
        }
        bucket.leaves.push(row);
    }
    (root, cols)
}

fn walk<'b>(root: &'b Group, path: &Path) -> Option<&'b Group> {
    path.iter()
        .try_fold(root, |b, (_, v)| b.index.get(v).map(|&i| &b.kids[i]))
}

/// Orders two groups' values as ascending typed values do: by the number
/// `number` gives their first rows where both have one, else by text, with
/// blanks first.
fn by_value(field: Key, a: &Group, b: &Group, read: &Read<'_>) -> Ordering {
    match ((read.scalar)(field, a.first), (read.scalar)(field, b.first)) {
        (Some(x), Some(y)) if x.order(&y).is_some() => x.order(&y).unwrap(),
        _ => match (&a.value, &b.value) {
            (Some(Value::Blank), Some(Value::Blank)) => Ordering::Equal,
            (Some(Value::Blank), _) => Ordering::Less,
            (_, Some(Value::Blank)) => Ordering::Greater,
            (x, y) => x.cmp(y),
        },
    }
}

/// The figure of a row group `bucket` where it crosses the pivot column
/// `across` names: its own figure under an All column, else its cell there
/// (blank where none of its rows are under that column).
fn crossing(bucket: &Group, across: &PathKey) -> Figure {
    let figures = match across.path.is_empty() {
        true => Some(&bucket.figures),
        false => (bucket.cells.iter())
            .find(|(p, _)| *p == across.path)
            .map(|(_, f)| f),
    };
    (figures.and_then(|f| f.get(across.value)).copied()).unwrap_or(Figure::Blank)
}

/// The figure of a column group `col`, at the column path `path`, in the
/// row `row` names: its own figure over all the rows for the Grand Total,
/// else the row group's cell there (blank where they share no rows).
fn crossing_column(root: &Group, col: &Group, path: &Path, row: &PathKey) -> Figure {
    if row.path.is_empty() {
        return (col.figures.get(row.value).copied()).unwrap_or(Figure::Blank);
    }
    let Some(group) = walk(root, &row.path) else {
        return Figure::Blank;
    };
    let figures = (group.cells.iter()).find(|(p, _)| p == path);
    (figures.and_then(|(_, f)| f.get(row.value)).copied()).unwrap_or(Figure::Blank)
}

/// The item of the other axis that `key` names in a sort or a filter, if
/// it names one: a path Key of the scope, or the Grand Total.
fn across(scope: &Scope, key: Key) -> Option<PathKey> {
    match scope.path_key(key) {
        Some(p) => Some(p.clone()),
        None if key == GRAND_TOTAL => Some(PathKey {
            key,
            path: Vec::new(),
            value: 0,
        }),
        None => None,
    }
}

/// Works out the column totals of `bucket` (at `path`, a column path, of
/// the column levels) and all under it, leaves out the column groups whose
/// figure in a row fails a comparison of the column filter naming it, and
/// orders the rest by the column Sort Spec: a sort column on the level's
/// field by value (blanks last either way), one on a row (the Grand Total,
/// say) by their figure in that row; unsorted, or on a tie, by ascending
/// value. `root` holds the row groups, worked out.
fn finish_columns(
    bucket: &mut Group,
    path: &mut Path,
    root: &Group,
    scope: &Scope,
    read: &Read<'_>,
) {
    bucket.figures = (scope.values.iter())
        .map(|v| figure(v, &bucket.rows, read))
        .collect();
    bucket.rows = Vec::new();
    let Some(&field) = scope.columns.get(path.len()) else {
        return;
    };
    for kid in &mut bucket.kids {
        path.push((field, kid.value.clone().unwrap_or(Value::Blank)));
        finish_columns(kid, path, root, scope, read);
        path.pop();
    }
    let in_row = |kid: &Group, row: &PathKey| {
        let mut at = path.clone();
        at.push((field, kid.value.clone().unwrap_or(Value::Blank)));
        crossing_column(root, kid, &at, row)
    };
    let having: Vec<(PathKey, &Condition)> = (scope.col_filter.conditions.conditions().iter())
        .filter(|c| matches!(c.kind, ConditionKind::Compare(_)))
        .filter_map(|c| Some((across(scope, c.key)?, c)))
        .collect();
    if !having.is_empty() {
        let kids = std::mem::take(&mut bucket.kids);
        bucket.kids = (kids.into_iter())
            .filter(|k| having.iter().all(|(row, c)| passes(c, in_row(k, row))))
            .collect();
    }
    let sorts: Vec<(Option<PathKey>, SortDirection)> = (scope.col_sort.columns().iter())
        .filter_map(|c| match c.key {
            k if k == field => Some((None, c.direction)),
            k => Some((Some(across(scope, k)?), c.direction)),
        })
        .collect();
    // Each kid's figure in each row sorted by, worked out once.
    let mut keyed: Vec<(Vec<Figure>, Group)> = (std::mem::take(&mut bucket.kids).into_iter())
        .map(|k| {
            let rows = sorts.iter().filter_map(|(row, _)| row.as_ref());
            (rows.map(|row| in_row(&k, row)).collect(), k)
        })
        .collect();
    keyed.sort_by(|(fa, a), (fb, b)| {
        let mut figures = fa.iter().zip(fb);
        let sorted = sorts.iter().map(|(row, direction)| match row {
            Some(_) => {
                let (x, y) = figures.next().expect("one per row sorted by");
                by_figure(*x, *y, *direction)
            }
            None => match direction {
                SortDirection::Ascending => by_value(field, a, b, read),
                SortDirection::Descending => by_value(field, a, b, read).reverse(),
            },
        });
        (sorted.collect::<Vec<_>>().into_iter())
            .chain([by_value(field, a, b, read)])
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    });
    bucket.kids = keyed.into_iter().map(|(_, k)| k).collect();
    reindex(bucket);
}

/// Works out the aggregates of `bucket` (at `depth`) and all under it, and
/// orders its groups by the scope's sort.
fn finish(bucket: &mut Group, depth: usize, scope: &Scope, read: &Read<'_>) {
    bucket.figures = (scope.values.iter())
        .map(|v| figure(v, &bucket.rows, read))
        .collect();
    bucket.rows = Vec::new();
    bucket.cells = (std::mem::take(&mut bucket.crossed).into_iter())
        .map(|(path, rows)| {
            let figures = (scope.values.iter()).map(|v| figure(v, &rows, read));
            (path, figures.collect())
        })
        .collect();
    for kid in &mut bucket.kids {
        finish(kid, depth + 1, scope, read);
    }
    let Some(&field) = scope.levels.get(depth) else {
        return;
    };
    // What a group's figure is read as: one of its own, by the value's
    // index, or its cell under a pivot column.
    let read = |by: &By, k: &Group| match by {
        By::Value(i) => k.figures[*i],
        By::Column(column) => crossing(k, column),
    };
    let having: Vec<(By, &Condition)> = (scope.filter.conditions.conditions().iter())
        .filter_map(|c| match having(c, &scope.values) {
            Some(i) => Some((By::Value(i), c)),
            None if matches!(c.kind, ConditionKind::Compare(_)) => {
                Some((By::Column(scope.path_key(c.key)?.clone()), c))
            }
            None => None,
        })
        .collect();
    if !having.is_empty() {
        let before = bucket.kids.len();
        // A group left with no sub-groups drops out too: an empty group has
        // nothing to total.
        let inner = depth + 1 < scope.levels.len();
        bucket.kids.retain(|k| {
            having.iter().all(|(by, c)| passes(c, read(by, k))) && !(inner && k.kids.is_empty())
        });
        if bucket.kids.len() != before {
            reindex(bucket);
        }
    }
    // Each sort column that orders this level's groups: by a value's
    // aggregate, or by a pivot column. The level's own field keeps the
    // order the rows gave.
    let by: Vec<(By, SortDirection)> = (scope.sort.columns().iter())
        .take_while(|c| c.key != field)
        .filter_map(|c| {
            let by = match (scope.values.iter()).position(|v| v.field == Some(c.key)) {
                Some(i) => By::Value(i),
                None => By::Column(scope.path_key(c.key)?.clone()),
            };
            Some((by, c.direction))
        })
        .collect();
    if by.is_empty() {
        return;
    }
    bucket.kids.sort_by(|a, b| {
        (by.iter())
            .map(|(by, d)| by_figure(read(by, a), read(by, b), *d))
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    });
    reindex(bucket);
}

/// What a row group's figure is read as, to sort or filter it by.
enum By {
    /// Its own aggregate of the value at this index.
    Value(usize),
    /// Its cell under this pivot column.
    Column(PathKey),
}

/// Finds each group of `bucket` by its value again, after they moved.
fn reindex(bucket: &mut Group) {
    bucket.index = (bucket.kids.iter().enumerate())
        .map(|(i, k)| (k.value.clone().unwrap_or(Value::Blank), i))
        .collect();
}

/// Whether a group whose figure is `figure` passes `condition`, a
/// comparison read after aggregating: never a blank.
fn passes(condition: &Condition, figure: Figure) -> bool {
    let ConditionKind::Compare(comparison) = &condition.kind else {
        return true;
    };
    let scalar = |n: f64| match comparison {
        Comparison::Equal(s)
        | Comparison::NotEqual(s)
        | Comparison::Less(s)
        | Comparison::AtMost(s)
        | Comparison::Greater(s)
        | Comparison::AtLeast(s)
        | Comparison::Between(s, _) => match s {
            Scalar::Number(_) => Scalar::Number(n),
            Scalar::Date(_) => Scalar::Date(n as i64),
        },
    };
    comparison.passes(figure.number().map(scalar)) != condition.not
}

/// Records where each Leaf under `bucket` (at `path`) is.
fn place(bucket: &Group, levels: &[Key], path: &mut Path, places: &mut HashMap<Key, (Path, u64)>) {
    for (i, &key) in bucket.leaves.iter().enumerate() {
        places.insert(key, (path.clone(), i as u64));
    }
    for kid in &bucket.kids {
        let field = levels[path.len()];
        path.push((field, kid.value.clone().unwrap_or(Value::Blank)));
        place(kid, levels, path, places);
        path.pop();
    }
}

/// One item of the grouped rows as if every group were open, in drawn
/// order, for searching what closed groups hide.
#[derive(Clone, Debug, PartialEq)]
pub struct Item<'a> {
    pub key: Key,
    pub kind: ItemKind,
    /// The Group Item Keys above it, outermost first.
    pub ancestors: Vec<Key>,
    /// Whether a closed group hides it: it is not among the items shown.
    pub hidden: bool,
    /// A Group Item's or Subtotal's level field and value.
    pub group: Option<(Key, &'a Value)>,
    /// The labels of the groups drawn on this row, outermost first, each by
    /// its level's field and value: a Group Item's own; in header form, the
    /// label of each group whose span starts here (see
    /// [`MemoryAggregates::items`]).
    pub labels: Vec<(Key, &'a Value)>,
    /// A Summary Item's aggregates, one per value; empty for a Leaf.
    pub figures: &'a [Figure],
}

impl MemoryAggregates {
    /// Every item of the grouped rows, open or not, in the order the layer
    /// draws them, with its Keys as the layer gives them and whether the
    /// groups `layer` has closed hide it.
    ///
    /// In header form a group has no Group Item (unless nothing is under
    /// it): its label is drawn in its span, beside the span's first row,
    /// which carries it here. That is the group's first row when it is
    /// open, past its own Subtotal placed before (outside the span), and
    /// its Subtotal standing in for it when it is closed, placed or not,
    /// before the items it hides.
    pub fn items(&self, layer: &mut GroupingLayer<Figure>) -> Vec<Item<'_>> {
        let shape = layer.shape().clone();
        let total = Item {
            key: GRAND_TOTAL,
            kind: ItemKind::GrandTotal,
            ancestors: Vec::new(),
            hidden: false,
            group: None,
            labels: Vec::new(),
            figures: &self.root.figures,
        };
        let mut out = Vec::new();
        if shape.grand_total == Placement::Before {
            out.push(total.clone());
        }
        let levels = self.scope.levels.clone();
        let mut walk = Walk {
            layer,
            shape: &shape,
            levels: &levels,
            path: Vec::new(),
            ancestors: Vec::new(),
            out: &mut out,
        };
        walk.bucket(&self.root, false);
        if shape.grand_total == Placement::After {
            out.push(total);
        }
        out
    }
}

/// A walk through every group for [`MemoryAggregates::items`].
struct Walk<'w, 'a> {
    layer: &'w mut GroupingLayer<Figure>,
    shape: &'w crate::layer::Shape,
    levels: &'w [Key],
    path: Path,
    ancestors: Vec<Key>,
    out: &'w mut Vec<Item<'a>>,
}

impl<'a> Walk<'_, 'a> {
    fn bucket(&mut self, bucket: &'a Group, hidden: bool) {
        let depth = self.path.len();
        let Some(&field) = self.levels.get(depth) else {
            self.out.extend(bucket.leaves.iter().map(|&key| Item {
                key,
                kind: ItemKind::Leaf,
                ancestors: self.ancestors.clone(),
                hidden,
                group: None,
                labels: Vec::new(),
                figures: &[],
            }));
            return;
        };
        for kid in &bucket.kids {
            let value = kid.value.as_ref().unwrap_or(&Value::Blank);
            self.path.push((field, value.clone()));
            let key = self.layer.key_of(SummaryId::Group(self.path.clone()));
            let summary = |kind, key, ancestors| Item {
                key,
                kind,
                ancestors,
                hidden,
                group: Some((field, value)),
                labels: Vec::new(),
                figures: &kid.figures,
            };
            let shows = self.layer.layout().opens(depth, key);
            let subtotal = self.layer.key_of(SummaryId::Subtotal(self.path.clone()));
            let placed = self.shape.subtotal(depth);
            if self.shape.header && !(kid.kids.is_empty() && kid.leaves.is_empty()) {
                // A Subtotal needs no group of its own open to show.
                let sub = summary(ItemKind::Subtotal, subtotal, self.ancestors.clone());
                self.ancestors.push(key);
                let first = match shows {
                    true if placed == Placement::Before => self.out.len() + 1,
                    _ => self.out.len(),
                };
                if !shows || placed == Placement::Before {
                    self.out.push(sub.clone());
                }
                self.bucket(kid, hidden || !shows);
                if shows && placed == Placement::After {
                    self.out.push(sub);
                }
                if let Some(item) = self.out.get_mut(first) {
                    item.labels.insert(0, (field, value));
                }
            } else {
                let mut group = summary(ItemKind::Group, key, self.ancestors.clone());
                group.labels.push((field, value));
                self.out.push(group);
                self.ancestors.push(key);
                let mut sub = summary(ItemKind::Subtotal, subtotal, self.ancestors.clone());
                sub.hidden = hidden || !shows;
                if placed == Placement::Before {
                    self.out.push(sub.clone());
                }
                self.bucket(kid, hidden || !shows);
                if placed == Placement::After {
                    self.out.push(sub);
                }
            }
            self.ancestors.pop();
            self.path.pop();
        }
    }
}

/// The part of `items` in `range`.
fn slice<'a, T>(items: &'a [T], range: &Range<u64>) -> &'a [T] {
    let end = (range.end as usize).min(items.len());
    let start = (range.start as usize).min(end);
    &items[start..end]
}

impl AggregateBackend<Figure> for MemoryAggregates {
    fn answer(&mut self, batch: &Batch) -> Vec<Answer<Figure>> {
        let mut answers = Vec::new();
        for request in &batch.requests {
            let answer = |path: Path, start: u64, body: Body<Figure>| Answer {
                stamp: batch.stamp,
                id: Some(request.id),
                path,
                start,
                body,
            };
            match request.want {
                Want::Locate(key) => {
                    let (path, start) = self.places.get(&key).cloned().unwrap_or_default();
                    let found = self.places.contains_key(&key);
                    answers.push(answer(path, start, Body::Located { key, found }));
                }
                Want::Total if self.bucket(&request.path).is_none() => {
                    let body = Body::Total {
                        aggregates: self.empty(),
                        cells: Vec::new(),
                    };
                    answers.push(answer(request.path.clone(), 0, body));
                }
                Want::Columns => {
                    let Some(bucket) = walk(&self.cols, &request.path) else {
                        continue;
                    };
                    let depth = request.path.len() + 1;
                    let body = Body::Columns {
                        total: bucket.kids.len() as u64,
                        groups: (slice(&bucket.kids, &request.range).iter())
                            .map(|b| GroupRow {
                                cells: Vec::new(),
                                children: match depth < batch.scope.columns.len() {
                                    true => b.kids.len() as u64,
                                    false => 0,
                                },
                                ..self.row(b, depth)
                            })
                            .collect(),
                    };
                    answers.push(answer(request.path.clone(), request.range.start, body));
                }
                want => {
                    let Some(bucket) = self.bucket(&request.path) else {
                        continue;
                    };
                    let body = match want {
                        Want::Groups => Body::Groups {
                            total: bucket.kids.len() as u64,
                            groups: (slice(&bucket.kids, &request.range).iter())
                                .map(|b| self.row(b, request.path.len() + 1))
                                .collect(),
                        },
                        Want::Total => Body::Total {
                            aggregates: bucket.figures.clone(),
                            cells: match request.path.is_empty() {
                                true => self.column_cells(),
                                false => bucket.cells.clone(),
                            },
                        },
                        _ => Body::Leaves {
                            keys: slice(&bucket.leaves, &request.range).to_vec(),
                        },
                    };
                    answers.push(answer(request.path.clone(), request.range.start, body));
                }
            }
        }
        answers
    }
}

/// The Keys of a Window, with their outlines where the axis is grouped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub keys: Vec<Key>,
    pub outlines: Option<Vec<Outline>>,
}

/// How a host writes a Summary Item's figure in a column, as its cells
/// show it, for find to match.
type FigureText = Box<dyn Fn(Key, Figure) -> Option<String>>;

/// A match of grouped find: its place among every cell searched, the cell,
/// and whether a closed group hides it.
type Found = (u64, FindMatch, bool);

/// A [`MemorySource`] that groups its rows under the grouping layer. While
/// the rows are grouped, the base rows are sorted by the levels' fields
/// first (in the direction the user sorts them, ascending otherwise) and
/// then by the user's sort, and the levels' fields leave the columns.
///
/// Find searches every item as if every group were open, counting the
/// matches closed groups hide: a Leaf's cells as the base source matches
/// them, and a group's label (its value) at its level's field, on its
/// Group Item or, in header form, on the row carrying the label (see
/// [`MemoryAggregates::items`]). A Summary Item's figures match only once the host says how its cells
/// write them ([`GroupedMemory::find_figures`]). Leaves move within their
/// group, and the user's edit moves nothing until the next View Spec.
pub struct GroupedMemory<R> {
    source: MemorySource<R>,
    layer: GroupingLayer<Figure>,
    aggregates: Option<MemoryAggregates>,
    /// The fields hidden from the columns because the rows group by them.
    lifted: Vec<Key>,
    /// The View Spec last applied.
    spec: ViewSpec,
    /// Whether the user edited a row since the rows were last grouped, so
    /// the next View Spec groups them again.
    edited: bool,
    figure_text: Option<FigureText>,
    reading: Reading,
}

impl<R> GroupedMemory<R> {
    pub fn new(source: MemorySource<R>) -> Self {
        GroupedMemory {
            source,
            layer: GroupingLayer::new(),
            aggregates: None,
            lifted: Vec::new(),
            spec: ViewSpec::default(),
            edited: false,
            figure_text: None,
            reading: Reading::default(),
        }
    }

    /// Resolves the zones an `interval` bucket names with `zones` from now
    /// on, beside the built-in ones. Takes effect at the next View Spec.
    pub fn set_zones(&mut self, zones: Zones) {
        self.reading.zones = zones;
    }

    /// Orders `first` and `last` by `field` where a value names no field to
    /// order by: the `time`-role field, say. Without one they need it named.
    pub fn set_time_field(&mut self, field: Option<Key>) {
        self.reading.time = field;
    }

    /// Lets find match a Summary Item's figures, as `text` writes the
    /// figure of the value over a column in that column's cells (`None`
    /// for one drawn blank). By default they don't: aggregates are
    /// computed, not data.
    pub fn find_figures(mut self, text: impl Fn(Key, Figure) -> Option<String> + 'static) -> Self {
        self.figure_text = Some(Box::new(text));
        self
    }

    pub fn source(&self) -> &MemorySource<R> {
        &self.source
    }

    /// The source, to change data through. Changes to the rows while they
    /// are grouped need [`GroupedMemory::refresh`] after.
    pub fn source_mut(&mut self) -> &mut MemorySource<R> {
        &mut self.source
    }

    /// Whether `axis` is grouped now.
    pub fn grouped(&self, axis: Axis) -> bool {
        self.layer.grouped(axis)
    }

    /// The rows may group by a column that sorts and has a text form, with
    /// Subtotals before or after, pivot by it (the columns grouped by it),
    /// and slice by any column as they filter by it. On a pivot the other
    /// axis's Summary Items (a pivot column, the Grand Total row) sort and
    /// compare by their figures, and nothing else.
    pub fn support(&self, axis: Axis, key: Key) -> Support {
        if self.pivot() && key.0 & SUMMARY_KEY_BIT != 0 {
            return (Support::default().with_text(None).with_one_of(false))
                .with_compare(Some(Compared::Numbers));
        }
        let support = self.source.support(axis, key);
        let group = axis == Axis::Rows && support.sort && support.text.is_some();
        let subtotals = match group {
            true => Placements::BOTH,
            false => Placements::default(),
        };
        (support.with_group(group).with_pivot(group)).with_subtotals(subtotals)
    }

    /// The aggregates a value over column `key` may take while the rows are
    /// grouped: count and distinct count over a column with a text form,
    /// and over a column of numbers the rest of the standard ones, `median`,
    /// `percentile` (of `p`, 0 to 100), and `first` and `last` by a field
    /// named by its Key (`order`), or with none named by the time field
    /// ([`GroupedMemory::set_time_field`]) if there is one.
    pub fn aggregates(&self, axis: Axis, key: Key) -> Vec<Aggregate> {
        let support = self.source.support(axis, key);
        match (axis, support.compare) {
            (Axis::Rows, Some(Compared::Numbers)) => {
                let mut all = Aggregate::numbers();
                all.push(Aggregate::new("median"));
                all.push(Aggregate::new("percentile").with_params(vec!["p".into()]));
                for name in ["first", "last"] {
                    if self.reading.time.is_some() {
                        all.push(Aggregate::new(name));
                    }
                    all.push(Aggregate::new(name).with_params(vec!["order".into()]));
                }
                all
            }
            (Axis::Rows, _) if support.text.is_some() => Aggregate::counts(),
            _ => Vec::new(),
        }
    }

    /// The buckets a level on column `key` may group by: `interval` over a
    /// column of dates, `width` over one of numbers, where the rows may
    /// group by it. An `interval`'s zone is `UTC`, a fixed offset or one
    /// the zones set resolve ([`GroupedMemory::set_zones`]).
    pub fn buckets(&self, axis: Axis, key: Key) -> Vec<BucketKind> {
        if axis != Axis::Rows || !self.support(axis, key).group {
            return Vec::new();
        }
        match self.source.support(axis, key).compare {
            Some(Compared::Dates) => vec![BucketKind::interval()],
            Some(Compared::Numbers) => vec![BucketKind::width()],
            None => Vec::new(),
        }
    }

    /// Whether this source applies `value`: an aggregate it offers over its
    /// field with parameters that make sense.
    fn offers(&self, value: &AggregateValue) -> bool {
        let Some(field) = value.field else {
            return value.aggregate == "count" && value.params.is_empty();
        };
        let declared = (self.aggregates(Axis::Rows, field).iter())
            .any(|a| a.name == value.aggregate && a.params.len() == value.params.len());
        declared
            && match value.aggregate.as_str() {
                "percentile" => percent(&value.params).is_some(),
                "first" | "last" => ordering(&value.params, self.reading.time)
                    .is_some_and(|k| self.source.support(Axis::Rows, k).compare.is_some()),
                _ => true,
            }
    }

    /// The parts of `grouping` this source applies: the levels on the rows
    /// it may group by, those on the columns it may pivot by, with their
    /// Subtotals, the values pseudo-level, and the values with aggregates
    /// it offers. Slicers are the base source's to apply.
    fn applicable(&self, grouping: &Grouping) -> Grouping {
        let mut applied = grouping.clone();
        for axis in Axis::ALL {
            applied.levels_mut(axis).retain(|l| match l {
                Level::Field {
                    field,
                    subtotal,
                    bucket,
                } => {
                    let support = self.support(Axis::Rows, *field);
                    let may = match axis {
                        Axis::Rows => support.group,
                        Axis::Cols => support.pivot,
                    };
                    let bucketed = bucket.as_ref().is_none_or(|b| {
                        let declared = self.buckets(Axis::Rows, *field);
                        declared.iter().any(|d| d.name == b.name)
                            && Bucketing::parse(b, &self.reading.zones).is_some()
                    });
                    may && support.subtotals.allows(*subtotal) && bucketed
                }
                Level::Values => true,
                _ => false,
            });
        }
        applied.values.retain(|v| self.offers(v));
        applied
    }

    /// Presents the table as `spec` asks, grouping included; answers with
    /// the spec applied, the totals (the rows' unknown while grouped) and
    /// the Change Notices: the rows' `Refiltered` whenever their grouping
    /// or the rows under it change, and `Collapsed` or `Expanded` when one
    /// group opens or closes.
    ///
    /// On a pivot the columns come from the data too: the base columns
    /// leave, a column group opening or closing comes as `Collapsed` or
    /// `Expanded` on the columns and any other change to them as
    /// `Refiltered`, and the column axis's Sort Spec orders them by a
    /// column level's field or by the Grand Total row; other column sorts,
    /// filters and hidden Keys are not applied.
    pub fn view(&mut self, rows: &[R], spec: &ViewSpec) -> Viewed {
        let grouping = spec.grouping.as_ref().map(|g| self.applicable(g));
        let fields = |axis| -> Vec<Key> {
            (grouping.iter())
                .flat_map(|g| g.levels(axis).iter().filter_map(|l| l.field_key()))
                .collect()
        };
        let (levels, columns) = (fields(Axis::Rows), fields(Axis::Cols));
        let pivot = grouping.as_ref().is_some_and(Grouping::pivot);
        let values = match &grouping {
            Some(g) if !levels.is_empty() || pivot => g.values.as_slice(),
            _ => &[],
        };
        let slicers = grouping.as_ref().map_or(&[][..], |g| &g.slicers);
        // The base rows take the conditions on the Leaves, then the slicers;
        // the comparisons on a value's field wait for the figures.
        // On a pivot, a sort term or a condition may name an item of the
        // other axis, a path Key: the layer's to apply, never the base's.
        let named = |key: Key| pivot && key.0 & SUMMARY_KEY_BIT != 0;
        let conditions = spec.rows.filter.conditions.conditions();
        let (later, leaves): (Vec<&Condition>, Vec<&Condition>) =
            (conditions.iter()).partition(|c| having(c, values).is_some() || named(c.key));
        let mut base = spec.clone();
        base.grouping = None;
        base.rows.filter.conditions =
            ConditionTree::All(leaves.iter().copied().chain(slicers).cloned().collect());
        if pivot {
            base.cols = AxisView::default();
        }
        // A bucketed level's field varies within its groups, so it stays.
        let bucketed: Vec<Key> = (grouping.iter())
            .flat_map(|g| g.row_levels.iter())
            .filter(|l| l.bucket().is_some())
            .filter_map(Level::field_key)
            .collect();
        self.lifted = (levels.iter())
            .filter(|f| !spec.cols.hidden.contains(f) && !pivot && !bucketed.contains(f))
            .copied()
            .collect();
        base.cols.hidden.extend(&self.lifted);
        let mut sort: Vec<SortColumn> = (levels.iter())
            .map(|&f| match spec.rows.sort.find(f) {
                Some((i, _)) => spec.rows.sort.columns()[i],
                None => SortColumn::ascending(f),
            })
            .collect();
        sort.extend(
            (spec.rows.sort.columns().iter()).filter(|c| !levels.contains(&c.key) && !named(c.key)),
        );
        base.rows.sort = SortSpec::new(sort);

        let was_grouped = self.layer.grouped(Axis::Rows);
        let was_pivot = self.layer.pivot();
        let mut notices = self.source.view(rows, &base).unwrap_or_default();
        let rows_changed = notices.iter().any(|(a, _)| *a == Axis::Rows);
        let mut applied = self.source.view_spec();
        let base_sort = applied.rows.sort.clone();
        applied.rows.sort = SortSpec::new(
            (spec.rows.sort.columns().iter())
                .filter(|c| base_sort.find(c.key).is_some() || named(c.key))
                .copied()
                .collect(),
        );
        applied.cols.hidden.retain(|k| !self.lifted.contains(k));
        // The base applied an ordered part of what it was given: the Leaves'
        // conditions, then the slicers.
        let mut taken = applied
            .rows
            .filter
            .conditions
            .conditions()
            .iter()
            .peekable();
        let mut took = |c: &Condition| taken.next_if(|t| *t == c).is_some();
        let leaves: Vec<&Condition> = leaves.into_iter().filter(|c| took(c)).collect();
        let slicers: Vec<Condition> = slicers.iter().filter(|c| took(c)).cloned().collect();
        applied.rows.filter.conditions = ConditionTree::All(
            (conditions.iter())
                .filter(|c| later.contains(c) || leaves.contains(c))
                .cloned()
                .collect(),
        );
        applied.grouping = grouping
            .map(|mut g| {
                g.slicers = slicers;
                g
            })
            .filter(|g| !levels.is_empty() || pivot || !g.slicers.is_empty());
        if pivot {
            let sorts = |c: &&SortColumn| columns.contains(&c.key) || named(c.key);
            applied.cols = AxisView::default();
            applied.cols.sort = SortSpec::new(
                spec.cols
                    .sort
                    .columns()
                    .iter()
                    .filter(sorts)
                    .copied()
                    .collect(),
            );
            let rows = (spec.cols.filter.conditions.conditions().iter())
                .filter(|c| named(c.key) && matches!(c.kind, ConditionKind::Compare(_)));
            applied.cols.filter.conditions = ConditionTree::All(rows.cloned().collect());
        }
        let scope_before = self.layer.grouped(Axis::Rows);
        self.layer.request_view(applied.clone());
        let edited = std::mem::take(&mut self.edited);
        if (rows_changed || edited) && scope_before && self.layer.grouped(Axis::Rows) {
            self.layer.refresh();
        }
        self.settle(rows);
        let mut layered = Vec::new();
        while let Some(viewed) = self.layer.poll_viewed() {
            layered.extend(viewed.notices);
            // The layer prunes `expand` as the levels change.
            if applied.grouping.is_some() {
                applied.grouping = viewed.applied.grouping;
            }
            // And on a pivot leaves out what names an item not there now.
            if pivot {
                applied.rows = viewed.applied.rows;
                applied.cols = viewed.applied.cols;
            }
        }
        let now = Axis::ALL.map(|a| self.layer.grouped(a));
        let was = [was_grouped, was_pivot];
        for axis in Axis::ALL {
            let i = axis.index();
            if now[i] || was[i] {
                notices.retain(|(a, _)| *a != axis);
            }
            if now[i] {
                notices.extend(layered.iter().filter(|(a, _)| *a == axis).cloned());
            } else if was[i] {
                let count = self.source.count(axis);
                notices.push((axis, ChangeNotice::Refiltered(count)));
            }
        }
        notices.sort_by_key(|(a, _)| a.index());
        let mut totals = self.source.totals();
        if now[0] {
            totals.rows = None;
        }
        if now[1] {
            totals.cols = None;
        }
        self.spec = applied.clone();
        Viewed {
            applied,
            totals,
            notices,
        }
    }

    /// Starts the groups afresh from the rows, after a change to the data.
    pub fn refresh(&mut self, rows: &[R]) {
        self.layer.refresh();
        self.settle(rows);
        while self.layer.poll_viewed().is_some() {}
    }

    fn settle(&mut self, rows: &[R]) {
        let mut backend = Backend {
            source: &self.source,
            reading: &self.reading,
            rows,
            aggregates: &mut self.aggregates,
        };
        settle(&mut self.layer, &mut backend);
    }

    pub fn count(&self, axis: Axis) -> u64 {
        match self.layer.count(axis) {
            Some(count) => count,
            None => self.source.count(axis),
        }
    }

    /// The Keys at `range` on `axis`, and their outlines if it is grouped.
    pub fn window(&mut self, rows: &[R], axis: Axis, range: Range<Position>) -> Window {
        if !self.layer.grouped(axis) {
            return Window {
                keys: self.source.window(axis, range),
                outlines: None,
            };
        }
        let want = range.end.min(self.count(axis)).saturating_sub(range.start) as usize;
        let mut items = self.layer.window(axis, range.clone());
        // Each pass asks for the first page it lacks.
        while items.len() < want {
            self.settle(rows);
            let more = self.layer.window(axis, range.clone());
            if more.len() <= items.len() {
                break;
            }
            items = more;
        }
        let (keys, outlines) = items.into_iter().unzip();
        Window {
            keys,
            outlines: Some(outlines),
        }
    }

    pub fn locate(&mut self, rows: &[R], axis: Axis, key: Key) -> Located {
        if !self.layer.grouped(axis) {
            return self.source.locate(axis, key);
        }
        loop {
            if let Some(located) = self.layer.locate(axis, key) {
                return located;
            }
            self.settle(rows);
        }
    }

    /// The Summary Item with `key`, for drawing.
    pub fn summary(&self, key: Key) -> Option<Summary<'_, Figure>> {
        self.layer.summary(key)
    }

    /// The path of the group the Summary Item `key` heads or totals (empty
    /// for the Grand Total), shown or not, or of the group holding the Leaf
    /// `key` among those shown.
    pub fn path(&self, key: Key) -> Option<&Path> {
        self.layer.path(key)
    }

    /// The user edited the value in `column` of base row `row`, as
    /// [`MemorySource::edited`] takes it. While the rows are grouped
    /// nothing moves until the next View Spec, even a Leaf whose edit
    /// changed its group, which stays where it is, unmatched; the figures
    /// of every Summary Item are worked out again at once. Returns the
    /// Change Notices: `ContentChanged` for the Leaf and for each Summary
    /// Item whose figures were answered anew, as the layer places them.
    ///
    /// # Panics
    ///
    /// As [`MemorySource::edited`].
    pub fn edited(&mut self, rows: &[R], row: usize, column: Key) -> Vec<(Axis, ChangeNotice)> {
        let notices = self.source.edited(rows, row, column);
        if !self.layer.grouped(Axis::Rows) {
            return notices;
        }
        self.edited = true;
        let mut out: Vec<_> = notices
            .into_iter()
            .filter(|(a, _)| *a == Axis::Cols)
            .collect();
        if let Some(aggregates) = self.aggregates.as_mut() {
            let count = self.source.count(Axis::Rows);
            let keys = self.source.window(Axis::Rows, 0..count);
            let logical = self.source.logical_window(Axis::Rows, 0..count);
            let source = &self.source;
            let row = |i: usize| &rows[logical[i]];
            aggregates.refigure(
                &keys,
                |field, i| source.value(field, row(i)),
                |field, i| source.scalar(field, row(i)),
            );
        }
        self.layer.refigure();
        self.settle(rows);
        let key = self.source.base_key(Axis::Rows, row);
        if let Located::Found(p) = self.locate(rows, Axis::Rows, key) {
            out.push((Axis::Rows, ChangeNotice::ContentChanged(p..p + 1)));
        }
        while let Some(change) = self.layer.poll_change() {
            out.push(change);
        }
        out.sort_by_key(|(a, _)| a.index());
        out
    }

    /// Whether each item with `keys` on `axis` is unmatched: in view though
    /// the filter in force drops it (see [`MemorySource::unmatched`]), or a
    /// Leaf whose values no longer fit the group it is shown in, since the
    /// user's edit.
    pub fn unmatched(&mut self, rows: &[R], axis: Axis, keys: &[Key]) -> Vec<bool> {
        let mut flags = self.source.unmatched(axis, keys);
        if !self.layer.grouped(axis) {
            return flags;
        }
        for (flag, &key) in flags.iter_mut().zip(keys) {
            if key.0 & crate::SUMMARY_KEY_BIT != 0 {
                *flag = false;
                continue;
            }
            let Some(row) = self.source.logical_index(axis, key) else {
                continue;
            };
            let Some(aggregates) = self.aggregates.as_ref() else {
                continue;
            };
            let row = &rows[row];
            *flag |= aggregates.regrouped(
                key,
                |field| self.source.value(field, row),
                |field| self.source.scalar(field, row),
            );
        }
        flags
    }

    /// Whether the fields the Leaves are sorted by include one the rows do
    /// not group by.
    fn sorted_within(&self) -> bool {
        let levels = (self.spec.grouping.iter())
            .flat_map(|g| g.row_levels.iter().filter_map(|l| l.field_key()))
            .collect::<Vec<_>>();
        (self.spec.rows.sort.columns().iter()).any(|c| !levels.contains(&c.key))
    }

    /// Whether the items of `axis` can move now: grouped Leaves can, within
    /// their group, unless moves on a sorted axis are refused and the
    /// Leaves are sorted.
    pub fn movable(&self, axis: Axis) -> bool {
        match self.layer.grouped(axis) {
            false => self.source.movable(axis),
            true => self.source.move_policy() == MovePolicy::Bake || !self.sorted_within(),
        }
    }

    /// Moves the items with `keys` on `axis` to before Position `to`, as
    /// [`MemorySource::move_items`] does for a plain axis. Grouped Leaves
    /// move within their group; on Leaves sorted by a field the rows do not
    /// group by, the order shown is kept and that sort dropped (unless
    /// moves on a sorted axis are refused). Returns the Change Notices and
    /// the spec now applied if the sort changed, or why it was refused.
    pub fn move_items(
        &mut self,
        rows: &[R],
        axis: Axis,
        keys: &[Key],
        to: Position,
    ) -> Result<Moved, String> {
        let sorted = "Can't move while sorted: clear the sort first";
        if !self.layer.grouped(axis) {
            let before = self.source.view_spec();
            let notice = self.source.move_items(axis, keys, to).ok_or(sorted)?;
            let after = self.source.view_spec();
            return Ok(Moved {
                notices: vec![(axis, notice)],
                view: (after != before).then(|| (after, self.source.totals())),
            });
        }
        let refused = |r| match r {
            MoveRefusal::Summary => "Group rows and totals can't be moved".to_string(),
            _ => "Can't move between groups".to_string(),
        };
        let aggregates = self.aggregates.as_ref();
        let aggregates = aggregates.ok_or_else(|| refused(MoveRefusal::BetweenGroups))?;
        let source = &mut self.source;
        let base_to = aggregates
            .place_move(&self.layer, axis, keys, to, |k| {
                match source.locate(axis, k) {
                    Located::Found(p) => Some(p),
                    Located::Gone { .. } => None,
                }
            })
            .map_err(refused)?;
        let sorted_within = self.sorted_within();
        if sorted_within && self.source.move_policy() == MovePolicy::Refuse {
            return Err(sorted.into());
        }
        // The base rows are always sorted by the levels: the order shown is
        // baked, and the levels sort them again with the next View Spec.
        let policy = self.source.move_policy();
        self.source.set_move_policy(MovePolicy::Bake);
        self.source.move_items(axis, keys, base_to);
        self.source.set_move_policy(policy);
        let levels: Vec<Key> = (self.spec.grouping.iter())
            .flat_map(|g| g.row_levels.iter().filter_map(|l| l.field_key()))
            .collect();
        let view = sorted_within.then(|| {
            let kept = (self.spec.rows.sort.columns().iter())
                .filter(|c| levels.contains(&c.key))
                .copied()
                .collect();
            self.spec.rows.sort = SortSpec::new(kept);
            (self.spec.clone(), self.totals())
        });
        match &view {
            Some((spec, _)) => self.layer.request_view(spec.clone()),
            None => self.layer.refresh(),
        }
        self.settle(rows);
        while self.layer.poll_viewed().is_some() {}
        Ok(Moved {
            notices: vec![(axis, ChangeNotice::Reordered)],
            view,
        })
    }

    /// The Group Item Keys above the item with `key` on `axis`, outermost
    /// first, open or not; empty where `axis` is not grouped.
    pub fn ancestors(&mut self, axis: Axis, key: Key) -> Vec<Key> {
        match (self.layer.grouped(axis), self.aggregates.as_ref()) {
            (true, Some(aggregates)) => aggregates.ancestors(&mut self.layer, key),
            _ => Vec::new(),
        }
    }

    /// The text of the cell of the Summary Item `key` in `col` that find
    /// matches: its label at its level's field, its figure in a column a
    /// value aggregates once the host writes figures, else none.
    fn summary_text(&self, key: Key, col: Key) -> Option<String> {
        let summary = self.layer.summary(key)?;
        if let (ItemKind::Group, Some((field, value))) = (summary.kind, summary.path.last())
            && *field == col
        {
            return match value {
                Value::Text(t) => Some(t.clone()),
                Value::Blank => None,
            };
        }
        let text = self.figure_text.as_ref()?;
        let values = &self.spec.grouping.as_ref()?.values;
        let i = values.iter().position(|v| v.field == Some(col))?;
        text(col, *summary.aggregates.get(i)?)
    }

    /// Which cells of the block `row_keys` by `col_keys` match `query`, row
    /// by row, as [`MemorySource::find_marks`] says for a plain table: a
    /// Group Item's label at its level's field, and a Leaf's cells.
    pub fn find_marks(
        &mut self,
        rows: &[R],
        row_keys: &[Key],
        col_keys: &[Key],
        query: &FindQuery,
    ) -> Vec<bool> {
        if !self.layer.grouped(Axis::Rows) {
            return self.source.find_marks(rows, row_keys, col_keys, query);
        }
        let mut marks = self.source.find_marks(rows, row_keys, col_keys, query);
        let Some(matcher) = TextMatcher::new(&query.query) else {
            return marks;
        };
        let searched: Vec<Key> = (self.source.find_columns(&query.query).into_iter())
            .map(|(_, c)| c)
            .collect();
        for (i, &r) in row_keys.iter().enumerate() {
            if r.0 & crate::SUMMARY_KEY_BIT == 0 {
                continue;
            }
            for (j, &c) in col_keys.iter().enumerate() {
                let label =
                    (self.layer.path(r).and_then(|p| p.last())).is_some_and(|(f, _)| *f == c);
                let hit = (label || searched.contains(&c))
                    && self
                        .summary_text(r, c)
                        .is_some_and(|t| matcher.is_match(&t));
                marks[i * col_keys.len() + j] = hit;
            }
        }
        marks
    }

    /// Every cell of the grouped rows that matches `query`, in its order
    /// (as if every group were open: by rows, each row's label before its
    /// cells; by columns, the labels first), with its place among every
    /// cell searched and whether a closed group hides it; and the place of
    /// the cell `from`, if the rows hold it. `None` for an invalid regex.
    fn grouped_matches(
        &mut self,
        rows: &[R],
        query: &FindQuery,
        from: Option<FindMatch>,
    ) -> Option<(Vec<Found>, Option<u64>)> {
        let matcher = TextMatcher::new(&query.query)?;
        let cols: Vec<Key> = (self.source.find_columns(&query.query).into_iter())
            .map(|(_, c)| c)
            .collect();
        self.settle(rows);
        let Some(aggregates) = self.aggregates.as_ref() else {
            return Some((Vec::new(), None));
        };
        let items = aggregates.items(&mut self.layer);
        // A row's labels come first, one slot per level, then its cells.
        let levels = aggregates.scope.levels.clone();
        let labels = levels.len() as u64;
        let (n, slots) = (items.len() as u64, labels + cols.len() as u64);
        let place = |item: u64, slot: u64| match query.by {
            Axis::Rows => item * slots + slot,
            Axis::Cols => slot * n + item,
        };
        let from = from.and_then(|f| {
            let item = items.iter().position(|i| i.key == f.row)? as u64;
            let slot = match levels.iter().position(|&l| l == f.col) {
                Some(l) => l as u64,
                None => (cols.iter().position(|&c| c == f.col)).map_or(0, |c| labels + c as u64),
            };
            Some(place(item, slot))
        });
        let mut found = Vec::new();
        let source = &mut self.source;
        let text = self.figure_text.as_ref();
        let values = self
            .spec
            .grouping
            .as_ref()
            .map_or(&[][..], |g| &g.values[..]);
        for (i, item) in (0..).zip(&items) {
            let mut hit = |slot: u64, col: Key, t: Option<String>| {
                if t.is_some_and(|t| matcher.is_match(&t)) {
                    found.push((place(i, slot), FindMatch::new(item.key, col), item.hidden));
                }
            };
            for &(field, value) in &item.labels {
                if let (Some(l), Value::Text(label)) =
                    (levels.iter().position(|&l| l == field), value)
                {
                    hit(l as u64, field, Some(label.clone()));
                }
            }
            for (slot, &col) in (labels..).zip(&cols) {
                let t = match item.kind {
                    ItemKind::Leaf => source
                        .logical_index(Axis::Rows, item.key)
                        .and_then(|r| source.text(col, &rows[r]).map(|t| t.into_owned())),
                    _ => text.and_then(|text| {
                        let i = values.iter().position(|v| v.field == Some(col))?;
                        text(col, *item.figures.get(i)?)
                    }),
                };
                hit(slot, col, t);
            }
        }
        found.sort_by_key(|(at, ..)| *at);
        Some((found, from))
    }

    /// The match of `query` next after `from` (or before it), as
    /// [`MemorySource::find_next`] steps a plain table: on grouped rows,
    /// through every item as if every group were open, so a match a closed
    /// group hides is stepped to as well.
    ///
    /// # Panics
    ///
    /// If `rows` is not as long as the base row count.
    pub fn find_next(
        &mut self,
        rows: &[R],
        query: &FindQuery,
        from: Option<FindMatch>,
        direction: FindDirection,
    ) -> Option<FindStep> {
        if !self.layer.grouped(Axis::Rows) {
            return self.source.find_next(rows, query, from, direction);
        }
        let (found, from) = self.grouped_matches(rows, query, from)?;
        let i = match (direction, from) {
            (FindDirection::Next, Some(at)) => found.iter().position(|(p, ..)| *p > at),
            (FindDirection::Next, None) => (!found.is_empty()).then_some(0),
            (FindDirection::Previous, Some(at)) => found.iter().rposition(|(p, ..)| *p < at),
            (FindDirection::Previous, None) => found.len().checked_sub(1),
        };
        let (i, wrapped) = match (i, direction) {
            (Some(i), _) => (i, false),
            (None, _) if found.is_empty() => return None,
            (None, FindDirection::Next) => (0, true),
            (None, FindDirection::Previous) => (found.len() - 1, true),
        };
        Some(FindStep {
            at: found[i].1,
            index: Some(i as u64),
            wrapped,
        })
    }

    /// How many cells match `query`, as [`MemorySource::find_count`] counts
    /// a plain table; on grouped rows, with those closed groups hide.
    ///
    /// # Panics
    ///
    /// If `rows` is not as long as the base row count.
    pub fn find_count(&mut self, rows: &[R], query: &FindQuery) -> FindCount {
        if !self.layer.grouped(Axis::Rows) {
            return self.source.find_count(rows, query);
        }
        let found = (self.grouped_matches(rows, query, None)).map_or(Vec::new(), |(f, _)| f);
        FindCount {
            total: found.len() as u64,
            partial: false,
            hidden: found.iter().filter(|(.., hidden)| *hidden).count() as u64,
        }
    }

    /// Whether `key` may still name an item of `axis`, as
    /// [`GroupingLayer::fits`] says: a Leaf's always, a Summary Item's or a
    /// pivot column's while its path fits the axis's levels.
    pub fn fits(&self, axis: Axis, key: Key) -> bool {
        self.layer.fits(axis, key)
    }

    /// Whether the table is a pivot now.
    pub fn pivot(&self) -> bool {
        self.layer.pivot()
    }

    /// The figure of a pivot's cell at the row `row` and the column `col`;
    /// `None` where no rows meet.
    pub fn cell(&self, row: Key, col: Key) -> Option<Figure> {
        self.layer.cell(row, col).copied()
    }

    /// This source with the host's `rows`, as [`binnacle_memory::pump`]
    /// needs it.
    pub fn over<'a>(&'a mut self, rows: &'a [R]) -> impl PumpSource + 'a {
        Over { source: self, rows }
    }
}

/// The backend for one settle: the base rows in view, grouped once per
/// stamp.
struct Backend<'a, R> {
    source: &'a MemorySource<R>,
    reading: &'a Reading,
    rows: &'a [R],
    aggregates: &'a mut Option<MemoryAggregates>,
}

impl<R> AggregateBackend<Figure> for Backend<'_, R> {
    fn answer(&mut self, batch: &Batch) -> Vec<Answer<Figure>> {
        if self.aggregates.as_ref().map(|a| a.stamp()) != Some(batch.stamp) {
            let count = self.source.count(Axis::Rows);
            let keys = self.source.window(Axis::Rows, 0..count);
            let logical = self.source.logical_window(Axis::Rows, 0..count);
            let row = |i: usize| &self.rows[logical[i]];
            *self.aggregates = Some(MemoryAggregates::new(
                batch,
                &keys,
                |field, i| self.source.value(field, row(i)),
                |field, i| self.source.scalar(field, row(i)),
                self.reading,
            ));
        }
        self.aggregates
            .as_mut()
            .map_or(Vec::new(), |a| a.answer(batch))
    }
}

struct Over<'a, R> {
    source: &'a mut GroupedMemory<R>,
    rows: &'a [R],
}

impl<R> PumpSource for Over<'_, R> {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.source.view(self.rows, spec)
    }

    fn support(&mut self, axis: Axis, key: Key) -> Support {
        self.source.support(axis, key)
    }

    fn quick_filter(&mut self, axis: Axis) -> Option<TextSupport> {
        self.source.source.quick_filter(axis)
    }

    fn hide_support(&mut self, axis: Axis) -> bool {
        self.source.source.hide_support(axis)
    }

    fn distinct(&mut self, axis: Axis, key: Key, query: &DistinctQuery) -> Option<Distinct> {
        Some(self.source.source.distinct(self.rows, axis, key, query))
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.source.locate(self.rows, axis, key)
    }

    fn movable(&mut self, axis: Axis) -> Option<bool> {
        Some(self.source.movable(axis))
    }

    fn move_items(&mut self, axis: Axis, keys: &[Key], to: Position) -> Result<Moved, String> {
        self.source.move_items(self.rows, axis, keys, to)
    }

    fn ancestors(&mut self, axis: Axis, key: Key) -> Vec<Key> {
        self.source.ancestors(axis, key)
    }

    fn fits(&mut self, axis: Axis, key: Key) -> bool {
        self.source.fits(axis, key)
    }

    fn find_support(&mut self) -> Option<TextSupport> {
        self.source.source.find_support()
    }

    fn find_next(
        &mut self,
        query: &FindQuery,
        from: Option<FindMatch>,
        direction: FindDirection,
    ) -> Option<FindStep> {
        self.source.find_next(self.rows, query, from, direction)
    }
}

impl<R> GroupedMemory<R> {
    /// The unfiltered count of each axis, as the last view gave it.
    pub fn totals(&self) -> Totals {
        let mut totals = self.source.totals();
        if self.layer.grouped(Axis::Rows) {
            totals.rows = None;
        }
        if self.layer.grouped(Axis::Cols) {
            totals.cols = None;
        }
        totals
    }
}

/// One base row of a [`GroupedMemory`] read as an item: its Key is its id,
/// each field's one value its value there (a blank is none), and the
/// host's `related` its relations.
struct RowItem<'a, R> {
    source: &'a MemorySource<R>,
    row: &'a R,
    index: usize,
    id: Key,
    fields: &'a [crate::items::ItemField],
    related: &'a dyn Fn(usize, usize) -> Option<Key>,
}

impl<R> crate::items::ItemRead for RowItem<'_, R> {
    fn id(&self) -> Key {
        self.id
    }

    fn values(&self, field: usize) -> std::borrow::Cow<'_, [Value]> {
        let Some(field) = self.fields.get(field) else {
            return std::borrow::Cow::Borrowed(&[]);
        };
        match self.source.value(field.key, self.row) {
            Value::Blank => std::borrow::Cow::Borrowed(&[]),
            value => std::borrow::Cow::Owned(vec![value]),
        }
    }

    fn scalar(&self, field: usize) -> Option<Scalar> {
        let field = self.fields.get(field)?;
        self.source.scalar(field.key, self.row)
    }

    fn related(&self, relation: usize) -> Option<Key> {
        (self.related)(self.index, relation)
    }
}

impl<R> GroupedMemory<R> {
    /// The answer to a grouped query over every base row of `rows`, each an
    /// item whose id is its Key and whose fields are the columns
    /// `description` names: what a small table answers through the shared
    /// engine, behind the Item Source interface a server table answers.
    /// `related(row, relation)` is the item base row `row` refers to by
    /// `description`'s relation at that index. The View Spec in force plays
    /// no part: the query's Structure says which rows and how they group.
    pub fn query(
        &self,
        rows: &[R],
        description: &crate::items::Description,
        related: &dyn Fn(usize, usize) -> Option<Key>,
        query: &crate::items::Query,
    ) -> crate::items::Response {
        let items: Vec<RowItem<'_, R>> = (rows.iter().enumerate())
            .map(|(index, row)| RowItem {
                source: &self.source,
                row,
                index,
                id: self.source.base_key(Axis::Rows, index),
                fields: &description.fields,
                related,
            })
            .collect();
        crate::items::answer(description, &items, query)
    }
}
