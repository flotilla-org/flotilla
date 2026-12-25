// Keep integration coverage in one executable to avoid linking the crate graph per module.
// Tests share a process: isolate state and keep process-wide mutations in separate targets.
mod bench;
mod checks;
mod created;
mod ddl;
mod derive_codec;
mod derive_indexes;
mod derive_layout;
mod derive_states;
mod domains;
mod edges;
mod engine_crash;
mod engine_durable;
mod engine_log;
mod engine_state;
use flotilla_schema_sqlite_testkit as fixtures;
mod handle;
mod history;
mod homes;
mod interning;
mod later_build;
mod log;
mod moving;
mod ownership;
mod previous_generation;
mod queries;
mod registry;
mod renames;
mod representation;
mod round_trip;
mod states;
mod stream;
mod stream_schema;
mod tables;
#[path = "../../../../tests/support/integration_modules.rs"]
mod test_module_registration;
mod versions;
mod wal;
