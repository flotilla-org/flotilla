//! Subjects stored as records (#4267 ruling 3, #4355): the table serving a kind is the one the
//! kind's owning crate registered, and a subject's row is that table's row of the record the
//! subject's address names, in the engine's store or, for a kind not yet moved, the resource store.
use std::collections::BTreeMap;

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_protocol::table::Row;
use flotilla_schema::Table;

use super::catalog::Subjects;
use crate::server::tables::{Catalog, TableSource};

/// Subject rows read from the stores behind `catalog`.
pub(crate) struct StoredSubjects {
    catalog: Catalog,
    tables: BTreeMap<Kind, Table>,
}

impl StoredSubjects {
    /// Describes each registered subject table once, from what its owner declared, and names
    /// each one the stores behind `catalog` cannot describe, which then serves no subject.
    pub(crate) fn new(catalog: Catalog) -> (Self, Vec<String>) {
        let mut tables = BTreeMap::new();
        let mut failures = Vec::new();
        for subject in catalog.subjects.iter() {
            match TableSource::describe_subject(subject, &catalog) {
                Ok(table) => {
                    tables.insert(subject.kind, table);
                }
                Err(failure) => failures.push(format!("`{}` ({} subjects): {}", subject.table, subject.kind, failure.message)),
            }
        }
        (Self { catalog, tables }, failures)
    }
}

#[async_trait]
impl Subjects for StoredSubjects {
    fn table(&self, kind: Kind) -> Option<Table> {
        self.tables.get(&kind).cloned()
    }

    async fn row(&self, namespace: &str, address: &Address) -> Result<Option<Row>, String> {
        let Some(table) = self.tables.get(&address.kind()) else { return Err(format!("no table serves `{}` subjects", address.kind())) };
        self.catalog.subject_row(table, namespace, address).await
    }
}
