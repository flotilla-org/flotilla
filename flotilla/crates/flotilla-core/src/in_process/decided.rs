//! The decided store (ADR 0064, #3108): the engine store every daemon composes with. It holds
//! the engine kinds under their production codes and is opened, once the daemon's identity is
//! resolved, before anything reads a resource.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_engine_store::{store, stream::Service};
use flotilla_provider_runtime::available_space::system_available_space_probe;
use flotilla_provisioning::engine::decided::{open_ports, DecidedPorts};
use flotilla_resources::Clock;

use super::{ComposedEngine, EngineIdentity, EngineOpener};

/// The decided store's file in the daemon's state directory, and the one earlier builds kept it in.
pub use flotilla_engine_store::store::{EARLIER_FILE as EARLIER_ENGINE_STORE, FILE as ENGINE_STORE};

/// The decided store's kinds ([`flotilla_provisioning::stored::decided_registry`]).
pub fn registry() -> Result<flotilla_schema::KindRegistry, flotilla_schema::RegistryError> {
    flotilla_provisioning::stored::decided_registry()
}

/// The machine diagram of each kind in [`registry`], by kind name.
pub fn diagrams() -> Result<BTreeMap<String, String>, flotilla_schema::RegistryError> {
    flotilla_provisioning::stored::decided_diagrams()
}

/// The decided store's opener, for [`super::InProcessDaemon::new_composed`].
pub fn opener(state_dir: impl Into<PathBuf>) -> EngineOpener {
    let state_dir = state_dir.into();
    Box::new(move |identity: EngineIdentity| {
        Box::pin(async move {
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || open(&state_dir, identity)))
                .await
                .map_err(|error| error.to_string())?
        }) as futures::future::BoxFuture<'static, _>
    })
}

/// Opens the decided store at `state_dir`, homed at this daemon's node id, and the ports serving
/// its kinds, so nothing the daemon composes reads them anywhere else.
pub fn open(state_dir: &Path, identity: EngineIdentity) -> Result<ComposedEngine, String> {
    let home = identity.node_id.as_str().to_owned();
    let own_host = identity.host_id.to_string();
    let registry = registry().map_err(|error| format!("decided store registry: {error:?}"))?;
    std::fs::create_dir_all(state_dir).map_err(|error| format!("create state directory {}: {error}", state_dir.display()))?;
    let path = state_dir.join(ENGINE_STORE);
    settle(state_dir, &registry)?;
    let service = Arc::new(
        store::open(&path, &home, registry)
            .map_err(|error| format!("open decided store {}: {error}{}", path.display(), store::remedy(&error)))?,
    );
    serve(service, own_host, identity.clock)
}

/// The opener of a daemon that only loads: the store at `state_dir` as it is, homed at this daemon's
/// node id. Nothing in `state_dir` is created or moved, and the store refuses every write.
pub fn loader(state_dir: impl Into<PathBuf>) -> EngineOpener {
    let state_dir = state_dir.into();
    Box::new(move |identity: EngineIdentity| {
        Box::pin(async move {
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || load(&state_dir, identity)))
                .await
                .map_err(|error| error.to_string())?
        }) as futures::future::BoxFuture<'static, _>
    })
}

fn load(state_dir: &Path, identity: EngineIdentity) -> Result<ComposedEngine, String> {
    let registry = registry().map_err(|error| format!("decided store registry: {error:?}"))?;
    let path = state_dir.join(ENGINE_STORE);
    let service = store::load(&path, identity.node_id.as_str(), registry).map_err(|error| format!("load {}: {error}", path.display()))?;
    serve(Arc::new(service), identity.host_id.to_string(), identity.clock)
}

/// The ports serving the store's kinds.
fn serve(service: Arc<Service>, own_host: String, clock: Arc<dyn Clock>) -> Result<ComposedEngine, String> {
    flotilla_engine_convoys::convoys::declare_carried(&service);
    let DecidedPorts {
        records,
        observations,
        observation_failures,
        change_request_branches,
        owners,
        accounts,
        forges,
        repositories,
        artifacts,
        projects,
        repository_observations,
        credentials,
        manifest_roots,
        standing_roles,
        hosts,
    } = open_ports(&service, &own_host, clock)?;
    Ok(ComposedEngine {
        service,
        records,
        observations,
        observation_failures,
        change_request_branches,
        owners,
        accounts,
        forges,
        repositories,
        artifacts,
        projects,
        repository_observations,
        credentials,
        manifest_roots,
        standing_roles,
        hosts,
    })
}

/// Moves the store an earlier build kept in `state_dir` to the engine's log, on this build's first
/// start here, and says what it did.
fn settle(state_dir: &Path, registry: &flotilla_schema::KindRegistry) -> Result<(), String> {
    let space = system_available_space_probe();
    let available = |path: &Path| space.measure(path).ok_or_else(|| io::Error::other("the free space there cannot be measured"));
    let (log, earlier) = (state_dir.join(ENGINE_STORE), state_dir.join(EARLIER_ENGINE_STORE));
    // The log, where it is all there is to move.
    let subject = if earlier.exists() { &earlier } else { &log };
    let refused = |error: store::MoveError| {
        let remedy = match &error {
            store::MoveError::Store(error) => store::remedy(error),
            _ => "",
        };
        format!("settle the engine store {}: {error}{remedy}", subject.display())
    };
    let Some(moved) = store::settle(state_dir, registry, &available).map_err(refused)? else { return Ok(()) };
    for log in &moved.logs {
        tracing::info!(log = %log.log, position = log.position, records = log.records, deleted = log.deleted, entries = log.entries, "moved a home's log");
    }
    let steps: Vec<String> = moved.steps.iter().map(|(step, took)| format!("{} in {took:.1?}", step.describe())).collect();
    tracing::info!(before = moved.before, after = moved.after, steps = %steps.join(", "), "the engine store moved to its log");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (cut-over B6): a store this build refuses for its shape, its own or the one an
    // earlier build left to be moved, names the file and never suggests deleting it; it says
    // deleting it throws away every write it holds. The file is left as it was.
    #[test]
    fn a_refused_store_is_kept() {
        let old_dictionary = "CREATE TABLE strings (id INTEGER PRIMARY KEY, s TEXT NOT NULL UNIQUE) STRICT;";
        for (name, sql) in [(ENGINE_STORE, "PRAGMA user_version = 999;"), (EARLIER_ENGINE_STORE, old_dictionary)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(name);
            let conn = rusqlite::Connection::open(&path).expect("connection");
            conn.execute_batch(sql).expect("another build's store");
            drop(conn);
            let before = std::fs::read(&path).expect("the file");
            let Err(error) = open(dir.path(), identity("node")) else { panic!("{name} is refused") };
            assert!(error.contains(&path.display().to_string()), "{error}");
            assert!(error.contains("do not delete it"), "{error}");
            assert!(error.contains("throws away every write it holds"), "{error}");
            assert_eq!(std::fs::read(&path).expect("the file"), before, "{name} is left as it was");
        }
    }

    // Behaviour (rigging#117): so does every other engine store this build refuses: a later format
    // marked as an engine log, another program's file, one that is not SQLite's, and a damaged one.
    #[test]
    fn a_store_refused_for_what_it_holds_is_kept() {
        fn sql(path: &Path, sql: &str) {
            rusqlite::Connection::open(path).expect("connection").execute_batch(sql).expect("change the store");
        }
        type Spoil = fn(&Path);
        let cases: [(&str, Spoil, &str); 5] = [
            ("later", |path| sql(path, "PRAGMA user_version = 999;"), "newer than this build's"),
            ("unmarked", |path| sql(path, "PRAGMA application_id = 0; DROP TABLE snapshot_part;"), "something else's"),
            ("another's", |path| sql(path, "PRAGMA application_id = 7;"), "another kind of store"),
            ("not SQLite's", |path| std::fs::write(path, "not a database. ".repeat(512)).expect("write"), "not a SQLite file"),
            (
                "damaged",
                |path| {
                    let mut bytes = std::fs::read(path).expect("the file");
                    bytes[100..].fill(0xff);
                    std::fs::write(path, bytes).expect("write");
                },
                "damaged",
            ),
        ];
        for (name, spoil, reason) in cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(ENGINE_STORE);
            drop(open(dir.path(), identity("node")).expect("a new store"));
            spoil(&path);
            let before = std::fs::read(&path).expect("the file");
            let Err(error) = open(dir.path(), identity("node")) else { panic!("{name} is refused") };
            for says in [path.to_str().expect("a UTF-8 path"), reason, "do not delete it", "throws away every write it holds"] {
                assert!(error.contains(says), "{name}: {says:?} is not in: {error}");
            }
            assert_eq!(std::fs::read(&path).expect("the file"), before, "{name} is left as it was");
        }
    }

    fn identity(node: &str) -> EngineIdentity {
        EngineIdentity {
            node_id: flotilla_protocol::NodeId::new(node),
            host_id: flotilla_protocol::qualified_path::HostId::new(node),
            clock: Arc::new(flotilla_store_testkit::PausedClock::start()),
        }
    }

    // Behaviour (#3108): the decided store declares what a Convoy snapshot carries as it opens, so
    // a home opened afresh, with no convoy path installed over it, snapshots a retired launch with
    // its end entry, and its replica reads how the launch ended.
    #[tokio::test(start_paused = true)]
    async fn a_freshly_opened_home_snapshots_a_retired_launch_with_its_end() {
        use flotilla_engine_convoys::{convoy_records::EngineConvoyRecords, convoys::Retirement};
        use flotilla_resources::{convoy_records::ConvoyRecords, ConvoySpec};
        let (dir_b, dir_a) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
        let launch = {
            let composed = open(dir_b.path(), identity("home-b")).expect("open");
            let surface = flotilla_read_surface::ResourceReads::new();
            surface.serve_in("flotilla");
            let reads = flotilla_provisioning_testkit::EngineFixture::over_service(&composed.service).reads();
            let clock = Arc::new(flotilla_store_testkit::PausedClock::start());
            let home = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&composed.service, "flotilla", &surface, clock, reads);
            let workflow = flotilla_engine_convoys_testkit::single_agent("coder");
            let spec = ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("review".into()).build();
            let launch = home.launch(flotilla_engine_convoys_testkit::convoy("fix-it", spec, workflow)).await;
            home.path().fail(&home.convoy(&launch).launch, "operator", "failed").await.expect("end the launch");
            assert_eq!(home.convoys().retire(&launch, flotilla_schema::Timestamp(9_000_000)), Ok(Retirement::Retired));
            launch
        };

        // Opened afresh, as a restart opens it: nothing is composed over it.
        let home_b = open(dir_b.path(), identity("home-b")).expect("reopen").service;
        let home_a = open(dir_a.path(), identity("home-a")).expect("open").service;
        let mut frames = Vec::new();
        home_b
            .serve(None, flotilla_schema::Timestamp(10_000_000), |frame| {
                frames.push(frame.to_vec());
                Ok(())
            })
            .expect("serve");
        let received = home_a
            .with_store(|store| {
                flotilla_engine_store::stream::Follower::new(store)
                    .receive("home-b", |sink| frames.iter().try_for_each(|frame| sink(frame)))
            })
            .expect("follow");
        assert!(received.snapshot);
        let stalls = flotilla_engine_messages::awaiting::OpenAwaiting::open(&home_a).expect("open records");
        let records = EngineConvoyRecords::new("home-a", Arc::clone(&home_a), Arc::default(), stalls).expect("records");
        let record = records.get(&launch, Some("home-b")).expect("read").expect("the replica");
        assert!(record.retired);
        assert!(record.ended.is_some(), "the replica reads how it ended: {record:?}");
    }
}
