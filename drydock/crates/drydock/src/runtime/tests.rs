use super::module::prepare_for_platform;
use super::*;
use crate::api::ConfigUpdate;
use drydock_host::reference;

mod lifecycle {
    use super::*;
    // Glue: once shutdown starts, the configuration path must refuse even an
    // empty document rather than creating a new generation of observers.
    #[tokio::test]
    async fn configuration_after_shutdown_is_unavailable() {
        let host = Runtime::new(reference::registry());
        host.shutdown(async {}).await;
        let result = host.configure(ConfigUpdate::Replace(Configuration::default())).await;
        assert!(matches!(result, Err(ProtocolError::Unavailable { .. })));
    }
    // A vendor factory that never returns must not hold shutdown behind its transaction.
    #[tokio::test]
    async fn shutdown_cancels_hung_configuration() {
        struct HangingModule(Arc<tokio::sync::Notify>);
        #[async_trait::async_trait]
        impl module::Module for HangingModule {
            fn version(&self) -> &str {
                "test"
            }
            async fn configure(&self, _: &str, _: &ProviderConfiguration, _: Arc<dyn module::HttpClient>) -> Result<Arc<dyn Provider>> {
                self.0.notify_one();
                std::future::pending().await
            }
        }
        let entered = Arc::new(tokio::sync::Notify::new());
        let host = Runtime::new(Registry::from([("hanging".into(), Arc::new(HangingModule(entered.clone())) as Arc<dyn module::Module>)]));
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"hanging", "settings":{}}}
        }))
        .unwrap();
        let configuring = tokio::spawn({
            let host = host.clone();
            async move { host.configure(ConfigUpdate::Replace(request)).await }
        });
        entered.notified().await;
        tokio::time::timeout(std::time::Duration::from_secs(1), host.shutdown(async {}))
            .await
            .expect("shutdown must cancel a hung factory");
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), configuring)
            .await
            .expect("configuration must observe shutdown")
            .unwrap();
        assert!(matches!(result, Err(ProtocolError::Unavailable { .. })));
        assert!(host.config.read().await.providers.is_empty());
    }

    // Several uncooperative observers share one grace period, independent of count.
    #[tokio::test(start_paused = true)]
    async fn shutdown_observers_share_grace_period() {
        for count in [0, 1, 4] {
            let host = Runtime::new(reference::registry());
            for _ in 0..count {
                host.tasks.lock().unwrap().push(tokio::spawn(std::future::pending()));
            }
            let start = tokio::time::Instant::now();
            host.shutdown(async {}).await;
            assert!(start.elapsed() <= std::time::Duration::from_secs(5), "observers must share one deadline");
        }
    }
    // Abort cannot force a task out of a blocking vendor poll. Shutdown returns
    // after grace even while that observer still occupies its executor thread.
    #[tokio::test(start_paused = true)]
    async fn shutdown_does_not_await_aborted_non_yielding_observer() {
        let (handle_tx, handle_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        // Isolate the deliberately blocking vendor boundary from the test clock.
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(async {
                let task = tokio::spawn(async move {
                    entered_tx.send(()).unwrap();
                    let _ = release_rx.recv();
                });
                handle_tx.send(task).unwrap();
                let _ = done_rx.await;
            });
        });
        let host = Runtime::new(reference::registry());
        host.tasks.lock().unwrap().push(handle_rx.recv().unwrap());
        entered_rx.recv().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(6), host.shutdown(async {}))
            .await
            .expect("shutdown must not await abort completion");
        drop(release_tx);
        let _ = done_tx.send(());
        worker.join().unwrap();
    }
    // A configure queued at commit when shutdown starts must observe the stop
    // under the write lock and leave neither providers nor observers behind.
    #[tokio::test]
    async fn shutdown_racing_configuration_commit_leaves_no_providers() {
        let host = Runtime::new(reference::registry());
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"reference", "settings":{}}}
        }))
        .unwrap();
        let held = host.config.read().await;
        let configuring = tokio::spawn({
            let host = host.clone();
            async move { host.configure(ConfigUpdate::Replace(request)).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            // Tokio's write-preferring lock refuses new reads once commit queues.
            while host.config.try_read().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("configure must reach commit");
        // Queue a reader after commit but before shutdown's clear, so it can
        // detect even a transient forbidden commit rather than only final state.
        let config = host.config.clone();
        let committed_state = tokio::spawn(async move { config.read().await.providers.is_empty() });
        tokio::task::yield_now().await;
        let shutdown = tokio::spawn(host.shutdown(async {}));
        let mut stopping = host.stopping.subscribe();
        stopping.wait_for(|stopped| *stopped).await.unwrap();
        drop(held);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), configuring).await.unwrap().unwrap();
        assert!(matches!(result, Err(ProtocolError::Unavailable { .. })));
        tokio::time::timeout(std::time::Duration::from_secs(1), shutdown).await.unwrap().unwrap();
        assert!(host.config.read().await.providers.is_empty());
        assert!(host.tasks.lock().unwrap().is_empty());
        assert!(committed_state.await.unwrap(), "a stopping configure must never commit providers");
    }
}

mod operation_tests {
    use super::module::*;
    use super::*;

    // A basic adapter supplies only core operations, without optional method stubs.
    struct Basic(Arc<dyn Provider>, bool);
    #[async_trait::async_trait]
    impl Provider for Basic {
        fn ways_in(&self) -> Vec<WayIn> {
            self.0.ways_in()
        }
        fn capabilities(&self) -> Capabilities {
            let mut c = self.0.capabilities();
            if self.1 {
                return c;
            }
            c.fallback_runner = false;
            c.suspend_resume = false;
            c.export = false;
            c.usage = false;
            c.quota = false;
            c
        }
        async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
            self.0.prepare(r, c).await
        }
        async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> module::ProvisionResult {
            self.0.provision(r, c).await
        }
        async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
            self.0.list(c).await
        }
        async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
            self.0.inspect(id, c).await
        }
        async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
            self.0.destroy(id, c).await
        }
        async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
            self.0.reach(id, c).await
        }
        async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
            self.0.relay(id, c).await
        }
    }

    // Reports a platform other than the one it was asked for.
    struct Lying(Arc<dyn Provider>);
    #[async_trait::async_trait]
    impl Provider for Lying {
        fn ways_in(&self) -> Vec<WayIn> {
            self.0.ways_in()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
            Ok(Prepared { platform: Platform::new("linux", "riscv64"), ..self.0.prepare(r, c).await? })
        }
        async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> module::ProvisionResult {
            self.0.provision(r, c).await
        }
        async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
            self.0.list(c).await
        }
        async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
            self.0.inspect(id, c).await
        }
        async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
            self.0.destroy(id, c).await
        }
        async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
            self.0.reach(id, c).await
        }
        async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
            self.0.relay(id, c).await
        }
    }

    struct BasicModule(bool);
    #[async_trait::async_trait]
    impl Module for BasicModule {
        fn version(&self) -> &str {
            "test"
        }
        async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
            Ok(Arc::new(Basic(reference::ReferenceModule.configure(name, config, http).await?, self.0)))
        }
    }

    /// A vendor whose prepare takes `takes`, of a module that allows it `declares` seconds.
    struct Slow {
        inner: Arc<dyn Provider>,
        takes: std::time::Duration,
        declares: Option<u64>,
    }
    #[async_trait::async_trait]
    impl Provider for Slow {
        fn ways_in(&self) -> Vec<WayIn> {
            self.inner.ways_in()
        }
        fn capabilities(&self) -> Capabilities {
            Basic(self.inner.clone(), false).capabilities()
        }
        fn time_limits(&self) -> Vec<TimeLimit> {
            self.declares.map(|seconds| TimeLimit::new(Operation::Prepare, seconds)).into_iter().collect()
        }
        async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
            tokio::time::sleep(self.takes).await;
            self.inner.prepare(r, c).await
        }
        async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> module::ProvisionResult {
            self.inner.provision(r, c).await
        }
        async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
            self.inner.list(c).await
        }
        async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
            self.inner.inspect(id, c).await
        }
        async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
            self.inner.destroy(id, c).await
        }
        async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
            self.inner.reach(id, c).await
        }
        async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
            self.inner.relay(id, c).await
        }
    }

    // #5666: a prepare may take what its module's settings allow, and the calls around it,
    // even past the limit of a module that declares none; and the declaration tells a client
    // the very deadline the server keeps.
    #[tokio::test(start_paused = true)]
    async fn an_operation_has_the_time_its_module_declares() {
        for (declares, allowed) in [(None, 600), (Some(60), 600), (Some(900), 930), (Some(u64::MAX), u64::MAX)] {
            for overruns in [false, true] {
                if overruns && allowed == u64::MAX {
                    continue;
                }
                let takes = std::time::Duration::from_secs(if overruns { allowed + 1 } else { allowed.min(100_000) - 1 });
                let mut i = instance("list").await;
                let own = Arc::get_mut(&mut i).unwrap();
                own.provider = Arc::new(Slow { inner: own.provider.clone(), takes, declares });
                own.gated = own.provider.capabilities();
                let declared = i.time_limits();
                assert_eq!(time_limit(&declared, Operation::Prepare), Some(std::time::Duration::from_secs(allowed)));
                assert_eq!(time_limit(&declared, Operation::Provision), Some(std::time::Duration::from_secs(600)));
                let request: PrepareRequest = serde_json::from_value(serde_json::json!({
                    "image_digest": "image", "tools_digest": "tools", "size": {"cpus": 1.0, "memory_bytes": 1024}
                }))
                .unwrap();
                let prepared = i.call(Gate::Prepare, None, |p, c| async move { prepare_for_platform(&*p, request, &c).await }).await;
                match overruns {
                    false => assert!(prepared.is_ok(), "{prepared:?}"),
                    true => assert!(
                        matches!(&prepared, Err(ProtocolError::Unavailable { reason, .. }) if reason.contains(&format!("timed out after {allowed}s"))),
                        "{prepared:?}"
                    ),
                }
            }
        }
    }

    // Registration accepts a core-only module and transactionally refuses a
    // module advertising optional capabilities without the corresponding ports.
    #[tokio::test]
    async fn registration_requires_matching_operation_ports() {
        for advertise in [false, true] {
            let host = Runtime::new(Registry::from([("basic".into(), Arc::new(BasicModule(advertise)) as Arc<dyn Module>)]));
            let request = serde_json::from_value(serde_json::json!({
                "providers": {"a": {"module":"basic", "settings":{}}}
            }))
            .unwrap();
            let result = host.configure(ConfigUpdate::Replace(request)).await;
            assert_eq!(result.is_ok(), !advertise);
            assert_eq!(host.config.read().await.providers.is_empty(), advertise);
            if advertise {
                assert!(matches!(result, Err(ProtocolError::Refused { .. })));
            }
            host.shutdown(async {}).await;
        }
    }

    async fn instance(operation: &str) -> Arc<Instance> {
        let host = Runtime::new(reference::registry());
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"reference", "settings":{"rate_limits":[{"operation":operation,"requests":1,"period_seconds":1}]}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(request)).await.unwrap();
        // Exercise admission deterministically without the automatic observation loop.
        for task in host.tasks.recover().drain(..) {
            task.abort();
        }
        host.credential("a", Secret::new("token")).await.unwrap();
        tokio::task::yield_now().await;
        host.instance("a").await.unwrap()
    }

    // A denied single-slot poll reserves the next free slot, even when routes
    // arrive first every window. Routes regain the slot after observation succeeds.
    #[tokio::test(start_paused = true)]
    async fn single_slot_poll_cannot_starve() {
        for scope in ["list", "*"] {
            let i = instance(scope).await;
            for _ in 0..3 {
                assert!(i.reserve("list", false).is_ok());
                assert!(matches!(i.reserve("list", true), Err(ProtocolError::RateLimited { .. })));
                i.auth.recover().rejected = true;
                for poll in [false, true] {
                    let result: Result<()> =
                        i.call_with_budget(Gate::List, poll, None, |_, _| async { panic!("unready calls must not reach provider") }).await;
                    assert!(matches!(result, Err(ProtocolError::Unavailable { .. })));
                }
                i.auth.recover().rejected = false;
                tokio::time::advance(std::time::Duration::from_secs(2)).await;
                assert!(matches!(i.reserve("list", false), Err(ProtocolError::RateLimited { .. })));
                assert!(i.reserve("list", true).is_ok());
                tokio::time::advance(std::time::Duration::from_secs(2)).await;
            }
        }
    }

    // The same host gate refuses absent optional operations without entering a
    // provider. Core-only adapters remain usable through Arc<dyn Provider>.
    #[tokio::test]
    async fn basic_provider_needs_no_optional_stubs() {
        let mut i = instance("list").await;
        let i = Arc::get_mut(&mut i).unwrap();
        i.provider = Arc::new(Basic(i.provider.clone(), false));
        i.gated = i.provider.capabilities();
        assert!(
            i.call(Gate::Prepare, None, |p, c| async move {
                p.prepare(
                    PrepareRequest {
                        platform: Some(Platform::new("linux", "amd64")),
                        route: None,
                        image_pull: None,
                        size: drydock_protocol::Size { cpus: 2.0, memory_bytes: 4 << 30, disk_bytes: Some(10 << 30) },
                        image_digest: "image".into(),
                        tools_digest: "tools".into(),
                    },
                    &c,
                )
                .await
            })
            .await
            .is_ok()
        );
        for gate in [Gate::Exec, Gate::Suspend, Gate::Resume, Gate::Export, Gate::Usage, Gate::Quota] {
            let result: Result<()> = i.call(gate, None, |_, _| async { panic!("unsupported port must never be invoked") }).await;
            assert!(matches!(result, Err(ProtocolError::Refused { .. })));
        }
    }
    // The server defaults and checks the platform and image route for every
    // module, and a module that reports building something else is an internal
    // error, not a success.
    #[tokio::test]
    async fn prepare_resolves_and_checks_the_platform() {
        let i = instance("list").await;
        let request = |platform: Option<Platform>| PrepareRequest {
            platform,
            route: None,
            image_pull: None,
            size: drydock_protocol::Size { cpus: 2.0, memory_bytes: 4 << 30, disk_bytes: Some(10 << 30) },
            image_digest: "image".into(),
            tools_digest: "tools".into(),
        };
        let first = i.provider.capabilities().platforms[0].clone();
        let prepared = i.call(Gate::Prepare, None, |p, c| async move { prepare_for_platform(&*p, request(None), &c).await }).await.unwrap();
        assert_eq!(prepared.platform, first);
        let undeclared =
            i.call(Gate::Prepare, None, |p, c| async move {
                prepare_for_platform(&*p, request(Some(Platform::new("linux", "s390x"))), &c).await
            })
            .await;
        assert!(matches!(
            undeclared,
            Err(ProtocolError::ImageRefused { refusal: ImageRefusal::UnsupportedPlatform { .. }, reason }) if reason.contains("cannot run linux/s390x; it offers")
        ));
        let undeclared_route = i
            .call(Gate::Prepare, None, |p, c| async move {
                prepare_for_platform(&*p, PrepareRequest { route: Some(ImageRouteKind::RemoteBuild), ..request(None) }, &c).await
            })
            .await;
        assert!(matches!(undeclared_route, Err(ProtocolError::Refused { reason }) if reason.contains("no remote_build image route")));
        let lying = Lying(i.provider.clone());
        let c = Credentials::default();
        let error = prepare_for_platform(&lying, request(None), &c).await.unwrap_err();
        assert!(
            matches!(error, ProtocolError::Internal { ref reason, .. } if reason == &format!("module prepared linux/riscv64 for a {first} request")),
            "{error:?}"
        );
    }
    // One cache path is shared by provision, inspect and resume. Only explicit
    // evidence gets an age stamp.
    #[tokio::test(start_paused = true)]
    async fn measurement_cache_requires_evidence() {
        let owner = instance("list").await;
        let i = &*owner;
        let mut row = Environment {
            resources: None,
            caller: None,
            platform: None,
            id: "e".into(),
            provider: "a".into(),
            label: None,
            state: Observation::Running,
            granted_size: None,
            egress: Enforcement::Enforced,
            egress_measured: true,
            egress_policy: None,
            timestamp: None,
            vendor: None,
            mounts: None,
            image_user: None,
            devices: vec![],
            disk: None,
        };
        let generation = *i.observation_generation.recover();
        cache_observation(i, &row, generation);
        assert!(i.egress_measured_at.recover().contains_key("e"));
        tokio::time::advance(EGRESS_EVIDENCE_MAX_AGE).await;
        row.egress_measured = false;
        let generation = *i.observation_generation.recover();
        cache_observation(i, &row, generation);
        assert!(!i.egress_measured_at.recover().contains_key("e"));
        let mut cheap = row.clone();
        cheap.egress = Enforcement::Advisory;
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Advisory);
        assert!(i.inspected.recover().contains_key("e"));
        row.egress_measured = true;
        let generation = *i.observation_generation.recover();
        cache_observation(i, &row, generation);
        evict_observation(i, "e");
        assert!(i.inspected.recover().is_empty());
        assert!(i.egress_measured_at.recover().is_empty());
        // A response begun before deletion cannot repopulate either cache.
        cache_observation(i, &row, generation);
        assert!(i.inspected.recover().is_empty());
        assert!(i.egress_measured_at.recover().is_empty());
        let generation = *i.observation_generation.recover();
        cache_observation(i, &row, generation);
        assert!(i.inspected.recover().contains_key("e"));
        // A complete empty inventory also forgets out-of-band deletions.
        carry_egress(i, &mut [], generation);
        assert!(i.inspected.recover().is_empty());
        assert!(i.egress_measured_at.recover().is_empty());
    }
    // Identical effective policies preserve evidence beyond the fallback TTL;
    // mutation, removal, and stop invalidate it until a new measurement occurs.
    #[tokio::test(start_paused = true)]
    async fn policy_identity_controls_egress_carry() {
        let owner = instance("list").await;
        let i = &*owner;
        let row = Environment {
            resources: None,
            caller: None,
            platform: None,
            id: "e".into(),
            provider: "a".into(),
            label: None,
            state: Observation::Running,
            granted_size: None,
            egress: Enforcement::Enforced,
            timestamp: None,
            egress_measured: true,
            egress_policy: Some("policy-a".into()),
            vendor: None,
            mounts: None,
            image_user: None,
            devices: vec![],
            disk: None,
        };
        let generation = *i.observation_generation.recover();
        cache_observation(i, &row, generation);
        tokio::time::advance(std::time::Duration::from_secs(3600)).await;
        let mut cheap = row.clone();
        cheap.egress_measured = false;
        cheap.egress = Enforcement::Advisory;
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Enforced);
        cheap.egress_policy = Some("policy-b".into());
        cheap.egress = Enforcement::Advisory;
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Advisory);
        cheap.egress_policy = row.egress_policy.clone();
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Advisory);
        cache_observation(i, &row, generation);
        cheap.state = Observation::Stopped { cause: Some(StopCause::SuspendedByRequest), kept: None };
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        cheap.state = Observation::Running;
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Advisory);
        cache_observation(i, &row, generation);
        cheap.egress_policy = None;
        carry_egress(i, std::slice::from_mut(&mut cheap), generation);
        assert_eq!(cheap.egress, Enforcement::Advisory);
    }
    // Credential delivery wakes a host poll immediately. Advancing a paused
    // clock while unready must not attempt a call or record a spurious error.
    #[tokio::test(start_paused = true)]
    async fn poll_waits_for_credential_without_spurious_failure() {
        let host = Runtime::new(reference::registry());
        let config = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"reference", "settings":{"poll_interval_ms":3600000}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(config)).await.unwrap();
        let instance = host.instance("a").await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(7200)).await;
        tokio::task::yield_now().await;
        assert!(instance.poll_error.recover().is_none());
        assert!(!host.events.log.recover().inventories.contains_key("a"));
        let mut changes = host.events.changed.subscribe();
        host.credential("a", Secret::new("token")).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !host.events.log.recover().inventories.contains_key("a") {
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(instance.poll_error.recover().is_none());
        host.shutdown(async {}).await;
    }

    // Polling at edges (#4862): once the vendor rejects the held credential,
    // delivering the same value again neither clears the rejection nor wakes the
    // observer, so no call reaches the vendor; a different value resumes calls.
    #[tokio::test(start_paused = true)]
    async fn a_rejected_credential_redelivered_unchanged_stays_rejected() {
        let host = Runtime::new(reference::registry());
        let config = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"reference", "settings":{}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(config)).await.unwrap();
        for task in host.tasks.recover().drain(..) {
            task.abort();
        }
        host.credential("a", Secret::new("token")).await.unwrap();
        let instance = host.instance("a").await.unwrap();
        let rejected: Result<()> = instance
            .call_with_budget(Gate::List, true, None, |_, _| async { Err(ProtocolError::CredentialRejected { reason: "rejected".into() }) })
            .await;
        assert!(matches!(rejected, Err(ProtocolError::CredentialRejected { .. })));
        let mut changes = instance.credential_changes.subscribe();
        changes.mark_unchanged();

        for _ in 0..3 {
            host.credential("a", Secret::new("token")).await.unwrap();
            assert!(!changes.has_changed().unwrap(), "an unchanged credential must not wake the observer");
            let result: Result<()> = instance
                .call_with_budget(Gate::List, true, None, |_, _| async { panic!("a rejected credential must not reach the vendor") })
                .await;
            assert!(matches!(result, Err(ProtocolError::CredentialRejected { .. })), "{result:?}");
        }

        host.credential("a", Secret::new("replacement")).await.unwrap();
        assert!(changes.has_changed().unwrap());
        assert!(!instance.auth.recover().rejected);
        let resumed: Result<()> = instance.call_with_budget(Gate::List, true, None, |_, _| async { Ok(()) }).await;
        assert!(resumed.is_ok(), "{resumed:?}");
        host.shutdown(async {}).await;
    }

    #[test]
    fn active_shared_values_do_not_consume_history() {
        let mut secrets = DiagnosticSecrets::default();
        secrets.remember("a", Secret::new("shared"));
        secrets.remember("b", Secret::new("shared"));
        secrets.remember("a", Secret::new("new-a"));
        assert!(secrets.recent.is_empty());
        secrets.remember("b", Secret::new("new-b"));
        assert_eq!(secrets.recent, VecDeque::from([Secret::new("shared")]));
    }

    #[test]
    fn readiness_reasons_mask_without_adding_context() {
        let mut masker = DiagnosticMasker::default();
        masker.remember("readiness-secret");
        for readiness in [
            Readiness::MissingCredential { reason: "missing readiness-secret".into() },
            Readiness::Unknown { reason: "unknown readiness-secret".into() },
        ] {
            let result = mask_readiness(readiness, &masker);
            let wire = serde_json::to_string(&result).unwrap();
            assert!(!wire.contains("readiness-secret"));
            assert!(wire.contains("<REDACTED>"));
            assert!(!wire.contains("operation"));
        }
    }

    #[tokio::test]
    async fn declarations_mask_readiness_reasons_at_wire_boundary() {
        let host = Runtime::new(reference::registry());
        let config = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"reference", "settings":{}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(config)).await.unwrap();
        host.diagnostic_secrets.recover().remember("a", Secret::new("readiness-secret"));
        {
            let config = host.config.read().await;
            let mut auth = config.providers["a"].auth.recover();
            auth.rejected = true;
            auth.rejection_error = Some(ProtocolError::CredentialRejected { reason: "readiness-secret rejected".into() });
        }
        let result = crate::api::ProviderApi::providers(&host).await.unwrap();
        let wire = serde_json::to_string(&result).unwrap();
        assert!(!wire.contains("readiness-secret"));
        assert!(wire.contains("<REDACTED>"));
        host.shutdown(async {}).await;
    }

    #[tokio::test]
    async fn configure_errors_mask_credentials_and_include_context() {
        struct Failing;
        #[async_trait::async_trait]
        impl Module for Failing {
            fn version(&self) -> &str {
                "test"
            }
            async fn configure(&self, _: &str, _: &ProviderConfiguration, _: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
                Err(ProtocolError::Internal { reason: "configure-secret rejected".into(), provider_error: "configure-secret body".into() })
            }
        }
        let host = Runtime::new(Registry::from([("failing".into(), Arc::new(Failing) as Arc<dyn Module>)]));
        host.diagnostic_secrets.recover().remember("other", Secret::new("configure-secret"));
        let config = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module":"failing", "settings":{}}}
        }))
        .unwrap();
        let error = host.configure(ConfigUpdate::Replace(config)).await.err().unwrap();
        let wire = serde_json::to_string(&error).unwrap();
        assert!(!wire.contains("configure-secret"));
        assert!(wire.contains("<REDACTED>"));
        assert!(wire.contains("provider a operation configure:"));
        host.shutdown(async {}).await;
    }

    // Glue: a unique short credential emits a debug registration note without
    // its value; delivering that same credential again emits no duplicate note.
    #[test]
    fn short_credential_note_contains_length_without_value() {
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.recover().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let captured = Arc::new(Mutex::new(Vec::new()));
        let output = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .without_time()
            .with_writer(move || Capture(output.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut secrets = DiagnosticSecrets::default();
            secrets.remember("provider", Secret::new("xyz"));
            secrets.remember("provider", Secret::new("xyz"));
        });
        let text = String::from_utf8(captured.recover().clone()).unwrap();
        assert_eq!(text.matches("short credential registered").count(), 1);
        assert!(text.contains("credential_bytes=3"));
        assert!(!text.contains("xyz"));
    }
    // Credential history is bounded independently of refresh count, while every
    // active provider and the recent replacement window remain masked.
    #[test]
    fn credential_history_is_bounded_and_active_values_remain_masked() {
        for rotations in [0, 1, RECENT_CREDENTIAL_LIMIT, RECENT_CREDENTIAL_LIMIT + 1, 100] {
            let mut secrets = DiagnosticSecrets::default();
            secrets.remember("other", Secret::new("other-active-token"));
            for generation in 0..=rotations {
                secrets.remember("rotating", Secret::new(format!("generation-{generation}-token")));
            }
            assert_eq!(secrets.recent.len(), rotations.min(RECENT_CREDENTIAL_LIMIT));
            assert_eq!(secrets.current.len(), 2);
            let current = format!("generation-{rotations}-token");
            let previous = format!("generation-{}-token", rotations.saturating_sub(1));
            let oldest_recent = format!("generation-{}-token", rotations.saturating_sub(RECENT_CREDENTIAL_LIMIT));
            let error = secrets.masker.context(
                ProtocolError::Internal {
                    reason: "validation".into(),
                    provider_error: format!("other-active-token {current} {previous} {oldest_recent} generation-0-token"),
                },
                "p",
                "list",
            );
            let ProtocolError::Internal { provider_error, .. } = error else { unreachable!() };
            assert!(!provider_error.contains("other-active-token"));
            assert!(!provider_error.contains(&current));
            assert!(!provider_error.contains(&previous));
            assert!(!provider_error.contains(&oldest_recent));
            if rotations > RECENT_CREDENTIAL_LIMIT {
                assert!(provider_error.contains("generation-0-token"));
            }
        }
    }

    // A call masks its own credential even if many refreshes evict that value
    // before its vendor error returns; the retained history still stays bounded.
    #[tokio::test]
    async fn in_flight_error_masks_evicted_call_credential() {
        let instance = instance("list").await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let call = instance.clone();
        let started = entered.clone();
        let waiting = release.clone();
        let pending = tokio::spawn(async move {
            call.call(Gate::List, None, move |_, credentials| async move {
                started.notify_one();
                waiting.notified().await;
                Err::<(), _>(ProtocolError::Internal {
                    reason: "vendor failure".into(),
                    provider_error: credentials.token().unwrap().expose().into(),
                })
            })
            .await
        });
        entered.notified().await;
        for generation in 0..100 {
            instance.diagnostic_secrets.recover().remember("a", Secret::new(format!("new-{generation}")));
        }
        assert!(!instance.diagnostic_secrets.recover().contains(&Secret::new("token")));
        release.notify_one();
        let error = pending.await.unwrap().unwrap_err();
        let ProtocolError::Internal { provider_error, .. } = error else { unreachable!() };
        assert_eq!(provider_error, "<REDACTED>");
        assert!(instance.diagnostic_secrets.recover().recent.len() <= RECENT_CREDENTIAL_LIMIT);
    }
}

mod semantics_layer {
    use super::module::*;
    use super::*;
    use crate::api::ProviderApi;
    use futures::StreamExt;

    // A vendor that declares no guarantees of its own, so drydockd adds them.
    // It lists `rows`, or answers unavailable while `failing`; suspend stops a
    // row, resume runs it, and destroy removes it. Reach, relay, exec, put and
    // export answer unavailable, and so does inspect: an operation that read
    // the vendor's row first would fail before reaching it. Every by-id call
    // but inspect is recorded.
    #[derive(Default)]
    struct Vendor {
        rows: Mutex<Vec<Environment>>,
        failing: std::sync::atomic::AtomicBool,
        refuse_suspend: std::sync::atomic::AtomicBool,
        /// Declares the resume token to be the id, as E2B does.
        token_is_id: bool,
        /// Finds the environment a label names itself, as Docker does by a container's name.
        exclusive_label: bool,
        /// How many destroys answer unavailable, as a vendor that deletes
        /// only a stopped environment does while it stops one.
        stopping: std::sync::atomic::AtomicU32,
        calls: Mutex<Vec<&'static str>>,
    }
    impl Vendor {
        fn call<T>(&self, name: &'static str) -> Result<T> {
            self.calls.recover().push(name);
            Err(ProtocolError::unavailable("vendor stand-in", None))
        }
        fn set(&self, id: &str, state: Observation) {
            self.rows.recover().iter_mut().filter(|e| e.id == id && e.live()).for_each(|e| e.state = state.clone());
        }
    }
    struct Module(Arc<Vendor>);
    struct Configured(Arc<dyn Provider>, Arc<Vendor>);
    #[async_trait::async_trait]
    impl module::Module for Module {
        fn version(&self) -> &str {
            "test"
        }
        async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
            Ok(Arc::new(Configured(reference::ReferenceModule.configure(name, config, http).await?, self.0.clone())))
        }
    }
    #[async_trait::async_trait]
    impl Provider for Configured {
        fn operations(&self) -> Operations<'_> {
            Operations { suspend_resume: Some(self), exec: Some(self), files: Some(self), export: Some(self), ..Default::default() }
        }
        fn ways_in(&self) -> Vec<WayIn> {
            vec![WayIn::Poll { interval_ms: 10 }]
        }
        fn capabilities(&self) -> Capabilities {
            let mut c = self.0.capabilities();
            c.semantics = Semantics { token_is_id: self.1.token_is_id, ..Semantics::default() };
            c.exclusive_label = self.1.exclusive_label;
            c.fallback_runner = true;
            c.suspend_resume = true;
            c.export = true;
            c.usage = false;
            c.quota = false;
            c.destroys_stopped_only = self.1.stopping.load(std::sync::atomic::Ordering::SeqCst) > 0;
            c.destroys_stopped_only = self.1.stopping.load(std::sync::atomic::Ordering::SeqCst) > 0;
            c
        }
        fn time_limits(&self) -> Vec<TimeLimit> {
            vec![TimeLimit::new(Operation::Provision, 700)]
        }
        async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
            self.0.prepare(r, c).await
        }
        // A create answer with no vendor row, so no tags, as E2B's is.
        async fn provision(&self, r: ProvisionRequest, _: &Credentials) -> module::ProvisionResult {
            if let Some(named) = self.1.rows.recover().iter().find(|_| self.1.exclusive_label) {
                return Ok(Provisioned::Existing(named.clone()));
            }
            let made = Environment { label: Some(r.label), vendor: None, ..environment("a", serde_json::json!({"state": "running"})) };
            self.1.rows.recover().push(tagged("a"));
            Ok(Provisioned::Created(made))
        }
        async fn list(&self, _: &Credentials) -> Result<Vec<Environment>> {
            if self.1.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ProtocolError::unavailable("vendor list rate limited", None));
            }
            Ok(self.1.rows.recover().clone())
        }
        async fn inspect(&self, _: &str, _: &Credentials) -> Result<Environment> {
            Err(ProtocolError::unavailable("vendor stand-in", None))
        }
        async fn destroy(&self, id: &str, _: &Credentials) -> Result<()> {
            self.1.calls.recover().push("destroy");
            let stopping = self.1.stopping.load(std::sync::atomic::Ordering::SeqCst);
            if stopping > 0 {
                self.1.stopping.store(stopping - 1, std::sync::atomic::Ordering::SeqCst);
                return Err(ProtocolError::unavailable("the vendor is stopping it", Some(2)));
            }
            self.1.rows.recover().retain(|e| e.id != id);
            Ok(())
        }
        async fn reach(&self, _: &str, _: &Credentials) -> Result<Reach> {
            self.1.call("reach")
        }
        async fn relay(&self, _: &str, _: &Credentials) -> Result<ByteStream> {
            self.1.call("relay")
        }
    }
    #[async_trait::async_trait]
    impl SuspendResume for Configured {
        async fn suspend(&self, id: &str, _: &Credentials) -> Result<ResumeToken> {
            self.1.calls.recover().push("suspend");
            if self.1.refuse_suspend.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(module::refused("vendor refused the suspend"));
            }
            self.1.set(id, Observation::Stopped { cause: None, kept: None });
            Ok(ResumeToken { token: Secret::new(id) })
        }
        async fn resume(&self, id: &str, _: ResumeToken, _: &Credentials) -> Result<()> {
            self.1.calls.recover().push("resume");
            self.1.set(id, Observation::Running);
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl Exec for Configured {
        async fn exec(&self, _: &str, _: ExecRequest, _: &Credentials) -> Result<ByteStream> {
            self.1.call("exec")
        }
    }
    #[async_trait::async_trait]
    impl GuestFiles for Configured {
        async fn put(&self, _: &str, _: GuestFile, _: bytes::Bytes, _: &Credentials) -> Result<()> {
            self.1.call("put")
        }
    }
    #[async_trait::async_trait]
    impl ExportOperation for Configured {
        async fn export(&self, _: &str, _: &Credentials) -> Result<Export> {
            self.1.call("export")
        }
    }

    // drydockd serving instance "a" over `vendor`, configured with `instance`
    // beside its module and holding a credential, once its observer holds
    // what the vendor first lists.
    async fn serve(vendor: &Arc<Vendor>, instance: serde_json::Value) -> Runtime {
        let host = configured(vendor, instance).await;
        host.credential("a", Secret::new("token")).await.unwrap();
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        assert!(matches!(records.next().await, Some(Ok(ObserveRecord::Snapshot { .. }))));
        host
    }
    // drydockd serving instance "a" over `vendor`, holding no credential.
    async fn configured(vendor: &Arc<Vendor>, instance: serde_json::Value) -> Runtime {
        let host = Runtime::new(Registry::from([("vendor".into(), Arc::new(Module(vendor.clone())) as Arc<dyn module::Module>)]));
        let mut a = serde_json::json!({"module": "vendor", "settings": {}});
        a.as_object_mut().unwrap().extend(instance.as_object().unwrap().clone());
        let request = serde_json::from_value(serde_json::json!({"providers": {"a": a}})).unwrap();
        host.configure(ConfigUpdate::Replace(request)).await.unwrap();
        host
    }
    // A provision request of the `vessel` label, prepared through `api`.
    async fn vessel(api: &dyn ProviderApi) -> ProvisionRequest {
        let size = drydock_protocol::Size { cpus: 1.0, memory_bytes: 1 << 30, disk_bytes: None };
        let prepare = PrepareRequest {
            platform: Some(Platform::new("linux", "amd64")),
            route: None,
            image_pull: None,
            size: size.clone(),
            image_digest: "image".into(),
            tools_digest: "tools".into(),
        };
        let prepared = api.prepare("a", &prepare).await.unwrap();
        ProvisionRequest {
            caller: None,
            label: "vessel".into(),
            prepared,
            size,
            egress: EgressRequest::Open,
            ssh_public_key: None,
            mounts: vec![],
            devices: vec![],
            overcommit: None,
        }
    }
    fn environment(owner: &str, state: serde_json::Value) -> Environment {
        serde_json::from_value(serde_json::json!({
            "id": "e", "provider": "a", "state": state, "egress": "enforced",
            "vendor": {"state": "vendor words", "tags": {OWNER_TAG: owner}}
        }))
        .unwrap()
    }
    fn tagged(owner: &str) -> Environment {
        environment(owner, serde_json::json!({"state": "running"}))
    }
    fn calls(vendor: &Vendor) -> Vec<&'static str> {
        std::mem::take(&mut *vendor.calls.recover())
    }
    // Every operation that acts on an environment by id, as a client calls it.
    async fn by_id(host: &Runtime) -> Vec<std::result::Result<(), crate::client::Error>> {
        let token = ResumeToken { token: Secret::new("e") };
        let file = GuestFile { path: "/f".into(), mode: 0o644 };
        let exec = ExecRequest { command: vec!["true".into()], user: None };
        vec![
            ProviderApi::reach(host, "a", "e").await.map(drop),
            ProviderApi::relay(host, "a", "e").await.map(drop),
            ProviderApi::exec(host, "a", "e", &exec).await.map(drop),
            ProviderApi::put_file(host, "a", "e", &file, bytes::Bytes::new()).await,
            ProviderApi::export(host, "a", "e").await.map(drop),
            ProviderApi::suspend(host, "a", "e").await.map(drop),
            ProviderApi::resume(host, "a", "e", &token).await,
            ProviderApi::destroy(host, "a", "e").await,
        ]
    }
    fn refused(result: &std::result::Result<(), crate::client::Error>) -> bool {
        matches!(result, Err(crate::client::Error::Protocol(ProtocolError::Refused { .. })))
    }

    // #5666: what drydockd waits for around the module's own step, an environment to settle or to
    // stop, is in the limit it keeps and declares.
    #[tokio::test]
    async fn a_limit_includes_the_wait_for_an_environment_to_settle() {
        let vendor = Arc::new(Vendor { stopping: 1.into(), ..Default::default() });
        let host = configured(&vendor, serde_json::json!({"semantics": {"wait_seconds": 50}})).await;
        let declared = ProviderApi::provider(&host, "a").await.unwrap().time_limits;
        let limit = |operation| time_limit(&declared, operation).map(|limit| limit.as_secs());
        assert_eq!((limit(Operation::Provision), limit(Operation::Destroy), limit(Operation::Prepare)), (Some(780), Some(80), Some(600)));
    }

    // On a shared account, every by-id operation on an environment the
    // observer does not hold as this instance's is refused without reaching
    // the vendor: here one the vendor lists under another instance's tag.
    #[tokio::test]
    async fn by_id_operations_refuse_what_the_observer_does_not_hold() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("other")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({})).await;
        assert!(by_id(&host).await.iter().all(refused));
        assert_eq!(calls(&vendor), Vec::<&str>::new());
    }

    // On a shared account, every by-id operation on an environment the
    // observer holds with this instance's tag reaches the vendor without first
    // reading the vendor's row.
    #[tokio::test]
    async fn by_id_operations_reach_the_vendor_for_a_held_environment() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false, "idempotent": false}})).await;
        assert!(!by_id(&host).await.iter().any(refused));
        assert_eq!(calls(&vendor), ["reach", "relay", "exec", "put", "export", "suspend", "resume", "destroy"]);
    }

    // What this instance provisioned is its own from the provision's answer,
    // before any list shows it and though the answer states no tags.
    #[tokio::test]
    async fn a_provisioned_environment_is_held_before_a_list() {
        let vendor = Arc::new(Vendor::default());
        let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false}, "events": {"poll_seconds": 3600}})).await;
        let request = vessel(&host).await;
        ProviderApi::provision(&host, "a", &request).await.unwrap();
        let exec = ExecRequest { command: vec!["true".into()], user: None };
        assert!(!refused(&ProviderApi::exec(&host, "a", "e", &exec).await.map(drop)));
        assert_eq!(calls(&vendor), ["exec"]);
    }

    // #6145: a client killed while drydockd made its environment leaves one nothing was answered of. The
    // next provision of the label takes it up, before any list shows it; one of another instance stays
    // that one's.
    #[tokio::test]
    async fn an_environment_found_by_its_label_is_held_before_a_list() {
        for owner in ["a", "other"] {
            let vendor = Arc::new(Vendor { exclusive_label: true, ..Default::default() });
            let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false}, "events": {"poll_seconds": 3600}})).await;
            let request = vessel(&host).await;
            vendor.rows.recover().push(tagged(owner));
            assert!(matches!(ProviderApi::provision(&host, "a", &request).await, Ok(Provisioned::Existing(_))));
            let exec = ExecRequest { command: vec!["true".into()], user: None };
            let answer = ProviderApi::exec(&host, "a", "e", &exec).await.map(drop);
            assert_eq!(refused(&answer), owner != "a", "{owner}: {answer:?}");
        }
    }

    // An idempotent resume of an environment the observer holds running
    // answers without a vendor call.
    #[tokio::test]
    async fn idempotent_resume_of_a_held_running_environment_calls_nothing() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({})).await;
        ProviderApi::resume(&host, "a", "e", &ResumeToken { token: Secret::new("e") }).await.unwrap();
        assert_eq!(calls(&vendor), Vec::<&str>::new());
    }

    // An idempotent suspend of a stopped environment still asks the vendor
    // when the module's resume token is not the id: only the vendor can give
    // the token resume needs.
    #[tokio::test]
    async fn idempotent_suspend_asks_vendor_for_a_token_that_is_not_the_id() {
        let stopped = environment("a", serde_json::json!({"state": "stopped", "cause": "suspended_by_request"}));
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![stopped]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false}})).await;
        ProviderApi::suspend(&host, "a", "e").await.unwrap();
        assert_eq!(calls(&vendor), ["suspend"]);
    }

    // An idempotent suspend of an environment the observer holds stopped,
    // from a module whose token is the id, answers without a vendor call when
    // the stop kept memory; when it kept the disk only, which is less than a
    // suspend keeps, the vendor is asked.
    #[tokio::test]
    async fn idempotent_suspend_asks_vendor_when_the_stop_kept_only_the_disk() {
        for (kept, asked) in [("memory", vec![]), ("disk", vec!["suspend"])] {
            let stopped = environment("a", serde_json::json!({"state": "stopped", "kept": kept}));
            let vendor = Arc::new(Vendor { rows: Mutex::new(vec![stopped]), token_is_id: true, ..Default::default() });
            let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false}})).await;
            ProviderApi::suspend(&host, "a", "e").await.unwrap();
            assert_eq!(calls(&vendor), asked, "{kept}");
        }
    }

    // A settling wait whose observer polls keep failing answers unavailable
    // at its deadline, naming the poll's error.
    #[tokio::test]
    async fn settle_timeout_names_the_failing_poll() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"wait_seconds": 1}})).await;
        vendor.failing.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = ProviderApi::suspend(&host, "a", "e").await;
        let Err(crate::client::Error::Protocol(ProtocolError::Unavailable { reason, .. })) = result else { panic!("{result:?}") };
        assert!(reason.contains("the last poll failed") && reason.contains("vendor list rate limited"), "{reason}");
    }

    // A settling wait ends at once, refused, when the observer sees the
    // environment gone, rather than waiting out its deadline.
    #[tokio::test]
    async fn settle_ends_early_on_gone() {
        let gone = environment("a", serde_json::json!({"state": "gone", "cause": {"kind": "destroyed_at_provider"}}));
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![gone]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"wait_seconds": 60}})).await;
        let token = ResumeToken { token: Secret::new("e") };
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), ProviderApi::resume(&host, "a", "e", &token))
            .await
            .expect("the wait ends before its deadline");
        assert!(refused(&result), "{result:?}");
    }

    // A settling wait answers at once, naming the cause, when the observer
    // cannot see the provider: drydockd holds no credential for it and no
    // vendor events reach it. The request's own credential does not poll.
    #[tokio::test]
    async fn settle_answers_at_once_when_the_observer_cannot_see_the_provider() {
        let vendor = Arc::new(Vendor::default());
        let host = configured(&vendor, serde_json::json!({"semantics": {"wait_seconds": 60}})).await;
        let caller = ProviderApi::with_credential(&host, Secret::new("request"));
        let request = vessel(&*caller).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), caller.provision("a", &request))
            .await
            .expect("the wait answers before its deadline");
        let Err(crate::client::ProvisionError { error: crate::client::Error::Protocol(ProtocolError::Unavailable { reason, .. }), .. }) =
            result
        else {
            panic!("{result:?}")
        };
        assert!(reason.contains("cannot confirm environment e is running") && reason.contains("missing credential"), "{reason}");
    }

    // A stop drydockd asked for is attributed to the request, though the
    // vendor states no cause; a stop after a resume, which it did not ask
    // for, carries none.
    #[tokio::test]
    async fn the_observer_attributes_its_own_suspends() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({})).await;
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        ProviderApi::suspend(&host, "a", "e").await.unwrap();
        ProviderApi::resume(&host, "a", "e", &ResumeToken { token: Secret::new("e") }).await.unwrap();
        vendor.set("e", Observation::Stopped { cause: None, kept: None });
        let mut stops = vec![];
        while stops.len() < 2 {
            let record = tokio::time::timeout(std::time::Duration::from_secs(10), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event: Event { event: EventKind::Stopped { cause, .. }, .. } } = record {
                stops.push(cause);
            }
        }
        assert_eq!(stops, [Some(StopCause::SuspendedByRequest), None]);
    }

    // What a stop kept, as the vendor states it, is in its event.
    #[tokio::test]
    async fn a_stop_event_says_what_the_stop_kept() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({})).await;
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        vendor.set("e", Observation::Stopped { cause: None, kept: Some(Kept::Disk) });
        loop {
            let record = tokio::time::timeout(std::time::Duration::from_secs(10), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event: Event { event: EventKind::Stopped { cause, kept }, .. } } = record {
                assert_eq!((cause, kept), (None, Some(Kept::Disk)));
                break;
            }
        }
    }

    // A suspend the vendor refused is not this instance's: a stop that
    // follows carries only the vendor's cause.
    #[tokio::test]
    async fn a_failed_suspend_is_not_attributed() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), ..Default::default() });
        vendor.refuse_suspend.store(true, std::sync::atomic::Ordering::SeqCst);
        let host = serve(&vendor, serde_json::json!({})).await;
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        assert!(ProviderApi::suspend(&host, "a", "e").await.is_err());
        vendor.set("e", Observation::Stopped { cause: None, kept: None });
        loop {
            let record = tokio::time::timeout(std::time::Duration::from_secs(10), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event: Event { event: EventKind::Stopped { cause, .. }, .. } } = record {
                assert_eq!(cause, None);
                break;
            }
        }
    }

    // An operation drydockd starts settles when the vendor has switched, not
    // at the observer's next list: with lists 30 s apart and a vendor that
    // answers at once and takes a second to stop or start, suspend, pause
    // and resume each answer, and their stop and start are events, within
    // moments of the switch.
    #[tokio::test(start_paused = true)]
    async fn operations_settle_when_the_vendor_switches() {
        let host = Runtime::new(reference::registry());
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module": "reference", "settings": {"switch_ms": 1000, "poll_interval_ms": 30_000, "pause": true}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(request)).await.unwrap();
        host.credential("a", Secret::new("token")).await.unwrap();
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        assert!(matches!(records.next().await, Some(Ok(ObserveRecord::Snapshot { .. }))));
        let request = vessel(&host).await;
        let id = ProviderApi::provision(&host, "a", &request).await.unwrap().into_inner().id;
        let switch = std::time::Duration::from_secs(1);
        let mut next = async |done: fn(&EventKind) -> bool| loop {
            let record = tokio::time::timeout(std::time::Duration::from_secs(1), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event } = record
                && done(&event.event)
            {
                break;
            }
        };
        let started = tokio::time::Instant::now();
        let token = ProviderApi::suspend(&host, "a", &id).await.unwrap();
        let took = started.elapsed();
        assert!(took >= switch && took < 2 * switch, "suspend settled after {took:?}");
        next(|e| matches!(e, EventKind::Stopped { cause: Some(StopCause::SuspendedByRequest), .. })).await;
        let started = tokio::time::Instant::now();
        ProviderApi::resume(&host, "a", &id, &token).await.unwrap();
        let took = started.elapsed();
        assert!(took >= switch && took < 2 * switch, "resume settled after {took:?}");
        next(|e| matches!(e, EventKind::Resumed)).await;
        let started = tokio::time::Instant::now();
        let token = ProviderApi::pause(&host, "a", &id).await.unwrap();
        let took = started.elapsed();
        assert!(took >= switch && took < 2 * switch, "pause settled after {took:?}");
        next(|e| matches!(e, EventKind::Paused { cause: StopCause::PausedByRequest })).await;
        ProviderApi::resume(&host, "a", &id, &token).await.unwrap();
        next(|e| matches!(e, EventKind::Resumed)).await;
    }

    // A destruction drydockd asked for is an event within moments of the
    // vendor's answer, not at the observer's next list 30 s later.
    #[tokio::test(start_paused = true)]
    async fn a_destroy_settles_when_the_vendor_answers() {
        let host = Runtime::new(reference::registry());
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module": "reference", "settings": {"poll_interval_ms": 30_000}}}
        }))
        .unwrap();
        host.configure(ConfigUpdate::Replace(request)).await.unwrap();
        host.credential("a", Secret::new("token")).await.unwrap();
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        assert!(matches!(records.next().await, Some(Ok(ObserveRecord::Snapshot { .. }))));
        let request = vessel(&host).await;
        let id = ProviderApi::provision(&host, "a", &request).await.unwrap().into_inner().id;
        // The provision is watched too: it is listed within moments.
        loop {
            let record = tokio::time::timeout(std::time::Duration::from_secs(2), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event: Event { event: EventKind::Created, .. } } = record {
                break;
            }
        }
        let started = tokio::time::Instant::now();
        ProviderApi::destroy(&host, "a", &id).await.unwrap();
        loop {
            let record = tokio::time::timeout(std::time::Duration::from_secs(2), records.next()).await.unwrap().unwrap().unwrap();
            if let ObserveRecord::Event { event: Event { event: EventKind::Gone { cause }, .. } } = record {
                assert_eq!(cause, Some(GoneCause::DestroyedByRequest));
                break;
            }
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "gone after {:?}", started.elapsed());
    }

    // For a vendor that deletes only a stopped environment, settle destroys
    // again after each pause the vendor's unavailable answer asks for, until
    // it deletes; without settle, the client gets that answer.
    #[tokio::test(start_paused = true)]
    async fn settle_destroys_again_until_the_vendor_has_stopped_it() {
        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), stopping: 2.into(), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"settle": true}})).await;
        let started = tokio::time::Instant::now();
        ProviderApi::destroy(&host, "a", "e").await.unwrap();
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(4));
        assert_eq!(calls(&vendor), ["destroy", "destroy", "destroy"]);

        let vendor = Arc::new(Vendor { rows: Mutex::new(vec![tagged("a")]), stopping: 1.into(), ..Default::default() });
        let host = serve(&vendor, serde_json::json!({"semantics": {"settle": false, "idempotent": false}})).await;
        let answer = ProviderApi::destroy(&host, "a", "e").await;
        assert!(matches!(answer, Err(crate::client::Error::Protocol(ProtocolError::Unavailable { .. }))), "{answer:?}");
        assert_eq!(calls(&vendor), ["destroy"]);
    }

    // An owned account is refused for a module that checks ownership itself.
    #[tokio::test]
    async fn owned_account_refuses_an_owner_scoped_module() {
        let host = Runtime::new(reference::registry());
        let request = serde_json::from_value(serde_json::json!({
            "providers": {"a": {"module": "reference", "settings": {}, "ownership": "owned_account"}}
        }))
        .unwrap();
        let result = host.configure(ConfigUpdate::Replace(request)).await;
        assert!(matches!(result, Err(ProtocolError::Refused { .. })), "{result:?}");
    }
}

mod feed {
    use super::module::*;
    use super::*;
    use crate::api::ProviderApi;
    use futures::StreamExt;
    use tokio::{io::AsyncWriteExt, sync::mpsc};

    // A vendor with a feed: each open hands the test the stream's far end,
    // and opens and lists are recorded in order. A line `{"id", "state"}`
    // says the environment is stopped or running; a line `{"error"}` is the
    // feed's own failure, as a vendor's error line is.
    struct Fed {
        inner: Arc<dyn Provider>,
        heartbeat_ms: Option<u64>,
        port: bool,
        failing_lists: Arc<std::sync::atomic::AtomicU32>,
        calls: mpsc::UnboundedSender<&'static str>,
        streams: mpsc::UnboundedSender<tokio::io::DuplexStream>,
    }
    #[async_trait::async_trait]
    impl Provider for Fed {
        fn operations(&self) -> Operations<'_> {
            Operations { events: Some(self), feed: self.port.then_some(self as &dyn VendorFeed), ..Default::default() }
        }
        fn ways_in(&self) -> Vec<WayIn> {
            vec![WayIn::Feed { heartbeat_ms: self.heartbeat_ms }]
        }
        fn capabilities(&self) -> Capabilities {
            let c = self.inner.capabilities();
            let semantics = Semantics { owner_scoped: false, ..c.semantics.clone() };
            Capabilities {
                fallback_runner: false,
                suspend_resume: false,
                pause: false,
                export: false,
                usage: false,
                quota: false,
                machine_memory: false,
                semantics,
                ..c
            }
        }
        async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
            self.inner.prepare(r, c).await
        }
        async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> module::ProvisionResult {
            self.inner.provision(r, c).await
        }
        async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
            let _ = self.calls.send("list");
            let failing = self
                .failing_lists
                .try_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if failing {
                return Err(ProtocolError::unavailable("list failed", None));
            }
            self.inner.list(c).await
        }
        async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
            self.inner.inspect(id, c).await
        }
        async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
            self.inner.destroy(id, c).await
        }
        async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
            self.inner.reach(id, c).await
        }
        async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
            self.inner.relay(id, c).await
        }
    }
    #[async_trait::async_trait]
    impl VendorFeed for Fed {
        async fn open(&self, _: &Credentials) -> Result<ByteStream> {
            let (near, far) = tokio::io::duplex(1 << 12);
            let _ = self.calls.send("open");
            let _ = self.streams.send(far);
            Ok(Box::new(near))
        }
    }
    #[async_trait::async_trait]
    impl VendorEvents for Fed {
        async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
            if let Some(error) = delivery.body["error"].as_str() {
                return Err(ProtocolError::unavailable(error, None));
            }
            let id = delivery.body["id"].as_str().unwrap().to_owned();
            let word = delivery.body["state"].as_str().unwrap().to_owned();
            let state = if word == "running" { Observation::Running } else { Observation::Stopped { cause: None, kept: None } };
            Ok(vec![VendorObservation {
                id,
                state: Some(state),
                vendor: VendorState { state: word, reason: None, tags: None },
                timestamp: None,
            }])
        }
    }
    struct FedModule {
        heartbeat_ms: Option<u64>,
        port: bool,
        failing_lists: Arc<std::sync::atomic::AtomicU32>,
        calls: mpsc::UnboundedSender<&'static str>,
        streams: mpsc::UnboundedSender<tokio::io::DuplexStream>,
    }
    #[async_trait::async_trait]
    impl module::Module for FedModule {
        fn version(&self) -> &str {
            "test"
        }
        async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
            Ok(Arc::new(Fed {
                inner: reference::ReferenceModule.configure(name, config, http).await?,
                heartbeat_ms: self.heartbeat_ms,
                port: self.port,
                failing_lists: self.failing_lists.clone(),
                calls: self.calls.clone(),
                streams: self.streams.clone(),
            }))
        }
    }
    struct Harness {
        host: Runtime,
        calls: mpsc::UnboundedReceiver<&'static str>,
        streams: mpsc::UnboundedReceiver<tokio::io::DuplexStream>,
    }
    async fn fed(heartbeat_ms: Option<u64>, port: bool) -> (Runtime, Result<()>, Harness) {
        fed_failing(heartbeat_ms, port, 0).await
    }
    async fn fed_failing(heartbeat_ms: Option<u64>, port: bool, failing_lists: u32) -> (Runtime, Result<()>, Harness) {
        let (calls, calls_rx) = mpsc::unbounded_channel();
        let (streams, streams_rx) = mpsc::unbounded_channel();
        let failing_lists = Arc::new(std::sync::atomic::AtomicU32::new(failing_lists));
        let module = FedModule { heartbeat_ms, port, failing_lists, calls, streams };
        let host = Runtime::new(Registry::from([("fed".into(), Arc::new(module) as Arc<dyn module::Module>)]));
        let request = serde_json::json!({"providers": {"a": {"module": "fed", "settings": {}, "ownership": "owned_account"}}});
        let configured = host.configure(ConfigUpdate::Replace(serde_json::from_value(request).unwrap())).await;
        (host.clone(), configured, Harness { host, calls: calls_rx, streams: streams_rx })
    }
    impl Harness {
        async fn next(&mut self) -> &'static str {
            self.calls.recv().await.unwrap()
        }
    }

    // Fly's rule: open the feed, then list, and list again after each
    // reopening. No list comes before the first open, and a stream that ends
    // is opened again and followed by a list.
    #[tokio::test(start_paused = true)]
    async fn the_feed_opens_before_each_list_it_asks_for() {
        let (_, configured, mut h) = fed(None, true).await;
        configured.unwrap();
        h.host.credential("a", Secret::new("token")).await.unwrap();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        drop(h.streams.recv().await.unwrap());
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
    }

    // A stream silent for three of the vendor's heartbeats is opened again,
    // and listed after.
    #[tokio::test(start_paused = true)]
    async fn a_silent_feed_is_opened_again() {
        let (_, configured, mut h) = fed(Some(1000), true).await;
        configured.unwrap();
        h.host.credential("a", Secret::new("token")).await.unwrap();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        let _silent = h.streams.recv().await.unwrap();
        let start = tokio::time::Instant::now();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        assert!(start.elapsed() >= std::time::Duration::from_secs(3), "{:?}", start.elapsed());
    }

    // Each line is read by the module, a blank one skipped, and what it says
    // arrives as events observed by the feed.
    #[tokio::test(start_paused = true)]
    async fn feed_lines_arrive_as_events() {
        let (host, configured, mut h) = fed(None, true).await;
        configured.unwrap();
        host.credential("a", Secret::new("token")).await.unwrap();
        let mut records = ProviderApi::observe(&host, None).await.unwrap();
        assert!(matches!(records.next().await, Some(Ok(ObserveRecord::Snapshot { .. }))));
        let mut stream = h.streams.recv().await.unwrap();
        stream.write_all(b"{\"id\":\"x\",\"state\":\"running\"}\n").await.unwrap();
        stream.write_all(b"\n{\"id\":\"x\",\"state\":\"stopped\"}\n").await.unwrap();
        let mut kinds = vec![];
        while kinds.len() < 3 {
            if let Some(Ok(ObserveRecord::Event { event })) = records.next().await {
                assert_eq!(event.observed, Some(ObservedBy { way: ObservedWay::Feed, delivery_id: None }));
                kinds.push(event.event);
            }
        }
        assert_eq!(kinds, [EventKind::Created, EventKind::Running { granted_size: None }, EventKind::Stopped { cause: None, kept: None }]);
    }

    // The feed's backoff: a stream that cannot be followed is opened again,
    // and listed after, a second later and then twice as long each time,
    // whatever failed. A list that fails after the open leaves a gap the feed
    // cannot fill; a line the module cannot deliver (a vendor's error line
    // among them) is lost from the stream. A line delivered on a stream that
    // fails within the minute does not reset the pauses; a stream that has
    // stayed open a minute and delivers is working, and starts them again.
    #[tokio::test(start_paused = true)]
    async fn a_feed_that_cannot_be_followed_opens_again_with_growing_pauses() {
        let (_, configured, mut h) = fed_failing(None, true, 2).await;
        configured.unwrap();
        h.host.credential("a", Secret::new("token")).await.unwrap();
        let mut opened = vec![];
        let mut streams = vec![];
        for n in 0..5 {
            assert_eq!(h.next().await, "open");
            opened.push(tokio::time::Instant::now());
            assert_eq!(h.next().await, "list");
            let mut stream = h.streams.recv().await.unwrap();
            // Opens 0 and 1 fail at their lists.
            if n == 2 {
                stream.write_all(b"{\"id\":\"x\",\"state\":\"running\"}\n").await.unwrap();
            }
            if n == 3 {
                tokio::time::sleep(std::time::Duration::from_secs(61)).await;
                stream.write_all(b"{\"id\":\"x\",\"state\":\"running\"}\n").await.unwrap();
            }
            if n >= 2 {
                stream.write_all(b"{\"error\":\"feed failed\"}\n").await.unwrap();
            }
            streams.push(stream);
        }
        let pauses: Vec<_> = opened.windows(2).map(|w| (w[1] - w[0]).as_secs()).collect();
        assert_eq!(pauses, [1, 2, 4, 61 + 1]);
    }

    // A line longer than the feed may send ends the stream: it is opened
    // again, and listed after.
    #[tokio::test(start_paused = true)]
    async fn a_line_too_long_opens_the_feed_again() {
        let (_, configured, mut h) = fed(None, true).await;
        configured.unwrap();
        h.host.credential("a", Secret::new("token")).await.unwrap();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        let mut stream = h.streams.recv().await.unwrap();
        let writer = tokio::spawn(async move {
            let _ = stream.write_all(&vec![b'x'; (1 << 20) + 1]).await;
            stream
        });
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        drop(writer);
    }

    // A new credential opens the feed again at once, and lists only once it
    // is open.
    #[tokio::test(start_paused = true)]
    async fn a_new_credential_opens_the_feed_again_before_it_lists() {
        let (_, configured, mut h) = fed(None, true).await;
        configured.unwrap();
        h.host.credential("a", Secret::new("token")).await.unwrap();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
        let _first = h.streams.recv().await.unwrap();
        h.host.credential("a", Secret::new("rotated")).await.unwrap();
        assert_eq!((h.next().await, h.next().await), ("open", "list"));
    }

    // A feed's heartbeat is longer than zero, or not named.
    #[tokio::test]
    async fn a_feed_heartbeat_of_zero_is_refused() {
        let (_, configured, _h) = fed(Some(0), true).await;
        assert!(matches!(configured, Err(ProtocolError::Refused { .. })));
    }

    // A feed way in needs the feed port.
    #[tokio::test]
    async fn a_feed_needs_its_port() {
        let (host, configured, _h) = fed(None, false).await;
        assert!(matches!(configured, Err(ProtocolError::Refused { .. })));
        assert!(host.config.read().await.providers.is_empty());
    }
}
