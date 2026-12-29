use super::*;

// Behaviour (#5634): nothing keeps a daemon once it has stopped and its runtime has ended. One that
// something it holds held in turn stayed whole, with its store and the store's writer, until its
// process ended: a test binary kept every daemon its tests had started.
#[test]
fn a_stopped_daemon_and_its_store_are_released() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    let (daemon, store) = runtime.block_on(async {
        let temp = TempDir::new().expect("tempdir");
        fs::write(temp.path().join("daemon.toml"), "machine_id = \"released-test\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(temp.path()));
        let daemon = sqlite_daemon(Vec::new(), Arc::clone(&config)).await;
        let running = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, RuntimeOptions::default())
            .await
            .expect("daemon should start");
        // Its controllers start with its restoration.
        tokio::time::sleep(Duration::from_secs(60)).await;
        let held = (Arc::downgrade(&daemon), Arc::downgrade(&daemon.decided_store()));
        running.shutdown().await;
        held
    });
    drop(runtime);
    assert_eq!(daemon.strong_count(), 0, "something holds the stopped daemon");
    assert_eq!(store.strong_count(), 0, "something holds the stopped daemon's store");
}
