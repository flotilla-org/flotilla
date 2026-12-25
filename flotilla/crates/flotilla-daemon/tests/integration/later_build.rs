//! A stopped daemon's store as a later build there would have left it.

use std::path::{Path, PathBuf};

use flotilla_engine_store::store::FILE;
use flotilla_schema::KindRegistry;
pub(crate) use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};

/// The engine's store file under `dir`.
pub(crate) fn store_file(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path()).find_map(|path| match path.is_dir() {
        true => store_file(&path),
        false => (path.file_name()? == FILE).then_some(path),
    })
}

fn registry() -> KindRegistry {
    flotilla_provisioning::stored::decided_registry().expect("kinds")
}

/// The store of the stopped daemon under `dir`, for a later build to write.
pub(crate) fn later_build(dir: &Path) -> LaterBuild {
    LaterBuild::over(&store_file(dir).expect("the engine's store"), registry())
}

/// The store under `dir` to read alone, its daemon running or not.
pub(crate) fn stored(dir: &Path) -> LaterBuild {
    LaterBuild::reading(&store_file(dir).expect("the engine's store"), registry())
}
