//! The kind registry: which kinds a store holds, keyed by their stable codes.

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use rigging_alloc::held::{nodes, HeapBytes};

use crate::{
    codec::{DecodeError, Decoder, EncodeError, Encoder},
    descriptor::{Described, DescriptorError, TableSet},
    traits::{DecodeArguments, Kind},
    value::{KindCode, Rows},
};

/// A registered kind's value, typed but held without naming its type: what a view holds.
pub type AnyValue = Arc<dyn Any + Send + Sync>;

/// How a kind registered by its type turns its rows into its value and back, for a holder that
/// keeps values of every kind ([`KindRegistry::typed`]).
#[derive(Clone, Copy)]
pub struct Typed {
    /// The value `rows` hold, as resource `name` at `version` ([`Kind::with_identity`]).
    pub decode: fn(Rows, &str, u64) -> Result<AnyValue, DecodeError>,
    /// The rows a value of the kind lays out as.
    pub encode: fn(&(dyn Any + Send + Sync)) -> Result<Rows, EncodeError>,
    /// Decodes an edge entry's arguments as the kind's edge ([`Kind::ARGUMENTS`]); `None` for a
    /// kind without edges.
    pub arguments: Option<DecodeArguments>,
}

fn typed_bytes(typed: &BTreeMap<KindCode, Typed>) -> usize {
    nodes::<KindCode, Typed>(typed.len())
}

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typed")
    }
}

fn decode_as<K: Kind + Send + Sync + 'static>(rows: Rows, name: &str, version: u64) -> Result<AnyValue, DecodeError> {
    Ok(Arc::new(Decoder::decode::<K>(rows)?.with_identity(name, version)))
}

fn encode_as<K: Kind + Send + Sync + 'static>(value: &(dyn Any + Send + Sync)) -> Result<Rows, EncodeError> {
    let value = value.downcast_ref::<K>().ok_or(EncodeError::WrongType { kind: K::KIND })?;
    Encoder::encode(value)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("kind code {code} is taken by {existing}; {kind} cannot reuse it")]
    DuplicateCode { code: KindCode, existing: String, kind: String },
    #[error("kind code {code} is retired; {kind} cannot reuse it")]
    RetiredCode { code: KindCode, kind: String },
    #[error("kind name {kind} is registered twice")]
    DuplicateName { kind: String },
    #[error("schema object {name} of kind {kind} is already declared by kind {existing}")]
    DuplicateObject { name: String, kind: String, existing: String },
    #[error(transparent)]
    Descriptor(#[from] DescriptorError),
}

/// Registered kinds and their validated descriptors. Codes, kind names and schema object names
/// (tables and indexes) are unique across the registry.
#[derive(Debug, Clone, Default, HeapBytes)]
pub struct KindRegistry {
    kinds: BTreeMap<KindCode, TableSet>,
    /// The kinds registered by their type.
    #[heap(with = typed_bytes)]
    typed: BTreeMap<KindCode, Typed>,
    /// The kinds earlier builds wrote that this one drops as it reads them.
    retired: BTreeSet<KindCode>,
}

impl KindRegistry {
    pub fn new() -> KindRegistry {
        KindRegistry::default()
    }

    pub fn register<K: Kind + Send + Sync + 'static>(&mut self) -> Result<(), RegistryError> {
        let set = K::table_set();
        // Reads in place find a column by it.
        debug_assert_eq!(set.tables[0].columns.len(), K::COLUMNS, "`COLUMNS` counts the columns `{}` lays out", K::KIND);
        self.register_table_set(set)?;
        self.typed.insert(K::CODE, Typed { decode: decode_as::<K>, encode: encode_as::<K>, arguments: K::ARGUMENTS });
        Ok(())
    }

    /// How kind `code`'s rows become its value, when it was registered by its type.
    pub fn typed(&self, code: KindCode) -> Option<Typed> {
        self.typed.get(&code).copied()
    }

    /// Registers a descriptor directly; `register` is the typed path.
    pub fn register_table_set(&mut self, set: TableSet) -> Result<(), RegistryError> {
        set.validate()?;
        if let Some(existing) = self.kinds.get(&set.code) {
            return Err(RegistryError::DuplicateCode { code: set.code, existing: existing.kind.clone(), kind: set.kind });
        }
        if self.retired.contains(&set.code) {
            return Err(RegistryError::RetiredCode { code: set.code, kind: set.kind });
        }
        if self.kinds.values().any(|existing| existing.kind == set.kind) {
            return Err(RegistryError::DuplicateName { kind: set.kind });
        }
        for existing in self.kinds.values() {
            if let Some(name) = set.object_names().find(|name| existing.object_names().any(|other| other == *name)) {
                return Err(RegistryError::DuplicateObject { name, kind: set.kind.clone(), existing: existing.kind.clone() });
            }
        }
        self.kinds.insert(set.code, set);
        Ok(())
    }

    /// Declares kind `code`, which this build no longer has, retired: its records and deleted
    /// records are dropped as they are read, from a snapshot, an entry or another home's copy,
    /// rather than kept for a later build as an unknown kind's are. Its code is never used again.
    pub fn retire_kind(&mut self, code: KindCode) -> Result<(), RegistryError> {
        if let Some(existing) = self.kinds.get(&code) {
            return Err(RegistryError::RetiredCode { code, kind: existing.kind.clone() });
        }
        self.retired.insert(code);
        Ok(())
    }

    /// The kinds retired ([`KindRegistry::retire_kind`]).
    pub fn retired(&self) -> &BTreeSet<KindCode> {
        &self.retired
    }

    /// Declares `columns` of `table`, a table of kind `code`, retired (ADR 0047 N→N+1): a store
    /// the previous generation wrote still holds them, and opening rebuilds the table without them.
    /// Call it with a note of the roll after which it can go.
    pub fn retire_columns(&mut self, code: KindCode, table: &str, columns: &[&str]) {
        let table = self.kinds.get_mut(&code).and_then(|set| set.tables.iter_mut().find(|candidate| candidate.name == table));
        let table = table.unwrap_or_else(|| panic!("retired columns name a table of kind {code:?}"));
        table.retired.extend(columns.iter().map(|column| (*column).to_owned()));
    }

    /// Adds `marks` to `table`, a table of kind `code`: what its columns mean to a surface, for a
    /// kind whose derive declares none.
    pub fn describe(&mut self, code: KindCode, table: &str, marks: &[Described]) {
        let table = self.kinds.get_mut(&code).and_then(|set| set.tables.iter_mut().find(|candidate| candidate.name == table));
        let table = table.unwrap_or_else(|| panic!("described marks name a table of kind {code:?}"));
        table.described.extend_from_slice(marks);
    }

    /// Adds `marks` to the root table of `K`, a kind registered here.
    pub fn describe_kind<K: Kind>(&mut self, marks: &[Described]) {
        let set = self.kinds.get_mut(&K::CODE).unwrap_or_else(|| panic!("described marks name a registered kind {:?}", K::CODE));
        set.tables[0].described.extend_from_slice(marks);
    }

    pub fn get(&self, code: KindCode) -> Option<&TableSet> {
        self.kinds.get(&code)
    }

    /// Registered kinds in code order.
    pub fn iter(&self) -> impl Iterator<Item = &TableSet> {
        self.kinds.values()
    }
}

#[cfg(test)]
mod tests {
    use super::{KindRegistry, RegistryError};
    use crate::{
        descriptor::{ColumnType, TableRole, TableSet},
        layout::Layout,
        value::KindCode,
    };

    fn kind(name: &str, code: &str) -> TableSet {
        let mut layout = Layout::root(name, KindCode::new(code));
        layout.column("body", ColumnType::Text, true);
        layout.finish()
    }

    // Behaviour (#3320): the registry rejects a duplicate kind code and a duplicate kind name, and
    // lookup by code returns the registered descriptor.
    #[test]
    fn registry_rejects_duplicates_and_looks_up_by_code() {
        let mut registry = KindRegistry::new();
        registry.register_table_set(kind("Message", "k1")).expect("first kind");
        assert_eq!(registry.get(KindCode::new("k1")).map(|set| set.kind.as_str()), Some("Message"));
        assert_eq!(registry.get(KindCode::new("k2")), None);
        assert!(matches!(
            registry.register_table_set(kind("Convoy", "k1")),
            Err(RegistryError::DuplicateCode { code, existing, kind }) if code == KindCode::new("k1") && existing == "Message" && kind == "Convoy"
        ));
        assert!(
            matches!(registry.register_table_set(kind("Message", "k2")), Err(RegistryError::DuplicateName { kind }) if kind == "Message")
        );
        assert!(matches!(registry.register_table_set(kind("Objects", "k3")), Err(RegistryError::Descriptor(_))));
        registry.register_table_set(kind("Convoy", "k2")).expect("distinct kind");
        assert_eq!(registry.iter().count(), 2);
    }

    // Behaviour (#5633): a retired kind's code is never registered again, nor a registered one
    // retired.
    #[test]
    fn a_retired_code_is_not_reused() {
        let mut registry = KindRegistry::new();
        registry.retire_kind(KindCode::new("k1")).expect("retired");
        let refused = |code| RegistryError::RetiredCode { code: KindCode::new(code), kind: "Message".into() };
        assert_eq!(registry.register_table_set(kind("Message", "k1")), Err(refused("k1")));
        registry.register_table_set(kind("Message", "k2")).expect("another code");
        assert_eq!(registry.retire_kind(KindCode::new("k2")), Err(refused("k2")));
    }

    #[test]
    fn registry_rejects_table_names_shared_across_kinds() {
        let mut registry = KindRegistry::new();
        let mut layout = Layout::root("Message", KindCode::new("k1"));
        layout.table("log", TableRole::Child, |layout| layout.key(|layout| layout.column("pos", ColumnType::Integer, true)));
        registry.register_table_set(layout.finish()).expect("first kind");
        assert!(matches!(
            registry.register_table_set(kind("MessageLog", "k2")),
            Err(RegistryError::DuplicateObject { name, .. }) if name == "message_log"
        ));
    }
}
