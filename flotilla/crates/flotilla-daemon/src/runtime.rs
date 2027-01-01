//! Daemon composition, startup restoration, and resource-controller wiring.

mod access_layer;
mod account_access;
mod agent_exit;
mod agent_links;
pub(crate) mod archive;
mod branch_discovery;
mod capability_images;
mod checkouts;
mod cleat_publications;
mod codex_logins;
mod conversations;
mod convoy_controller;
mod credential_delivery;
mod credentials;
mod crew_launch;
mod daemon_http;
mod decisions;
mod delivered;
mod device_probes;
mod discovery;
mod docker;
mod drydock_publication;
mod environment_waits;
mod environments;
mod fearnought;
mod feeder_activity;
mod feeder_runs;
pub mod front_door_call;
mod front_door_publication;
mod given_turns;
mod health;
mod last_output;
mod launch_asks;
mod left_unseen;
mod local_host;
mod passed_on;
mod people_trust;
mod ports;
mod primitives;
mod provider_path;
mod purser;
mod remotes;
mod restore;
mod role_consumer;
mod seed;
mod session_logs;
pub(crate) mod ssh_host_vessels;
mod ssh_hosts;
mod state;
mod store_waits;
mod suspension;
mod tasks;
mod tender_events;
pub(crate) mod tender_link;
mod terminal;
mod terminal_following;
mod typed_prompt;
mod unadopted;
mod vessel_requests_controller;
use flotilla_resources::launch_name::LaunchName;
use local_host::{LocalHost, LocalHostFollower};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc, time::Duration};
pub(crate) use terminal::{DELIVERY_CONFIRMATION_POLL, DELIVERY_CONFIRMATION_STABLE_FOR};

use flotilla_agent::account_access::{CLAUDE_SUBSCRIPTION, CODEX_LOGIN};
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_credentials::{AgentMaterialRegistry, CredentialStore, HarnessHome};
use flotilla_crew::convoy::ConvoyReconciler;
use flotilla_crew::reconcilers::vessel::{ConvoyVesselWake, VesselPlanning, VesselPlanningReads};
use flotilla_crew::seat_place::PlaceReads;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_engine_messages::inbox_view::InboxView;
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_protocol::CanonicalHostId;
use flotilla_provisioning::engine::{reads::StoreReads, reclaims::withdraw_ended, ProvisioningLifecycles};
use flotilla_provisioning::reconcilers::ForgeDefaultBranchResolver;
use flotilla_provisioning::stored::{definition::FleetDesignationDefinition, project::ProjectDefinition};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    host_direct_environment_name, lifecycle_reads::LifecycleReads, ConditionValue, HostCondition, Repository, Resource, ResourceError,
};
use flotilla_schema::Kind;
use flotilla_store::{
    keyed_table::KeyedTable,
    load_metrics::{attributed, caller, inherit_or, within, Attributed},
};
use tokio::{sync::watch, task::JoinHandle};
use tokio_util::task::AbortOnDropHandle;
use tracing::{debug, error, info, warn};

use self::credential_delivery::CredentialDelivery;
use self::credentials::{RuntimeSessionCapabilities, RuntimeWorkCredentialReconciler};
use self::discovery::{build_local_profile, probe_local_provider_registry};
use self::docker::DockerControllerRuntime;
use self::health::{apply_host_heartbeat_with_credentials, DaemonHealthIdentity, OwnAdapters, RuntimeHealth};
use self::ports::{
    ChainedForgeDefaultBranchResolver, GhForgeDefaultBranchResolver, GitForgeDefaultBranchResolver, RoutingCheckoutRuntime,
    RoutingCloneRuntime, RuntimeOperatorReconciler, StoreReadTokens,
};
use self::seed::{own_kinds, own_unreadable, past_unreadable, register_startup_resources};
use self::state::ControllerRuntimeState;
use self::tasks::{
    run_artifact_gc, run_checkout_archive_gc, spawn_agent_link_attentions, spawn_aggregator_task, spawn_charter_directory_watch_task,
    spawn_charter_head_observer_task, spawn_charter_reconciliation_task, spawn_environment_orphan_sweep_task, spawn_fleet_hosts_task,
    spawn_heartbeat_task_with_credentials, spawn_host_description_projection_task, spawn_local_fulfilment_probe_task,
    spawn_manifest_reconciler_task, spawn_named_controller, spawn_provisioned_environment_reconciliation_task, spawn_sleep_inhibitor_task,
    spawn_ssh_fulfilment_probe_task, spawn_standing_convoys_task, spawn_startup_restoration, spawn_vessel_requests,
    spawn_vessel_resource_samples, CheckoutArchiveRoot, CheckoutArchiveSweep,
};
use self::terminal::TerminalControllerRuntime;
use crate::server::{change_stream::Replication, environment_sockets::EnvironmentSocketService};
use crate::{
    blobs::{FleetStore, TieredBlobStore},
    kind_reads::{cascade_catalog, credential_reads},
    resource_manifest::manifest_root_name,
    startup::{phase, result_phase},
    supervisor::ControllerSupervision,
};
pub(crate) use tasks::manifest_reconciler_enabled;
pub use tasks::spawn_pending_supervisor_turn_task;
#[cfg(test)]
pub(crate) use tasks::wait_for_listening;

#[derive(Debug, Clone, bon::Builder)]
pub struct RuntimeOptions {
    pub namespace: String,
    pub heartbeat_interval: Duration,
    pub controller_resync_interval: Duration,
    pub controller_supervision: ControllerSupervision,
    pub start_controllers: bool,
    /// Socket servers release restoration once their accept loop is ready.
    /// In-process runtimes omit the gate and restore in the background immediately.
    pub startup_ready: Option<watch::Receiver<bool>>,
    pub environment_sockets: Option<EnvironmentSocketService>,
    /// flotillad's hook endpoint: host-direct Claude Code crews deliver their hooks over
    /// HTTP while it has one, and keep command hooks otherwise.
    pub hook_endpoint: Option<crate::server::HookEndpoint>,
    /// The Tender runtime directory of the account flotillad runs as, or why it has none: this
    /// daemon publishes its vessels' Cleat daemons and its HTTP front door there. In-process runtimes publish nothing.
    pub tender_runtime: Option<Result<PathBuf, String>>,
    /// The stores session logs ship to, by location, in place of the `[[blob_stores]]` S3
    /// stores: a harness's in-memory store.
    pub session_log_stores: Option<Vec<(String, Arc<dyn object_store::ObjectStore>)>>,
    /// The store ended resources are archived to, by location, in place of the `[[blob_stores]]`:
    /// a harness's in-memory store.
    pub archive_store: Option<(String, Arc<dyn object_store::ObjectStore>)>,
    /// What `[[notify.ntfy]]` pushes are published through, in place of the host's own HTTP
    /// client: a harness's stand-in for ntfy.
    pub push_http: Option<PushHttp>,
    /// Where following other homes' logs is counted (#3206).
    #[builder(default)]
    pub replication_metrics: Arc<flotilla_store::load_metrics::ReplicationLoadMetrics>,
}

/// The HTTP client `[[notify.ntfy]]` pushes are published through (#4961).
#[derive(Clone)]
pub struct PushHttp(pub Arc<dyn flotilla_provider_runtime::HttpClient>);

impl std::fmt::Debug for PushHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushHttp")
    }
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            namespace: flotilla_core::in_process::DEFAULT_PROVISIONING_NAMESPACE.to_string(),
            heartbeat_interval: Duration::from_secs(30),
            controller_resync_interval: Duration::from_secs(60),
            controller_supervision: ControllerSupervision::default(),
            start_controllers: true,
            startup_ready: None,
            environment_sockets: None,
            hook_endpoint: None,
            tender_runtime: None,
            session_log_stores: None,
            archive_store: None,
            push_http: None,
            replication_metrics: Arc::default(),
        }
    }
}

pub struct DaemonRuntime {
    tasks: Vec<JoinHandle<()>>,
    pub blob_store: Arc<TieredBlobStore>,
    /// Per-kind controller loop load metrics (#3206).
    pub controller_metrics: Arc<flotilla_store::load_metrics::ControllerMetricsRegistry>,
    /// Set by `shutdown` so `Drop` can tell an intended stop from a runtime
    /// that vanished while the daemon was meant to keep working.
    stop_expected: bool,
    /// Asks message delivery to settle its turns before the tasks are aborted; none without
    /// controllers.
    delivery_stop: Option<Arc<primitives::DeliveryStop>>,
    /// What a graceful stop stops after delivery settles: see [`Self::stop_with_runtime`].
    process_components: Vec<Arc<dyn ProcessComponent>>,
}

/// How long a graceful stop waits for message delivery to settle its turns: a typed turn's
/// confirmation runs within its grace.
const DELIVERY_SETTLE_WITHIN: Duration = Duration::from_secs(10);

impl DaemonRuntime {
    pub async fn start(
        daemon: Arc<InProcessDaemon>,
        config: Arc<ConfigStore>,
        daemon_socket_path: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::start_with_options(daemon, config, daemon_socket_path, RuntimeOptions::default()).await
    }

    pub async fn start_with_options(
        daemon: Arc<InProcessDaemon>,
        config: Arc<ConfigStore>,
        daemon_socket_path: Option<PathBuf>,
        options: RuntimeOptions,
    ) -> Result<Self, String> {
        // Boxed: initialisation composes the whole daemon, and its future is too large for a
        // caller's stack (a 2 MiB test thread overflowed polling it in place).
        let initialize = Self::initialize_with_options(daemon, config, daemon_socket_path, options);
        result_phase("initialize_runtime", Box::pin(inherit_or(flotilla_core::in_process::DAEMON_STARTUP, initialize))).await
    }

    async fn initialize_with_options(
        daemon: Arc<InProcessDaemon>,
        config: Arc<ConfigStore>,
        daemon_socket_path: Option<PathBuf>,
        options: RuntimeOptions,
    ) -> Result<Self, String> {
        if let Some(path) = daemon_socket_path.as_ref() {
            phase("set_daemon_socket_path", daemon.set_daemon_socket_path(path.clone())).await;
        }
        let daemon_work: Arc<dyn ProcessComponent> = Arc::new(DaemonWork(Arc::downgrade(&daemon)));
        // Messages reach another home at its front door, through this account's Tender.
        let tender = options.tender_runtime.clone().unwrap_or_else(|| Err("this daemon runs without Tender".to_owned()));
        let daemon_config = config.load_daemon_config()?;
        // A host reaching Tender names its fleet: its front door is published under it, and only
        // its fleet's doors are followed and called (#4980). `flotillad` refuses a start without it.
        let named_fleet = match &tender {
            Ok(_) => Some(daemon_config.fleet()?.to_owned()),
            Err(_) => daemon_config.fleet.clone(),
        };
        if let Some(named) = &named_fleet {
            daemon.set_fleet_name(named.clone())?;
        }
        let fleet = named_fleet.clone().unwrap_or_default();
        daemon.install_owner_calls(Arc::new(front_door_call::FrontDoorCalls::new(
            &daemon,
            Arc::new(front_door_call::TenderDoors::new(&daemon, tender.clone(), fleet.clone())),
        )))?;
        phase("set_provisioning_namespace", daemon.set_provisioning_namespace(options.namespace.clone())).await;
        let aggregator_projection_state = phase("aggregator_projection_state", daemon.aggregator_projection_state()).await;
        // ADR 0064 (#3108): the provisioning lifecycles run on the decided store, beside the
        // Message path the daemon opened over it.
        let (provisioning, lifecycle_followers) = open_provisioning_lifecycles(&daemon).await?;
        daemon.require_lifecycle_reads_installed()?;
        // Installed before this returns, as it is served from then on; a read brings it up to date.
        let inbox = InboxView::new(
            daemon.message_primitives(),
            options.namespace.clone(),
            vec![FleetDesignationDefinition::CODE, ProjectDefinition::CODE],
        );
        daemon.install_keyed_table(Arc::clone(&inbox) as Arc<dyn KeyedTable>);
        // The account draw reads this host's own crews' usage, and with `[admission]
        // usage_query_url` every host's from the metrics server (#5046).
        let usage = crate::account_usage::FleetUsage::new(
            daemon.account_usage(),
            &daemon_config.admission,
            config.base_path().as_path(),
            Arc::new(flotilla_provider_runtime::LazyHttpClient::default()),
        )?;
        daemon.admission().set_usage_readings(Arc::new(usage));
        let fleet_stores = FleetStore::connect_all(&daemon_config)?;
        // Each launch's decision document is kept beside the session logs (#5047). Installed before
        // this returns, since the daemon serves queries from then on, while it restores (#5184).
        let session_log_stores = options.session_log_stores.clone().unwrap_or_else(|| session_logs::stores(&fleet_stores));
        if !session_log_stores.is_empty() {
            daemon.admission().set_decision_documents(Arc::new(decisions::FleetDecisions::new(session_log_stores.clone())));
        }
        let manifests = daemon_config.manifests;
        let relay = daemon_config.relay;
        let ntfy = daemon_config.notify.ntfy;
        let named_for_pushes: Vec<String> = ntfy.iter().filter_map(|topic| topic.person_name().ok().map(str::to_owned)).collect();
        let link_prefix = daemon_config.web.link_prefix;
        let forge_default_branches = crate::dummy_fleet::dummy_forge_default_branches(daemon_config.dummy_fleet.as_ref());
        let blob_store = Arc::new(TieredBlobStore::over(config.state_dir().as_path(), &fleet_stores));
        phase(
            "set_brief_artifact_writer",
            daemon.set_brief_artifact_writer(Arc::new(crate::artifact::SystemBriefArtifactWriter {
                artifacts: daemon.resource_reads().listed(),
                blobs: Arc::clone(&blob_store),
                retention_days: daemon_config.artifact_retention_days.get("brief").copied().unwrap_or(30),
            })),
        )
        .await;
        // A started convoy's report is read from here for its starter's turn and `convoy.wait`.
        daemon
            .set_artifact_bodies(Arc::new(crate::artifact::BlobArtifactBodies {
                blobs: Arc::clone(&blob_store) as Arc<dyn crate::blobs::BlobStore>,
            }))
            .await;

        // Host binary identity is a composition-root fact. Resolve the real
        // companion of this running daemon, never a fleet shell launcher whose
        // bytes would be pushed as if they were the drydock executable.
        #[cfg(target_os = "linux")]
        if let Ok(executable) = std::env::current_exe() {
            if let Some(parent) = executable.parent() {
                let agent = parent.join("drydock-agent");
                if agent.is_file() {
                    if let Some(bag) = daemon.local_environment_bag() {
                        daemon.environment_manager().replace_local_environment_bag(
                            flotilla_discovery_api::EnvironmentBag::new().with(flotilla_discovery_api::EnvironmentAssertion::binary("drydock-agent", agent)).extend(bag.assertions().iter().filter(|assertion| !matches!(assertion, flotilla_discovery_api::EnvironmentAssertion::BinaryAvailable { name, .. } if name == "drydock-agent")).cloned()),
                        )?;
                    }
                }
            }
        }
        let local_facts = daemon.environment_manager().local_facts();
        // This Tender instance's own scope, once Tender has named it.
        let own_scope = watch::Sender::new(None);
        let drydock = daemon_config.drydock.as_ref().map(|drydock| (drydock, own_scope.subscribe()));
        let (local_registry, drydock_conditions) =
            result_phase("probe_local_provider_registry", probe_local_provider_registry(&daemon, &config, drydock)).await?;
        let mut profile = result_phase("build_local_profile", build_local_profile(&daemon, &local_registry)).await?;
        profile.limits = seed::HostLimits { max_vessels: daemon_config.max_vessels, units: daemon_config.units.clone() };
        profile.takes_crews = daemon_config.takes_crews;
        let host_direct_environment_name = host_direct_environment_name(&profile.host_id);
        // Shim `checkout-archive-folder-sweep` (#5094): where older builds archived checkout work.
        let mut archive_roots = vec![CheckoutArchiveRoot {
            env_ref: host_direct_environment_name.clone(),
            path: PathBuf::from(&profile.repo_default_dir).join(".flotilla-archives"),
        }];
        match config.load_observation_roots() {
            Ok(roots) => {
                // Observed roots are checkout paths; worktree archives live beside their parent clones.
                archive_roots.extend(roots.into_iter().filter_map(|root| {
                    root.as_path().parent().map(|parent| CheckoutArchiveRoot {
                        env_ref: host_direct_environment_name.clone(),
                        path: parent.join(".flotilla-archives"),
                    })
                }));
            }
            Err(error) => warn!(%error, "checkout archive sweep could not load observation roots"),
        }
        daemon.set_admission_free_space_path(PathBuf::from(&profile.repo_default_dir));
        let credential_store = Arc::new(CredentialStore::new_with_http(
            credential_reads(&daemon.resource_reads()),
            &options.namespace,
            Arc::clone(&daemon.discovery_runtime().env),
            daemon.local_environment_bag().ok_or_else(|| "local environment bag unavailable".to_string())?,
            daemon.local_command_runner().ok_or_else(|| "local command runner unavailable".to_string())?,
            Arc::clone(&daemon.discovery_runtime().http),
            config.state_dir().as_path().to_path_buf(),
        ));
        rigging_alloc::held::register(&credential_store);
        // `flotilla-work` sources mint on this host's relay install; without `[relay]` they are not held here.
        if let Some(relay) = &relay {
            credential_store.set_flotilla_work(relay.clone());
        }
        daemon.install_github_token_source(Arc::new(StoreReadTokens(Arc::clone(&credential_store))));
        // Cleanup must precede admitting commands that can mint new staging files.
        if let Err(error) = phase("cleanup_stale_github_app_token_files", credential_store.cleanup_stale_github_app_token_files()).await {
            warn!(%error, "failed to clean up stale GitHub App token staging files");
        }
        let declarations = daemon.discovery_runtime().account_declarations();
        let mut agent_material = AgentMaterialRegistry::new(Arc::clone(&daemon.discovery_runtime().env));
        for (harness, access) in declarations.iter() {
            agent_material = match &*access.0 {
                CLAUDE_SUBSCRIPTION => agent_material.with_home(harness, HarnessHome::CLAUDE),
                CODEX_LOGIN => agent_material.with_home(harness, HarnessHome::CODEX),
                _ => agent_material,
            };
        }
        let agent_material = Arc::new(agent_material);
        let health = DaemonHealthIdentity {
            // Each daemon start is a new generation.
            generation: Some(uuid::Uuid::new_v4().to_string()),
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at: flotilla_resources::clock::now(),
        };
        phase(
            "set_local_placement_capabilities",
            daemon.set_local_placement_capabilities(&profile.available_agent_adapters, &profile.available_pools),
        )
        .await;
        daemon.install_local_host_identity(flotilla_core::in_process::local_host::LocalHostIdentity {
            version: health.version.clone(),
            started_at: health.started_at,
            blob_sync: Some(Arc::clone(&blob_store) as Arc<dyn flotilla_core::in_process::local_host::BlobSyncReading>),
        })?;
        let runtime_health = RuntimeHealth::default().with_restart_history_dir(config.state_dir().as_path().to_path_buf());
        runtime_health
            .failures
            .lock()
            .expect("runtime health lock poisoned")
            .extend(drydock_conditions.into_iter().map(|condition| (condition.condition_type.clone(), condition)));
        runtime_health.host_observations.record_provider_advertisements(profile.environment_providers.clone()).await;
        let drydock_scope = daemon_config.drydock.as_ref().filter(|drydock| drydock_publication::leaves_scope_out(drydock)).map(|_| {
            let link = tender_link::TenderLink::new(tender.clone(), runtime_health.clone());
            Arc::new(drydock_publication::OwnScope::new(link, runtime_health.clone(), own_scope, Arc::clone(&local_registry)))
        });
        // The main socket, published through Tender once the controllers start, and withdrawn by a clean stop.
        let front_door = options.tender_runtime.clone().zip(daemon_socket_path.clone()).map(|(runtime, socket)| {
            let tender = tender_link::TenderLink::new(runtime, runtime_health.clone());
            let members = crate::fleet_members::FleetMembers::new(Arc::clone(&daemon));
            Arc::new(front_door_publication::FrontDoorPublisher::new(
                tender,
                socket,
                fleet.clone(),
                daemon.node_id().to_string(),
                members,
                runtime_health.clone(),
            ))
        });
        // Every other home's log is followed through its front door, as this account's Tender binds it.
        let replication = matches!(options.tender_runtime, Some(Ok(_)))
            .then(|| Arc::new(Replication::new(Arc::clone(&daemon), Default::default(), Arc::clone(&options.replication_metrics))));

        result_phase("register_startup_resources", register_startup_resources(&daemon, &options.namespace, &profile)).await?;
        // The dummy fleet brings its own stand-in; any other host's follow what its detectors found:
        // the Docker CLI, and Buildx.
        let image_builder = daemon_config.dummy_fleet.is_none().then(|| owned_builder_settings(config.state_dir().as_path()));
        let host_images = match (&image_builder, daemon.local_environment_bag().zip(daemon.local_command_runner())) {
            (None, _) => Some(flotilla_environment::environment::docker_image::HostImages::dummy()),
            (Some(builder), Some((facts, runner))) => {
                flotilla_environment::environment::docker_image::HostImages::of(&facts, runner, builder.clone())
            }
            (Some(_), None) => None,
        };
        let registered_image_caches = host_images.iter().map(|images| images.instance.clone()).collect::<BTreeSet<_>>();
        let pruned = result_phase("prune_unregistered_image_caches", async {
            flotilla_provisioning::image_inventory::prune_unregistered_caches(
                &*daemon.resource_reads().keyed(),
                &options.namespace,
                &profile.host_id,
                &registered_image_caches,
            )
            .await
        });
        let lifecycles = daemon.lifecycle_reads();
        let own = own_kinds(lifecycles.as_ref());
        past_unreadable(lifecycles.as_ref(), &own, "prune_unregistered_image_caches", pruned.await)?;
        // #3792: SSH hosts run each vessel through its own drydock agent,
        // whose guest forward carries crews to a per-vessel environment socket.
        let ssh_host_vessels = options.environment_sockets.as_ref().map(|sockets| {
            use sha2::Digest;
            let state = config.state_dir().as_path().to_string_lossy().into_owned();
            // Short, like Docker's agent root: attach sockets live below it.
            let local = std::path::Path::new("/tmp").join(&format!("fv-{:x}", sha2::Sha256::digest(state.as_bytes()))[..23]);
            Arc::new(ssh_host_vessels::SshHostVessels::new(Arc::new(ssh_host_vessels::SshVesselAgents::default()), sockets.clone(), local))
        });
        let ssh_hosts = Arc::new(ssh_hosts::SshHosts::default());
        let ssh_keeper = Arc::new(
            ssh_hosts::SshHostKeeper::builder()
                .daemon(Arc::clone(&daemon))
                .config(Arc::clone(&config))
                .namespace(options.namespace.clone())
                .owner_host_id(profile.host_id.clone())
                .credential_store(Arc::clone(&credential_store))
                .maybe_vessels(ssh_host_vessels.clone())
                .hosts(Arc::clone(&ssh_hosts))
                .build(),
        );
        for (environment, _) in daemon.ssh_host_environments() {
            phase("take_up_ssh_host", ssh_keeper.publish(&environment)).await;
        }
        // Before anything is admitted, so a host taken out of hosts.toml is not offered meanwhile.
        if let Err(error) = result_phase("retire_unlisted_ssh_hosts", ssh_keeper.retire_unlisted()).await {
            warn!(%error, "failed to retire the SSH hosts no longer in hosts.toml; tried again shortly");
        }
        let published = result_phase(
            "publish_local_host_heartbeat",
            apply_host_heartbeat_with_credentials(&daemon, &options.namespace, &profile, Some(&credential_store), &health, &runtime_health),
        );
        past_unreadable(lifecycles.as_ref(), &own, "publish_local_host_heartbeat", published.await)?;

        let local_host = LocalHost::published(Arc::clone(&local_registry), profile.clone(), host_images);
        let local_host_reads = local_host.subscribe();
        daemon.install_served_providers(Arc::new(local_host::Served(local_host_reads.clone())));
        daemon.install_adapter_acceptance(Arc::new(
            OwnAdapters::builder()
                .daemon(Arc::downgrade(&daemon))
                .namespace(options.namespace.clone())
                .host(local_host_reads.clone())
                .credential_store(Arc::clone(&credential_store))
                .health(health.clone())
                .runtime_health(runtime_health.clone())
                .build(),
        ))?;
        let mut tasks = lifecycle_followers;
        tasks.push(
            LocalHostFollower::builder()
                .daemon(Arc::clone(&daemon))
                .config(Arc::clone(&config))
                .namespace(options.namespace.clone())
                .credential_store(Arc::clone(&credential_store))
                .runtime_health(runtime_health.clone())
                .host(local_host)
                .maybe_builder(image_builder)
                .facts(local_facts)
                .build()
                .spawn(),
        );
        tasks.extend([
            spawn_local_fulfilment_probe_task(
                Arc::clone(&daemon),
                options.namespace.clone(),
                local_host_reads.clone(),
                Some(Arc::clone(&credential_store)),
                config.state_dir().as_path().join("probe-cwd"),
                runtime_health.host_observations.clone(),
            ),
            tokio::spawn(attributed(caller("blob store sync"), Arc::clone(&blob_store).run_sync())),
            tokio::spawn(attributed(
                caller("artifact uploads"),
                crate::artifact::run_upload_records(
                    daemon.artifact_records(),
                    daemon.resource_reads().keyed(),
                    options.namespace.clone(),
                    Arc::clone(&blob_store),
                ),
            )),
            tokio::spawn(attributed(
                caller("artifact gc"),
                run_artifact_gc(
                    daemon.resource_reads(),
                    options.namespace.clone(),
                    Arc::clone(&blob_store),
                    tasks::BLOB_GRACE,
                    runtime_health.clone(),
                ),
            )),
            tokio::spawn(attributed(
                caller("checkout archive gc"),
                run_checkout_archive_gc(CheckoutArchiveSweep {
                    daemon: Arc::clone(&daemon),
                    catalog_path: config.state_dir().as_path().join("checkout-archive-roots.json"),
                    roots: archive_roots,
                    retention_days: daemon_config.checkout_archive_retention_days,
                }),
            )),
            spawn_heartbeat_task_with_credentials(
                Arc::clone(&daemon),
                options.namespace.clone(),
                local_host_reads.clone(),
                Arc::new(Some(Arc::clone(&credential_store))),
                health.clone(),
                runtime_health.clone(),
                options.heartbeat_interval,
            ),
            spawn_host_description_projection_task(Arc::clone(&daemon)),
            spawn_fleet_hosts_task(Arc::clone(&daemon), aggregator_projection_state.clone(), runtime_health.clone()),
            spawn_sleep_inhibitor_task(
                daemon.resource_reads(),
                daemon.lifecycle_reads(),
                options.namespace.clone(),
                profile.host_id.clone(),
                options.controller_supervision.clone(),
                runtime_health.clone(),
            ),
            spawn_aggregator_task(
                Arc::clone(&daemon),
                options.namespace.clone(),
                aggregator_projection_state,
                options.controller_supervision.clone(),
                runtime_health.clone(),
            ),
        ]);
        let archive_stores = match options.archive_store.clone() {
            Some((location, store)) => vec![Arc::new(FleetStore::at(location, store))],
            None => fleet_stores,
        };
        if let Some((shipper, service)) = archive_shipper(&daemon, archive_stores, &runtime_health) {
            tasks.push(tokio::spawn(attributed(caller("archive shipper"), shipper.run(service))));
        }
        if let Some(relay) = relay {
            tasks.push(crate::event_relay::spawn(Arc::clone(&daemon), relay, config.state_dir().as_path().to_path_buf())?);
        }
        let push_http = options.push_http.clone().map(|PushHttp(http)| http);
        if let Some(pushes) = crate::notify::spawn(
            &daemon,
            options.namespace.clone(),
            ntfy,
            push_http,
            link_prefix,
            config.base_path().as_path(),
            config.state_dir().as_path(),
        )? {
            tasks.push(pushes);
        }
        for ssh in daemon.ssh_environments() {
            tasks.push(spawn_ssh_fulfilment_probe_task(
                Arc::clone(&daemon),
                options.namespace.clone(),
                Arc::clone(ssh),
                Arc::clone(&ssh_hosts),
            ));
            tasks.push(Arc::clone(&ssh_keeper).spawn_heartbeat(Arc::clone(ssh), options.heartbeat_interval));
            tasks.extend(Arc::clone(&ssh_keeper).spawn_vessel_retirement(Arc::clone(ssh)));
        }
        tasks.push(Arc::clone(&ssh_keeper).spawn_unlisted_retirement());
        let desired_manifest_root = manifests
            .as_ref()
            .filter(|declared| manifest_reconciler_enabled(&declared.reconciler_root, &profile.host_id))
            .map(|declared| manifest_root_name(&declared.reconciler_root, &declared.dir, &declared.source));
        let roots = daemon.manifest_roots();
        for root in result_phase("list_manifest_roots", roots.roots(&options.namespace)).await? {
            if root.local
                && root.name.starts_with("manifest-")
                && root.spec.host == profile.host_id
                && desired_manifest_root.as_deref() != Some(root.name.as_str())
            {
                let retired = result_phase("retire_stale_manifest_root", roots.retire(&options.namespace, &root.name)).await;
                let kinds = [flotilla_provisioning::engine::manifest_root::code()];
                past_unreadable(daemon.lifecycle_reads().as_ref(), &kinds, "retire_stale_manifest_root", retired)?;
            }
        }
        tasks.push(spawn_charter_reconciliation_task(Arc::clone(&daemon), options.namespace.clone()));
        tasks.push(spawn_charter_head_observer_task(Arc::clone(&daemon)));
        tasks.push(spawn_charter_directory_watch_task(&daemon));
        tasks.push(tokio::spawn(attributed(caller("inbox table"), inbox.follow())));
        if let Some(manifests) = manifests.clone() {
            if manifest_reconciler_enabled(&manifests.reconciler_root, &profile.host_id) {
                tasks.push(spawn_manifest_reconciler_task(
                    Arc::clone(&daemon),
                    options.namespace.clone(),
                    tasks::ManifestSource {
                        manifests,
                        fleet: named_fleet.clone(),
                        follow_cache: crate::resource_manifest::manifest_follow_cache(config.state_dir().as_path()),
                    },
                    options.controller_supervision.clone(),
                    runtime_health.clone(),
                ));
            } else {
                warn!(
                    source = %manifests.source,
                    declared_root = %manifests.reconciler_root,
                    local_root = %profile.host_id,
                    "manifest source belongs to another root; reconciliation disabled"
                );
            }
        }

        let controller_metrics = Arc::new(flotilla_store::load_metrics::ControllerMetricsRegistry::default());
        let mut controller_state = None;
        let mut delivery_stop = None;
        if options.start_controllers {
            let purser = purser::Purser::new(
                options.tender_runtime.clone().unwrap_or_else(|| Err("this daemon runs without Tender".to_owned())),
                daemon.node_id().to_string(),
            );
            runtime_health.host_observations.set_purser(Arc::clone(&purser));
            let state = Arc::new(
                ControllerRuntimeState::new(
                    Arc::clone(&daemon),
                    Arc::clone(&config),
                    Arc::clone(&local_registry),
                    daemon_socket_path.map(DaemonHostPath::new),
                    profile.host_id.clone(),
                    profile.host_direct_environment_name(),
                )
                .with_environment_sockets(options.environment_sockets.clone())
                .with_ssh_host_vessels(ssh_host_vessels.clone())
                .with_local_host(local_host_reads)
                .with_hook_endpoint(options.hook_endpoint.clone())
                .with_checkout_removal_concurrency(daemon_config.checkout_removal_concurrency)
                .with_namespace(options.namespace.clone())
                .with_ssh_hosts(ssh_hosts)
                .with_credential_store(Arc::clone(&credential_store))
                .with_purser(purser)
                .with_agent_material(agent_material)
                .with_blob_store(Arc::clone(&blob_store))
                .with_forge_default_branches(forge_default_branches)
                .with_controller_metrics(Arc::clone(&controller_metrics))
                .with_runtime_health(runtime_health.clone()),
            );
            if state.ssh_host_vessels.is_some() {
                daemon.set_ssh_host_vessel_access(Arc::new(ssh_host_vessels::VesselSessions { state: Arc::downgrade(&state) }));
            }
            phase(
                "set_operator_reconciler",
                daemon.set_operator_reconciler(Arc::new(RuntimeOperatorReconciler {
                    state: Arc::downgrade(&state),
                    manifests,
                    local_root: profile.host_id.clone(),
                    fleet: named_fleet.clone(),
                })),
            )
            .await;
            phase(
                "set_work_credential_reconciler",
                daemon.set_work_credential_reconciler(Arc::new(RuntimeWorkCredentialReconciler { state: Arc::downgrade(&state) })),
            )
            .await;
            daemon.set_session_capability_source(Arc::new(RuntimeSessionCapabilities { state: Arc::downgrade(&state) })).await;
            daemon.set_vessel_suspension(Arc::new(suspension::RuntimeVesselSuspension { state: Arc::downgrade(&state) })).await;
            delivery_stop = Some(Arc::clone(&state.delivery_stop));
            controller_state = Some(state);
        }

        daemon.begin_environment_adoption();
        tasks.push(spawn_startup_restoration(
            StartupRestoration::builder()
                .daemon(daemon)
                .config(config)
                .local_registry(local_registry)
                .credential_store(credential_store)
                .maybe_state(controller_state)
                .provisioning(provisioning)
                .options(options)
                .session_log_stores(session_log_stores)
                .runtime_health(runtime_health)
                .maybe_front_door(front_door.clone())
                .maybe_drydock_scope(drydock_scope)
                .maybe_replication(replication)
                .named_for_pushes(named_for_pushes)
                .fleet(fleet)
                .build(),
        ));

        let process_components = front_door.into_iter().map(|door| door as Arc<dyn ProcessComponent>).chain([daemon_work]).collect();
        Ok(Self { tasks, blob_store, controller_metrics, stop_expected: false, delivery_stop, process_components })
    }
}

/// Owns deferred recovery and the controllers whose first pass depends on it.
#[derive(bon::Builder)]
struct StartupRestoration {
    daemon: Arc<InProcessDaemon>,
    config: Arc<ConfigStore>,
    local_registry: Arc<ProviderRegistry>,
    credential_store: Arc<CredentialStore>,
    state: Option<Arc<ControllerRuntimeState>>,
    /// The provisioning kinds' engine homes, the single writer of the resources they hold, for
    /// their controllers.
    provisioning: ProvisioningLifecycles,
    options: RuntimeOptions,
    /// The stores session logs ship to: the options' own, else the `[[blob_stores]]`.
    session_log_stores: session_logs::Stores,
    runtime_health: RuntimeHealth,
    /// The main socket's publication through Tender, when the daemon serves one and has Tender.
    front_door: Option<Arc<front_door_publication::FrontDoorPublisher>>,
    /// This Tender instance's own scope, when a drydockd's publication is under it.
    drydock_scope: Option<Arc<drydock_publication::OwnScope>>,
    /// The following of other homes' logs, when the daemon has Tender to find their doors.
    replication: Option<Arc<Replication>>,
    /// This host's fleet, whose front doors alone are followed.
    fleet: String,
    /// The people `[[notify.ntfy]]` names.
    named_for_pushes: Vec<String>,
    /// The credential delivery controller, once its start pass has run.
    #[builder(skip)]
    credential_delivery: std::sync::Mutex<Option<CredentialDelivery>>,
}

impl StartupRestoration {
    async fn sweep_registry_configs(&self) {
        let daemon = &self.daemon;
        let config = &self.config;
        let local_registry = &self.local_registry;
        let credential_store = &self.credential_store;
        if let Some((_, provider)) =
            local_registry.environment_providers.for_legacy_input(flotilla_environment::environment::EnvironmentInput::Docker)
        {
            let reads = daemon.lifecycle_reads();
            let live = phase(
                "list_environments_for_credential_sweep",
                tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.environments()?.live())),
            )
            .await
            .map_err(|error| error.to_string())
            .and_then(|live| live);
            let running = phase("list_docker_backings_for_credential_sweep", provider.list()).await;
            match (live, running) {
                (Ok(live), Ok(running)) => {
                    let live = live.into_iter().map(|environment| environment.name).collect::<BTreeSet<_>>();
                    let running = running.into_iter().map(|handle| handle.id().to_string()).collect::<BTreeSet<_>>();
                    if let Err(error) =
                        phase("sweep_orphaned_registry_configs", credential_store.sweep_orphaned_registry_configs(&live, &running)).await
                    {
                        warn!(%error, "failed to sweep orphaned Docker credential caches");
                    }
                }
                (Err(error), _) => warn!(%error, "could not list environments for Docker credential cache sweep"),
                (_, Err(error)) => warn!(%error, "could not list running Docker backings for credential cache sweep"),
            }
        } else if config.state_dir().as_path().join("credential-runtime").exists() {
            warn!("Docker credential cache sweep deferred because Docker backing liveness is unavailable");
        }
    }

    async fn restore_credentials(&self, state: &Arc<ControllerRuntimeState>) {
        if let Some(mut delivery) = CredentialDelivery::new(Arc::clone(state)) {
            if let Err(error) = phase("reconcile_work_credentials", delivery.start()).await {
                warn!(%error, "failed to reconcile work credentials during startup; each environment is retried at its backoff");
            }
            *self.credential_delivery.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(delivery);
        }
    }

    async fn run(&self) -> Result<(), ResourceError> {
        self.sweep_registry_configs().await;
        let daemon = &self.daemon;
        let options = &self.options;
        let runtime_health = &self.runtime_health;
        let mut controller_tasks = Vec::new();
        // The controllers start without waiting for the running vessels, each of which is taken up
        // once its own agent answers: what needs one not taken up yet waits for it. The host's own
        // crews' credentials come before the controllers that launch crews.
        if let Some(state) = &self.state {
            controller_tasks.push(AbortOnDropHandle::new(spawn_provisioned_environment_reconciliation_task(
                Arc::clone(state),
                options.namespace.clone(),
            )));
            let samples = spawn_vessel_resource_samples(Arc::clone(state), options.controller_resync_interval);
            controller_tasks.push(AbortOnDropHandle::new(samples));
            let attentions = spawn_agent_link_attentions(Arc::clone(state), options.namespace.clone());
            controller_tasks.push(AbortOnDropHandle::new(attentions));
            self.restore_credentials(state).await;
        }
        let observation_daemon = Arc::clone(daemon);
        let observation_namespace = options.namespace.clone();
        controller_tasks.push(AbortOnDropHandle::new(tokio::spawn(attributed(caller("change request demands"), async move {
            observation_daemon.watch_change_request_convoy_demands(&observation_namespace).await;
        }))));
        let Some(state) = self.state.as_ref() else {
            daemon.finish_environment_adoption();
            return futures::future::pending::<Result<(), ResourceError>>().await;
        };
        controller_tasks.push(AbortOnDropHandle::new(spawn_standing_convoys_task(
            Arc::clone(state),
            options.namespace.clone(),
            options.controller_resync_interval,
            runtime_health.clone(),
        )));
        let supervisor_turns = Arc::clone(&state.controller_metrics.for_kind("SupervisorTurns").reads);
        let (supervisor_turn_task, _supervisor_turn_ready) =
            within(&supervisor_turns, || spawn_pending_supervisor_turn_task(Arc::clone(daemon), options.namespace.clone()));
        controller_tasks.push(AbortOnDropHandle::new(supervisor_turn_task));
        if let Some(delivery) = self.credential_delivery.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
            let metrics = state.controller_metrics.for_kind("CredentialDelivery");
            controller_tasks.push(AbortOnDropHandle::new(tokio::spawn(attributed(Arc::clone(&metrics.reads), delivery.run(metrics)))));
        }
        controller_tasks.push(AbortOnDropHandle::new(remotes::spawn_remote_probe_task(Arc::clone(state), remotes::REMOTE_PROBE_INTERVAL)));
        if let Some(runtime) = &options.tender_runtime {
            let publisher = Arc::new(cleat_publications::CleatPublisher::new(
                runtime.clone(),
                state.daemon.node_id().as_str(),
                crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon)),
                runtime_health.clone(),
            ));
            controller_tasks.push(AbortOnDropHandle::new(cleat_publications::spawn_cleat_publisher(Arc::clone(state), publisher)));
        }
        let members = crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon));
        controller_tasks.push(AbortOnDropHandle::new(people_trust::spawn_charter_reading(members)));
        controller_tasks.push(AbortOnDropHandle::new(people_trust::spawn_typed_names(people_trust::TypedNames {
            daemon: Arc::clone(&state.daemon),
            members: crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon)),
            health: runtime_health.clone(),
            configured: self.named_for_pushes.clone(),
        })));
        if let Some(runtime) = &options.tender_runtime {
            let tender = tender_link::TenderLink::new(runtime.clone(), runtime_health.clone());
            let members = crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon));
            let trust = people_trust::PeopleTrust::new(tender, members, Arc::clone(state.daemon.fleet_people()));
            controller_tasks.push(AbortOnDropHandle::new(people_trust::spawn_people_trust(trust)));
        }
        if let (Some(Ok(runtime)), Some(replication)) = (&options.tender_runtime, &self.replication) {
            let doors = state.door_changes.clone();
            controller_tasks.push(AbortOnDropHandle::new(tender_events::spawn_door_changes(
                runtime.clone(),
                self.fleet.clone(),
                crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon)),
                doors,
                Arc::clone(replication),
            )));
        }
        if let Some(drydock_scope) = &self.drydock_scope {
            controller_tasks.push(AbortOnDropHandle::new(drydock_publication::spawn_own_scope(Arc::clone(drydock_scope))));
        }
        if let Some(front_door) = &self.front_door {
            controller_tasks.push(AbortOnDropHandle::new(front_door_publication::spawn_front_door_publisher(Arc::clone(front_door))));
        }
        controller_tasks.extend(
            spawn_controller_loops(
                Arc::clone(state),
                &self.provisioning,
                &options.namespace,
                options.controller_supervision.clone(),
                runtime_health.clone(),
                self.session_log_stores.clone(),
            )
            .into_iter()
            .map(AbortOnDropHandle::new),
        );
        // Once the controllers have set where session logs ship to, which says what a vessel may still hold.
        controller_tasks.push(AbortOnDropHandle::new(spawn_environment_orphan_sweep_task(Arc::clone(state))));
        // The guards abort all owned controllers when shutdown cancels restoration.
        futures::future::pending::<Result<(), ResourceError>>().await
    }
}

impl DaemonRuntime {
    /// Stop the supervisory tasks deliberately. Every routine daemon exit —
    /// SIGTERM, SIGINT, idle timeout, explicit shutdown — should call this, so
    /// that `Drop`'s ERROR path stays reserved for a runtime that disappeared
    /// while the daemon was still meant to be working.
    /// Message delivery settles its turns first, so a turn typed before the stop has its receipt.
    pub async fn shutdown(mut self) {
        if let Some(delivery) = &self.delivery_stop {
            if !delivery.settle(DELIVERY_SETTLE_WITHIN).await {
                warn!(within = ?DELIVERY_SETTLE_WITHIN, "message delivery did not settle its turns before the stop");
            }
        }
        for component in std::mem::take(&mut self.process_components) {
            component.stop().await;
        }
        self.stop_expected = true;
        info!(tasks = self.tasks.len(), "daemon runtime stopping; aborting supervisory tasks");
    }

    /// Stop `component` with this runtime: a graceful [shutdown](Self::shutdown) stops it once
    /// message delivery has settled and before the supervisory tasks abort, so nothing it is
    /// doing waits on a controller that has gone.
    pub fn stop_with_runtime(&mut self, component: Arc<dyn ProcessComponent>) {
        self.process_components.push(component);
    }
}

/// Something that runs inside the daemon's process and ends with it.
#[async_trait::async_trait]
pub trait ProcessComponent: Send + Sync {
    /// End it, returning once what it holds is settled.
    async fn stop(&self);
}

/// The daemon's own work, which a stop ends before the supervisory tasks abort.
struct DaemonWork(std::sync::Weak<InProcessDaemon>);

#[async_trait::async_trait]
impl ProcessComponent for DaemonWork {
    async fn stop(&self) {
        if let Some(daemon) = self.0.upgrade() {
            daemon.stop().await;
        }
    }
}

impl Drop for DaemonRuntime {
    fn drop(&mut self) {
        // Dropping this value aborts every supervisory task — heartbeat, replica
        // refresh, aggregator, controllers. A daemon whose runtime is dropped
        // while its accept loop keeps running looks alive (process up, socket
        // accepting) but serves nothing, and until this log existed it left no
        // trace whatsoever (flotilla#1111). An expected stop goes through
        // `shutdown` and logs at INFO there; reaching here without that flag is
        // the case worth shouting about.
        if self.stop_expected {
            debug!(tasks = self.tasks.len(), "daemon runtime dropped after expected shutdown");
        } else {
            error!(
                tasks = self.tasks.len(),
                "daemon runtime dropped unexpectedly; aborting supervisory tasks — the daemon can no longer do background work"
            );
        }
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// What the Repository controller reads a forge's default branch from: the dummy fleet's forge when
/// configured, then GitHub's API for GitHub, then any forge's Git remote.
fn forge_default_branches(state: &ControllerRuntimeState) -> Arc<dyn ForgeDefaultBranchResolver> {
    let mut resolvers = Vec::from_iter(state.forge_default_branches.clone());
    if let Some(runner) = state.daemon.local_command_runner() {
        resolvers.push(Arc::new(GhForgeDefaultBranchResolver::new(runner).with_readers(Arc::clone(&state.daemon))));
    }
    resolvers.push(Arc::new(GitForgeDefaultBranchResolver::new(Arc::clone(&state.daemon))));
    Arc::new(ChainedForgeDefaultBranchResolver(resolvers))
}

/// Withdraws, once, what a person was told could not be removed and has gone since, whoever found
/// it gone: a controller looks only at what is still here.
async fn withdraw_ended_reclaims(state: Arc<ControllerRuntimeState>) {
    let service = state.daemon.decided_store();
    let reads = StoreReads::new(service.store());
    let attentions = state.daemon.attentions();
    if let Err(error) = withdraw_ended(&*attentions, &state.namespace, &reads, service.home()).await {
        warn!(%error, "what a person was told of a removal could not be looked at; the next start does");
    }
}

fn spawn_controller_loops(
    state: Arc<ControllerRuntimeState>,
    provisioning: &ProvisioningLifecycles,
    namespace: &str,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
    session_log_stores: session_logs::Stores,
) -> Vec<JoinHandle<()>> {
    let forge_default_branch_resolver = Some(forge_default_branches(&state));
    let namespace_string = namespace.to_string();

    let mut controllers = vec![
        spawn_vessel_requests(
            flotilla_admission::reconcilers::vessel_requests::VesselRequests::new(
                std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
                    state.daemon.lifecycle_reads(),
                    Arc::clone(&state.daemon.discovery_runtime().capabilities),
                )),
                state.daemon.lifecycle_reads(),
                CanonicalHostId::resolved(state.local_host_ref.clone()),
            )
            .actuating_for({
                let hosts = Arc::clone(&state.ssh_host);
                Arc::new(move || hosts.refs())
            })
            .with_terms(std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::RecordLeaseTerms::new(
                state.daemon.resource_reads().keyed::<flotilla_resources::FulfilmentKind>(),
                state.daemon.host_records(),
                namespace_string.clone(),
            ))),
            state.daemon.lifecycle_reads(),
            state.daemon.clock_for_scenarios(),
            state.daemon.decided_store(),
            supervision.clone(),
            runtime_health.clone(),
            Arc::clone(&state.ssh_host),
        ),
        ssh_hosts::spawn_retry_as_taken_up(Arc::clone(&state)),
        spawn_repository_controller(&state, forge_default_branch_resolver.clone(), supervision.clone(), runtime_health.clone()),
        spawn_convoy_controller(
            &state,
            state.daemon.resource_reads(),
            namespace_string.clone(),
            supervision.clone(),
            runtime_health.clone(),
        ),
        tokio::spawn(attributed(
            caller("branch discovery"),
            branch_discovery::discover_branches(Arc::clone(&state.daemon), namespace_string.clone()),
        )),
    ];
    controllers.push(tokio::spawn(attributed(caller("ended reclaims"), withdraw_ended_reclaims(Arc::clone(&state)))));
    controllers.extend(spawn_environment_controller(&state, provisioning));
    controllers.extend(spawn_clone_controller(&state, provisioning));
    let checkout = spawn_checkout_controller(&state, provisioning, &mut controllers);
    controllers.extend(checkout);
    state.daemon.install_memory_table(Arc::clone(&state.unadopted) as Arc<dyn flotilla_core::in_process::memory_tables::MemoryTable>);
    // Before the controllers that launch crews, which rebuild their homes from its stores.
    controllers.extend(session_logs::spawn_session_logs(Arc::clone(&state), session_log_stores));
    let terminal = spawn_terminal_controller(&state, provisioning, &runtime_health, &mut controllers);
    let feeders = spawn_feeder_controller(&state, provisioning, &runtime_health, &mut controllers);
    controllers.push(feeder_activity::spawn_feeder_activity(Arc::clone(&state)));
    controllers.extend(terminal);
    controllers.extend(feeders);
    let vessel = spawn_vessel_controller(&state, provisioning, &mut controllers);
    controllers.extend(vessel);
    controllers.push(spawn_image_inventory(Arc::clone(&state)));
    controllers.extend(spawn_image_build_controller(&state, provisioning));
    // Message delivery is the engine path's adapter (#3317, #3108), over the path the daemon
    // opened with its decided store.
    let delivery = self::primitives::MessageDelivery::new(
        Arc::clone(&state),
        state.daemon.message_primitives(),
        namespace_string.clone(),
        runtime_health.clone(),
    );
    let metrics = state.controller_metrics.for_kind("Message");
    controllers.push(tokio::spawn(attributed(Arc::clone(&metrics.reads), delivery.run(metrics))));
    // #3907, #3929: bindings per convoy on its home, provisions per place.
    controllers.push({
        let daemon = Arc::clone(&state.daemon);
        let (clock, service) = (daemon.clock_for_scenarios(), daemon.decided_store());
        let reads = Arc::clone(&state.controller_metrics.for_kind("AccountBinding").reads);
        let namespace = namespace_string.clone();
        let (supervision, runtime_health) = (supervision.clone(), runtime_health.clone());
        tokio::spawn(async move {
            tasks::supervise_controller("AccountBinding", supervision, runtime_health, move || {
                let policy = account_access::BindingPolicy::new(Arc::clone(&daemon), namespace.clone());
                let wakes = within(&reads, || account_access::binding_wakes(Arc::clone(&daemon), namespace.clone()));
                let (clock, service) = (Arc::clone(&clock), Arc::clone(&service));
                attributed(Arc::clone(&reads), async move {
                    let code =
                        <flotilla_state_machines::Resource<flotilla_state_machines::machines::convoy::Convoy> as flotilla_schema::Kind>::CODE;
                    let runner = flotilla_provisioning::engine::controller::Runner::start(code, policy.home().to_owned(), policy.followed(), clock, service)
                        .map_err(|error| ResourceError::other(error.to_string()))?;
                    runner.run(policy, wakes).await.map_err(|error| ResourceError::other(error.to_string()))?;
                    Err(ResourceError::other("the account binding wakes ended"))
                })
            })
            .await;
        })
    });
    controllers.push({
        let state = Arc::clone(&state);
        spawn_named_controller(
            "AccountProvision",
            namespace_string.clone(),
            supervision.clone(),
            runtime_health.clone(),
            move |namespace| account_access::run_provision_controller(Arc::clone(&state), namespace),
        )
    });
    controllers.push({
        let state = Arc::clone(&state);
        spawn_named_controller("CodexLogins", namespace_string.clone(), supervision.clone(), runtime_health.clone(), move |_| {
            codex_logins::run(Arc::clone(&state))
        })
    });
    // #3964: each access's delivery status, removed with its place or convoy.
    controllers.extend(spawn_access_delivery_controller(&state));
    let sweeping = Arc::clone(&state);
    // An access's release removes its requester state, and is tried until it does, but only on an
    // SSH host that is taken up: what a host held then is looked for as it is taken up, and at the
    // start.
    controllers.push(tokio::spawn(attributed(caller("requester orphan sweep"), async move {
        tasks::pass_on_changes("requester orphan sweep", sweeping.ssh_host.changes(), || {
            let state = Arc::clone(&sweeping);
            async move {
                let errors = access_layer::status::sweep_requester_orphans(&state).await;
                errors.is_empty().then_some(()).ok_or_else(|| errors.join("; "))
            }
        })
        .await;
    })));
    controllers
}

/// Serves from `daemon` the tables the runtime adds to those it is composed with, empty.
#[cfg(test)]
pub(crate) fn install_empty_tables(daemon: &InProcessDaemon) {
    daemon.install_keyed_table(InboxView::new(daemon.message_primitives(), "default".into(), Vec::new()));
    daemon.install_memory_table(Arc::<unadopted::UnadoptedEnvironments>::default());
    daemon.install_memory_table(Arc::<session_logs::SessionLogTable>::default());
}

/// The decided store's kinds ([`flotilla_core::in_process::decided::registry`]).
pub(crate) fn decided_registry() -> Result<flotilla_schema::KindRegistry, flotilla_schema::RegistryError> {
    flotilla_core::in_process::decided::registry()
}

/// The native verbs, each registered by the crate performing its effect (#4267 ruling 1), and
/// the subject tables, each registered by the crate owning its kind (#4355); the daemon declares
/// neither. Without the daemon (resource-handler tests) no verb is registered; the convoy verbs
/// that run as commands need `commands`, the daemon's command routing.
pub(crate) fn verb_registry(
    daemon: Option<std::sync::Arc<flotilla_core::in_process::InProcessDaemon>>,
    commands: Option<std::sync::Arc<dyn flotilla_crew::verbs::ConvoyCommands>>,
) -> Result<flotilla_verbs::VerbRegistry, flotilla_verbs::Duplicate> {
    let mut registry = flotilla_verbs::VerbRegistry::new();
    flotilla_store::register_subjects(&mut registry)?;
    flotilla_engine_messages::register_subjects(&mut registry)?;
    if let Some(daemon) = daemon {
        flotilla_admission::weights_verbs::register_verbs(&mut registry, daemon.dispatch_weights())?;
        flotilla_projections::register_verbs(&mut registry, daemon)?;
    }
    if let Some(commands) = commands {
        flotilla_crew::verbs::register_verbs(&mut registry, commands)?;
    }
    Ok(registry)
}

/// The machine diagram of each kind in [`decided_registry`], by kind name.
pub(crate) fn decided_diagrams() -> Result<std::collections::BTreeMap<String, String>, flotilla_schema::RegistryError> {
    flotilla_core::in_process::decided::diagrams()
}

#[cfg(test)]
mod decided_kinds_tests {
    // Behaviour (#3629 layers 2 and 6, #3824 layer 1): the decided store
    // holds the provisioning lifecycle kinds, the crew kinds and the account kinds beside Message
    // and AgentSession, and every kind with a machine has its diagram for the table views.
    #[test]
    fn the_decided_store_holds_the_provisioning_kinds_with_their_diagrams() {
        let registry = super::decided_registry().expect("no code is held twice");
        let kinds: Vec<&str> = registry.iter().map(|set| set.kind.as_str()).collect();
        for kind in ["Message", "AgentSession", "Environment", "ImageBuild", "Clone", "Checkout", "TerminalSession", "Vessel"] {
            assert!(kinds.contains(&kind), "{kind} in {kinds:?}");
        }
        assert!(kinds.contains(&"AccountBinding") && kinds.contains(&"AccountProvision"), "{kinds:?}");
        // A plain kind (#3824 layer 0) declares no edges and has no machine to draw.
        let diagrams = super::decided_diagrams().expect("diagrams");
        for set in registry.iter() {
            assert_eq!(diagrams.contains_key(&set.kind), !set.edges.is_empty(), "{}", set.kind);
        }
        assert!(diagrams.values().all(|diagram| diagram.contains("stateDiagram")));
    }
}

/// The decided store's opener (#3108), for the composition root to pass to
/// [`InProcessDaemon::new_composed`]: it opens the store ([`flotilla_core::in_process::decided::open`]).
pub fn engine_opener(config: &ConfigStore) -> flotilla_core::in_process::EngineOpener {
    flotilla_core::in_process::decided::opener(config.state_dir().as_path())
}

/// The archive shipper over the decided store (#3939), uploading to every configured fleet blob
/// store. None without a store to ship to.
fn archive_shipper(
    daemon: &Arc<InProcessDaemon>,
    stores: Vec<Arc<FleetStore>>,
    health: &RuntimeHealth,
) -> Option<(archive::ArchiveShipper, Arc<flotilla_engine_store::stream::Service>)> {
    let decided = daemon.decided_store();
    if stores.is_empty() {
        info!("no [[blob_stores]] configured: ended engine resources stay local");
        return None;
    }
    let targets = archive::targets(stores);
    let health = health.clone();
    let shipper = archive::ArchiveShipper::new(
        decided.store(),
        archive::archive_kinds(),
        targets,
        daemon.clock_for_scenarios(),
        Arc::new(move |condition| health.report_archive(condition)),
    );
    Some((shipper, decided))
}

/// `work` with its engine reads counted for `caller` in this daemon's controller metrics.
/// Runs an engine controller, logging the error it ends with: one that cannot read its start set
/// stops rather than going on as if its kind had no resources.
async fn reported(run: impl std::future::Future<Output = Result<(), flotilla_provisioning::engine::controller::ControllerError>>) {
    if let Err(error) = run.await {
        error!(%error, "an engine controller ended");
    }
}

fn counted<F: std::future::Future>(state: &ControllerRuntimeState, caller: &str, work: F) -> Attributed<F> {
    attributed(Arc::clone(&state.controller_metrics.for_kind(caller).reads), work)
}

/// The Environment controller (#3108): the single writer of this home's environment launches,
/// realising them through the host's providers and told by its probes what became of them.
fn spawn_environment_controller(state: &Arc<ControllerRuntimeState>, engine: &ProvisioningLifecycles) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{controller::Controller, environment_actuator::EnvironmentActuator, reads::StoreReads};
    let rechecks = state.environment_recheck_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
    let mut observed = state.environment_backing_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
    // The probes report without waiting on the controller, which takes their reports in order
    // from here.
    let (backing, backings) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        while let Some(event) = observed.recv().await {
            if backing.send(event).await.is_err() {
                break;
            }
        }
    });
    let service = state.daemon.decided_store();
    let home = service.home().to_owned();
    let actuator = EnvironmentActuator::new(
        Arc::new(DockerControllerRuntime { state: Arc::clone(state) }),
        StoreReads::new(service.store()),
        home,
        engine.environment_facts.clone(),
        Arc::new(VesselLaunchEnvironment {
            lifecycles: state.daemon.lifecycle_reads(),
            capabilities: Arc::clone(&state.daemon.discovery_runtime().capabilities),
        }),
    );
    match Controller::start(
        Arc::clone(&engine.environments),
        Arc::new(actuator),
        state.daemon.clock_for_scenarios(),
        service,
        &state.door_changes,
    )
    .map(|controller| controller.telling(state.daemon.attentions(), state.namespace.clone()).hearing_room(hear_room(state)))
    {
        Ok(controller) => Some(tokio::spawn(counted(state, "engine Environment", reported(controller.run_with(backings, rechecks))))),
        Err(error) => {
            error!(%error, "the Environment controller could not start; environments will not launch");
            None
        }
    }
}

/// One message for each report from this host's environment providers that room may have opened
/// (#6089). Reports still unread are one: the controller tries again once for them all.
fn hear_room(state: &Arc<ControllerRuntimeState>) -> tokio::sync::mpsc::Receiver<()> {
    let (heard, room) = tokio::sync::mpsc::channel(1);
    for (_, provider) in state.current_local_registry().environment_providers.iter() {
        let Some(mut reports) = provider.room_reports() else { continue };
        let heard = heard.clone();
        tokio::spawn(async move {
            loop {
                match reports.recv().await {
                    Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
                if let Err(tokio::sync::mpsc::error::TrySendError::Closed(())) = heard.try_send(()) {
                    break;
                }
            }
        });
    }
    room
}

/// One message for each of this host's heartbeats, which read its free disk again: a launch that met a
/// full disk is tried again then (#6153). Heartbeats still unread are one.
fn hear_disk_room(health: &RuntimeHealth) -> tokio::sync::mpsc::Receiver<()> {
    let (heard, room) = tokio::sync::mpsc::channel(1);
    let mut heartbeats = health.heartbeats.subscribe();
    tokio::spawn(async move {
        while heartbeats.changed().await.is_ok() {
            if let Err(tokio::sync::mpsc::error::TrySendError::Closed(())) = heard.try_send(()) {
                break;
            }
        }
    });
    room
}

/// The Clone controller (#3108): the single writer of this home's clone launches, cloning each
/// repository once into its environment. A clone that cannot reach its remote waits for this
/// host's probe (`remotes`) to reach it again.
fn spawn_clone_controller(state: &Arc<ControllerRuntimeState>, engine: &ProvisioningLifecycles) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{clone_actuator::CloneActuator, controller::Controller, reads::StoreReads};
    let service = state.daemon.decided_store();
    let home = service.home().to_owned();
    let actuator = CloneActuator::new(
        Arc::new(RoutingCloneRuntime { state: Arc::clone(state) }),
        StoreReads::new(service.store()),
        home,
        engine.clone_facts.clone(),
        Arc::clone(&state.remote_reachability) as _,
    );
    match Controller::start(
        Arc::clone(&engine.clones),
        Arc::new(actuator),
        state.daemon.clock_for_scenarios(),
        service,
        &state.door_changes,
    ) {
        Ok(controller) => Some(tokio::spawn(counted(state, "engine Clone", async move {
            // No probe observes a clone's backing: what it waits on is in the log.
            let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
            reported(controller.run(backings)).await
        }))),
        Err(error) => {
            error!(%error, "the Clone controller could not start; clones will not launch");
            None
        }
    }
}

/// Publishes this host's image cache inventory for placement cost, once it has a cache: host-direct
/// has none, nor does a host without Docker.
fn spawn_image_inventory(state: Arc<ControllerRuntimeState>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("image inventory"), async move {
        let images = state.images_once(|images| Some(images.clone())).await;
        let store = Arc::clone(&images.cache);
        let distributor = flotilla_provisioning::image_inventory::ImageInventoryPublisher::builder()
            .io(Arc::new(ports::HostImageIo::builder().cache(images.cache).build()))
            .hosts(state.daemon.resource_reads().keyed())
            .namespace(state.namespace.clone())
            .host(state.local_host_ref.clone())
            .registered_instances(BTreeSet::from([images.instance.clone()]))
            .provider_instance(images.instance)
            .build();
        let reads = state.daemon.lifecycle_reads();
        let distributor = Arc::new(distributor);
        let publish = || {
            let (distributor, reads) = (Arc::clone(&distributor), Arc::clone(&reads));
            async move {
                match distributor.refresh().await {
                    Err(reason) if own_unreadable(reads.as_ref(), &reason) => {
                        tracing::debug!(%reason, "this host's record does not read; its images are not published");
                        Ok(())
                    }
                    published => published,
                }
            }
        };
        let follow = || {
            let store = Arc::clone(&store);
            async move { Ok(futures::StreamExt::ready_chunks(store.changes().await?, 64)) }
        };
        tasks::pass_on_followed("image availability refresh", follow, publish).await;
    }))
}

/// The ImageBuild controller and launcher (#3108, ADR 0062): on a host with a build service and a
/// credential store, the launcher launches each build any home demands of this host, and the
/// controller is the single writer of those launches, building each through the build service.
/// Elsewhere nothing builds here.
fn spawn_image_build_controller(state: &Arc<ControllerRuntimeState>, engine: &ProvisioningLifecycles) -> Option<JoinHandle<()>> {
    let Some(credentials) = state.credential_store.clone() else {
        warn!("no credential store; image builds demanded of this host will not run");
        return None;
    };
    let (state, engine) = (Arc::clone(state), engine.clone());
    Some(tokio::spawn(async move {
        // This host's owned BuildKit builder, once it has Buildx.
        let builder = state.images_once(|images| images.builder.clone()).await;
        run_image_builds(&state, &engine, builder, credentials).await;
    }))
}

async fn run_image_builds(
    state: &Arc<ControllerRuntimeState>,
    engine: &ProvisioningLifecycles,
    build_service: Arc<dyn flotilla_environment::environment::ImageBuildService>,
    credentials: Arc<CredentialStore>,
) {
    use flotilla_provisioning::engine::{
        controller::Controller, image_build_actuator::ImageBuildActuator, image_builds::ImageBuildLauncher,
    };
    let service = state.daemon.decided_store();
    let blobs: Arc<dyn crate::blobs::BlobStore> = match state.blob_store.clone() {
        Some(blobs) => blobs,
        None => Arc::new(crate::blobs::LocalBlobStore::new(state.config.state_dir().as_path())),
    };
    let materials = Arc::new(crate::image_build::DaemonImageBuildMaterials {
        credentials,
        blobs,
        designations: state.daemon.resource_reads().keyed(),
        artifacts: state.daemon.resource_reads().keyed(),
        namespace: state.namespace.clone(),
        host: state.local_host_ref.clone(),
        secrets: image_builder_directory(state.config.state_dir().as_path()).join("secrets"),
    });
    let probe_wrapper: Arc<str> = flotilla_agent::process::with_preludes("exec \"$@\"").into();
    let host = state.local_host_ref.clone();
    let actuator = ImageBuildActuator::new(build_service, materials, Arc::clone(&service), host.clone(), probe_wrapper);
    let launcher = match ImageBuildLauncher::start(Arc::clone(&engine.image_builds), Arc::clone(&service), &host) {
        Ok(launcher) => launcher,
        Err(error) => {
            error!(%error, "the image build launcher could not start; image builds will not run");
            return;
        }
    };
    match Controller::start(
        Arc::clone(&engine.image_builds),
        Arc::new(actuator),
        state.daemon.clock_for_scenarios(),
        service,
        &state.door_changes,
    ) {
        Ok(controller) => {
            let launching = counted(state, "engine ImageBuild launcher", launcher.run());
            let building = counted(state, "engine ImageBuild", async move {
                // No probe observes a build's backing: the image stays in its cache.
                let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
                reported(controller.run(backings)).await
            });
            tokio::join!(launching, building);
        }
        Err(error) => {
            error!(%error, "the ImageBuild controller could not start; image builds will not run");
        }
    }
}

/// The TerminalSession controller (#3108): the single writer of this home's terminal launches,
/// starting each in its environment's terminal pool and killing it once its holder has ended. This
/// host follows its running launches' terminals, pushing each one it finds ended, and
/// its orphan sweep kills what its pool runs under a name no live launch holds.
fn spawn_terminal_controller(
    state: &Arc<ControllerRuntimeState>,
    engine: &ProvisioningLifecycles,
    health: &RuntimeHealth,
    tasks: &mut Vec<JoinHandle<()>>,
) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{
        controller::Controller,
        reads::StoreReads,
        terminal_actuator::{retry_on_adoption, TerminalActuator, TerminalFollower},
    };
    use flotilla_provisioning::terminal_orphans::reclaim_terminal_orphans;
    use flotilla_resources::unreadable::refused_by;
    let service = state.daemon.decided_store();
    let home = service.home().to_owned();
    let provider = Arc::new(TerminalControllerRuntime { state: Arc::clone(state) });
    let records = Arc::clone(&engine.terminal_records) as Arc<dyn flotilla_resources::terminal_records::TerminalRecords>;
    let actuator = TerminalActuator::new(
        Arc::clone(&provider),
        Arc::clone(&records),
        StoreReads::new(service.store()),
        home,
        engine.terminal_facts.clone(),
    );
    let awaited = actuator.awaited_briefs();
    match Controller::start(
        Arc::clone(&engine.terminal_sessions),
        Arc::new(actuator),
        state.daemon.clock_for_scenarios(),
        service,
        &state.door_changes,
    )
    .map(|controller| controller.telling(state.daemon.attentions(), state.namespace.clone()).hearing_room(hear_disk_room(health)))
    {
        Ok(controller) => {
            let (backings, backing_events) = tokio::sync::mpsc::channel(64);
            let (rechecks, recheck_events) = tokio::sync::mpsc::channel(64);
            let registered = futures::stream::unfold(state.environment_registered.subscribe(), |mut registered| async move {
                registered.changed().await.ok().map(|()| ((), registered))
            });
            let answering = futures::stream::unfold(state.agents_answering.subscribe(), |mut answering| async move {
                // Answers missed by lagging are covered as any is: every waiting launch is looked at.
                let open = answering.recv().await != Err(tokio::sync::broadcast::error::RecvError::Closed);
                open.then_some(((), answering))
            });
            let taken_up = futures::stream::select(Box::pin(registered), Box::pin(answering));
            let arrivals = futures::stream::select(taken_up, state.local_host_changes());
            tasks.push(tokio::spawn(attributed(
                caller("terminal adoption waits"),
                retry_on_adoption(Arc::clone(&provider), Arc::clone(&records), awaited, arrivals, rechecks.clone()),
            )));
            tasks.push(tokio::spawn(attributed(caller("terminal store waits"), state.store_waits.retry(rechecks.clone()))));
            let launched = Arc::clone(&records);
            let running = move |environment: Option<&str>| {
                let launches = match environment {
                    Some(environment) => launched.of_environment(environment, launched.home()),
                    None => launched.live(),
                }?;
                Ok(launches.into_iter().filter(|launch| launch.reading.is_ready()).map(|launch| launch.name).collect())
            };
            let returned = tasks::environments_named([state.agents_returned.subscribe()]);
            tasks.push(tokio::spawn(attributed(caller("terminal agent waits"), recheck_in(returned, running, rechecks))));
            let reads = state.daemon.lifecycle_reads();
            let codes = records.codes();
            let failed = move |error: &str| match refused_by(reads.as_ref(), &codes, error) {
                Some(_) => debug!(%error, "terminal orphans are not swept while a launch does not read"),
                None => warn!(%error, "terminal orphan sweep failed; will retry"),
            };
            let taken_up = tasks::environments_named([state.environments_taken_up.subscribe(), state.agents_returned.subscribe()]);
            tasks.push(tokio::spawn(attributed(
                caller("terminal orphan sweep"),
                reclaim_terminal_orphans(Arc::clone(&records), Arc::clone(&provider), taken_up, failed),
            )));
            let follower = TerminalFollower::new(Arc::clone(&provider), records, backings).with_progress(state.daemon.crew_progress());
            let following = terminal_following::follow_terminals(provider, Arc::new(follower));
            tasks.push(tokio::spawn(attributed(caller("terminal following"), following)));
            Some(tokio::spawn(counted(state, "engine TerminalSession", reported(controller.run_with(backing_events, recheck_events)))))
        }
        Err(error) => {
            error!(%error, "the TerminalSession controller could not start; terminal sessions will not launch");
            None
        }
    }
}

/// Asks on `rechecks` for another look at each of the launches `named` gives for each of `environments`,
/// or gives for none where one was missed: what could not reach its vessel is tried then. Ends once the
/// controller has stopped.
async fn recheck_in(
    mut environments: futures::stream::BoxStream<'static, Option<String>>,
    named: impl Fn(Option<&str>) -> Result<Vec<String>, String> + Clone + Send + 'static,
    rechecks: tokio::sync::mpsc::Sender<String>,
) {
    while let Some(environment) = futures::StreamExt::next(&mut environments).await {
        let (named, within) = (named.clone(), environment.clone());
        let launches = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || named(within.as_deref()))).await;
        let launches = match launches.map_err(|error| error.to_string()).and_then(|launches| launches) {
            Ok(launches) => launches,
            Err(error) => {
                warn!(?environment, %error, "the launches in an environment that answers could not be read for a recheck");
                continue;
            }
        };
        for launch in launches {
            if rechecks.send(launch).await.is_err() {
                return;
            }
        }
    }
}

/// The Process controller: the single writer of this home's feeder launches, starting each on its
/// vessel's Fearnought server, which starts with the vessel's first feeder and stops after its
/// last, and stopping each once its holder ends.
fn spawn_feeder_controller(
    state: &Arc<ControllerRuntimeState>,
    engine: &ProvisioningLifecycles,
    health: &RuntimeHealth,
    tasks: &mut Vec<JoinHandle<()>>,
) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{
        controller::Controller,
        feeder_actuator::{FeederActuator, FeederExits},
    };
    let service = state.daemon.decided_store();
    let home = service.home().to_owned();
    let provider =
        Arc::new(fearnought::FearnoughtServers::new(Arc::clone(state), Arc::new(flotilla_provider_runtime::ProcessCommandRunner)));
    let records = Arc::clone(&engine.feeder_records) as Arc<dyn flotilla_resources::feeder_records::FeederRecords>;
    let reads = flotilla_provisioning::engine::reads::StoreReads::new(service.store());
    let actuator = FeederActuator::new(Arc::clone(&provider), Arc::clone(&records), reads, home, engine.process_facts.clone());
    match Controller::start(
        Arc::clone(&engine.processes),
        Arc::new(actuator),
        state.daemon.clock_for_scenarios(),
        service,
        &state.door_changes,
    )
    .map(|controller| controller.telling(state.daemon.attentions(), state.namespace.clone()).hearing_room(hear_disk_room(health)))
    {
        Ok(controller) => {
            let (backings, backing_events) = tokio::sync::mpsc::channel(64);
            let (rechecks, recheck_events) = tokio::sync::mpsc::channel(64);
            tasks.push(tokio::spawn(attributed(caller("feeder store waits"), state.store_waits.retry(rechecks.clone()))));
            tasks.push(tokio::spawn(attributed(caller("feeder adoption waits"), provider.retry_on_take_up(rechecks.clone()))));
            let launched = Arc::clone(&records);
            let running = move |environment: Option<&str>| {
                let launches = match environment {
                    Some(environment) => launched.of_environment(environment),
                    None => launched.live(),
                }?;
                Ok(launches.into_iter().filter(|launch| launch.reading.is_ready()).map(|launch| launch.name).collect())
            };
            let returned = tasks::environments_named([state.agents_returned.subscribe()]);
            tasks.push(tokio::spawn(attributed(caller("feeder agent waits"), recheck_in(returned, running, rechecks))));
            let exits = FeederExits::new(provider, records, backings);
            tasks.push(tokio::spawn(attributed(caller("FeederExits"), exits.run())));
            Some(tokio::spawn(counted(state, "engine Process", reported(controller.run_with(backing_events, recheck_events)))))
        }
        Err(error) => {
            error!(%error, "the Process controller could not start; feeders will not launch");
            None
        }
    }
}

/// The Checkout controller's work in this host's environments. A released checkout is judged
/// landed against the replicated observation of its change request.
fn checkout_routing(state: &Arc<ControllerRuntimeState>) -> RoutingCheckoutRuntime {
    RoutingCheckoutRuntime { state: Arc::clone(state), change_requests: Some(ports::change_request_observations(state)) }
}

/// The Checkout controller (#3108): the single writer of this home's checkout launches, making
/// each in its environment for its holder Convoy and removing it once that convoy has ended. The
/// observed-checkout refresh names the launches whose paths it saw change, and each is observed
/// again: one still there has its registration protected again, one gone is recorded lost.
fn spawn_checkout_controller(
    state: &Arc<ControllerRuntimeState>,
    engine: &ProvisioningLifecycles,
    tasks: &mut Vec<JoinHandle<()>>,
) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{checkout_actuator::CheckoutActuator, controller::Controller, reads::StoreReads};
    let rechecks = state.checkout_recheck_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
    let service = state.daemon.decided_store();
    let home = service.home().to_owned();
    let routing = checkout_routing(state);
    let actuator = CheckoutActuator::new(
        Arc::new(checkouts::EngineCheckoutProvider { routing }),
        Arc::new(checkouts::ConvoyHolderInputs {
            forges: state.daemon.resource_reads().queried(),
            namespace: state.namespace.clone(),
            lifecycle_reads: state.daemon.lifecycle_reads(),
        }),
        Arc::clone(&engine.checkout_records) as _,
        StoreReads::new(service.store()),
        home,
        engine.checkout_facts.clone(),
    )
    .with_branch_validation(Arc::new(checkouts::ForgeBranchValidation { daemon: Arc::clone(&state.daemon) }))
    .telling(state.daemon.attentions(), state.namespace.clone())
    .finding(Arc::clone(&state.left_behind));
    let actuator = Arc::new(actuator);
    let left = checkouts::look_at_what_crews_left(Arc::clone(state), Arc::clone(&actuator));
    tasks.push(tokio::spawn(attributed(caller("what crews left"), left)));
    // This host's checkout inspector answers gates' inspection requests through the same
    // actuator, so an inspection is recorded as the controller records it.
    let primitives = state.daemon.message_primitives();
    let inspector = Arc::new(checkouts::CheckoutInspector { inspection: Arc::clone(&actuator) as _ });
    let inspection = role_consumer::serve_role(Arc::clone(&primitives), inspector);
    tasks.push(tokio::spawn(attributed(caller("checkout inspector"), inspection)));
    // Branch validation asks this host's forge observer to look its branch up.
    let observer = Arc::new(checkouts::ForgeObserver { daemon: Arc::clone(&state.daemon) });
    tasks.push(tokio::spawn(attributed(caller("forge observer"), role_consumer::serve_role(primitives, observer))));
    tasks.push(tokio::spawn(attributed(caller("checkout rechecks"), checkouts::recheck_on_discovered_refresh(Arc::clone(state)))));
    // A checkout in a vessel not taken up yet, or whose agent is silent, could be neither made nor observed.
    let answering = tasks::environments_named([state.environments_taken_up.subscribe(), state.agents_returned.subscribe()]);
    let reads = state.daemon.lifecycle_reads();
    let unended = move |environment: Option<&str>| checkouts::unended_in(reads.as_ref(), environment);
    let waits = recheck_in(answering, unended, state.checkout_rechecks.clone());
    tasks.push(tokio::spawn(attributed(caller("checkout adoption waits"), waits)));
    match Controller::start(Arc::clone(&engine.checkouts), actuator, state.daemon.clock_for_scenarios(), service, &state.door_changes)
        .map(|controller| controller.telling(state.daemon.attentions(), state.namespace.clone()))
    {
        Ok(controller) => Some(tokio::spawn(counted(state, "engine Checkout", async move {
            // A checkout's backing is observed at a recheck, not pushed.
            let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
            reported(controller.run_with(backings, rechecks)).await
        }))),
        Err(error) => {
            error!(%error, "the Checkout controller could not start; checkouts will not launch");
            None
        }
    }
}

/// This home's vessel planner over `reads` in `namespace`.
fn vessel_planning(state: &Arc<ControllerRuntimeState>, reads: &ResourceReads, namespace: &str) -> VesselPlanning {
    let planning = VesselPlanningReads {
        repositories: reads.keyed(),
        kinds: reads.keyed(),
        artifacts: reads.keyed(),
        cascade: cascade_catalog(reads),
        place: PlaceReads { credentials: reads.keyed(), forges: state.daemon.forge_records() },
    };
    VesselPlanning::new_with_config_dir(
        planning,
        namespace,
        state.daemon.account_records(),
        state.daemon.discovery_runtime().account_declarations(),
        state.daemon.repository_records(),
        state.config.base_path().as_path().to_path_buf(),
    )
    .with_lifecycle_reads(state.daemon.lifecycle_reads())
    .with_worktree_metadata(Arc::new(RoutingCheckoutRuntime { state: Arc::clone(state), change_requests: None }))
    .with_federated_dependencies(CanonicalHostId::resolved(state.local_host_ref.clone()))
    .with_additional_host_refs({
        let hosts = Arc::clone(&state.ssh_host);
        move || hosts.refs()
    })
}

/// The Vessel controller (#3108): the single writer of this home's vessel launches, realising each
/// in its environment once what its planner requests for it is realised, then seating its crews.
/// Its holdings' commits, its crews' sessions among them, wake it; its convoy's, its crews'
/// bindings' and their briefs' changes are told as rechecks.
/// The Convoy controller (#4412): the convoy reconciler's passes on the engine's shared runner,
/// woken by its own records and its wake watches, never by a listing or a resync tick.
/// The Repository controller (#4412): the single writer of what this home observes of the
/// repositories it holds, waking on their checkouts' and clones' commits, the checkouts this host
/// discovers and its forges' identities.
fn spawn_repository_controller(
    state: &Arc<ControllerRuntimeState>,
    resolver: Option<Arc<dyn ForgeDefaultBranchResolver>>,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    use flotilla_provisioning::{
        engine::controller::Runner,
        reconcilers::{repository_wakes, RepositoryObserver, RepositoryPolicy},
    };
    let daemon = Arc::clone(&state.daemon);
    let reads = Arc::clone(&state.controller_metrics.for_kind(Repository::API_PATHS.kind).reads);
    tokio::spawn(async move {
        tasks::supervise_controller(Repository::API_PATHS.kind, supervision, runtime_health, move || {
            let host = daemon.discovery_runtime();
            let mut observer = RepositoryObserver::new(daemon.discovered_checkouts(), daemon.lifecycle_reads())
                .with_anonymous_reads(host.anonymous_reads.clone(), Arc::clone(&host.runner));
            if let Some(resolver) = resolver.clone() {
                observer = observer.with_forge_default_branch_resolver(resolver);
            }
            let service = daemon.decided_store();
            let home = service.home().to_owned();
            let policy = RepositoryPolicy::new(
                observer,
                daemon.repository_observations(),
                daemon.default_branch_lookups(),
                daemon.lifecycle_reads(),
                home.clone(),
            );
            let wakes = within(&reads, || {
                repository_wakes(
                    daemon.discovered_checkouts(),
                    daemon.forge_records(),
                    daemon.credential_records(),
                    daemon.repository_records(),
                )
            });
            let clock = daemon.clock_for_scenarios();
            attributed(Arc::clone(&reads), async move {
                let runner = Runner::start(RepositoryPolicy::code(), home, RepositoryPolicy::followed(), clock, service)
                    .map_err(|error| ResourceError::other(error.to_string()))?;
                let lost = policy.lost();
                runner.run(policy, wakes).await.map_err(|error| ResourceError::other(error.to_string()))?;
                let why = lost.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                Err(ResourceError::other(why.unwrap_or_else(|| "the repository wakes ended".to_owned())))
            })
        })
        .await;
    })
}

fn spawn_convoy_controller(
    state: &Arc<ControllerRuntimeState>,
    surface: ResourceReads,
    namespace_string: String,
    supervision: ControllerSupervision,
    runtime_health: RuntimeHealth,
) -> JoinHandle<()> {
    use flotilla_provisioning::engine::controller::Runner;
    let daemon = Arc::clone(&state.daemon);
    // Its passes' and its wakes' reads count for the Convoy controller.
    let reads = Arc::clone(&state.controller_metrics.for_kind("Convoy").reads);
    tokio::spawn(async move {
        tasks::supervise_controller("Convoy", supervision, runtime_health, move || {
            let daemon = Arc::clone(&daemon);
            let reconciler = ConvoyReconciler::new(
                daemon.lifecycle_reads(),
                daemon.host_records(),
                daemon.convoy_engine_path(),
                daemon.crew_message_path(),
                &namespace_string,
            )
            .with_attentions(daemon.attentions())
            .with_lease_terms(surface.keyed(), Arc::clone(&daemon.discovery_runtime().capabilities))
            .with_forges(daemon.forge_records())
            .with_change_requests(surface.keyed(), daemon.crew().change_request_stale_after())
            .with_artifacts(surface.keyed())
            .with_prepared_snapshot_gc(flotilla_store::PreparedSnapshotGarbageCollector::new(
                surface.keyed(),
                surface.keyed(),
                &namespace_string,
            ));
            let home = Arc::clone(daemon.engine_convoys());
            // The records a convoy's promises are observed from, by the kind its home notes them as.
            let evidence = vec![
                (flotilla_provisioning::engine::observations::change_request_code(), flotilla_resources::ChangeRequest::API_PATHS.kind),
                (flotilla_provisioning::engine::artifacts::code(), flotilla_resources::Artifact::API_PATHS.kind),
                (
                    <flotilla_state_machines::Resource<flotilla_state_machines::machines::agent_session::AgentSession> as flotilla_schema::Kind>::CODE,
                    flotilla_crew::convoy::AGENT_SESSIONS,
                ),
            ];
            let policy = convoy_controller::ConvoyPolicy::new(reconciler, Arc::clone(&home), daemon.lifecycle_reads(), evidence)
                .map_err(ResourceError::other);
            // The tasks behind its wakes count their reads for it too.
            let wakes = within(&reads, || {
                convoy_controller::wakes(
                    Arc::clone(home.memory()),
                    daemon.host_records(),
                    daemon.crew_message_path(),
                    daemon.crew().reconciler_wakes(namespace_string.clone()),
                    daemon.convoy_wakes(),
                )
            });
            let (clock, service) = (daemon.clock_for_scenarios(), daemon.decided_store());
            attributed(Arc::clone(&reads), async move {
                let policy = policy?;
                let code =
                    <flotilla_state_machines::Resource<flotilla_state_machines::machines::convoy::Convoy> as flotilla_schema::Kind>::CODE;
                // A convoy reads its vessels' phases, its sessions' launches, its checkouts and its
                // evidence from the engine, so their commits in the same log pass it
                // (`ConvoyPolicy::touches`).
                let runner = Runner::start(code, home.home().to_owned(), policy.followed(), clock, service)
                    .map_err(|error| ResourceError::other(error.to_string()))?;
                let lost = policy.lost();
                runner.run(policy, wakes).await.map_err(|error| ResourceError::other(error.to_string()))?;
                let why = lost.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                Err(ResourceError::other(why.unwrap_or_else(|| "the convoy wakes ended".to_owned())))
            })
        })
        .await;
    })
}

fn spawn_vessel_controller(
    state: &Arc<ControllerRuntimeState>,
    engine: &ProvisioningLifecycles,
    tasks: &mut Vec<JoinHandle<()>>,
) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::{controller::Controller, vessel_actuator::VesselActuator};
    let rechecks = state.vessel_recheck_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
    let service = state.daemon.decided_store();
    let planning = Arc::new(vessel_planning(state, &state.daemon.resource_reads(), &state.namespace));
    tasks.push(tokio::spawn(attributed(
        caller("ConvoyVesselWake"),
        ConvoyVesselWake::new(
            state.daemon.lifecycle_reads(),
            Arc::new(flotilla_provisioning::engine::artifacts::EngineArtifactChanges::new(state.daemon.decided_store())),
            state.daemon.account_records(),
        )
        .recheck(state.namespace.clone(), state.vessel_rechecks.clone()),
    )));
    let actuator = Arc::new(VesselActuator::new(planning));
    match Controller::start(Arc::clone(&engine.vessels), actuator, state.daemon.clock_for_scenarios(), service, &state.door_changes) {
        Ok(controller) => Some(tokio::spawn(counted(state, "engine Vessel", async move {
            // No probe observes a vessel: its holdings' commits and its rechecks look at it.
            let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
            reported(controller.run_with(backings, rechecks)).await
        }))),
        Err(error) => {
            error!(%error, "the Vessel controller could not start; vessels will not launch");
            None
        }
    }
}

/// The AccessDelivery controller (#3964, #4415): the single writer of this home's access
/// deliveries' removal, judging each against its place's Environment and its convoy at the start
/// and whenever it, its place or its convoy changes.
fn spawn_access_delivery_controller(state: &Arc<ControllerRuntimeState>) -> Option<JoinHandle<()>> {
    use flotilla_provisioning::engine::controller::Controller;
    let records = Arc::new(state.access_deliveries().controlled());
    let actuator = Arc::new(access_layer::status::AccessDeliveryActuator::new(Arc::clone(state)));
    match Controller::over(records, actuator, state.daemon.clock_for_scenarios(), state.daemon.decided_store(), &state.door_changes)
        .map(|controller| controller.telling(state.daemon.attentions(), state.namespace.clone()))
    {
        Ok(controller) => Some(tokio::spawn(counted(state, "engine AccessDelivery", async move {
            // No probe observes a delivery: its place's and its convoy's commits look at it.
            let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
            reported(controller.run(backings)).await
        }))),
        Err(error) => {
            error!(%error, "the AccessDelivery controller could not start; ended accesses will not be removed");
            None
        }
    }
}

/// The env each vessel's environment is launched with beyond its stored recipe: its crews' skills
/// and credential grants, from its convoy's frozen requirement, and the devices of the units its
/// lease holds.
struct VesselLaunchEnvironment {
    lifecycles: Arc<dyn LifecycleReads>,
    capabilities: Arc<flotilla_resources::capabilities::CapabilityDeclarations>,
}

#[async_trait::async_trait]
impl flotilla_provisioning::engine::environment_actuator::LaunchEnvironment for VesselLaunchEnvironment {
    async fn launch_env(&self, vessel: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
        flotilla_crew::reconcilers::vessel::vessel_launch_env(self.lifecycles.as_ref(), vessel)
    }

    async fn launch_devices(&self, vessel: &str) -> Result<Vec<String>, String> {
        let lease = self.lifecycles.vessels()?.get(vessel, None)?.ok_or_else(|| format!("vessel {vessel} is not known here"))?;
        Ok(self.capabilities.devices(lease.units.keys()))
    }
}

/// The reads of the engine's records a daemon serves, installed as [`DaemonRuntime::start`]
/// installs them and with none of what it runs: no controller, no periodic task, nothing that acts
/// on the host. For a daemon opened over a copy of a stopped host's store to be read, not run. The
/// tasks that follow the stores' changes are returned, to be stopped with the daemon.
pub(crate) async fn open_engine_reads(daemon: &Arc<InProcessDaemon>) -> Result<Vec<JoinHandle<()>>, String> {
    let (_, followers) = open_provisioning_lifecycles(daemon).await?;
    daemon.require_lifecycle_reads_installed()?;
    Ok(followers)
}

/// The provisioning kinds' engine homes over the decided store (#3629 layer 3), each reading the
/// resources this home holds from the store's views, and the task that tells environment readers (the
/// aggregator) what changed among the environments, written here or replicated.
async fn open_provisioning_lifecycles(
    daemon: &Arc<InProcessDaemon>,
) -> Result<(flotilla_provisioning::engine::ProvisioningLifecycles, Vec<JoinHandle<()>>), String> {
    use flotilla_engine_store::StoreLog;
    use flotilla_provisioning::engine::{
        checkouts::EngineCheckouts,
        clones::EngineClones,
        environment_actuator,
        environments::EngineEnvironments,
        feeders::EngineFeeders,
        image_builds::EngineImageBuilds,
        launch_log::{LaunchLog, StagedFacts},
        leasing::LeasingLog,
        reads::{LifecycleReadPort, StoreReads},
        terminals::EngineTerminals,
        vessel::{EngineVessels, PlacementLifecycles},
        LifecycleHome, ProvisioningLifecycles,
    };
    use flotilla_provisioning::stored::{
        checkout::CheckoutRequest, clone::CloneRequest, process::ProcessRequest, terminal_session::TerminalSessionRequest,
    };
    let store = daemon.decided_store().store();
    let home = StoreLog::new(Arc::clone(&store)).home().to_owned();
    let opened = Arc::clone(&store);
    let service = daemon.decided_store();
    let sessions = feeder_sessions(daemon);
    let lifecycles = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let store = opened;
        let home = StoreLog::new(Arc::clone(&store)).home().to_owned();
        let log = || StoreLog::new(Arc::clone(&store));
        fn homed<M: flotilla_state_machines::Machine, L: flotilla_state_machines::Log<M>>(
            home: &str,
            log: L,
        ) -> Result<flotilla_state_machines::Home<M, L>, String> {
            flotilla_state_machines::Home::with_log(home, log).map_err(|errors| format!("{} home: {errors:?}", M::NAME))
        }
        // A checkout, session, feeder or clone is not made in an environment being released.
        let fenced = {
            let (store, home) = (Arc::clone(&store), home.clone());
            Arc::new(move |environment: &flotilla_schema::Ref<_>| environment_actuator::fenced(&store, environment, &home))
        };
        // An environment's launch facts are written in the transaction that realises it.
        let environment_facts = StagedFacts::default();
        // A clone's facts (the remote's default branch) are written in the transaction that realises it.
        let clone_facts = StagedFacts::default();
        // A checkout's facts are written in the transaction that realises it, and each launch is
        // created under the holder Convoy the port read for it.
        let checkout_facts = StagedFacts::default();
        let checkout_inputs = StagedFacts::default();
        let checkouts: Arc<dyn flotilla_provisioning::engine::Lifecycles<_>> = Arc::new(
            LifecycleHome::new(&home, homed(&home, LaunchLog::new(log(), checkout_facts.clone()).with_inputs(checkout_inputs.clone()))?)
                .depending(Arc::new({
                    let fenced = Arc::clone(&fenced);
                    move |request: &CheckoutRequest| fenced(&request.environment)
                })),
        );
        let followed = Arc::clone(&service);
        let checkout_records =
            Arc::new(EngineCheckouts::new(Arc::clone(&checkouts), Arc::clone(&store), checkout_inputs, move || followed.homes()));
        // A terminal launch's facts are written in the transaction that realises it.
        let terminal_facts = StagedFacts::default();
        let terminal_sessions: Arc<dyn flotilla_provisioning::engine::Lifecycles<_>> =
            Arc::new(LifecycleHome::new(&home, homed(&home, LaunchLog::new(log(), terminal_facts.clone()))?).depending(Arc::new({
                let fenced = Arc::clone(&fenced);
                move |request: &TerminalSessionRequest| fenced(&request.environment)
            })));
        let terminal_records = Arc::new(EngineTerminals::over(Arc::clone(&terminal_sessions), Arc::clone(&service)));
        // A feeder launch's facts are written in the transaction that realises it.
        let process_facts = StagedFacts::default();
        let processes: Arc<dyn flotilla_provisioning::engine::Lifecycles<_>> =
            Arc::new(LifecycleHome::new(&home, homed(&home, LaunchLog::new(log(), process_facts.clone()))?).depending(Arc::new({
                let fenced = Arc::clone(&fenced);
                move |request: &ProcessRequest| fenced(&request.environment)
            })));
        let feeder_records = Arc::new(EngineFeeders::over(Arc::clone(&processes), Arc::clone(&service), sessions));
        let image_builds: Arc<dyn flotilla_provisioning::engine::Lifecycles<_>> = Arc::new(LifecycleHome::new(&home, homed(&home, log())?));
        let image_build_records = Arc::new(EngineImageBuilds::over(Arc::clone(&image_builds), service));
        let (leasing, vessel_caps) = LeasingLog::new(log());
        Ok::<_, String>(ProvisioningLifecycles {
            environments: Arc::new(LifecycleHome::new(
                &home,
                homed(&home, LaunchLog::new(log(), environment_facts.clone()).with_fence(environment_actuator::release_fence()))?,
            )),
            environment_facts,
            image_builds,
            image_build_records,
            clones: Arc::new(
                LifecycleHome::new(&home, homed(&home, LaunchLog::new(log(), clone_facts.clone()))?)
                    .depending(Arc::new(move |request: &CloneRequest| fenced(&request.environment))),
            ),
            clone_facts,
            checkouts,
            checkout_facts,
            checkout_records,
            terminal_sessions,
            terminal_facts,
            terminal_records,
            processes,
            process_facts,
            feeder_records,
            vessels: Arc::new(PlacementLifecycles::new(&home, homed(&home, leasing)?)?),
            vessel_caps,
        })
    }))
    .await
    .map_err(|error| error.to_string())??;
    // Every environment reader and requester goes through the engine's environments.
    let environments = Arc::new(EngineEnvironments::over(Arc::clone(&lifecycles.environments), daemon.decided_store()));
    let environment_changes = environments.follow(daemon.decided_store())?;
    // Every clone reader and requester goes through the engine's clones.
    let clones = Arc::new(EngineClones::over(Arc::clone(&lifecycles.clones) as _, daemon.decided_store()));
    let clone_changes = clones.follow(daemon.decided_store())?;
    // Every checkout reader and requester goes through the engine's checkouts.
    let checkout_changes = lifecycles.checkout_records.follow(daemon.decided_store())?;
    // Every terminal-session reader and requester goes through the engine's launches.
    let terminals = Arc::clone(&lifecycles.terminal_records);
    let terminal_changes = terminals.follow(daemon.decided_store())?;
    // Every feeder reader and requester goes through the engine's launches.
    let feeders = Arc::clone(&lifecycles.feeder_records);
    let feeder_changes = feeders.follow(daemon.decided_store())?;
    // Every vessel reader goes through the engine's launches; this home's are written only here.
    let vessels =
        Arc::new(EngineVessels::over(Arc::clone(&lifecycles.vessels), daemon.decided_store()).capped(lifecycles.vessel_caps.clone()));
    let vessel_changes = vessels.follow(daemon.decided_store())?;
    // Capability cards follow a build's launches: a built image's verified tools are on them.
    let image_build_changes = lifecycles.image_build_records.follow(daemon.decided_store())?;
    daemon.install_lifecycle_reads(Arc::new(
        LifecycleReadPort::new(StoreReads::new(store), home)
            .with_environments(environments as Arc<dyn flotilla_resources::environment_records::EnvironmentRecords>)
            .with_clones(clones as Arc<dyn flotilla_resources::clone_records::CloneRecords>)
            .with_image_builds(
                Arc::clone(&lifecycles.image_build_records) as Arc<dyn flotilla_resources::image_build_records::ImageBuildRecords>
            )
            .with_checkouts(Arc::clone(&lifecycles.checkout_records) as Arc<dyn flotilla_resources::checkout_records::CheckoutRecords>)
            .with_terminals(terminals as Arc<dyn flotilla_resources::terminal_records::TerminalRecords>)
            .with_feeders(feeders as Arc<dyn flotilla_resources::feeder_records::FeederRecords>)
            .with_vessels(vessels as Arc<dyn flotilla_resources::vessel_records::VesselRecords>),
    ))?;
    Ok((
        lifecycles,
        vec![environment_changes, clone_changes, checkout_changes, terminal_changes, feeder_changes, vessel_changes, image_build_changes],
    ))
}

/// The sessions of crew launch `launch` aboard vessel launch `vessel` and of its earlier
/// launches, oldest first: its session, `<..>-<vessel>-<role>`, as named aboard each launch of its
/// work in its convoy held here up to `vessel`. Its own session alone where those cannot be read.
fn session_lineage(reads: &dyn flotilla_resources::lifecycle_reads::LifecycleReads, launch: &str, vessel: &str) -> Vec<String> {
    let Some(LaunchName { of: session, .. }) = LaunchName::parse(launch) else { return Vec::new() };
    let own = vec![session.to_owned()];
    if vessel.is_empty() || !session.contains(vessel) {
        return own;
    }
    let launches = reads.vessels().and_then(|vessels| {
        let Some(record) = vessels.get(vessel, None)? else { return Ok(Vec::new()) };
        vessels.launches(&record.convoy, &record.convoy_home, &record.launch_of, None)
    });
    let launches = match launches {
        Ok(launches) => launches,
        Err(error) => {
            warn!(%launch, %error, "the crew's earlier vessel launches could not be read; its own session's launches are its earlier ones");
            return own;
        }
    };
    let Some(at) = launches.iter().position(|record| record.name == vessel) else { return own };
    launches[..=at].iter().map(|record| session.replacen(vessel, &record.name, 1)).collect()
}

/// Each new feeder launch's AgentSession, created with the launch and named as it, for its role
/// aboard its vessel: a session served by a feeder has no terminal to create it.
fn feeder_sessions(daemon: &Arc<InProcessDaemon>) -> flotilla_provisioning::engine::feeders::SessionMaker {
    let sessions = Arc::clone(daemon.message_primitives().sessions());
    // Weak: these reads hold the feeders' records, which hold this.
    let reads = Arc::downgrade(&daemon.lifecycle_reads());
    Arc::new(move |launch, request| {
        let reads = reads.upgrade().ok_or("the daemon has stopped")?;
        let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
        sessions.ensure_crew(launch, reads.as_ref(), Some(&request.vessel), &request.role, now)
    })
}

/// Daemon-owned image build state: the owned builder's Buildx state, build
/// scratch and staged build secrets, all private to this daemon.
fn image_builder_directory(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("image-builder")
}

/// The owned BuildKit builder of this daemon (ADR 0062). Its Buildx state is
/// under the daemon state directory, so the instance is invisible to other
/// Buildx users on the host and survives daemon restarts.
fn owned_builder_settings(state_dir: &std::path::Path) -> flotilla_environment::environment::OwnedBuilderSettings {
    let directory = image_builder_directory(state_dir);
    flotilla_environment::environment::OwnedBuilderSettings {
        builder: OWNED_BUILDER_NAME.into(),
        state_directory: directory.join("buildx"),
        scratch: directory.join("scratch"),
    }
}

const OWNED_BUILDER_NAME: &str = "flotilla-images";

#[cfg(test)]
mod test_git_repo;
#[cfg(test)]
mod tests;

/// How long a start waits for a drydockd to list its providers. Socket activation may be starting
/// it, and its start waits for its hosts; one that has not answered by then is reported, not waited on.
#[cfg(unix)]
const DRYDOCKD_ANSWER: Duration = Duration::from_secs(60);

/// The condition saying which drydockds named in `daemon.toml` did not list their providers when
/// this daemon started, so it serves none of their instances.
const DRYDOCKD_UNREACHABLE: &str = "Unreachable";
/// The condition naming the instances not registered because another provider holds the name.
const DRYDOCKD_INSTANCE_NAMES: &str = "InstanceNames";

/// `[drydock]` of `daemon.toml`, with this Tender instance's own scope once Tender has named it.
type DrydockSettings<'a> = (&'a flotilla_config::drydock::DrydockConfig, watch::Receiver<Option<String>>);

/// Register each instance the drydockds `[drydock]` names list, driven through their API sockets.
/// What stood in the way is returned as the host's conditions: a drydockd that did not answer,
/// and an instance named like a provider already registered. Neither is guessed past.
#[cfg(unix)]
async fn compose_drydock(drydock: Option<DrydockSettings<'_>>, registry: &mut ProviderRegistry) -> Vec<HostCondition> {
    let Some((drydock, own_scope)) = drydock else { return Vec::new() };
    let mut unreachable = Vec::new();
    let mut clashes = Vec::new();
    for drydockd in &drydock.drydockd {
        let named = drydockd.socket.display();
        let listed = match drydock::client::Client::local(&drydockd.socket) {
            Ok(client) => {
                let api: Arc<dyn drydock::api::ProviderApi> = Arc::new(client);
                // The answer comes from another process, which a paused runtime cannot see.
                let _busy = rigging_process::busy::busy();
                match tokio::time::timeout(DRYDOCKD_ANSWER, drydock::api::ProviderApi::providers(&*api)).await {
                    Ok(Ok(declarations)) => Ok((api, declarations)),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err(format!("no answer within {}s", DRYDOCKD_ANSWER.as_secs())),
                }
            }
            Err(error) => Err(error.to_string()),
        };
        let (api, declarations) = match listed {
            Ok(listed) => listed,
            Err(reason) => {
                warn!(drydockd = %named, %reason, "drydockd did not list its providers; none of its instances are served");
                unreachable.push(format!("{named}: {reason}"));
                continue;
            }
        };
        let publication = drydockd.publication.as_ref().map(|named| {
            let scope = named.scope.clone().map_or_else(|| own_scope.clone(), |scope| watch::Sender::new(Some(scope)).subscribe());
            (scope, named.name.clone())
        });
        for declaration in declarations {
            let name = declaration.provider;
            if registry.environment_providers.contains_key(&name) {
                warn!(drydockd = %named, instance = %name, "drydock instance named like a provider already registered; not served");
                clashes.push(format!("{name} (from {named})"));
                continue;
            }
            register_drydock_provider(registry, Arc::clone(&api), name, declaration.module, publication.clone(), drydock).await;
        }
    }
    let condition = |name: &str, reason: &str, message: String| {
        HostCondition::builder()
            .condition_type(format!("{}{name}", flotilla_resources::DRYDOCKD_CONDITION_PREFIX))
            .value(ConditionValue::False)
            .reason(reason)
            .message(message)
            .observed_at(flotilla_resources::clock::now())
            // The host's other providers serve without them.
            .blocks_readiness(false)
            .blocks_forge_observation(false)
            .build()
    };
    let mut conditions = Vec::new();
    if !unreachable.is_empty() {
        let message =
            format!("no drydockd answered when this daemon started, so none of its instances are served: {}", unreachable.join("; "));
        conditions.push(condition(DRYDOCKD_UNREACHABLE, "DrydockdUnreachable", message));
    }
    if !clashes.is_empty() {
        let message = format!("drydock instances named like a provider already registered are not served: {}", clashes.join(", "));
        conditions.push(condition(DRYDOCKD_INSTANCE_NAMES, "DuplicateInstanceName", message));
    }
    conditions
}

#[cfg(not(unix))]
async fn compose_drydock(_: Option<DrydockSettings<'_>>, _: &mut ProviderRegistry) -> Vec<HostCondition> {
    Vec::new()
}

#[cfg(unix)]
async fn register_drydock_provider(
    registry: &mut ProviderRegistry,
    api: Arc<dyn drydock::api::ProviderApi>,
    name: String,
    module: String,
    publication: Option<(watch::Receiver<Option<String>>, String)>,
    settings: &flotilla_config::drydock::DrydockConfig,
) {
    use flotilla_discovery_api::{ProviderCategory, ProviderDescriptor};
    use flotilla_environment::environment::{drydock::DrydockEnvironmentProvider, EnvironmentProvider, InstanceCapture};
    let adapter: Arc<dyn EnvironmentProvider> = Arc::new(
        DrydockEnvironmentProvider::new(flotilla_drydock::api::provider_api(api), flotilla_drydock::agent::link(), name.clone(), module)
            .with_publication(publication)
            .with_lab_reach(settings.lab_reach(&name).map(|reach| (reach.hostname.clone(), reach.port)))
            .with_capture(
                settings.capture(&name).map(|capture| InstanceCapture { purser: capture.purser.clone(), private: capture.private.clone() }),
            ),
    );
    adapter.detect_readiness().await;
    registry.environment_providers.insert(name.clone(), ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, &name), adapter);
}
