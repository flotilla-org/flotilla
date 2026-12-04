//! SQLite table source. All store operations run on blocking workers.
use super::{Query, Row, Table};
use flotilla_schema::{ColumnType, Described, Value as Cell};
use flotilla_schema_sqlite::stream::Service;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

use flotilla_schema::reads::{caller, within};

/// The caller the table routes' store holds count for.
const TABLE_ROUTES: &str = "table routes";
pub(super) async fn blocking<T: Send + 'static>(
    service: &Arc<Service>,
    op: impl FnOnce(&mut flotilla_schema_sqlite::Store) -> Result<T, flotilla_schema_sqlite::StoreError> + Send + 'static,
) -> Result<T, String> {
    let service = Arc::clone(service);
    tokio::task::spawn_blocking(move || within(&caller(TABLE_ROUTES), || service.with_reader(op)))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

pub(super) async fn list(service: &Arc<Service>) -> Result<Vec<Value>, String> {
    blocking(service, |store| {
        Ok(store
            .kinds()
            .iter()
            .map(|set| {
                let names: Vec<_> =
                    set.tables.iter().map(|table| table.name.clone()).chain(std::iter::once(set.log_projection().name)).collect();
                let facets: Vec<_> = set
                    .tables
                    .iter()
                    .filter(|table| table.described.iter().any(|mark| matches!(mark, Described::Facet { .. })))
                    .map(|table| &table.name)
                    .collect();
                // A table the machine declares a subject table, such as a convoy's subject links.
                let subjects: Vec<_> = set.tables.iter().filter(|table| table.subject.is_some()).map(|table| &table.name).collect();
                let mut kind = json!({"kind":set.kind,"root":set.tables[0].name,"tables":names});
                if !facets.is_empty() {
                    kind["facets"] = json!(facets);
                }
                if !subjects.is_empty() {
                    kind["subjects"] = json!(subjects);
                }
                kind
            })
            .collect())
    })
    .await
}

pub(super) fn home(namespace: &str, local: &str) -> String {
    if namespace == "default" {
        local.into()
    } else {
        namespace.into()
    }
}

pub(super) async fn read(service: &Arc<Service>, name: &str, query: &Query) -> Result<(u64, Table, Vec<Row>), String> {
    let (service, name, query) = (Arc::clone(service), name.to_owned(), query.clone());
    tokio::task::spawn_blocking(move || within(&caller(TABLE_ROUTES), || read_sync(&service, &name, &query)))
        .await
        .map_err(|error| error.to_string())?
}

fn read_sync(service: &Service, name: &str, query: &Query) -> Result<(u64, Table, Vec<Row>), String> {
    service
        .with_reader(|store| {
            // The filter checked against the served description, which is the store's own readable one.
            let result = store.table_read(name, query.filter.as_ref(), query.retired, query.limit + 1)?;
            let columns: BTreeMap<_, _> =
                result.descriptor.key.iter().chain(&result.descriptor.columns).map(|column| (column.name.as_str(), &column.ty)).collect();
            let rows = result
                .rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|(name, value)| {
                            let value = match value {
                                Cell::Null => Value::Null,
                                Cell::Int(value) => match columns[name.as_str()] {
                                    ColumnType::Bool => json!(value != 0),
                                    ColumnType::Timestamp => {
                                        json!(flotilla_schema::Timestamp(value).to_datetime().map(|time| time.to_rfc3339()))
                                    }
                                    _ => json!(value),
                                },
                                Cell::Text(value) | Cell::Str(value) => json!(value),
                                Cell::Blob(bytes) => match columns[name.as_str()] {
                                    ColumnType::Cbor | ColumnType::Frozen => crate::cbor_json::cbor_to_json(&bytes, &Default::default())
                                        .map_err(|error| flotilla_schema_sqlite::StoreError::Stream(error.to_string()))?,
                                    _ => {
                                        use base64::Engine;
                                        json!(base64::engine::general_purpose::STANDARD.encode(bytes))
                                    }
                                },
                                _ => return Err(flotilla_schema_sqlite::StoreError::Stream("unresolved local value".into())),
                            };
                            Ok((name, value))
                        })
                        .collect::<Result<Row, _>>()
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((result.sequence, result.descriptor, rows))
        })
        .map_err(|error| error.to_string())
}
