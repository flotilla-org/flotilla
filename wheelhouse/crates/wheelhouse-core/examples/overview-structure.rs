//! Cross-check the Presentations fixture with Binnacle. See tools/check-overview-structure.py.
use std::io;

use binnacle_core::{Condition, Key, Scalar, SortColumn, SortDirection, Value};
use binnacle_group::items::{answer, Attribute, Body, Description, GroupBy, GroupKey, Item, ItemField, Missing, Query, Several, Structure};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Row {
    id: String,
    fields: Vec<Vec<String>>,
    order: f64,
}

#[derive(Deserialize)]
struct Level {
    by: String,
    order: Vec<String>,
    many: String,
    none: String,
}

#[derive(Deserialize)]
struct Case {
    levels: Vec<Level>,
    kinds: Vec<String>,
}

#[derive(Deserialize)]
struct Fixture {
    fields: Vec<String>,
    rows: Vec<Row>,
    cases: Vec<Case>,
}

fn walk(desc: &Description, items: &[Item], rows: &[Row], query: Query, out: &mut Vec<serde_json::Value>) {
    let response = answer(desc, items, &query.clone().page(0..u64::MAX));
    assert!(response.not_applied.is_empty());
    match response.body {
        Body::Groups(groups) => {
            for group in groups.groups {
                walk(desc, items, rows, group.members, out);
            }
        }
        Body::Members(members) => {
            let path: Vec<_> = query
                .within
                .iter()
                .map(|k| match k {
                    GroupKey::Value(Value::Text(v)) => v.as_str(),
                    GroupKey::Mixed => "(several)",
                    GroupKey::Overflow => "N/A",
                    _ => panic!("unexpected key {k:?}"),
                })
                .collect();
            let ids: Vec<_> = members.ids.iter().map(|k| &rows[k.0 as usize].id).collect();
            out.push(json!([path, ids]));
        }
    }
}

fn main() {
    let Fixture { fields, rows, cases } = serde_json::from_reader(io::stdin()).unwrap();
    let key = |name: &str| Key(fields.iter().position(|n| n == name).unwrap() as u64);
    let order = Key(fields.len() as u64);
    let mut desc = Description::default();
    for name in &fields {
        desc.fields.push(ItemField::new(key(name), name, Attribute::Categorical));
    }
    desc.fields.push(ItemField::new(order, "order", Attribute::Continuous));
    let items: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut item = Item::new(Key(i as u64), desc.fields.len(), 0);
            for (f, values) in row.fields.iter().enumerate() {
                item = item.with_values(f, values.iter().cloned().map(Value::Text));
            }
            item.with_scalar(fields.len(), Some(Scalar::Number(row.order)))
        })
        .collect();
    for case in cases {
        let mut structure = Structure::default();
        if !case.kinds.is_empty() {
            structure.slicers.push(Condition::one_of(key("kind"), case.kinds.into_iter().map(Value::Text).collect()));
        }
        for level in case.levels {
            structure.levels.push(GroupBy::OrderedField {
                order: level.order.into_iter().map(Value::Text).collect(),
                field: key(&level.by),
                several: match level.many.as_str() {
                    "each" => Several::Each,
                    "first" => Several::First,
                    "mixed" => Several::Mixed,
                    _ => panic!(),
                },
                missing: match level.none.as_str() {
                    "hide" => Missing::Hide,
                    "overflow" => Missing::Overflow,
                    _ => panic!(),
                },
            });
        }
        structure.sort.push(SortColumn { key: order, direction: SortDirection::Ascending });
        let mut out = Vec::new();
        walk(&desc, &items, &rows, Query::new(structure), &mut out);
        println!("{}", json!(out));
    }
}
