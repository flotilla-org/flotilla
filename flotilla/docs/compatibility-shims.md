# Compatibility shims

A shim is code that reads a shape an older build wrote or sent: a serde `alias`, a decoder for a
retired field or variant, a store moved to a new form, or a fallback for a missing fact an older build
never recorded. Each one is named in its comment (`Shim \`name\``) and listed here with what
retires it.

Shims go in batched cleanups, never piecemeal. A cleanup either raises an interface's oldest
version in `crates/flotilla-protocol/src/versions.rs`, retiring the shims for the versions it
drops, or removes shims for stored and authored shapes once no stored record or out-of-repo
manifest holds the old shape (`flotillad validate --from-store` on every host shows
this for stored records).

What was renamed is not listed here. An old name that travels is declared once, beside the definition
of what it names, with the version that brought the new one; reading and sending come from that
("Renaming something" in `CLAUDE.md`), and so does its list: `flotilla fleet old-names` shows each one, how often it
was used, and which hosts, vessels and clients still need it. The cleanup batch deletes those it says can go and raises the oldest version. Stored records
are outside that: a name one holds goes once no record or manifest holds it, and has its row below.

An optional field that an older record omits is not a shim: absent stays absent.

## Stored records

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `address-of-qualifier` | `crates/flotilla-address/src/address.rs`, `Shape::held_as`; `crates/flotilla-address/src/respell.rs`; `crates/flotilla-schema-sqlite/src/effect.rs`, `held`; `crates/flotilla-schema/src/filter.rs`, address literals; `crates/flotilla-daemon/src/server/tables/filter.rs`, `respell_conditions`; `crates/flotilla-daemon/src/server/tables.rs`, `Query::opened`; `scripts/capture-stored-corpus`, `ADDRESS_KINDS` | An artifact's address ending `of:<subject>`, as builds before flotilla-org/rigging#93's second half wrote it, read and held as `about:<subject>`, wherever an address is stored, sent or typed | No log entry or snapshot on any host holds an address ending `of:`; the log is never rewritten, so that is once every convoy, message and awaited reply written before is archived. An artifact address inside another's subject is not part of this: it is held with `of:` (`held_subject`) for as long as record names hash it |
| `admission-dispatching-principal` | `crates/flotilla-resources/src/convoy/admission.rs`, `AdmissionDocument::dispatching_principal_ref`; `crates/flotilla-resources/src/convoy_records.rs`, `ConvoyRecord::dispatcher` | The person an earlier build named in a launch's admission document (before #5696). A launch's change says who started it now; this is read only to route what waits on whoever started the convoy | No launch admitted before #5696 is open |
| `agent-adapter-baseline-fallback` | `crates/flotilla-provisioning/src/engine/host_observation.rs` | A Host status without an agent adapter baseline, compared against its adapters | Every Host status carries a baseline |
| `agentless-capability-key` | `crates/flotilla-provisioning/src/engine/host_observation.rs`, capability keys | The `agentless` capability key older SSH hosts publish | No Host status carries it |
| `clone-discovered-stored-default` | `crates/flotilla-provisioning/src/stored/clone.rs`, `CloneKind::STORED_DEFAULTS` | A clone row without `discovered`, read as not discovered | Every stored clone holds the column |
| `convoy-request-role-default` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoyRequest::role` | A convoy request stored in a Message without its role | No stored Message holds such a request |
| `convoy-request-branches-default` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoyRequest::branches` | A convoy request stored in a Message without its branches | No stored Message holds such a request |
| `convoy-unstored-branches` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoySpec::branches`; `crates/flotilla-engine-convoys/src/admitting.rs`, the branch guard reading the admission document | A launch admitted before its held branches were stored | No open convoy lacks its branches |
| `convoy-unstored-role` | `crates/flotilla-state-machines/src/machines/convoy.rs`, `ConvoySpec::role`; `crates/flotilla-engine-convoys/src/convoy_records.rs`; `crates/flotilla-engine-convoys/src/admitting.rs`, the role rule reading the admission document | A launch admitted before its role was stored | No open convoy lacks a role |
| `definition-legacy-field-dot` | `crates/flotilla-store/src/definition.rs`, `legacy_field` | Definition fields with no merge entry | Retires with the old-store import |
| `engine-store-move` | `crates/flotilla-schema-sqlite/src/moving.rs`, and the reader of kind tables it uses (`table_store.rs`); `crates/flotilla-engine-store/src/store.rs`, `settle`; `crates/flotilla-daemon/src/store_inspection.rs` and `stopped_store.rs`, which read a store not yet moved | A host's store of one table per kind, `decided.sqlite`, moved to the engine's log on the first start (#5081) | Every host has started on the log. The state backend the shared tests run on keeps the kind tables |
| `drop-misnamed-observations` | `crates/flotilla-provisioning/src/engine/observations.rs`, `drop_misnamed` | Observation records named by an encoding of their subject | No store holds a misnamed record |
| `environment-host-ref` | `crates/flotilla-resources/src/environment.rs`, `HostDirectEnvironmentSpec::host_ref`, `DockerEnvironmentSpec::host_ref` | The old host placement, read and never written | No stored environment spec holds it |
| `launch-session-fallback` | `crates/flotilla-provisioning/src/engine/terminals.rs`; `crates/flotilla-provisioning/src/stored/terminal_session.rs`, `agent_session` | An agent launch declaring no session, named as the launch | No stored launch lacks one |
| `legacy-environment-input` | `crates/flotilla-discovery/src/registry.rs`, `EnvironmentProviderRegistry::resolve_legacy`, `ProviderSet::select_legacy_input` and `for_legacy_input` | An environment spec without its provider instance, or with its historical label, resolved to the one provider on its host that accepts its input | No stored environment spec omits its provider instance |
| `manifest-provenance-legacy-root` | `crates/flotilla-provisioning/src/engine/provenance.rs`, `legacy_root`; `crates/flotilla-admission/src/homes.rs`; `crates/flotilla-executor/src/action_support.rs` | Provenance naming the declaring host instead of its ManifestRoot | No stored definition's stamp names a host |
| `poll-file-issues` | `crates/flotilla-forge-github/src/github_poll.rs`, `PollState::issues` | Nothing: an empty `issues` is written to the pull request poll's cache file because a build before #5701 refuses a file without it, and would observe no pull request after a rollback | No host rolls back to a build before #5701 |
| `provision-environment-kind` | `crates/flotilla-provisioning/src/stored/account.rs`, `ProvisionSpec::environment_kind`; `crates/flotilla-provisioning/src/engine/account.rs`, `provision_spec` | An AccountProvision's environment kind, which builds before #5945 showed and still require: written empty, and never read | No host runs, or rolls back to, a build that requires it |
| `retire-resolution-by` | `crates/flotilla-provisioning/src/stored/manifest_root.rs`, `register` | The retired `by` column of a ManifestRoot's resolutions, dropped on open: the resolution's change says who made it (#5696) | No store holds it |
| `retire-started-by` | `crates/flotilla-state-machines/src/stored.rs`, `retire_started_by` | The retired `started_by_*` columns of convoys and sessions, dropped on open: a record's maker says who started it (#5696) | No store holds them |
| `retire-change-request-web-url-column` | `crates/flotilla-provisioning/src/stored/forge_observation.rs`, `register` | The retired `web_url` column, dropped on open | No store holds it |
| `retire-host-observation-tender-instance` | `crates/flotilla-provisioning/src/stored/host.rs`, `register` | The retired `tender_instance` column, dropped on open | No store holds it |
| `retire-host-observation-protocol-fingerprint` | `crates/flotilla-provisioning/src/stored/host.rs`, `register` | The retired `protocol_fingerprint` column, dropped on open | No store holds it |
| `retire-host-observation-codex-central-login` | `crates/flotilla-provisioning/src/stored/host.rs`, `register` | The retired `codex_central_login` column, dropped on open | No store holds it |
| `retired-cloud-sandbox-realisation` | `crates/flotilla-resources/src/fulfilment_kind.rs`, `RetiredCloudSandbox`; `crates/flotilla-provisioning/src/stored/placement.rs` | Cloud sandbox kinds from before kinds named their drydockd | No stored FulfilmentKind holds one |
| `selector-without-harness` | `crates/flotilla-agent/src/adapter.rs`, `AgentRequirement::of_selector` | A frozen workflow's agent selector with no harness, admitted before the weighted draw (#4783); resolved by the built-in dispatch weights' likeliest choice, as the retired seeded capability table did | No stored convoy holds a workflow frozen before #4783 |
| `skill-source-moved-from` | `crates/flotilla-credentials/src/skill_trees.rs`, `SkillSource::moved_from` and `resolve_frozen_sources`; `ci/fleet-candidates/build-candidate.sh`, the tree layout's `moved_from` | A convoy's frozen skill selected at its source's location before the monorepo move (#4791): Flotilla's `skills/` in its own repository, Cleat's `skills/` in the Cleat repository. It validates and resolves at that former repository and path, which the generation's supply manifest names (#4847) | No stored convoy's frozen snapshot selects a skill at a former location; the supply manifest then drops `moved_from` |
| `stall-escalation-message` | `crates/flotilla-engine-messages/src/moot.rs`, `Tells::of` | A stall an earlier build sent a person as its seat's own message, one per stop: all but its last are withdrawn, and the last when its convoy ends | No store holds an open one |
| `standing-ensured-from` | `crates/flotilla-admission/src/convoy_admission.rs`, `ensured_from` | Nothing: it is written, not read. A standing convoy's admission still names a `ConvoyEnsure`, by which the build before #5633's switch tells a standing convoy | No host runs a build that has the `ConvoyEnsure` kind |
| `vanish-cause-bare-lost` | `crates/flotilla-state-machines/src/machines/lifecycle.rs`, `VanishCauseRecord` | A bare `Lost` vanish cause | No log holds one |
| `vessel-unstored-realisation` | `crates/flotilla-state-machines/src/machines/vessel.rs`, `VesselSpec::realisation`; `crates/flotilla-resources/src/vessel_records.rs`, `VesselRecord::realisation` and `VesselRecords::realise`; `crates/flotilla-admission/src/reconcilers/vessel_requests.rs`, each pass storing a live lease's work's realisation where it stores none | A lease placed before its realisation was stored | No live lease lacks a realisation |
| `whole-log-topic-default` | `crates/flotilla-schema/src/event.rs`, `whole_log_topic` | Log entries stored before topics | No stored log entry lacks a topic |
| `started-by-session` | `crates/flotilla-schema/src/event.rs`, `Event::made_by`; `crates/flotilla-schema-sqlite/src/engine_state/codec.rs`, the snapshot's reader | A convoy or session an earlier build made, whose change does not say who asked: its `started_by_session` is read as who made it | No log entry on any host holds one: the log is never rewritten |
| `turn-without-endings` | `crates/flotilla-messaging/src/framing.rs`, `read_turn` and `without_endings`; `crates/flotilla-daemon/src/runtime/{typed_prompt,given_turns,primitives}.rs`, which match a typed turn's text in either framing | A crew turn typed by a build that did not mark where each message ends, in a transcript or typed and not yet confirmed as the daemon is replaced | No saved transcript holds such a turn |

## Ops entries and project-map manifests

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `baseline-annotation-first` | `crates/flotilla-daemon/src/resource_manifest.rs`, `baseline_annotation` | Baselines recorded in definition annotations | No definition carries them |
| `charter-people` | `crates/flotilla-resources/src/fleet_designation.rs`, `FleetDesignationSpec::people`, and what reads it: `crates/flotilla-daemon/src/fleet_members.rs`, `crates/flotilla-muster/src/people.rs` (`Charter::listed`, the rosters exchanged before a fleet moves) and `crates/flotilla-people/src/machine.rs` (`charter`) | A fleet's people listed in its charter, by name and Tender instance (#5370) | Every fleet's charter has a `roster` |
| `charter-person-principal` | `crates/flotilla-resources/src/message_inbox.rs`, `person_name` and `charter_person`, which `RoleDefinition::holder` and `SupervisionTarget::declared` read through | `principal:<name>`, the old spelling of the person who holds a role or supervises, read as `person:<name>` (#5696) | No charter, ops entry, stored definition or open convoy's frozen workflow holds it |
| `clean-checkout-manifest-fallback` | `crates/flotilla-daemon/src/resource_manifest.rs` | Unbound manifest configuration: follows `source` at the checkout's branch and path (#4862) | Every declared manifest source has an explicit binding |
| `incidental-checkout-loading` | `crates/flotilla-admission/src/project_ops.rs` | Ops members without an explicit charter binding, loaded from a local checkout | Every Project's ops members are bound |
| `ops-ensure-kebab-aliases` | `crates/flotilla-charter/src/ops_entry.rs`, `EnsureBody` | `escalation-reason` and `presents-as`, the kebab-case spellings of `escalation_reason` and `presents_as` | No ops entry spells them so |

## Hosts and HTTP

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `caller-principal` | `crates/flotilla-protocol/src/caller.rs`, `WireCaller` | A host before `HOSTS_NAME_WHO_ASKED`, which says who asks by a principal and by the session a start records, and reads nothing else: both are written beside `by`, and read where `by` is absent (#5696) | The `hosts` interface's oldest version reaches `HOSTS_NAME_WHO_ASKED` |
| `convoy-row-initializing` | `crates/flotilla-protocol/src/result_set.rs`, `ConvoyRow::initializing` | Sent as false for older clients, which refuse a row without it; nothing reads it | The client interface's oldest version next rises |
| `explained-ledger-historical-fields` | `crates/flotilla-protocol/src/commands.rs`, `ExplainedDecisionLedger` | `projection_missing`, `projection_error` and `comment_url` kept for older clients | The client interface's oldest version next rises |
| `explained-provision-environment-kind` | `crates/flotilla-protocol/src/commands.rs`, `ExplainedAccountProvision::environment_kind` | Sent empty for clients before #5945, which require it; nothing shows it | The client interface's oldest version next rises |
| `explained-binding-candidates` | `crates/flotilla-protocol/src/commands.rs`, `ExplainedAccountBinding::candidates`; `crates/flotilla-cli/src/cli.rs`, the binding's candidates when `decisions` is absent | `candidates` kept for clients before #5047, which require it, filled from the launch's decision document; a daemon before #5047, which sends no `decisions`, shown with its binding's own candidates | The client socket's oldest version is past #5047 |
| `retired-front-door-names` | `crates/flotilla-daemon/src/runtime/front_door_publication.rs`, `FrontDoorPublisher::pass` | The bare `flotilla/http` and `flotilla/http/<home>` publications of this instance's own door, withdrawn on sight | No Tender instance of the fleet holds either |
| `tender-without-audience` | `crates/flotilla-daemon/src/runtime/tender_link.rs`, `TenderLink::admit` | A Tender with no `/v1/audience`, which lists no `requested_audience`: a publication is withdrawn and published again to a changed audience, told by what this daemon last published | Every host's Tender has `/v1/audience` (#5546) |
| `fleetless-host-request` | `crates/flotilla-daemon/src/server/http/mod.rs`, `fleet_refusal` | A host's replication read or command call that names no fleet (no `flotilla-fleet` header), from a build before #4980, admitted as before | Every host of the fleet sends `flotilla-fleet`: the lab has rolled past #4980 |
| `table-cursor-without-position` | `crates/flotilla-daemon/src/server/tables/live.rs`, `Back::of` | A table subscription's `cursor` with no `position`, from a client before #5913: it resumes only where the `sequence` has not moved, and otherwise gets every row again. Named queries and the tables a host reads from its memory give no `position`, so it stays theirs | Every table a client can watch gives a `position`, and every surface sends it |
| `interactive-deadline-store-busy` | `crates/flotillad/src/validate.rs`, `STORE_BUSY_INTERACTIVE_MESSAGE` | The refusal of a request that ran out of time, as a daemon before #6002 words it: a busy store | The hosts interface's oldest version is past #6002 |
| `store-busy-message-sniff` | `crates/flotillad/src/validate.rs`, `store_busy` | A busy store refusal recognised by its message text | The hosts interface carries a typed busy refusal and its oldest version reaches it |

## Vessel, CLI and agent

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `cleat-draft-set-aside` | `crates/flotilla-terminal/src/cleat.rs`, `cannot_set_aside`, and the drafts `crates/flotilla-terminal/src/drafts.rs` holds in memory | A Cleat whose program or daemon does not know `clear-composer --set-aside`: the draft is only cleared, and typed back from memory | No host or vessel runs a Cleat without `restore-composer` |
| `cleat-packets` | `cleat/crates/cleat-protocol/src/codec.rs` and `src/packet/framing.rs`; `cleat/crates/cleat-client/src/speech.rs`, `mod packets`, and `src/handshake.rs`, `agree_packets`; `cleat/crates/cleat/src/session_line.rs`, `Speech::Packets`; the `packets` Cargo feature | A Cleat daemon or client from before protocol 17, which speaks postcard packets. A client emulates the right to type without a size vote for it, and refuses to state a limit to it (flotilla-org/cleat#437) | No host, vessel or Wheelhouse runs a Cleat before protocol 17, and `cleat attach`, `watch`, `packets` and activity subscriptions speak the compact format |
| `cleat-numbered-daemons` | `crates/flotilla-terminal/src/cleat.rs`, `RECORDING_PRUNE_SCRIPT` and `recording_daemons` | A Cleat that gives each process a directory of its own, `<name>@N`, and retains recordings only in dead ones (flotilla-org/cleat#439) | No host or vessel has a `<name>@N` directory in a Cleat runtime root; Cleat's own import of them (`cleat/crates/cleat/src/numbered_layout.rs`) retires at the same time |
| `claude-2-1-337-session-log` | `crates/flotilla-connector-claude-code/src/lib.rs`, `session_log` | Claude Code 2.1.337 session logs | No host runs a 2.1.337 image |
| `drydock-declaration-untold` | `crates/flotilla-environment/src/environment/drydock/observations.rs`, `UNTOLD_DECLARATION` | A `drydockd` whose hello does not say `tells_declarations`: what each of its instances declares is asked again every five seconds | Every `drydockd` that `flotillad` uses tells of a changed declaration |
| `drydock-room-untold` | `crates/flotilla-environment/src/environment/drydock/room.rs`, `Reports::start` | A `drydockd` from before `/v1/room` (#6123), which answers that it does not know the route: it is asked again on its next connection, and a vessel waiting on it is otherwise woken only by the daemon's own releases | Every `drydockd` that `flotillad` uses serves `/v1/room` |
| `feeder-exit-untold` | `crates/flotilla-daemon/src/runtime/fearnought.rs`, `exit` | A Fearnought server from before `GET /feeders/{id}?until=exited`, which refuses the wait: its feeder is asked after again on the retry backoff, and its exit is found up to five minutes late | No vessel runs such a server |
| `resource-validate-handoff` | `src/cli/resource.rs`, `run_validate`; `crates/flotilla-client/src/sibling.rs`, `hand_off_to_daemon_binary` | `flotilla resource validate`, which runs the `flotillad validate` beside it, for scripts from before that command | Every host's installed generation, and every release tool an operator keeps outside one, calls `flotillad validate` |
| `agent-hello-without-versions` | `drydock/crates/drydock-agent/src/lib.rs` at the repository root, `Hello::spoken` | A vessel agent whose hello states no `versions`, from a release before they were stated: version 1 if it lists `activity`, refused otherwise | No `drydockd` that `flotillad` uses installs such an agent, and no vessel runs one |
| `container-without-tools-mount` | `crates/flotilla-daemon/src/runtime/environments.rs`, `reconcile_provisioned_environment` | A Docker container made before the host's tools were mounted (#5626), sent them through its agent instead | No host runs a container made by such a build |
| `codex-0-174-session-log` | `crates/flotilla-connector-codex/src/lib.rs`, `session_log` | Codex 0.174.0 session logs | No host runs a 0.174.0 image |
| `opencode-unlogged-home` | `crates/flotilla-daemon/src/runtime/restore.rs`, `Home::unlogged` | The home of an OpenCode crew started by a build before #6072, which has its sessions and no log of them: it is resumed as it is, and its feeder writes the log | No host resumes an OpenCode crew that such a build started |

## Host-local config

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `checkout-archive-folder-sweep` | `crates/flotilla-vcs/src/vcs.rs`, `prune_checkout_archives`, `prune_remote_checkout_archives`; `crates/flotilla-daemon/src/runtime/tasks.rs`, `run_checkout_archive_gc` archive roots and `checkout-archive-roots.json` | `.flotilla-archives/` folders checkout removal wrote before it saved work as refs (#5077) | Every host has run a build with #5077 for longer than its `checkout_archive_retention_days` (#5094) |
| `manifests-binding-optional` | `crates/flotilla-config/src/lib.rs`, `ResourceManifestsConfig::binding` | Manifest config without a bound source | Every host's `daemon.toml` binds its manifests |
| `unrecorded-followed-bootstrap` | `crates/flotilla-admission/src/project_ops.rs`, `ProjectService::followed_checkout` | A Project registered before its host recorded the clone it follows in `project-bootstraps.toml`, resolved to the one clone of its repository among the observation roots (#4798) | Every Project registered on each host has a `project-bootstraps.toml` entry there: one registration or refresh per Project on each host |
| `client-spawn-lock` | `ci/fleet-candidates/generation_validation.py`, `begin_daemon_install` | The `<socket>.lock` a client that starts a daemon by itself holds while it does; the installer takes it before publishing its marker, so an install waits for one | No installed generation's clients start a daemon by themselves |

## Interface versions

| Shim | Where | Accepts | Retires when |
|---|---|---|---|
| `hello-without-oldest-version` | `crates/flotilla-protocol/src/versions.rs`, `VersionRange::from_hello` | A Hello without `oldest_version`, from a build before version ranges | Every interface's oldest version is past the last build without ranges |
| `hosts-without-unreadable-code` | `crates/flotilla-daemon/src/runtime/front_door_call.rs`, `FrontDoorCalls::call` | A home whose build refuses a command it cannot read as any bad request, without `unreadable_command`: a bad request from it is taken to mean that, and the caller is told to update it (#5633) | The `hosts` interface's oldest version reaches `HOSTS_NAME_UNREADABLE` |
