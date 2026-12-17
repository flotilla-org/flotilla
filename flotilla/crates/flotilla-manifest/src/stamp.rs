//! Pane → identity stamping — the attach half of the join (design §3 on
//! flotilla-org/flotilla#667).
//!
//! `flotilla attach`, run inside a PM pane it did not open, is the one process
//! that knows pane ≙ facet at exactly the binding moment. It publishes one
//! Pane-target patch before its viewer starts. No TTL: the stamp
//! is a fact about the binding, not about any daemon being alive — it
//! survives daemon outages when catalog facts have faded. Staleness until
//! pane reuse is accepted for v0.

use std::collections::BTreeMap;

use flotilla_protocol::AttachBinding;

use crate::{
    entity::{facet, Error},
    keys::{KEY_ENTITY_ID, KEY_ENTITY_KIND, KEY_SOURCE, SOURCE_ATTACH, SOURCE_FLOTILLA},
    wire::{MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, PaneTarget},
};

/// Parse a pane id as PMs expose it to child processes: a plain integer
/// (`WHEELHOUSE_PANE_ID`) or display form (`terminal_42`).
pub fn parse_pane_id(value: &str) -> Option<u32> {
    let text = value.trim();
    let text = text.strip_prefix("terminal_").unwrap_or(text);
    text.parse().ok()
}

/// The Pane-target patch `flotilla attach` publishes at the binding moment: the facet it views as
/// the pane's entity, by its address alone. The pane manager reads the convoy, vessel, role and
/// phase live from it. An address the grammar refuses is an error, and nothing is stamped.
pub fn pane_stamp(pane: PaneTarget, binding: &AttachBinding) -> Result<MetadataPatch, Error> {
    let entity = facet(&binding.address.parse()?);
    let fact = |value: &str| MetadataValueUpdate::new(MetadataValue::text(value.to_owned()), None);
    let set = BTreeMap::from([
        (KEY_SOURCE.to_owned(), fact(SOURCE_FLOTILLA)),
        (KEY_ENTITY_KIND.to_owned(), fact(&entity.kind)),
        (KEY_ENTITY_ID.to_owned(), fact(&entity.id)),
    ]);
    Ok(MetadataPatch { target: MetadataTarget::Pane(pane), source_id: SOURCE_ATTACH.to_owned(), set, unset: vec![] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_env_and_display_pane_ids() {
        assert_eq!(parse_pane_id("42"), Some(42));
        assert_eq!(parse_pane_id("terminal_7"), Some(7));
        assert_eq!(parse_pane_id("plugin_7"), None);
        assert_eq!(parse_pane_id(""), None);
    }

    #[test]
    fn a_pane_is_stamped_with_the_facet_it_views_as_its_entity() {
        let address = "host:feta/convoy:fix%239/role:coder/session:fix%239-coder";
        let patch = pane_stamp(PaneTarget::Terminal(42), &AttachBinding { address: address.into() }).expect("a stamp");

        assert_eq!(patch.target, MetadataTarget::Pane(PaneTarget::Terminal(42)));
        assert_eq!(patch.source_id, SOURCE_ATTACH);
        assert_eq!(patch.set.keys().map(String::as_str).collect::<Vec<_>>(), [KEY_ENTITY_ID, KEY_ENTITY_KIND, KEY_SOURCE]);
        assert_eq!(patch.set[KEY_ENTITY_ID].value, MetadataValue::text(address));
        assert_eq!(patch.set[KEY_ENTITY_KIND].value, MetadataValue::text("session"));
        assert!(patch.set.values().all(|update| update.ttl_ms.is_none()), "pane stamps carry no TTL");
        assert!(pane_stamp(PaneTarget::Terminal(42), &AttachBinding { address: "not an address".into() }).is_err());
    }
}
