//! Every driver's suite, on files and in memory.

use std::path::PathBuf;

use rigging_sqlite::{
    Error, Store,
    file::{File, Options},
};
use rigging_sqlite_testkit::{CASES, Place, STEPS, run};

struct OnFile(PathBuf);

impl Place for OnFile {
    type Db = File;

    fn open(&self, store: &Store) -> Result<File, Error> {
        File::open(&self.0, store, Options::default())
    }

    fn raw(&self, sql: &str) -> Result<(), String> {
        rusqlite::Connection::open(&self.0).and_then(|conn| conn.execute_batch(sql)).map_err(|error| error.to_string())
    }
}

#[test]
fn a_file_passes_every_case() {
    let failed: Vec<String> = CASES
        .iter()
        .filter_map(|case| {
            let directory = tempfile::tempdir().expect("directory");
            let place = OnFile(directory.path().join("store").join("test.sqlite"));
            std::fs::create_dir(directory.path().join("store")).expect("directory");
            (0..STEPS).try_for_each(|step| run(case, step, &place).map_err(|error| format!("{case}, step {step}: {error}"))).err()
        })
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
