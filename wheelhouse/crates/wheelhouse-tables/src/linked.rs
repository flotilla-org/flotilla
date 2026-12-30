//! What the foreign keys tables declare join: the tables to offer beside
//! those open.

use binnacle_described::{encoded, ListedTable, Listing};

use crate::described::Link;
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
