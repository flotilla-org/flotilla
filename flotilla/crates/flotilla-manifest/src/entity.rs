//! Canonical presentation-entity identities.
//!
//! Producers must use these constructors rather than formatting ids at call
//! sites. One entity kind has one id dialect, so two observations of the same
//! thing fold onto the same wire target.

use flotilla_address::{Address, Kind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntityRef {
    /// Connection-scoped provider; Wheelhouse assigns it for published catalogs.
    #[serde(default)]
    pub provider: String,
    pub kind: String,
    pub id: String,
}

impl EntityRef {
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self { provider: String::new(), kind: kind.into(), id: id.into() }
    }
}

/// An id the address grammar refuses. The producer skips that record and says
/// why; it never builds a malformed id and never panics.
pub type Error = flotilla_address::Error;

fn convoy_address(home: &str, launch: &str) -> Result<Address, Error> {
    Address::root(Kind::Host, home)?.child(Kind::Convoy, launch)
}

/// A convoy launch, by the home that holds its record: `host:<home>/convoy:<launch>`.
pub fn convoy(home: &str, launch: &str) -> Result<EntityRef, Error> {
    Ok(EntityRef::new("convoy", convoy_address(home, launch)?.to_string()))
}

/// A convoy's vessel: `host:<home>/convoy:<launch>/vessel:<name>`.
pub fn vessel(home: &str, launch: &str, vessel_name: &str) -> Result<EntityRef, Error> {
    Ok(EntityRef::new("vessel", convoy_address(home, launch)?.child(Kind::Vessel, vessel_name)?.to_string()))
}

/// The facet a viewer opens, by its address: an agent session (`…/role:<r>/session:<s>`) or a
/// terminal no agent session holds (`host:<home>/terminal:<name>`), its kind its address's.
pub fn facet(address: &Address) -> EntityRef {
    EntityRef::new(address.kind().as_str(), address.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_build_canonical_address_text() {
        assert_eq!(convoy("feta", "convoy-7da0#8661").expect("convoy").id, "host:feta/convoy:convoy-7da0%238661");
        assert_eq!(vessel("feta", "fix#8", "work").expect("vessel").id, "host:feta/convoy:fix%238/vessel:work");
        let terminal = Address::root(Kind::Host, "feta").and_then(|host| host.child(Kind::Terminal, "shell#2")).expect("terminal");
        assert_eq!(facet(&terminal), EntityRef::new("terminal", "host:feta/terminal:shell%232"));
    }

    #[test]
    fn a_standing_launch_name_stays_one_segment() {
        let launch = "project:x/convoy:governor#3";
        let id = convoy("feta", launch).expect("convoy").id;
        assert_eq!(id.parse::<Address>().expect("canonical").get(Kind::Convoy), Some(launch));
    }

    #[test]
    fn a_name_the_grammar_refuses_is_an_error_not_a_panic() {
        assert!(convoy("", "fix").is_err());
        assert!(convoy("feta", "").is_err());
        assert!(vessel("feta", "fix", "").is_err());
    }

    #[test]
    fn entity_kind_is_an_open_wire_string() {
        let entity = EntityRef::new("deployment", "prod/api");
        let json = serde_json::to_string(&entity).expect("serialize novel kind");
        let decoded: EntityRef = serde_json::from_str(&json).expect("deserialize novel kind");

        assert_eq!(json, r#"{"provider":"","kind":"deployment","id":"prod/api"}"#);
        assert_eq!(decoded, entity);
    }
}
