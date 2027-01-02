//! What the foreign keys tables declare join: the tables to offer beside
//! those open, and the rows a row links to in either direction.

use std::fmt::Write;

use binnacle_core::Key;
use binnacle_described::{encoded, equal, heading, ForeignKey, ListedTable, Listing, Wire};
use rigging_verbs::Fields;

use crate::described::{Described, Link};
use crate::subjects::NAMESPACE;

/// A table a person can choose to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub link: String,
    pub title: String,
    /// Which open table it is linked to, then what it holds.
    pub about: String,
}

/// The tables `listing` names, from a server that doesn't say more too.
fn tables(listing: &Listing) -> Vec<ListedTable> {
    if !listing.described.is_empty() {
        return listing.described.clone();
    }
    listing.tables().map(|name| ListedTable { name: name.to_owned(), ..ListedTable::default() }).collect()
}

fn names(from: &ListedTable, to: &str) -> bool {
    from.foreign_keys.iter().any(|key| key.resource.as_deref() == Some(to))
}

/// Every table listed at `source` (a link's, [`Link::source`]): those linked
/// to a table `open` links to first, and each kind's root before the tables
/// that hold its parts and its log; then by title.
pub(crate) fn offers(listing: &Listing, source: &str, open: &[&str]) -> Vec<Offer> {
    let tables = tables(listing);
    let open: Vec<String> =
        open.iter().filter(|link| Link::source(link) == Some(source)).filter_map(|l| Link::subscribed_table(l)).collect();
    let part =
        |name: &str| listing.kinds.iter().any(|k| k.root.as_deref().is_some_and(|root| root != name) && k.tables.iter().any(|t| t == name));
    let mut offers: Vec<((bool, bool), Offer)> = (tables.iter())
        .map(|table| {
            let beside = tables.iter().find(|other| {
                other.name != table.name && open.contains(&other.name) && (names(table, &other.name) || names(other, &table.name))
            });
            let mut about = beside.map_or_else(String::new, |other| format!("Linked to {}", other.heading()));
            if let Some(holds) = &table.description {
                about.push_str(if about.is_empty() { "" } else { " · " });
                about.push_str(holds);
            }
            let link = format!("flotilla:{source}/tables/{}?namespace={NAMESPACE}", encoded(&table.name));
            ((beside.is_none(), part(&table.name)), Offer { link, title: table.heading(), about })
        })
        .collect();
    offers.sort_by_cached_key(|(rank, offer)| (*rank, offer.title.to_lowercase()));
    offers.into_iter().map(|(_, offer)| offer).collect()
}

/// The clauses that keep the rows whose `theirs` are what `row` has in
/// `ours`: `None` where one is null or missing, which names no row.
pub(crate) fn clauses(row: &Fields, ours: &[String], theirs: &[String]) -> Option<Vec<String>> {
    if ours.is_empty() || ours.len() != theirs.len() {
        return None;
    }
    let values: Option<Vec<Wire>> = ours.iter().map(|field| Some(Wire::from_json(row.get(field)?))).collect();
    equal(theirs, &values?)
}

impl Described {
    /// The rows row `row` links to and those that link to it, as Markdown
    /// links that open them. None where the server is one no saved link can
    /// name.
    pub(crate) fn linked(&self, row: Key, out: &mut String) {
        let (Some(schema), Some(fields), Some(source)) = (self.source.schema(), self.source.row_fields(row), &self.link.source) else {
            return;
        };
        let tables = tables(&self.link.listing);
        let name = &self.link.table;
        let listed = |name: &str| tables.iter().find(|table| table.name == name);
        let mut push = |label: &str, table: &str, clauses: Vec<String>| {
            out.push_str(if out.is_empty() { "**Linked**\n" } else { "" });
            out.push_str("\n- [");
            crate::selecting::escape(label, out);
            let _ = write!(out, "](flotilla:{source}/tables/{}?namespace={}", encoded(table), encoded(&self.link.namespace));
            for clause in clauses {
                let _ = write!(out, "&where={}", encoded(&clause));
            }
            out.push(')');
        };
        let resource = |key: &ForeignKey| key.resource.clone().unwrap_or_else(|| name.clone());
        for key in &schema.foreign_keys {
            let to = resource(key);
            // A key may name a table this server doesn't serve.
            let Some(table) = listed(&to) else { continue };
            let Some(clauses) = clauses(&fields, &key.fields, &key.reference_fields) else { continue };
            let mut label = table.heading();
            if schema.foreign_keys.iter().filter(|other| resource(other) == to).count() > 1 {
                let _ = write!(label, ", {}", self.headers(&key.fields).to_lowercase());
            }
            label.push_str(": ");
            for (n, field) in key.fields.iter().enumerate() {
                label.push_str(if n == 0 { "" } else { ", " });
                if let Some(key) = self.source.column_key(field) {
                    self.cell_into(row, key, &mut label);
                }
            }
            push(&label, &to, clauses);
        }
        for table in &tables {
            for key in &table.foreign_keys {
                if key.resource.as_deref().unwrap_or(&table.name) != name {
                    continue;
                }
                let Some(clauses) = clauses(&fields, &key.reference_fields, &key.fields) else { continue };
                let mut label = table.heading();
                if table.foreign_keys.iter().filter(|other| other.resource.as_deref().unwrap_or(&table.name) == name).count() > 1 {
                    let by = key.fields.iter().map(|field| heading(field).to_lowercase()).collect::<Vec<_>>().join(", ");
                    let _ = write!(label, " by {by}");
                }
                push(&label, &table.name, clauses);
            }
        }
    }

    fn headers(&self, fields: &[String]) -> String {
        let header = |field: &String| {
            self.source.columns().iter().find(|c| c.name() == field).map_or_else(|| heading(field), |c| c.header().to_owned())
        };
        fields.iter().map(header).collect::<Vec<_>>().join(", ")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // Behaviour: a table's parts and its log come after the tables a person
    // looks for, unless what is open links to them.
    #[test]
    fn a_kinds_parts_come_after_its_root() {
        let listing = Listing::from_json(&json!({
            "kinds": [
                {"kind": "Quay", "root": "quays", "tables": ["quays", "a_quay_steps", "a_quay.log"]},
                {"kind": "Rootless", "tables": ["buoys"]},
            ],
            "tables": [
                {"name": "a_quay_steps", "foreignKeys": [{"fields": ["q"], "reference": {"resource": "quays", "fields": ["q"]}}]},
                {"name": "a_quay.log"}, {"name": "quays"}, {"name": "buoys"},
            ],
        }))
        .unwrap();
        let titles = |open: &[&str]| offers(&listing, "", open).into_iter().map(|offer| offer.title).collect::<Vec<_>>();
        assert_eq!(titles(&[]), ["Buoys", "Quays", "A quay log", "A quay steps"]);
        assert_eq!(titles(&["flotilla:/tables/quays"]), ["A quay steps", "Buoys", "Quays", "A quay log"]);
    }
}
