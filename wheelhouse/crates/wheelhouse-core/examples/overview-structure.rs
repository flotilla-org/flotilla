//! Cross-check the Presentations fixture with Binnacle. See tools/check-overview-structure.py.
use binnacle_core::{SortColumn, SortDirection};
use std::{collections::BTreeMap, io};
use wheelhouse_core::overview::{
    document::{Book, Field, Level},
    profiles::{Absence, Multiplicity},
};

use binnacle_core::{Key, Scalar, Value};
use binnacle_group::items::{answer, membership, Attribute, Body, Description, GroupKey, Item, ItemField, Query};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Row {
    id: String,
    fields: Vec<Vec<String>>,
    order: f64,
}

#[derive(Deserialize)]
struct Grouping {
    by: String,
    order: Vec<String>,
    many: Multiplicity,
    none: Absence,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    levels: Vec<Grouping>,
    kinds: Vec<String>,
}

#[derive(Deserialize)]
struct Fixture {
    fields: Vec<String>,
    rows: Vec<Row>,
    cases: Vec<Case>,
}

fn walk(desc: &Description, items: &[Item], rows: &[Row], query: Query, out: &mut Vec<serde_json::Value>) {
    // Force pagination at both group and leaf boundaries, including the named views.
    let mut start = 0;
    let mut ids = Vec::new();
    loop {
        let response = answer(desc, items, &query.clone().page(start..start + 3));
        assert!(response.not_applied.is_empty());
        match response.body {
            Body::Groups(groups) => {
                assert_eq!(groups.start, start);
                let n = groups.groups.len() as u64;
                for group in groups.groups {
                    walk(desc, items, rows, group.members, out);
                }
                start += n;
                if start == groups.total {
                    return;
                }
                assert!(n > 0 && start < groups.total);
            }
            Body::Members(members) => {
                assert_eq!(members.start, start);
                let n = members.ids.len() as u64;
                ids.extend(members.ids);
                start += n;
                if start == members.total {
                    break;
                }
                assert!(n > 0 && start < members.total);
            }
        }
    }
    // Independent focus lookup must accept every copy and reject unrelated paths.
    for (i, row) in rows.iter().enumerate() {
        let id = Key(i as u64);
        let focus = membership(desc, items, &query.structure, id);
        assert!(focus.not_applied.is_empty());
        assert_eq!(focus.contains(&query.within), ids.contains(&id), "{} at {:?}", row.id, query.within);
    }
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
    let ids: Vec<_> = ids.iter().map(|k| &rows[k.0 as usize].id).collect();
    out.push(json!([path, ids]));
}

fn main() {
    let Fixture { fields, rows, cases } = serde_json::from_reader(io::stdin()).unwrap();
    let keys: BTreeMap<_, _> = fields.iter().enumerate().map(|(i, f)| (f.clone(), Key(i as u64))).collect();
    let order = Key(fields.len() as u64);
    let mut desc = Description::default();
    for name in &fields {
        desc.fields.push(ItemField::new(keys[name], name, Attribute::Categorical));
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
    let mut book = Book::read(include_str!("fourth.json")).unwrap();
    for case in cases {
        let index = book.names().position(|name| name == case.name);
        for level in &case.levels {
            assert_eq!(book.draft().catalog.as_ref().unwrap().order[&level.by], level.order);
        }
        if let Some(i) = index {
            // A fully populated fixture can mask a wrong missing-value policy.
            book.jump(i);
            let saved = book.draft();
            assert_eq!(saved.kinds, case.kinds);
            assert_eq!(saved.levels.len(), case.levels.len());
            for (level, reference) in saved.levels.iter().zip(&case.levels) {
                assert_eq!(
                    (json!(level.by), &level.many, &level.none),
                    (json!(reference.by), &reference.many, &reference.none),
                    "{}",
                    case.name
                );
            }
        }
        let mut doc = book.draft().clone();
        if index.is_none() {
            assert!(case.name.contains('/'), "missing saved presentation {}", case.name);
            doc.levels = case
                .levels
                .into_iter()
                .map(|l| Level { by: serde_json::from_value(json!(l.by)).unwrap(), profile: "Grid".into(), many: l.many, none: l.none })
                .collect();
            doc.kinds = case.kinds;
        }
        let mut base = binnacle_group::items::Structure::default();
        base.sort.push(SortColumn { key: order, direction: SortDirection::Ascending });
        let structure = doc.structure(base, |f: Field| keys[json!(f).as_str().unwrap()]);
        let mut out = Vec::new();
        walk(&desc, &items, &rows, Query::new(structure), &mut out);
        println!("{}", json!(out));
    }
}
