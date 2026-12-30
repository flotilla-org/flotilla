//! Convoy admission and project/workflow declaration commands.
//!
//! Handlers use the capability-owned port below; the composition root supplies
//! orchestration collaborators and shares their existing state.
use flotilla_daemon_api::action_support::empty_repo_identity;
use std::collections::BTreeMap;

use flotilla_protocol::Command;
use flotilla_protocol::CommandAction;
use flotilla_protocol::CommandValue;
use flotilla_protocol::ConvoyStartIntent;
use flotilla_protocol::DaemonEvent;
use flotilla_protocol::PlacementDecision;
use flotilla_protocol::PrincipalRef;
use flotilla_resources::normalize_project_spec;
use flotilla_resources::DeclaredRole;
use flotilla_resources::InputMeta;
use flotilla_resources::ResourceError;
use flotilla_store::kind_ports::ApplyMeta;

use crate::convoy_admission::normalize_convoy_start_intent;
use crate::convoy_admission::validate_convoy_name;
use crate::convoy_admission::ConvoyAdmission;
use crate::convoy_admission::ConvoyCreateAdmission;
use crate::convoy_admission::ConvoyStartTask;
use crate::convoy_admission::{resolve_and_validate_workflow_credentials, GithubAccess};
use crate::project_ops::is_declaration_backed_project;
use crate::project_ops::validate_project_name;
use crate::project_ops::{ProjectService, Refreshed, RepositoriesNotReady, RolesOutcome, RolesTaken};
use crate::reconcilers::standing::StandingReconciler;
use crate::standing::StandingConvoyAdmission;
use crate::support::{
    adopted_checkout_spec, parse_and_validate_workflow_template_yaml, parse_project_yaml, placement_target_host, AdoptedCheckoutRequest,
};
use flotilla_resources::convoy_address::convoy_record_name;

/// Command handlers borrowing admission state and the host repository port; the kinds they read
/// and write are admission's.
pub struct AdmissionActions<'a> {
    pub port: &'a dyn crate::project_ops::ProjectOperations,
    pub namespace: &'a std::sync::RwLock<String>,
    pub admission: &'a ConvoyAdmission,
    pub events: flotilla_daemon_api::action_events::ActionEvents<'a>,
}

/// The start of `intent` by `principal`, or by `acting_namespace`'s own, as its admission runs
/// it; `Err` is why the intent makes none.
pub fn start_task(
    command_id: u64,
    acting_namespace: &str,
    intent: &ConvoyStartIntent,
    principal: Option<&PrincipalRef>,
) -> Result<ConvoyStartTask, String> {
    let intent = normalize_convoy_start_intent(intent.namespace.as_deref().unwrap_or(acting_namespace), intent)?;
    let principal = principal.cloned().unwrap_or_else(|| PrincipalRef::implicit_for_namespace(acting_namespace));
    Ok(ConvoyStartTask::builder().command_id(command_id).intent(intent).dispatching_principal_ref(principal).build())
}

/// What a start of `intent` by `principal` would use and refuse: nothing is admitted, and the
/// preview waits for no home.
pub async fn preview(
    admission: &ConvoyAdmission,
    acting_namespace: &str,
    intent: &ConvoyStartIntent,
    principal: Option<&PrincipalRef>,
) -> Result<serde_json::Value, String> {
    // Naming no project previews a start in the fleet's own, which the preview resolves.
    let normalized = match intent.project_ref.is_empty() {
        true => Ok(intent.clone()),
        false => normalize_convoy_start_intent(intent.namespace.as_deref().unwrap_or(acting_namespace), intent),
    };
    let preview = match normalized {
        Ok(intent) => {
            let principal = principal.cloned().unwrap_or_else(|| PrincipalRef::implicit_for_namespace(acting_namespace));
            let namespace = intent.namespace.as_deref().unwrap_or(acting_namespace);
            admission.preview_convoy_start(namespace, &intent, &principal).await
        }
        Err(reason) => crate::preview::refused(reason),
    };
    serde_json::to_value(preview).map_err(|error| error.to_string())
}

impl AdmissionActions<'_> {
    async fn provisioning_namespace(&self) -> String {
        flotilla_daemon_api::action_namespace::provisioning_namespace(self.namespace)
    }

    /// Finishes a convoy start or create; a refusal is logged with the message its caller gets.
    fn finish_admission(&self, id: u64, identity: flotilla_protocol::RepoIdentity, result: CommandValue) {
        if let CommandValue::Error { message } = &result {
            tracing::warn!(command_id = id, %message, "convoy admission refused");
        }
        self.events.finish(id, identity, result);
    }
    /// Rolls a standing convoy homed here (#5633).
    pub async fn execute_action_convoy_roll(
        &self,
        id: u64,
        command: &Command,
        standing: &StandingReconciler,
        admission: &dyn StandingConvoyAdmission,
    ) -> Result<u64, String> {
        let CommandAction::ConvoyRoll { namespace, name } = &command.action else {
            return Err("ConvoyRoll action selected the wrong handler".into());
        };
        let identity = self.events.start(id, command.description().to_string());
        let namespace = match namespace {
            Some(namespace) => namespace.clone(),
            None => self.provisioning_namespace().await,
        };
        let result = match flotilla_store::resolve_rolled_convoy(self.admission.kinds().crews.as_ref(), name) {
            Ok(convoy) => match standing.roll(admission, &namespace, convoy.name()).await {
                Ok(message) => CommandValue::ResourceReconciled { resource_kind: "Convoy".into(), name: name.clone(), message },
                Err(message) => CommandValue::Error { message },
            },
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    /// Applies the standing roles a project's git declares, sent by the host that reads them
    /// (#5633).
    pub async fn execute_action_standing_roles_declare(
        &self,
        id: u64,
        command: &Command,
        standing: &StandingReconciler,
    ) -> Result<u64, String> {
        let CommandAction::StandingRolesDeclare { namespace, project, host, roles } = &command.action else {
            return Err("StandingRolesDeclare action selected the wrong handler".into());
        };
        let identity = self.events.start(id, command.description().to_string());
        let roles = roles.iter().cloned().map(DeclaredRole::from).collect::<Vec<_>>();
        let result = match standing.declare(namespace, project, host, &roles, self.port).await {
            Ok(RolesTaken { changes, unapplied }) => CommandValue::StandingRolesDeclared { changes, unapplied },
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    pub async fn execute_action_convoy_rebind(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ConvoyRebind { namespace, name, role, account } = &command.action else {
            return Err("ConvoyRebind action selected the wrong handler".to_string());
        };
        let identity = self.events.start(id, command.description().to_string());
        let namespace = match namespace {
            Some(namespace) => namespace.clone(),
            None => self.provisioning_namespace().await,
        };
        let result = match flotilla_store::resolve_convoy_record(self.admission.kinds().crews.as_ref(), name) {
            Ok(record) => match self.admission.rebind_account(&namespace, &record, role, account.as_deref()).await {
                Ok(binding) => CommandValue::AccountRebound {
                    convoy: name.clone(),
                    role: role.clone(),
                    credential: binding.credential.0.to_string(),
                    account: binding.account.clone(),
                    selection: binding.describe_selection(),
                },
                Err(message) => CommandValue::Error { message },
            },
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    pub async fn execute_action_convoy_start(
        &self,
        id: u64,
        command: &Command,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let CommandAction::ConvoyStart { intent } = &command.action else {
            return Err("ConvoyStart action selected the wrong handler".to_string());
        };
        let identity = self.events.start(id, command.description().to_string());
        let refused = match start_task(id, &self.provisioning_namespace().await, intent, dispatching_principal_ref.as_ref()) {
            Ok(task) => match self.port.spawn_convoy_start(task) {
                true => return Ok(id),
                false => "convoy start worker is unavailable".to_string(),
            },
            Err(message) => message,
        };
        self.finish_admission(id, identity, CommandValue::Error { message: refused });
        Ok(id)
    }

    /// What a start of the command's intent would use and refuse, answered at once: nothing is
    /// admitted, and the preview waits for no home.
    pub async fn execute_action_convoy_preview(
        &self,
        id: u64,
        command: &Command,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let CommandAction::ConvoyPreview { intent } = &command.action else {
            return Err("ConvoyPreview action selected the wrong handler".to_string());
        };
        let identity = self.events.start(id, command.description().to_string());
        let namespace = self.provisioning_namespace().await;
        let result = match preview(self.admission, &namespace, intent, dispatching_principal_ref.as_ref()).await {
            Ok(preview) => CommandValue::ConvoyPreviewed { preview },
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    pub async fn execute_action_convoy_create(
        &self,
        id: u64,
        command: &Command,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let dispatching_principal_ref = dispatching_principal_ref.clone();
        if let CommandAction::ConvoyCreate { name, workflow_ref, inputs, r#ref, project_ref, placement_policy, adopted_checkout } =
            &command.action
        {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let namespace = self.provisioning_namespace().await;
            let role = name.clone();
            // A convoy belongs to the project it names; its repositories come from that project.
            if project_ref.trim().is_empty() {
                let message = format!("convoy `{role}` names no project: pass --project <name>");
                self.finish_admission(id, empty_identity, CommandValue::Error { message });
                return Ok(id);
            }
            let project_identity = project_ref.as_str();
            if let Err(message) = validate_convoy_name(&role) {
                let result = CommandValue::Error { message };
                self.finish_admission(id, empty_identity, result);
                return Ok(id);
            }
            let kinds = self.admission.kinds();
            // The launch is named before anything keyed by it is written.
            let record_name = match self.admission.reserve_launch(&convoy_record_name()).await {
                Ok(launch) => launch,
                Err(message) => {
                    self.finish_admission(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let name = &record_name;
            let mut workflow = match kinds
                .workflow_templates
                .get_read(&namespace, workflow_ref)
                .await
                .map(|source| source.object)
                .map_err(|error| format!("workflow template {workflow_ref}: {error}"))
            {
                Ok(workflow) => workflow,
                Err(message) => {
                    self.finish_admission(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let repositories = match self.admission.snapshot_project_repositories(&namespace, project_ref, None).await {
                Ok(repositories) => repositories,
                Err(RepositoriesNotReady { message, .. }) => {
                    self.finish_admission(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let mut r#ref = r#ref.clone();
            let adopted_checkout = match adopted_checkout {
                Some(path) => {
                    let adopted_result = async {
                        let inspection = self.port.inspect_repository_path(path.as_ref(), None).await?;
                        let repo_ref = inspection.spec.key();
                        // Refused before the checkout's record is written: a refused create leaves nothing behind.
                        if !repositories.iter().any(|repository| repository.repo_ref == repo_ref) {
                            return Err(format!("adopted checkout repository {repo_ref} is not part of project {project_ref}"));
                        }
                        let git_ref = r#ref.as_deref().unwrap_or(&inspection.checkout.git_ref);
                        let (checkout_ref, spec) = adopted_checkout_spec(
                            &*kinds.repositories,
                            AdoptedCheckoutRequest::builder()
                                .namespace(&namespace)
                                .convoy_name(name)
                                .checkout_path(&inspection.checkout.path)
                                .repository_spec(&inspection.spec)
                                .git_ref(git_ref)
                                .host_ref(&inspection.checkout.host_ref)
                                .build(),
                        )
                        .await?;
                        Ok::<_, String>((repo_ref, checkout_ref, spec, git_ref.to_string()))
                    }
                    .await;
                    match adopted_result {
                        Ok((repo_ref, checkout_ref, spec, inferred_ref)) => {
                            r#ref.get_or_insert(inferred_ref);
                            Some((repo_ref, checkout_ref, spec))
                        }
                        Err(message) => {
                            let result = CommandValue::Error { message };
                            self.finish_admission(id, empty_identity, result);
                            return Ok(id);
                        }
                    }
                }
                None => None,
            };
            let mut adopted_checkout_refs = BTreeMap::new();
            let mut adopted_checkout_spec = None;
            if let Some((repo_ref, checkout_ref, spec)) = adopted_checkout {
                adopted_checkout_refs.insert(repo_ref, checkout_ref);
                adopted_checkout_spec = Some(spec);
            }
            // An adopted checkout is worked in as it is, so its repository needs nothing of the host.
            let needed = repositories
                .iter()
                .filter(|repository| !adopted_checkout_refs.contains_key(&repository.repo_ref))
                .cloned()
                .collect::<Vec<_>>();
            let mut placement = match self
                .admission
                .resolve_created_convoy_placement(&namespace, project_identity, &needed, &workflow.spec, placement_policy.as_deref())
                .await
            {
                Ok(placement) => placement,
                Err(message) => {
                    self.finish_admission(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let credential_result = resolve_and_validate_workflow_credentials(
                &kinds.account_access(self.admission.account_declarations()),
                &namespace,
                Some(project_identity),
                &repositories,
                placement.selected.as_ref(),
                &mut workflow.spec,
                // A create names no promises, so its task crew owes no pull request.
                GithubAccess::of(workflow_ref, &[]),
            )
            .await;
            if let Err(message) = credential_result {
                self.finish_admission(id, empty_identity, CommandValue::Error { message });
                return Ok(id);
            }
            let frozen = match placement.selected.as_ref() {
                Some(selected) => match crate::support::frozen_provider(&*kinds.hosts, &namespace, selected).await {
                    Ok(frozen) => frozen,
                    Err(message) => {
                        self.finish_admission(id, empty_identity, CommandValue::Error { message });
                        return Ok(id);
                    }
                },
                None => Default::default(),
            };
            let placement_decision = match placement.selected.as_ref() {
                Some(selected) => match placement_target_host(&*kinds.hosts, &namespace, selected).await {
                    Ok(target_host) => Some(PlacementDecision {
                        provider_instance: crate::support::provider_instance(selected).map(str::to_owned),
                        provider_workspace_root: frozen.workspace_root,
                        provider_storage_host: frozen.storage_host,
                        provider_capture: frozen.capture,
                        minimal_alternatives: Vec::new(),
                        escalation_reason: None,
                        kind: selected.metadata.name.clone(),
                        target_host,
                        refused_candidates: placement.refused_candidates.clone(),
                        viable_not_selected: placement.viable_not_selected.clone(),
                        allocation: placement.allocation.clone(),
                    }),
                    Err(message) => {
                        self.finish_admission(id, empty_identity, CommandValue::Error { message });
                        return Ok(id);
                    }
                },
                None => None,
            };
            let (vessel_placements, image_builds) = match self
                .admission
                .join_convoy_placement_builds(&namespace, project_identity, &workflow.spec, &mut placement, placement_decision.as_ref())
                .await
            {
                Ok(vessel_placements) => vessel_placements,
                Err(message) => {
                    self.finish_admission(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let result = self
                .admission
                .admit_created_convoy(
                    ConvoyCreateAdmission::builder()
                        .namespace(&namespace)
                        .name(name)
                        .role(&role)
                        .workflow_ref(workflow_ref)
                        .workflow(&workflow.spec)
                        .placement(placement)
                        .maybe_placement_decision(placement_decision)
                        .inputs(inputs)
                        .repositories(repositories)
                        .maybe_source_ref(r#ref)
                        .project_ref(project_ref.clone())
                        .adopted_checkout_refs(adopted_checkout_refs)
                        .maybe_adopted_checkout(adopted_checkout_spec)
                        .maybe_dispatching_principal_ref(dispatching_principal_ref)
                        .vessel_placements(vessel_placements)
                        .image_builds(image_builds)
                        .build(),
                )
                .await;
            self.finish_admission(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyCreate action selected the wrong handler".to_string())
    }

    pub async fn execute_action_workflow_template_apply(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::WorkflowTemplateApply { name, spec_yaml } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let namespace = self.provisioning_namespace().await;
            // An apply creates or updates the definition, and refuses a built-in's
            // name (#3824 layer 2a) rather than storing a copy the built-in would shadow.
            let templates = &self.admission.kinds().workflow_templates;
            let result = match parse_and_validate_workflow_template_yaml(spec_yaml) {
                Ok(spec) => {
                    let meta = InputMeta::builder().name(name.clone()).build();
                    let outcome = templates.apply(&namespace, ApplyMeta::of(&meta), spec).await.map(|_| ());
                    match outcome {
                        Ok(()) => CommandValue::WorkflowTemplateApplied { name: name.clone() },
                        Err(err) => CommandValue::Error { message: err.to_string() },
                    }
                }
                Err(err) => CommandValue::Error { message: err },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("WorkflowTemplateApply action selected the wrong handler".to_string())
    }

    pub async fn execute_action_project_add(&self, id: u64, command: &Command, projects: &ProjectService<'_>) -> Result<u64, String> {
        if let CommandAction::ProjectAdd { target, name, display_name, remote } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = match projects.project_add(target, name.as_deref(), display_name.as_deref(), remote.as_deref()).await {
                Ok(name) => CommandValue::ProjectAdded { name },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ProjectAdd action selected the wrong handler".to_string())
    }

    pub async fn execute_action_project_apply(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ProjectApply { name, spec_yaml } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let namespace = self.provisioning_namespace().await;
            let projects = &self.admission.kinds().projects;
            let result = match validate_project_name(name).and_then(|_| parse_project_yaml(spec_yaml)) {
                Ok(spec) => match normalize_project_spec(spec) {
                    Ok(spec) => {
                        let outcome = match projects.get(&namespace, name).await {
                            Ok(existing) if is_declaration_backed_project(&existing) => {
                                Err(format!("project {name} is managed by a declaration; use project refresh to update it"))
                            }
                            Ok(existing) => projects
                                .apply(&namespace, ApplyMeta::of(&InputMeta::from(&existing.metadata)), spec)
                                .await
                                .map(|_| ())
                                .map_err(|error| error.to_string()),
                            Err(ResourceError::NotFound { .. }) => projects
                                .apply(&namespace, ApplyMeta::of(&InputMeta::builder().name(name.clone()).build()), spec)
                                .await
                                .map(|_| ())
                                .map_err(|error| error.to_string()),
                            Err(error) => Err(error.to_string()),
                        };
                        match outcome {
                            Ok(()) => CommandValue::ProjectApplied { name: name.clone() },
                            Err(message) => CommandValue::Error { message },
                        }
                    }
                    Err(message) => CommandValue::Error { message },
                },
                Err(err) => CommandValue::Error { message: err },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ProjectApply action selected the wrong handler".to_string())
    }

    pub async fn execute_action_project_register(&self, id: u64, command: &Command, projects: &ProjectService<'_>) -> Result<u64, String> {
        if let CommandAction::ProjectRegister { target } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = match projects.project_register(target).await {
                Ok(registration) => CommandValue::ProjectRegistered {
                    name: registration.name,
                    members: registration.members,
                    moved_from: registration.moved_from.map(|path| path.display().to_string()),
                },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ProjectRegister action selected the wrong handler".to_string())
    }

    pub async fn execute_action_project_refresh(&self, id: u64, command: &Command, projects: &ProjectService<'_>) -> Result<u64, String> {
        if let CommandAction::ProjectRefresh { name } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = match projects.refresh_at_home(name).await {
                Ok(Refreshed { members, converged, changes, operational_entries, roles }) => {
                    let roles_unapplied = match roles {
                        RolesOutcome::Taken { unapplied } => (!unapplied.is_empty()).then(|| unapplied.join("\n")),
                        RolesOutcome::ReadElsewhere(reason) | RolesOutcome::Unapplied(reason) => Some(reason),
                    };
                    CommandValue::ProjectRefreshed { name: name.clone(), members, converged, changes, operational_entries, roles_unapplied }
                }
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ProjectRefresh action selected the wrong handler".to_string())
    }

    /// Reads a project's git again for its home, and sends the home its standing roles (#5633).
    pub async fn execute_action_project_roles_read(
        &self,
        id: u64,
        command: &Command,
        projects: &ProjectService<'_>,
    ) -> Result<u64, String> {
        let CommandAction::ProjectRolesRead { project } = &command.action else {
            return Err("ProjectRolesRead action selected the wrong handler".into());
        };
        let identity = self.events.start(id, command.description().to_string());
        let result = match projects.read_standing_roles(project).await {
            Ok(RolesTaken { changes, unapplied }) => CommandValue::StandingRolesDeclared { changes, unapplied },
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    pub async fn execute_action_image_check(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ImageCheck { request } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = match self.port.image_check(request).await {
                Ok(report) => CommandValue::ImageCheck(Box::new(report)),
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ImageCheck action selected the wrong handler".to_string())
    }

    pub async fn execute_action_image_build_retry(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ImageBuildRetry { name } = &command.action {
            let empty_identity = empty_repo_identity();
            self.events.sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.events.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = match self.port.image_build_retry(name).await {
                Ok(launch) => CommandValue::ImageBuildRetried { launch },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ImageBuildRetry action selected the wrong handler".to_string())
    }
}

#[cfg(test)]
mod tests;
