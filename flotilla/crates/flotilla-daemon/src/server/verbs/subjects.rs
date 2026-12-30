//! Subjects stored as records (#4267 ruling 3, #4355): the table serving a kind is the one the
//! kind's owning crate registered, and a subject is held where the record its address names is
//! homed: here, with that table's row of it, or at another home. The record is read in the
//! engine's store or, for a kind not yet moved, the resource store.
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_schema::Table;
use flotilla_verbs::Kind;
use rigging_alloc::held::Built;

use super::catalog::Subjects;
use crate::server::tables::{Catalog, Held, Shape, TableSource};

/// Subject rows read from the stores behind `catalog`.
pub(crate) struct StoredSubjects {
    catalog: Catalog,
    tables: Built<BTreeMap<Kind<'static>, Arc<Shape>>>,
}

impl StoredSubjects {
    /// Describes each registered subject table once, from what its owner declared, and names
    /// each one the stores behind `catalog` cannot describe, which then serves no subject.
    pub(crate) fn new(catalog: Catalog) -> (Self, Vec<String>) {
        let mut failures = Vec::new();
        let describe = || {
            let mut tables = BTreeMap::new();
            for subject in catalog.subjects.iter() {
                match TableSource::describe_subject(subject, &catalog) {
                    Ok(table) => {
                        tables.insert(subject.kind, table);
                    }
                    Err(failure) => failures.push(format!("`{}` ({} subjects): {}", subject.table, subject.kind, failure.message)),
                }
            }
            tables
        };
        let tables = Built::new("subject tables", BTreeMap::len, describe);
        (Self { catalog, tables }, failures)
    }
}

#[async_trait]
impl Subjects for StoredSubjects {
    fn table(&self, kind: Kind<'static>) -> Option<Table> {
        self.tables.get(&kind).map(|shape| shape.table.clone())
    }

    async fn held(&self, namespace: &str, address: &Address) -> Result<Held, String> {
        let Some(table) = self.tables.get(&address.kind().token()) else {
            return Err(format!("no table serves `{}` subjects", address.kind()));
        };
        self.catalog.subject_held(table, namespace, address).await
    }
}
