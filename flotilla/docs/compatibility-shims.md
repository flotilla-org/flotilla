# Compatibility shims

A shim is code that reads a shape an older build wrote or sent: a serde `alias`, a decoder for a
retired field or variant, a stored-table rebuild, or a fallback for a missing fact an older build
never recorded. Each one is named in its comment (`Shim \`name\``) and listed here with what
retires it.

Shims go in batched cleanups, never piecemeal. A cleanup either raises an interface's oldest
version in `crates/flotilla-protocol/src/versions.rs`, retiring the shims for the versions it
drops, or removes shims for stored and authored shapes once no stored record or out-of-repo
manifest holds the old shape (`flotilla resource validate --from-store` on every host shows
this for stored records).

An optional field that an older record omits is not a shim: absent stays absent.

## Stored records

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `abandoned-crew-phase-normalize` | `crates/flotilla-resources/src/convoy.rs`, `ConvoyStatus::deserialize` | Abandoned convoys whose crew phases are still active | No stored abandoned convoy holds an active crew phase |
| `agent-adapter-baseline-fallback` | `crates/flotilla-provisioning/src/engine/host_observation.rs` | A Host status without an agent adapter baseline, compared against its adapters | Every Host status carries a baseline |
| `agentless-capability-key` | `crates/flotilla-provisioning/src/engine/host_observation.rs`, capability keys | The `agentless` capability key older SSH hosts publish | No Host status carries it |
| `bootstrap-path-annotation` | `crates/flotilla-resources/src/resource.rs`, `BOOTSTRAP_PATH_ANNOTATION`, `decode_annotations`; `crates/flotilla-charter/src/project_declaration.rs`; `crates/flotilla-admission/src/project_ops.rs` | The retired host-local bootstrap path annotation, dropped from every kind's metadata | No stored record's metadata holds it |
| `builtin-workflow-name-alias` | `crates/flotilla-resources/src/workflow_template.rs`, `current_builtin_workflow_name` | References to `single-agent-contained` and `single-agent-trusted` | No stored Project or authored manifest names them |
| `checkout-preparing-terminating-alias` | `crates/flotilla-resources/src/checkout.rs`, `CheckoutPhase` | Phases `Preparing` and `Terminating` | No stored checkout holds them |
| `clone-discovered-stored-default` | `crates/flotilla-provisioning/src/stored/clone.rs`, `CloneKind::STORED_DEFAULTS` | A clone row without `discovered`, read as not discovered | Every stored clone holds the column |
| `cloud-sandbox-env-lift` | `crates/flotilla-resources/src/environment.rs`, `CloudSandboxEnvironmentSpec::deserialize` | Controls carried in `env`, lifted into typed fields | No stored cloud sandbox spec carries them |
| `convoy-ensure-driver` | `crates/flotilla-resources/src/convoy_ensure.rs`, `ConvoyEnsureSpec::driver_ref`; `crates/flotilla-charter/src/ops_entry.rs`, `EnsureEntry::driver` | An ensure's or ops entry's `driver`, written for builds that admitted a standing role at its driver; nothing acts on it | No host runs a build that admits at the driver, and no stored ensure or ops entry names one |
| `convoy-phase-anchored-cancelled-alias` | `crates/flotilla-resources/src/convoy.rs`, `ConvoyPhase` | Phases `Anchored` and `Cancelled` | No stored convoy holds them |
| `convoy-request-role-default` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoyRequest::role` | A convoy request stored in a Message without its role | No stored Message holds such a request |
| `convoy-request-branches-default` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoyRequest::branches` | A convoy request stored in a Message without its branches | No stored Message holds such a request |
| `convoy-spec-issues-change-request` | `crates/flotilla-resources/src/convoy.rs`, `ConvoySpecRecord` | The pre-subject `issues` and `change_request` fields | No stored convoy spec holds them |
| `convoy-unstored-branches` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoySpec::branches`; `crates/flotilla-engine-convoys/src/admitting.rs`, the branch guard reading the admission document | A launch admitted before its held branches were stored | No open convoy lacks its branches |
| `convoy-unstored-role` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoySpec::role`; `crates/flotilla-engine-convoys/src/convoy_records.rs`; `crates/flotilla-engine-convoys/src/admitting.rs`, the role rule reading the admission document | A launch admitted before its role was stored | No open convoy lacks a role |
| `crew-completion-conditions-decoder` | `crates/flotilla-resources/src/workflow_template.rs`, `CrewSpecRecord` | `completion_conditions` and `completion_expectations` | No stored template or frozen convoy snapshot holds them |
| `crew-home-key-label` | `crates/flotilla-resources/src/workflow_template.rs`, `RETIRED_CREW_HOME_KEY_LABEL` | The interim caller-home label on frozen crews | No stored frozen crew carries it |
| `crew-home-keys-env` | `crates/flotilla-resources/src/credential.rs`, `RETIRED_CREW_HOME_KEYS_ENV`; `crates/flotilla-provisioning/src/stored/environment.rs` | The interim role-to-home-key map in an Environment's env | No stored Environment carries it |
| `definition-legacy-field-dot` | `crates/flotilla-store/src/definition.rs`, `legacy_field` | Definition fields with no merge entry | Retires with the old-store import |
| `docker-carrier-env-drop` | `crates/flotilla-resources/src/environment.rs`, `CloudSandboxEnvironmentSpec::deserialize` | Inputs the retired Docker carrier put in `env` | No stored spec carries them |
| `drop-convoy-quota-table` | `crates/flotilla-engine-store/src/lib.rs`, `drop_retired_tables`; `crates/flotilla-core/src/in_process/decided.rs` | The retired Convoy quota table and view | No store holds the table |
| `drop-account-binding-candidate-tables` | `crates/flotilla-engine-store/src/lib.rs`, `RETIRED_TABLES`, `drop_retired_tables`; `crates/flotilla-core/src/in_process/decided.rs` | The retired `account_binding_candidates` and `account_binding_exclusions` tables and views (#5047); an older entry's, bundle's or snapshot's rows for them are left out by the store's reader of a table this build does not declare | No store holds the tables, and no stored entry, archive bundle or snapshot carries their rows |
| `drop-misnamed-observations` | `crates/flotilla-provisioning/src/engine/observations.rs`, `drop_misnamed` | Observation records named by an encoding of their subject | No store holds a misnamed record |
| `environment-host-ref` | `crates/flotilla-resources/src/environment.rs`, `HostDirectEnvironmentSpec::host_ref`, `DockerEnvironmentSpec::host_ref` | The old host placement, read and never written | No stored environment spec holds it |
| `episode-head-sha-alias` | `crates/flotilla-resources/src/convoy.rs`, `TurnDeliveryEpisode::subject_revision` | The old name `head_sha` | No stored delivery episode holds it |
| `fulfilment-cost-class-default` | `crates/flotilla-resources/src/fulfilment_kind.rs`, `FulfilmentKindSpec::cost_class` | A FulfilmentKind without a cost class, read as owned capacity | Every stored FulfilmentKind holds one |
| `fulfilment-grant-tagged` | `crates/flotilla-resources/src/fulfilment_kind.rs`, `FulfilmentGrant::deserialize` | The old tagged grant variants | No stored FulfilmentKind holds one |
| `fulfilment-image-string` | `crates/flotilla-resources/src/host.rs`, `FulfilmentImage::deserialize` | A bare image string | No stored record holds one |
| `hold-act-cr-comment-alias` | `crates/flotilla-resources/src/workflow_template.rs`, `HoldAct::State` | `change-request-comment`, its body dropped | No stored workflow snapshot holds it |
| `host-agentless-ssh-alias` | `crates/flotilla-resources/src/host.rs`, `HostConnection::SshHost` | The old name `agentless_ssh` | No stored Host holds it |
| `host-condition-observation-default` | `crates/flotilla-resources/src/host.rs`, `StoredHostCondition` | Host conditions without an observation decision | No stored Host condition lacks one |
| `host-rust-crews-default` | `crates/flotilla-resources/src/host.rs`, `expected_concurrent_rust_crews` | A Host record without the field, read as the default | Every stored Host record holds it |
| `image-digest-alias` | `crates/flotilla-resources/src/vessel.rs`, `local_image_id` | The old name `image_digest` | No stored vessel status holds it |
| `image-pin-url-sha256` | `crates/flotilla-resources/src/image_layer.rs`, `PinRecord`, `ImagePinDigest`, `legacy_artifacts`, `is_legacy_template`; `crates/flotilla-environment/src/environment/image_dockerfile.rs`; `crates/flotilla-daemon/src/runtime/access_layer/harness.rs` | A pin with `url` and `sha256` instead of `artifacts` | No stored ImageLayer or layer manifest holds one |
| `launch-session-fallback` | `crates/flotilla-provisioning/src/engine/terminals.rs`; `crates/flotilla-provisioning/src/stored/terminal_session.rs`, `agent_session` | An agent launch declaring no session, named as the launch | No stored launch lacks one |
| `leaf-usage-address` | `crates/flotilla-protocol/src/leaf.rs`, `Usage` | Conditions on a retired usage subject, refused at admission | No stored condition names one |
| `local-image-inventory-list` | `crates/flotilla-resources/src/image_build.rs`, `LocalImageInventories`; `src/resource_validate/frozen.rs` | A host-only inventory list | No stored host inventory is a list |
| `manifest-provenance-legacy-root` | `crates/flotilla-provisioning/src/engine/provenance.rs`, `legacy_root`; `crates/flotilla-admission/src/reconcilers/convoy_ensure.rs`; `crates/flotilla-executor/src/action_support.rs` | Provenance naming the declaring host instead of its ManifestRoot | No stored definition's stamp names a host |
| `message-delivery-condition-compare` | `crates/flotilla-resources/src/message.rs`, `MessageSpec` comparison | A Message admitted without a delivery condition | No stored Message lacks one |
| `pin-policy-ref-alias` | `crates/flotilla-resources/src/convoy.rs`, `VesselPlacementPin::kind_ref` | The old name `policy_ref` | No stored convoy status holds it |
| `placement-composition-image` | `crates/flotilla-resources/src/placement.rs`, `decode_optional_image_source`, `retired_composition_image` | The `{composition: …}` image form and retired CrewImageBaseline references | No stored record holds either |
| `placement-policy-name-alias` | `crates/flotilla-protocol/src/placement.rs`, `PlacementRefusal`, `PlacementViableCandidate`, `PlacementDecision` | The old name `policy_name` | No stored placement record holds it |
| `refusal-episode-as-hold` | `crates/flotilla-resources/src/convoy.rs`, `held` | A refusal episode standing as a hold | No stored delivery holds a refusal episode |
| `retire-change-request-web-url-column` | `crates/flotilla-provisioning/src/stored/forge_observation.rs`, `register` | The retired `web_url` column, dropped on open | No store holds it |
| `retire-host-observation-tender-instance` | `crates/flotilla-provisioning/src/stored/host.rs`, `register` | The retired `tender_instance` column, dropped on open | No store holds it |
| `retire-host-observation-protocol-fingerprint` | `crates/flotilla-provisioning/src/stored/host.rs`, `register` | The retired `protocol_fingerprint` column, dropped on open | No store holds it |
| `retired-cloud-sandbox-realisation` | `crates/flotilla-resources/src/fulfilment_kind.rs`, `RetiredCloudSandbox`; `crates/flotilla-provisioning/src/stored/placement.rs` | Cloud sandbox kinds from before kinds named their drydockd | No stored FulfilmentKind holds one |
| `selector-without-harness` | `crates/flotilla-agent/src/adapter.rs`, `AgentRequirement::of_selector` | A frozen workflow's agent selector with no harness, admitted before the weighted draw (#4783); resolved by the built-in dispatch weights' likeliest choice, as the retired seeded capability table did | No stored convoy holds a workflow frozen before #4783 |
| `skill-source-moved-from` | `crates/flotilla-credentials/src/skill_trees.rs`, `SkillSource::moved_from` and `resolve_frozen_sources`; `ci/fleet-candidates/build-candidate.sh`, the tree layout's `moved_from` | A convoy's frozen skill selected at its source's location before the monorepo move (#4791): Flotilla's `skills/` in its own repository, Cleat's `skills/` in the Cleat repository. It validates and resolves at that former repository and path, which the generation's supply manifest names (#4847) | No stored convoy's frozen snapshot selects a skill at a former location; the supply manifest then drops `moved_from` |
| `stall-escalation-message` | `crates/flotilla-engine-messages/src/moot.rs`, `Tells::of` | A stall an earlier build sent a person as its seat's own message, one per stop: all but its last are withdrawn, and the last when its convoy ends | No store holds an open one |
| `supervision-message-reconstruct` | `crates/flotilla-resources/src/convoy.rs`, `supervision_message` | Stall conditions without a supervision message, whose key is reconstructed | No stored stall condition lacks one |
| `vanish-cause-bare-lost` | `crates/flotilla-state-machines/src/machines/lifecycle.rs`, `VanishCauseRecord` | A bare `Lost` vanish cause | No log holds one |
| `vessel-policy-ref-aliases` | `crates/flotilla-resources/src/vessel.rs`, `VesselSpec`, `VesselStatus` | `placement_policy_ref`, `observed_policy_ref`, `observed_policy_version` | No stored vessel holds them |
| `vessel-tearing-down-as-interrupted` | `crates/flotilla-resources/src/vessel.rs`, `VesselPhase` | The retired, unwritten `TearingDown` phase, read as Interrupted | No stored vessel holds it |
| `vessel-unstored-realisation` | `crates/flotilla-state-machines/src/machines/vessel.rs`, `VesselSpec::realisation`; `crates/flotilla-resources/src/vessel_records.rs`, `VesselRecord::realisation` and `VesselRecords::realise`; `crates/flotilla-admission/src/reconcilers/vessel_requests.rs`, each pass storing a live lease's work's realisation where it stores none | A lease placed before its realisation was stored | No live lease lacks a realisation |
| `whole-log-topic-default` | `crates/flotilla-schema/src/event.rs`, `whole_log_topic` | Log entries stored before topics | No stored log entry lacks a topic |

## Ops entries and project-map manifests

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `baseline-annotation-first` | `crates/flotilla-daemon/src/resource_manifest.rs`, `baseline_annotation` | Baselines recorded in definition annotations | No definition carries them |
| `clean-checkout-manifest-fallback` | `crates/flotilla-daemon/src/resource_manifest.rs` | Unbound manifest configuration: follows `source` at the checkout's branch and path (#4862) | Every declared manifest source has an explicit binding |
| `incidental-checkout-loading` | `crates/flotilla-admission/src/project_ops.rs` | Ops members without an explicit charter binding, loaded from a local checkout | Every Project's ops members are bound |
| `legacy-manifest-state-annotations` | `crates/flotilla-daemon/src/resource_manifest.rs`, `LEGACY_STATE_ANNOTATIONS` | State annotations written before ManifestRoot | No stored definition carries them |
| `retired-staged-image-layer` | `crates/flotilla-resources/src/image_layer.rs`, `ImageLayerResourceSpec::Retired`, `RetiredImageLayerRecord`; `crates/flotilla-provisioning/src/engine/definitions.rs` | Staged image layer records in stored ImageLayers and ops manifests | No stored ImageLayer or ops manifest holds one |

## Hosts and HTTP

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `explained-ledger-historical-fields` | `crates/flotilla-protocol/src/commands.rs`, `ExplainedDecisionLedger` | `projection_missing`, `projection_error` and `comment_url` kept for older clients | The client interface's oldest version next rises |
| `explained-binding-candidates` | `crates/flotilla-protocol/src/commands.rs`, `ExplainedAccountBinding::candidates`; `crates/flotilla-cli/src/cli.rs`, the binding's candidates when `decisions` is absent | `candidates` kept for clients before #5047, which require it, filled from the launch's decision document; a daemon before #5047, which sends no `decisions`, shown with its binding's own candidates | The client socket's oldest version is past #5047 |
| `retired-front-door-names` | `crates/flotilla-daemon/src/runtime/front_door_publication.rs`, `FrontDoorPublisher::pass` | The bare `flotilla/http` and `flotilla/http/<home>` publications of this instance's own door, withdrawn on sight | No Tender instance of the fleet holds either |
| `undesignated-front-door` | `crates/flotilla-daemon/src/fleet_members.rs`, `FleetMembers::designation`; `crates/flotilla-daemon/src/server/tender_callers.rs`, `named_caller`; `crates/flotilla-daemon/src/runtime/tender_events.rs`, `Doors::listed` | A host holding no FleetDesignation that lists homes publishes its door to the whole Trusted Group, admits every member as a host, and follows every door of its fleet | No host's store holds a FleetDesignation without homes (#4981) |
| `fleetless-host-request` | `crates/flotilla-daemon/src/server/http/mod.rs`, `fleet_refusal` | A host's replication read or command call that names no fleet (no `flotilla-fleet` header), from a build before #4980, admitted as before | Every host of the fleet sends `flotilla-fleet`: the lab has rolled past #4980 |
| `observed-store-prefix` | `src/resource_validate.rs` | Older daemons advertising the `/observed` store | No host advertises it |
| `ops-inventory-endpoint-absent` | `src/resource_validate.rs`, `ops_inventory_endpoint_absent` | Older daemons' message for an unregistered kind | Every host serves the ops inventory endpoint |
| `store-busy-message-sniff` | `src/resource_validate.rs`, `store_busy` | A busy store refusal recognised by its message text | The hosts interface carries a typed busy refusal and its oldest version reaches it |

## Vessel, CLI and agent

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `claude-2-1-287-session-log` | `crates/flotilla-connector-claude-code/src/lib.rs`, `session_log` | Claude Code 2.1.287 session logs | No host runs a 2.1.287 image |
| `claude-2-1-337-session-log` | `crates/flotilla-connector-claude-code/src/lib.rs`, `session_log` | Claude Code 2.1.337 session logs | No host runs a 2.1.337 image |
| `codex-0-160-session-log` | `crates/flotilla-connector-codex/src/lib.rs`, `session_log` | Codex 0.160.0 session logs | No host runs a 0.160.0 image |
| `codex-0-174-session-log` | `crates/flotilla-connector-codex/src/lib.rs`, `session_log` | Codex 0.174.0 session logs | No host runs a 0.174.0 image |
| `codex-notify-payload` | `crates/flotilla-agent/src/hooks.rs`; `crates/flotilla-resources/src/terminal_session.rs`, `codex_native_hooks`, `codex_completed_after` | Crews and homes installed with Codex's notify hook | No crew home or running crew uses notify |
| `pre-env-socket-vessel-identity` | `crates/flotilla-daemon/src/server/caller.rs`, `legacy_crew_identity` | Vessels that mount the main run directory instead of an environment socket | No such vessel remains |

## Host-local config

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `checkout-archive-folder-sweep` | `crates/flotilla-vcs/src/vcs.rs`, `prune_checkout_archives`, `prune_remote_checkout_archives`; `crates/flotilla-daemon/src/runtime/tasks.rs`, `run_checkout_archive_gc` archive roots and `checkout-archive-roots.json` | `.flotilla-archives/` folders checkout removal wrote before it saved work as refs (#5077) | Every host has run a build with #5077 for longer than its `checkout_archive_retention_days` (#5094) |
| `controller-idle-ms` | `crates/flotilla-config/src/provider_config.rs`, `TerminalPoolConfig`; `crates/flotilla-terminal/src/factories/cleat.rs` | The retired `controller_idle_ms` setting, unused | No host's config holds it |
| `manifests-binding-optional` | `crates/flotilla-config/src/lib.rs`, `ResourceManifestsConfig::binding` | Manifest config without a bound source | Every host's `daemon.toml` binds its manifests |
| `presentation-manager-key` | `crates/flotilla-config/src/lib.rs`, `_retired_presentation_manager` | The retired `presentation_manager` key | No host's `config.toml` holds it |
| `unrecorded-followed-bootstrap` | `crates/flotilla-admission/src/project_ops.rs`, `ProjectService::followed_checkout` | A Project registered before its host recorded the clone it follows in `project-bootstraps.toml`, resolved to the one clone of its repository among the observation roots (#4798) | Every Project registered on each host has a `project-bootstraps.toml` entry there: one registration or refresh per Project on each host |
| `tui-convoy-vessels-bindings` | `crates/flotilla-config/src/lib.rs`, `convoy_vessels` | The retired TUI binding section | No host's keybindings hold it |

## Interface versions

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `hello-without-oldest-version` | `crates/flotilla-protocol/src/versions.rs`, `VersionRange::from_hello` | A Hello without `oldest_version`, from a build before version ranges | Every interface's oldest version is past the last build without ranges |
