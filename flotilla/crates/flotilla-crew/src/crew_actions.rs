//! Crew lifecycle, convoy supervision, and crew delivery commands.
//!
//! Handlers use the shared CrewService and the read ports the composition root hands them.
use flotilla_resources::ResumeIntent;
use std::sync::Arc;

use flotilla_protocol::Command;
use flotilla_protocol::CommandAction;
use flotilla_protocol::CommandCaller;
use flotilla_protocol::CommandValue;
use flotilla_protocol::PrincipalRef;
use flotilla_protocol::ReferenceContext;
use flotilla_resources::convoy::engine::EngineConvoyPath;
use flotilla_resources::Clock;
use flotilla_resources::Convoy as ResourceConvoy;
use flotilla_resources::ResourceError;
use flotilla_resources::ResourceObject;
use flotilla_resources::WorkPhase;
use flotilla_resources::{Forge, Project, Repository};
use flotilla_store::kind_ports::{KindKeyed, KindListed, KindQueried};
use std::collections::HashMap;

use crate::crew_ops;
use crate::crew_ops::resolve_convoy_record;
use crate::crew_ops::ConvoyResumeOutcome;
use crate::crew_ops::CrewSupervisionRequest;
use flotilla_daemon_api::action_events::ActionEvents;

/// An operator's edits of a convoy's subjects and title, on the engine at the convoy's home. A
/// subject reference resolves against the convoy's repositories, project and the forges.
pub struct ConvoySubjects {
    pub convoys: Arc<dyn KindKeyed<ResourceConvoy>>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub projects: Arc<dyn KindKeyed<Project>>,
    pub repositories: Arc<dyn KindListed<Repository>>,
    pub engine: EngineConvoyPath,
}

impl ConvoySubjects {
    /// The context subject references in convoy `convoy` resolve in.
    async fn reference_context(&self, namespace: &str, convoy: &ResourceObject<ResourceConvoy>) -> Result<ReferenceContext, String> {
        let forges = self
            .forges
            .definitions(namespace)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|forge| forge.spec)
            .collect::<Vec<_>>();
        let project = self.projects.get_read(namespace, &convoy.spec.project_ref).await.ok().map(|project| project.object);
        let repositories = self.repositories.listed(namespace).await.map_err(|error| error.to_string())?;
        let repository_specs = repositories.iter().map(|record| (record.object.spec.key(), &record.object.spec)).collect::<HashMap<_, _>>();
        Ok(flotilla_resources::convoy_reference_context(
            &convoy.spec.repositories,
            Some(&convoy.spec.project_ref),
            project.as_ref().map(|project| &project.spec),
            &forges,
            |key| repository_specs.get(key).copied(),
        ))
    }

    /// Links the subject `reference` names to convoy `convoy_name`, as an operator. How it relates
    /// to the convoy follows from its kind: an issue is worked on, anything else produced.
    pub async fn link(&self, namespace: &str, convoy_name: &str, reference: &str) -> Result<(), String> {
        let convoy = self.convoys.get(namespace, convoy_name).await.map_err(|error| error.to_string())?;
        let context = self.reference_context(namespace, &convoy).await?;
        let subject = context.parse(reference)?;
        // Produced and adopted PRs participate in settlement. Reject a
        // mistyped repository instead of adding an unobservable terminal leaf.
        if subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
            && !context.repositories.iter().any(|repository| repository.source == subject.source)
        {
            return Err(format!("change request `{reference}` is outside this convoy's repositories"));
        }
        flotilla_resources::convoy::engine::deciding(&self.engine, &convoy)
            .ok_or_else(|| format!("convoy `{convoy_name}` is not held at this home"))?
            .link(&convoy, &subject, flotilla_resources::SubjectDiscoverySource::Operator, "operator")
            .await
    }

    /// Unlinks the subject `reference` names from convoy `convoy_name`, as an operator.
    pub async fn unlink(&self, namespace: &str, convoy_name: &str, reference: &str) -> Result<(), String> {
        let convoy = self.convoys.get(namespace, convoy_name).await.map_err(|error| error.to_string())?;
        let subject = self.reference_context(namespace, &convoy).await?.parse(reference)?;
        if convoy.spec.subjects.iter().any(|entry| entry.subject == subject) {
            return Err("declared convoy subjects cannot be unlinked; change the convoy spec".to_string());
        }
        flotilla_resources::convoy::engine::deciding(&self.engine, &convoy)
            .ok_or_else(|| format!("convoy `{convoy_name}` is not held at this home"))?
            .unlink(&convoy, &subject, "operator")
            .await
    }

    /// Renames convoy `convoy_name` in place, on behalf of `principal` (#4959): an empty `title`
    /// removes its title. Renaming to the title it has changes nothing.
    pub async fn rename(&self, namespace: &str, convoy_name: &str, title: &str, principal: &str) -> Result<(), String> {
        let convoy = self.convoys.get(namespace, convoy_name).await.map_err(|error| error.to_string())?;
        flotilla_resources::convoy::engine::deciding(&self.engine, &convoy)
            .ok_or_else(|| format!("convoy `{convoy_name}` is not held at this home"))?
            .rename(&convoy, title, principal)
            .await
    }
}

pub struct CrewActions<'a> {
    pub subjects: ConvoySubjects,
    pub crew: &'a crew_ops::CrewService,
    /// Convoys, selected to resolve the convoy an operator names.
    pub convoys: &'a dyn KindQueried<ResourceConvoy>,
    /// Every receiver and cascade declaration, for the commands that resolve them all.
    pub catalog: &'a crew_ops::CrewCatalog,
    pub clock: &'a Arc<dyn Clock>,
    pub events: ActionEvents<'a>,
}

impl CrewActions<'_> {
    pub async fn execute_action_crew_promise(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::CrewPromise { context, operation } = &command.action else {
            return Err("wrong promise handler".into());
        };
        let identity = self.events.start(id, command.description().to_string());
        let result = match self.crew.promise(context, operation.clone()).await {
            Ok(()) => CommandValue::Ok,
            Err(message) => CommandValue::Error { message },
        };
        self.events.finish(id, identity, result);
        Ok(id)
    }

    pub async fn execute_action_crew_handoff(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::CrewHandoff { context, target, message, carries, reassign } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let result = match Box::pin(self.crew.handoff_with(context, target, message, carries.clone(), reassign, self.catalog)).await {
                Ok(()) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("CrewHandoff action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_resume(
        &self,
        id: u64,
        command: &Command,
        caller: &Option<CommandCaller>,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let caller = caller.clone();
        let dispatching_principal_ref = dispatching_principal_ref.clone();
        if let CommandAction::ConvoyResume { namespace, name, prompt, vessel, role, reopen, invocation } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let intent = if *reopen { ResumeIntent::Reopen } else { ResumeIntent::Reminder };
            let mutation_action = if *reopen { "reopened" } else { "convoy_resume" };
            let namespace = namespace.clone().unwrap_or(self.crew.provisioning_namespace().await);
            // A crew sends as its own seat (#4967); anyone else as the principal dispatching.
            let sender = match caller.as_ref().and_then(|caller| caller.crew.as_ref()) {
                Some(crew) => match self.convoys.get_all(&crew.namespace, &crew.convoy).await {
                    Ok(convoys) => match convoys.first() {
                        Some(own) => Ok(crew_ops::MessageAttribution::seat(&own.object.spec.project_ref, &crew.convoy, &crew.role)),
                        None => Err(format!("the sending crew's convoy `{}` is not read here", crew.convoy)),
                    },
                    Err(error) => Err(error.to_string()),
                },
                None => Ok(crew_ops::MessageAttribution::operator(dispatching_principal_ref.as_ref())),
            };
            let result = match sender {
                Ok(sender) => resolve_convoy_record(self.convoys, &namespace, name).await.map(|record| (record, sender)),
                Err(message) => Err(message),
            };
            let result = match result {
                Ok((record_name, sender)) => {
                    match Box::pin(self.crew.convoy_resume_with_sender_internal(
                        &namespace,
                        &record_name,
                        prompt,
                        (vessel.as_deref(), role.as_deref()),
                        crew_ops::MessageAttribution { invocation: invocation.clone(), ..sender },
                        intent,
                    ))
                    .await
                    {
                        Ok(ConvoyResumeOutcome::Repeated) => CommandValue::ConvoyBriefInformational {
                            message: "this invocation's message was sent before; not sent again".into(),
                        },
                        Ok(ConvoyResumeOutcome::Informational) => {
                            CommandValue::ConvoyBriefInformational { message: "crew already claimed; delivered without reopening".into() }
                        }
                        Ok(ConvoyResumeOutcome::Delivered { displaced }) => {
                            self.crew.record_lifecycle_mutation(&namespace, &record_name, mutation_action, caller.as_ref());
                            CommandValue::ConvoyBriefDelivered { displaced }
                        }
                        Ok(ConvoyResumeOutcome::Queued { displaced, waiting }) => {
                            self.crew.record_lifecycle_mutation(&namespace, &record_name, mutation_action, caller.as_ref());
                            CommandValue::ConvoyBriefQueued { displaced, waiting }
                        }
                        Err(message) => CommandValue::Error { message },
                    }
                }
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyResume action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_withdraw_pending_brief(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ConvoyWithdrawPendingBrief { namespace, name } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = namespace.clone().unwrap_or(self.crew.provisioning_namespace().await);
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => match self.crew.withdraw_pending_brief(&namespace, &record_name).await {
                    Ok(withdrawn) => CommandValue::ConvoyBriefWithdrawn { withdrawn },
                    Err(message) => CommandValue::Error { message },
                },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyWithdrawPendingBrief action selected the wrong handler".to_string())
    }

    pub async fn execute_action_crew_complete(
        &self,
        id: u64,
        command: &Command,
        caller: &Option<CommandCaller>,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let caller = caller.clone();
        let dispatching_principal_ref = dispatching_principal_ref.clone();
        if let CommandAction::CrewComplete { context, message, disposition } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let routing = Box::pin(self.crew.resolve_crew_routing_context(context)).await.ok();
            let result = match self.crew.complete(context, message.clone(), disposition.clone(), dispatching_principal_ref.clone()).await {
                Ok(value) => {
                    if let Some(resolved) = routing {
                        let namespace = resolved.command_context.namespace.as_deref().unwrap_or("flotilla");
                        self.crew.record_lifecycle_mutation(namespace, &resolved.convoy, "crew_complete", caller.as_ref());
                    }
                    value
                }
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("CrewComplete action selected the wrong handler".to_string())
    }

    pub async fn execute_action_crew_fail(&self, id: u64, command: &Command, caller: &Option<CommandCaller>) -> Result<u64, String> {
        let caller = caller.clone();
        if let CommandAction::CrewFail { context, message, force } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let operator =
                caller.as_ref().filter(|caller| caller.crew.is_none() && context.crew_id.is_none()).map(|caller| &caller.principal_ref);
            let result = match self.crew.fail(context, message.clone(), *force, operator).await {
                Ok(()) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("CrewFail action selected the wrong handler".to_string())
    }

    pub async fn execute_action_crew_stall(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::CrewStall { context, reason, proposed_disposition, message } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let result = match self.crew.stall(context, *reason, *proposed_disposition, message.clone()).await {
                Ok(()) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("CrewStall action selected the wrong handler".to_string())
    }

    pub async fn execute_action_crew_supervise(
        &self,
        id: u64,
        command: &Command,
        caller: &Option<CommandCaller>,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let caller = caller.clone();
        let dispatching_principal_ref = dispatching_principal_ref.clone();
        if let CommandAction::CrewSupervise { namespace, convoy, vessel, role, operation, message, actor_crew_id } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = namespace.clone().unwrap_or(self.crew.provisioning_namespace().await);
            let result = match resolve_convoy_record(self.convoys, &namespace, convoy).await {
                Ok(name) => match self
                    .crew
                    .supervise(
                        CrewSupervisionRequest::builder()
                            .namespace(&namespace)
                            .convoy_name(&name)
                            .vessel(vessel)
                            .role(role)
                            .operation(*operation)
                            .message(message)
                            .maybe_actor_crew_id(actor_crew_id.as_deref())
                            .maybe_principal(dispatching_principal_ref.as_ref())
                            .build(),
                        self.catalog,
                    )
                    .await
                {
                    Ok(value) => {
                        if !matches!(value, CommandValue::CrewEscalationRefused { .. }) {
                            self.crew.record_lifecycle_mutation(
                                &namespace,
                                &name,
                                &format!("crew_supervise_{operation:?}"),
                                caller.as_ref(),
                            );
                        }
                        value
                    }
                    Err(message) => CommandValue::Error { message },
                },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("CrewSupervise action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_link(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ConvoyLink { namespace, name, reference } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = match namespace {
                Some(namespace) => namespace.clone(),
                None => self.crew.provisioning_namespace().await,
            };
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => self.subjects.link(&namespace, &record_name, reference).await,
                Err(error) => Err(error),
            };
            self.events.finish(id, empty_identity, result.map_or_else(|message| CommandValue::Error { message }, |()| CommandValue::Ok));
            return Ok(id);
        }
        Err("ConvoyLink action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_unlink(&self, id: u64, command: &Command) -> Result<u64, String> {
        if let CommandAction::ConvoyUnlink { namespace, name, reference } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = match namespace {
                Some(namespace) => namespace.clone(),
                None => self.crew.provisioning_namespace().await,
            };
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => self.subjects.unlink(&namespace, &record_name, reference).await,
                Err(error) => Err(error),
            };
            self.events.finish(id, empty_identity, result.map_or_else(|message| CommandValue::Error { message }, |()| CommandValue::Ok));
            return Ok(id);
        }
        Err("ConvoyUnlink action selected the wrong handler".to_string())
    }

    /// Renames a convoy in place (#4959). The verb is idempotent: renaming to the title it has
    /// answers as a rename that changed it does.
    pub async fn execute_action_convoy_rename(&self, id: u64, command: &Command, caller: &Option<CommandCaller>) -> Result<u64, String> {
        if let CommandAction::ConvoyRename { namespace, name, title } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = match namespace {
                Some(namespace) => namespace.clone(),
                None => self.crew.provisioning_namespace().await,
            };
            let principal = caller.as_ref().map_or_else(|| "operator".to_owned(), ToString::to_string);
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => self.subjects.rename(&namespace, &record_name, title, &principal).await,
                Err(error) => Err(error),
            };
            self.events.finish(id, empty_identity, result.map_or_else(|message| CommandValue::Error { message }, |()| CommandValue::Ok));
            return Ok(id);
        }
        Err("ConvoyRename action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_abandon(
        &self,
        id: u64,
        command: &Command,
        caller: &Option<CommandCaller>,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        let caller = caller.clone();
        let dispatching_principal_ref = dispatching_principal_ref.clone();
        if let CommandAction::ConvoyAbandon { namespace, name, reason } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = match namespace {
                Some(namespace) => namespace.clone(),
                None => self.crew.provisioning_namespace().await,
            };
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => match self.crew.abandon(&namespace, &record_name, reason, dispatching_principal_ref.as_ref()).await {
                    Ok(()) => {
                        self.crew.record_lifecycle_mutation(&namespace, &record_name, "convoy_abandon", caller.as_ref());
                        CommandValue::ConvoyAbandoned { name: name.clone() }
                    }
                    Err(message) => CommandValue::Error { message },
                },
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyAbandon action selected the wrong handler".to_string())
    }

    /// Ends a convoy as delivered (#4958). A crew calling on its own convoy ends it with its own
    /// promise authority; anyone else this route admits (an operator, a bound supervisor) ends it
    /// as an operator does. The verb is idempotent: ending an ended convoy answers as the end did.
    pub async fn execute_action_convoy_end(
        &self,
        id: u64,
        command: &Command,
        caller: &Option<CommandCaller>,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        if let CommandAction::ConvoyEnd { namespace, name, reason } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = match namespace {
                Some(namespace) => namespace.clone(),
                None => self.crew.provisioning_namespace().await,
            };
            let result = match resolve_convoy_record(self.convoys, &namespace, name).await {
                Ok(record_name) => {
                    let ender = convoy_ender(caller.as_ref(), dispatching_principal_ref.as_ref(), &namespace, name, &record_name);
                    let reason = reason.as_deref().map(str::trim).filter(|reason| !reason.is_empty()).unwrap_or("ended");
                    match self.crew.end(&namespace, &record_name, &ender, reason).await {
                        Ok(()) => {
                            self.crew.record_lifecycle_mutation(&namespace, &record_name, "convoy_end", caller.as_ref());
                            CommandValue::Ok
                        }
                        Err(message) => CommandValue::Error { message },
                    }
                }
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyEnd action selected the wrong handler".to_string())
    }

    pub async fn execute_action_convoy_work_force_complete(
        &self,
        id: u64,
        command: &Command,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        if let CommandAction::ConvoyWorkForceComplete { convoy, work, message } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let namespace = self.crew.provisioning_namespace().await;
            let record_name = match resolve_convoy_record(self.convoys, &namespace, convoy).await {
                Ok(record_name) => record_name,
                Err(message) => {
                    self.events.finish(id, empty_identity, CommandValue::Error { message });
                    return Ok(id);
                }
            };
            let check_work_is_completable = |current: &ResourceObject<ResourceConvoy>| match current.status.as_ref() {
                None => Err(ResourceError::other(format!("convoy {convoy} has no status"))),
                Some(status) => match status.work.get(work) {
                    None => Err(ResourceError::other(format!("convoy {convoy} does not contain work {work}"))),
                    Some(state) if matches!(state.phase, WorkPhase::Failed | WorkPhase::Cancelled | WorkPhase::Abandoned) => {
                        Err(ResourceError::other(format!("convoy {convoy} work {work} is already terminal")))
                    }
                    Some(_) => Ok(()),
                },
            };
            // Forcing work complete is an operator's attributed verdict on its crews' open
            // promises (#3574 decision 8): the work completes as its promises do.
            let result = async {
                let current = self.convoys.get(&namespace, &record_name).await.map_err(|error| error.to_string())?;
                check_work_is_completable(&current).map_err(|error| error.to_string())?;
                let engine = flotilla_resources::convoy::engine::deciding(&self.crew.convoy_engine, &current)
                    .ok_or_else(|| format!("convoy `{convoy}` is not held at this home"))?;
                let principal = dispatching_principal_ref.as_ref().map_or("unattributed", |principal| principal.name.as_str());
                let scope = flotilla_resources::convoy::engine::VerdictScope { vessel: work.clone(), role: None };
                let reason = message.clone().unwrap_or_else(|| "operator forced work completion".to_string());
                engine.keep_by_verdict(&current, &scope, principal, &reason).await
            }
            .await;
            let result = match result {
                Ok(_) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyWorkForceComplete action selected the wrong handler".to_string())
    }

    /// An operator's verdict on one promise (#3587 layer 6): the engine's
    /// attributed `Keep` or `Retract`. It needs an operator principal and a
    /// convoy the engine holds.
    pub async fn execute_action_convoy_promise_verdict(
        &self,
        id: u64,
        command: &Command,
        dispatching_principal_ref: &Option<PrincipalRef>,
    ) -> Result<u64, String> {
        if let CommandAction::ConvoyPromiseVerdict { convoy, promise, keep, reason } = &command.action {
            let empty_identity = self.events.start(id, command.description().to_string());
            let result = async {
                let principal = dispatching_principal_ref.as_ref().ok_or("a promise verdict requires an operator principal")?;
                if reason.trim().is_empty() {
                    return Err("a promise verdict requires a non-empty reason".to_string());
                }
                let namespace = self.crew.provisioning_namespace().await;
                let record_name = resolve_convoy_record(self.convoys, &namespace, convoy).await?;
                let current = self.convoys.get(&namespace, &record_name).await.map_err(|error| error.to_string())?;
                let engine = flotilla_resources::convoy::engine::deciding(&self.crew.convoy_engine, &current)
                    .ok_or_else(|| format!("convoy `{convoy}` is not decided by the engine here"))?;
                engine.verdict(&current, promise, *keep, &principal.name, reason).await
            }
            .await;
            let result = match result {
                Ok(()) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            };
            self.events.finish(id, empty_identity, result);
            return Ok(id);
        }
        Err("ConvoyPromiseVerdict action selected the wrong handler".to_string())
    }
}

/// Who ends convoy `record` (named `name` by the caller) in `namespace` (#4958): its own crew
/// member, by its vessel and role, else whoever the command route admitted, as an operator.
fn convoy_ender(
    caller: Option<&CommandCaller>,
    dispatching_principal_ref: Option<&PrincipalRef>,
    namespace: &str,
    name: &str,
    record: &str,
) -> flotilla_resources::convoy::engine::ConvoyEnder {
    use flotilla_resources::convoy::engine::ConvoyEnder;
    if let Some(crew) = caller.and_then(|caller| caller.crew.as_ref()) {
        if crew.namespace == namespace && (crew.convoy == record || crew.convoy == name) {
            return ConvoyEnder::Crew { vessel: crew.vessel.clone(), role: crew.role.clone() };
        }
    }
    let principal = match (dispatching_principal_ref, caller) {
        (Some(principal), _) => principal.name.clone(),
        (None, Some(caller)) => caller.to_string(),
        (None, None) => "operator".to_owned(),
    };
    ConvoyEnder::Operator { principal }
}
