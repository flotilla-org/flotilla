//! What the crew and convoy verbs do, over the shared [`CrewService`] and the read ports the
//! composition root hands them: crew lifecycle, supervision, delivery and a convoy's edits, each
//! with typed parameters and its caller. A verb calls its operation here; a command another build
//! still sends for one ([`CrewOperations::run_command`]) calls the same operation.
use std::{collections::HashMap, sync::Arc};

use flotilla_protocol::{
    CommandAction, CommandCaller, CommandValue, CrewCommandContext, CrewSupervisionAction, PrincipalRef, ReferenceContext,
};
use flotilla_resources::{
    convoy::engine::{deciding, EngineConvoyPath, VerdictScope},
    Convoy as ResourceConvoy, Forge, Project, Repository, ResourceObject, ResumeIntent, WorkPhase,
};
use flotilla_store::kind_ports::{KindKeyed, KindListed, KindQueried};

use crate::crew_ops::{resolve_convoy_record, ConvoyResumeOutcome, CrewCatalog, CrewService, CrewSupervisionRequest, MessageAttribution};

/// An operator's edits of a convoy's subjects and title, on the engine at the convoy's home. A
/// subject reference resolves against the convoy's repositories, project and the forges.
#[derive(Clone)]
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

/// The crew and convoy operations of this host.
#[derive(Clone)]
pub struct CrewOperations {
    pub crew: Arc<CrewService>,
    pub subjects: ConvoySubjects,
    /// Convoys, selected to resolve the convoy an operator names.
    pub convoys: Arc<dyn KindQueried<ResourceConvoy>>,
    /// Every receiver and cascade declaration, for the operations that resolve them all.
    pub catalog: CrewCatalog,
}

/// A prompt to a convoy's crew.
#[derive(Debug, Clone, bon::Builder)]
pub struct Resume {
    pub namespace: Option<String>,
    pub convoy: String,
    pub prompt: String,
    /// The vessel and role prompted; inferred when exactly one crew member matches.
    pub vessel: Option<String>,
    pub role: Option<String>,
    /// Reopens an accepted completion.
    #[builder(default)]
    pub reopen: bool,
    /// Names the message, so a repeat of the invocation is the message already sent.
    pub invocation: Option<String>,
}

/// A ruling on a stalled crew member.
#[derive(Debug, Clone, bon::Builder)]
pub struct Ruling {
    pub namespace: Option<String>,
    pub convoy: String,
    pub vessel: String,
    pub role: String,
    pub operation: CrewSupervisionAction,
    pub message: String,
    /// The ruling crew, which the ruling is audited as; an operator's without one.
    pub actor_crew_id: Option<String>,
}

/// Whom an operation `caller` asks for is recorded as.
fn principal(caller: Option<&CommandCaller>) -> Option<PrincipalRef> {
    caller.map(CommandCaller::recorded)
}

impl CrewOperations {
    /// The namespace, `namespace` or this host's own, and the record name of the convoy `name`
    /// names there.
    async fn record(&self, namespace: Option<&str>, name: &str) -> Result<(String, String), String> {
        let namespace = match namespace {
            Some(namespace) => namespace.to_owned(),
            None => self.crew.provisioning_namespace().await,
        };
        let record = resolve_convoy_record(&*self.convoys, &namespace, name).await?;
        Ok((namespace, record))
    }

    pub async fn handoff(
        &self,
        context: &CrewCommandContext,
        target: &str,
        message: &str,
        carries: Vec<flotilla_address::Reference>,
        reassign: &[String],
    ) -> Result<(), String> {
        Box::pin(self.crew.handoff_with(context, target, message, carries, reassign, &self.catalog)).await
    }

    /// Sends the convoy's crew a prompt; the answer says whether it was delivered or queued.
    pub async fn resume(&self, resume: Resume, caller: Option<&CommandCaller>) -> Result<CommandValue, String> {
        let Resume { namespace, convoy, prompt, vessel, role, reopen, invocation } = resume;
        let (intent, mutation) = if reopen { (ResumeIntent::Reopen, "reopened") } else { (ResumeIntent::Reminder, "convoy_resume") };
        // A crew sends as its own seat (#4967); anyone else as the principal dispatching.
        let sender = match caller.and_then(|caller| caller.crew.as_ref()) {
            Some(crew) => {
                let own = self.convoys.get_all(&crew.namespace, &crew.convoy).await.map_err(|error| error.to_string())?;
                let own = own.first().ok_or_else(|| format!("the sending crew's convoy `{}` is not read here", crew.convoy))?;
                MessageAttribution::seat(&own.object.spec.project_ref, &crew.convoy, &crew.role)
            }
            None => MessageAttribution::operator(principal(caller).as_ref()),
        };
        let (namespace, record) = self.record(namespace.as_deref(), &convoy).await?;
        let sent = Box::pin(self.crew.convoy_resume_with_sender_internal(
            &namespace,
            &record,
            &prompt,
            (vessel.as_deref(), role.as_deref()),
            MessageAttribution { invocation, ..sender },
            intent,
        ))
        .await?;
        let value = match sent {
            ConvoyResumeOutcome::Repeated => {
                let message = "this invocation's message was sent before; not sent again".into();
                return Ok(CommandValue::ConvoyBriefInformational { message });
            }
            ConvoyResumeOutcome::Informational => {
                let message = "crew already claimed; delivered without reopening".into();
                return Ok(CommandValue::ConvoyBriefInformational { message });
            }
            ConvoyResumeOutcome::Delivered { displaced } => CommandValue::ConvoyBriefDelivered { displaced },
            ConvoyResumeOutcome::Queued { displaced, waiting } => CommandValue::ConvoyBriefQueued { displaced, waiting },
        };
        self.crew.record_lifecycle_mutation(&namespace, &record, mutation, caller);
        Ok(value)
    }

    async fn withdraw_pending_brief(&self, namespace: Option<&str>, convoy: &str) -> Result<Option<String>, String> {
        let (namespace, record) = self.record(namespace, convoy).await?;
        self.crew.withdraw_pending_brief(&namespace, &record).await
    }

    async fn complete(
        &self,
        context: &CrewCommandContext,
        message: Option<String>,
        disposition: Option<String>,
        caller: Option<&CommandCaller>,
    ) -> Result<CommandValue, String> {
        let routing = Box::pin(self.crew.resolve_crew_routing_context(context)).await.ok();
        let value = self.crew.complete(context, message, disposition, principal(caller)).await?;
        if let Some(resolved) = routing {
            let namespace = resolved.command_context.namespace.as_deref().unwrap_or("flotilla");
            self.crew.record_lifecycle_mutation(namespace, &resolved.convoy, "crew_complete", caller);
        }
        Ok(value)
    }

    /// Fails a crew member's work, which only an operator's forced failure may.
    pub async fn fail(
        &self,
        context: &CrewCommandContext,
        message: String,
        force: bool,
        caller: Option<&CommandCaller>,
    ) -> Result<(), String> {
        let operator = caller.filter(|caller| caller.crew.is_none() && context.crew_id.is_none());
        self.crew.fail(context, message, force, principal(operator).as_ref()).await
    }

    /// Rules on a stalled crew member; an escalation with no one above it answers so.
    pub async fn supervise(&self, ruling: &Ruling, caller: Option<&CommandCaller>) -> Result<CommandValue, String> {
        let (namespace, record) = self.record(ruling.namespace.as_deref(), &ruling.convoy).await?;
        let principal = principal(caller);
        let request = CrewSupervisionRequest::builder()
            .namespace(&namespace)
            .convoy_name(&record)
            .vessel(&ruling.vessel)
            .role(&ruling.role)
            .operation(ruling.operation)
            .message(&ruling.message)
            .maybe_actor_crew_id(ruling.actor_crew_id.as_deref())
            .maybe_principal(principal.as_ref())
            .build();
        let value = self.crew.supervise(request, &self.catalog).await?;
        if !matches!(value, CommandValue::CrewEscalationRefused { .. }) {
            self.crew.record_lifecycle_mutation(&namespace, &record, &format!("crew_supervise_{:?}", ruling.operation), caller);
        }
        Ok(value)
    }

    /// Renames a convoy in place (#4959). Renaming to the title it has answers as a rename that
    /// changed it does.
    pub async fn rename(&self, namespace: Option<&str>, convoy: &str, title: &str, caller: Option<&CommandCaller>) -> Result<(), String> {
        let (namespace, record) = self.record(namespace, convoy).await?;
        let principal = caller.map_or_else(|| "operator".to_owned(), ToString::to_string);
        self.subjects.rename(&namespace, &record, title, &principal).await
    }

    pub async fn abandon(&self, namespace: Option<&str>, convoy: &str, reason: &str, caller: Option<&CommandCaller>) -> Result<(), String> {
        let (namespace, record) = self.record(namespace, convoy).await?;
        self.crew.abandon(&namespace, &record, reason, principal(caller).as_ref()).await?;
        self.crew.record_lifecycle_mutation(&namespace, &record, "convoy_abandon", caller);
        Ok(())
    }

    /// Ends a convoy as delivered (#4958). A crew calling on its own convoy ends it with its own
    /// promise authority; anyone else the route admits (an operator, a bound supervisor) ends it
    /// as an operator does. Ending an ended convoy answers as the end did.
    pub async fn end(
        &self,
        namespace: Option<&str>,
        convoy: &str,
        reason: Option<&str>,
        caller: Option<&CommandCaller>,
    ) -> Result<(), String> {
        let (namespace, record) = self.record(namespace, convoy).await?;
        let ender = convoy_ender(caller, &namespace, convoy, &record);
        let reason = reason.map(str::trim).filter(|reason| !reason.is_empty()).unwrap_or("ended");
        self.crew.end(&namespace, &record, &ender, reason).await?;
        self.crew.record_lifecycle_mutation(&namespace, &record, "convoy_end", caller);
        Ok(())
    }

    /// Forcing work complete is an operator's attributed verdict on its crews' open promises
    /// (#3574 decision 8): the work completes as its promises do.
    async fn force_work(&self, convoy: &str, work: &str, message: Option<&str>, caller: Option<&CommandCaller>) -> Result<(), String> {
        let (namespace, record) = self.record(None, convoy).await?;
        let current = self.convoys.get(&namespace, &record).await.map_err(|error| error.to_string())?;
        let status = current.status.as_ref().ok_or_else(|| format!("convoy {convoy} has no status"))?;
        match status.work.get(work) {
            None => return Err(format!("convoy {convoy} does not contain work {work}")),
            Some(state) if matches!(state.phase, WorkPhase::Failed | WorkPhase::Cancelled | WorkPhase::Abandoned) => {
                return Err(format!("convoy {convoy} work {work} is already terminal"));
            }
            Some(_) => {}
        }
        let engine = deciding(&self.crew.convoy_engine, &current).ok_or_else(|| format!("convoy `{convoy}` is not held at this home"))?;
        let principal = principal(caller).map_or_else(|| "unattributed".to_owned(), |principal| principal.name);
        let scope = VerdictScope { vessel: work.to_owned(), role: None };
        engine.keep_by_verdict(&current, &scope, &principal, message.unwrap_or("operator forced work completion")).await.map(drop)
    }

    /// An operator's verdict on one promise (#3587 layer 6): the engine's
    /// attributed `Keep` or `Retract`. It needs an operator principal and a
    /// convoy the engine holds.
    pub async fn promise_verdict(
        &self,
        convoy: &str,
        promise: &str,
        keep: bool,
        reason: &str,
        caller: Option<&CommandCaller>,
    ) -> Result<(), String> {
        let principal = principal(caller).ok_or("a promise verdict requires an operator principal")?;
        if reason.trim().is_empty() {
            return Err("a promise verdict requires a non-empty reason".to_string());
        }
        let (namespace, record) = self.record(None, convoy).await?;
        let current = self.convoys.get(&namespace, &record).await.map_err(|error| error.to_string())?;
        let engine =
            deciding(&self.crew.convoy_engine, &current).ok_or_else(|| format!("convoy `{convoy}` is not decided by the engine here"))?;
        engine.verdict(&current, promise, keep, &principal.name, reason).await
    }

    /// The address book of the crew member `context` names, as text and as data.
    pub async fn contacts(&self, context: &CrewCommandContext, title: Option<&str>) -> Result<CommandValue, String> {
        let book = self.crew.message_contacts_internal(context, &self.catalog, title).await?;
        let text = flotilla_agent::prompts::address_book(&book);
        Ok(CommandValue::MessageContacts { text, book: serde_json::to_value(book).map_err(|error| error.to_string())? })
    }

    /// Runs a crew or convoy command sent to the command route: a peer's front-door call, an
    /// older CLI's, or a client that calls no verb for it. Each is its operation above; those with
    /// no verb of their own (`CrewComplete`, `CrewFail`, `ConvoyLink`, `ConvoyUnlink`,
    /// `ConvoyWithdrawPendingBrief`, `ConvoyWorkForceComplete`) are operators'.
    pub async fn run_command(&self, action: &CommandAction, caller: Option<&CommandCaller>) -> Result<CommandValue, String> {
        use CommandAction as A;
        match action {
            A::CrewHandoff { context, target, message, carries, reassign } => {
                self.handoff(context, target, message, carries.clone(), reassign).await?;
            }
            A::CrewPromise { context, operation } => self.crew.promise(context, operation.clone()).await?,
            A::CrewComplete { context, message, disposition } => {
                return self.complete(context, message.clone(), disposition.clone(), caller).await;
            }
            A::CrewFail { context, message, force } => self.fail(context, message.clone(), *force, caller).await?,
            A::CrewStall { context, reason, proposed_disposition, message } => {
                self.crew.stall(context, *reason, *proposed_disposition, message.clone()).await?;
            }
            A::CrewSupervise { namespace, convoy, vessel, role, operation, message, actor_crew_id } => {
                let ruling = Ruling {
                    namespace: namespace.clone(),
                    convoy: convoy.clone(),
                    vessel: vessel.clone(),
                    role: role.clone(),
                    operation: *operation,
                    message: message.clone(),
                    actor_crew_id: actor_crew_id.clone(),
                };
                return self.supervise(&ruling, caller).await;
            }
            A::ConvoyResume { namespace, name, prompt, vessel, role, reopen, invocation } => {
                let resume = Resume {
                    namespace: namespace.clone(),
                    convoy: name.clone(),
                    prompt: prompt.clone(),
                    vessel: vessel.clone(),
                    role: role.clone(),
                    reopen: *reopen,
                    invocation: invocation.clone(),
                };
                return self.resume(resume, caller).await;
            }
            A::ConvoyWithdrawPendingBrief { namespace, name } => {
                let withdrawn = self.withdraw_pending_brief(namespace.as_deref(), name).await?;
                return Ok(CommandValue::ConvoyBriefWithdrawn { withdrawn });
            }
            A::ConvoyLink { namespace, name, reference } => {
                let (namespace, record) = self.record(namespace.as_deref(), name).await?;
                self.subjects.link(&namespace, &record, reference).await?;
            }
            A::ConvoyUnlink { namespace, name, reference } => {
                let (namespace, record) = self.record(namespace.as_deref(), name).await?;
                self.subjects.unlink(&namespace, &record, reference).await?;
            }
            A::ConvoyRename { namespace, name, title } => self.rename(namespace.as_deref(), name, title, caller).await?,
            A::ConvoyAbandon { namespace, name, reason } => {
                self.abandon(namespace.as_deref(), name, reason, caller).await?;
                return Ok(CommandValue::ConvoyAbandoned { name: name.clone() });
            }
            A::ConvoyEnd { namespace, name, reason } => self.end(namespace.as_deref(), name, reason.as_deref(), caller).await?,
            A::ConvoyWorkForceComplete { convoy, work, message } => {
                self.force_work(convoy, work, message.as_deref(), caller).await?;
            }
            A::ConvoyPromiseVerdict { convoy, promise, keep, reason } => {
                self.promise_verdict(convoy, promise, *keep, reason, caller).await?;
            }
            _ => return Err("not a crew action".into()),
        }
        Ok(CommandValue::Ok)
    }
}

/// Who ends convoy `record` (named `name` by the caller) in `namespace` (#4958): its own crew
/// member, by its vessel and role, else whoever the route admitted, as an operator.
fn convoy_ender(
    caller: Option<&CommandCaller>,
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
    let principal = caller.map_or_else(|| "operator".to_owned(), |caller| caller.recorded().name);
    ConvoyEnder::Operator { principal }
}
