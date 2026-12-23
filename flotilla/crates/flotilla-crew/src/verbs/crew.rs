//! What a crew did through its command allowlists, as verbs (#4967). Each calls its crew operation
//! or read as the caller, here at its subject's home, and answers with a [`CommandValue`] as JSON,
//! which a client prints as it prints a command's. The route has already checked the caller against
//! the subject by the grants each declares; a verb acting for the caller's own seat also takes
//! the seat from the caller, never from its parameters, so it cannot act for another crew.
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use flotilla_protocol::commands::CrewPromiseOperation;
use flotilla_protocol::{CallerCrew, CommandValue, CrewCommandContext, CrewSupervisionAction, StallProposedDisposition, StallReason};
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

use super::{answer, convoy, entries, given, json, operate, vessel_name, ArtifactCall, ConvoyCommands, Work};
use crate::crew_operations::{CrewOperations, Ruling};

pub(super) fn register(registry: &mut VerbRegistry, commands: Arc<dyn ConvoyCommands>) -> Result<(), Duplicate> {
    let run = || Commands(Arc::clone(&commands));
    registry.register(Seat::<Stall>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<Promise>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<Submit>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<Retract>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<Handoff>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<PutArtifact>(run(), std::marker::PhantomData))?;
    registry.register(Seat::<Artifacts>(run(), std::marker::PhantomData))?;
    registry.register(ProjectArtifacts::<ListProjectArtifacts>(run(), std::marker::PhantomData))?;
    registry.register(ProjectArtifacts::<GetArtifact>(run(), std::marker::PhantomData))?;
    registry.register(Read::<CrewList>(run(), std::marker::PhantomData))?;
    registry.register(Read::<Capabilities>(run(), std::marker::PhantomData))?;
    registry.register(Read::<Contacts>(run(), std::marker::PhantomData))?;
    registry.register(Read::<Supervise>(run(), std::marker::PhantomData))?;
    registry.register(Read::<PromiseVerdict>(run(), std::marker::PhantomData))?;
    registry.register(Read::<ExplainProject>(run(), std::marker::PhantomData))?;
    registry.register(Read::<DispatchBoard>(run(), std::marker::PhantomData))?;
    registry.register(Read::<DispatchQueue>(run(), std::marker::PhantomData))?;
    registry.register(Read::<Fleet>(run(), std::marker::PhantomData))?;
    registry.register(Read::<Stalls>(run(), std::marker::PhantomData))?;
    registry.register(Read::<SessionLogs>(run(), std::marker::PhantomData))?;
    registry.register(Read::<SessionLog>(run(), std::marker::PhantomData))
}

/// The verbs' host, shared by every verb here.
struct Commands(Arc<dyn ConvoyCommands>);

/// A verb that acts for the caller's own seat in its own convoy: the subject must be the caller's
/// convoy, and the operation's crew context is the caller's crew alone.
struct Seat<P>(Commands, std::marker::PhantomData<fn() -> P>);

/// A verb on its subject by its parameters, for any caller the route lets reach the subject.
struct Read<P>(Commands, std::marker::PhantomData<fn() -> P>);

/// A verb reading the artifacts of the project that is its subject, which the route has checked
/// is the calling crew's own. The daemon limits what it serves to that project again, so a verb
/// here cannot be pointed at another's by its parameters.
struct ProjectArtifacts<P>(Commands, std::marker::PhantomData<fn() -> P>);

trait ProjectArtifactCall: Verb + serde::de::DeserializeOwned + Send + Sync + 'static {
    fn call(&self) -> ArtifactCall;
}

#[async_trait]
impl<P: ProjectArtifactCall> NativeVerb for ProjectArtifacts<P> {
    type Params = P;

    async fn run(&self, call: Call<'_>, params: &P) -> Result<Option<Value>, Failure> {
        if call.caller.crew.is_none() {
            return Err(Failure::Refused(format!("`{}` reads for a calling crew", P::declaration().name)));
        }
        let response = self.0 .0.artifact(call.caller, params.call()).await.map_err(Failure::Refused)?;
        serde_json::to_value(response).map(Some).map_err(|error| Failure::Failed(error.to_string()))
    }
}

/// What a seat verb does, for the caller's own crew.
trait SeatVerb: Verb + serde::de::DeserializeOwned + Send + Sync + 'static {
    fn act(&self, crew: &CallerCrew) -> Result<Seated, Failure>;
}

/// What a seat verb runs: an operation in the caller's crew context, or an artifact's put or
/// listing.
enum Seated {
    Operation(Box<dyn FnOnce(CrewOperations, CrewCommandContext) -> Work + Send>),
    Artifact(ArtifactCall),
}

impl Seated {
    fn operation<Ran>(operation: impl FnOnce(CrewOperations, CrewCommandContext) -> Ran + Send + 'static) -> Self
    where
        Ran: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        Self::Operation(Box::new(move |crew, context| {
            let ran = operation(crew, context);
            Box::pin(async move { ran.await.map(|()| CommandValue::Ok) })
        }))
    }
}

/// What a verb about its subject answers, from its parameters.
#[async_trait]
trait SubjectVerb: Verb + serde::de::DeserializeOwned + Send + Sync + 'static {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure>;
}

#[async_trait]
impl<P: SeatVerb> NativeVerb for Seat<P> {
    type Params = P;

    async fn run(&self, call: Call<'_>, params: &P) -> Result<Option<Value>, Failure> {
        let crew =
            call.caller.crew.as_ref().ok_or_else(|| Failure::Refused(format!("`{}` acts for a calling crew", P::declaration().name)))?;
        let (_, name) = convoy(&call)?;
        if name != crew.convoy {
            return Err(Failure::Refused(format!("`{name}` is not this crew's convoy")));
        }
        let context = CrewCommandContext { crew_id: Some(crew.crew_id.clone()), ..Default::default() };
        match params.act(crew)? {
            Seated::Operation(operation) => {
                let run = |crew: CrewOperations| async move {
                    // The seat, where its session says it is: its convoy, vessel and role.
                    let context = crew.crew.resolve_crew_routing_context(&context).await?.command_context;
                    operation(crew, context).await
                };
                json(operate(&*self.0 .0, run).await?)
            }
            Seated::Artifact(artifact) => {
                let response = self.0 .0.artifact(call.caller, artifact).await.map_err(Failure::Refused)?;
                serde_json::to_value(response).map(Some).map_err(|error| Failure::Failed(error.to_string()))
            }
        }
    }
}

#[async_trait]
impl<P: SubjectVerb> NativeVerb for Read<P> {
    type Params = P;

    async fn run(&self, call: Call<'_>, params: &P) -> Result<Option<Value>, Failure> {
        json(params.answer(&call, &*self.0 .0).await?)
    }
}

/// `key=value` pairs, comma-separated.
fn pairs(list: &Option<String>, what: &str) -> Result<BTreeMap<String, String>, Failure> {
    entries(list)
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) if !key.is_empty() => Ok((key.to_owned(), value.to_owned())),
            _ => Err(Failure::Refused(format!("{what}: `{pair}` is not key=value"))),
        })
        .collect()
}

/// Stalls the calling crew's work, asking its supervisor for a ruling.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.stall", subject = "convoy", effect = "write", crew(own))]
struct Stall {
    #[param(options("infra", "scope", "decision", "access", "other"))]
    reason: String,
    #[param(text)]
    message: String,
    /// The supervisor action the crew recommends.
    #[param(options("resume", "reduce-scope", "fail"))]
    propose: Option<String>,
}

impl SeatVerb for Stall {
    fn act(&self, _: &CallerCrew) -> Result<Seated, Failure> {
        let reason =
            serde_json::from_value::<StallReason>(Value::String(self.reason.clone())).map_err(|e| Failure::Refused(e.to_string()))?;
        let proposed_disposition = self
            .propose
            .as_ref()
            .map(|propose| serde_json::from_value::<StallProposedDisposition>(Value::String(propose.clone())))
            .transpose()
            .map_err(|error| Failure::Refused(error.to_string()))?;
        let message = self.message.clone();
        Ok(Seated::operation(move |crew, context| async move { crew.crew.stall(&context, reason, proposed_disposition, message).await }))
    }
}

/// The seat's promise `operation`.
fn promising(operation: CrewPromiseOperation) -> Seated {
    Seated::operation(move |crew, context| async move { crew.crew.promise(&context, operation).await })
}

/// Makes a promise the calling crew owes.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.promise", subject = "convoy", effect = "write", idempotent, crew(own))]
struct Promise {
    promise: String,
    /// The registered promise kind: pr, decision-ledger or report.
    kind: String,
}

impl SeatVerb for Promise {
    fn act(&self, _: &CallerCrew) -> Result<Seated, Failure> {
        let operation = CrewPromiseOperation::Promise { id: self.promise.clone(), kind: self.kind.clone() };
        Ok(promising(operation))
    }
}

/// Submits a deliverable to a promise the calling crew owes.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.submit", subject = "convoy", effect = "write", idempotent, crew(own))]
struct Submit {
    /// The promise; inferred when exactly one open promise of the kind is owed.
    promise: Option<String>,
    kind: String,
    reference: String,
    /// Submission metadata, comma-separated `key=value`.
    metadata: Option<String>,
}

impl SeatVerb for Submit {
    fn act(&self, _: &CallerCrew) -> Result<Seated, Failure> {
        let operation = CrewPromiseOperation::Submit {
            promise: self.promise.clone().filter(|promise| !promise.is_empty()),
            kind: self.kind.clone(),
            reference: self.reference.clone(),
            metadata: pairs(&self.metadata, "metadata")?,
        };
        Ok(promising(operation))
    }
}

/// Retracts a promise the calling crew owes.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.retract", subject = "convoy", effect = "write", idempotent, crew(own))]
struct Retract {
    promise: String,
    #[param(text)]
    reason: String,
}

impl SeatVerb for Retract {
    fn act(&self, _: &CallerCrew) -> Result<Seated, Failure> {
        let operation = CrewPromiseOperation::Retract { id: self.promise.clone(), reason: self.reason.clone() };
        Ok(promising(operation))
    }
}

/// Hands work to another crew member of the calling crew's convoy.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.handoff", subject = "convoy", effect = "write", crew(own))]
struct Handoff {
    /// The crew member: its role, `vessel/role`, or its full address in this convoy.
    target: String,
    #[param(text)]
    message: String,
    /// What the handoff refers to, comma-separated `<address>@<revision>`.
    carries: Option<String>,
    /// The ids of open promises the caller owns, moved to the target, comma-separated.
    reassign: Option<String>,
}

impl SeatVerb for Handoff {
    fn act(&self, crew: &CallerCrew) -> Result<Seated, Failure> {
        // A short form is qualified within the caller's convoy; a full address must name it.
        let parts = self.target.split('/').collect::<Vec<_>>();
        if parts.iter().any(|part| part.is_empty())
            || (parts.len() > 2 && !(parts.len() == 4 && parts[0] == crew.namespace && parts[1] == crew.convoy))
        {
            return Err(Failure::Refused(format!("`{}` names a crew outside this convoy", self.target)));
        }
        let carries = entries(&self.carries)
            .map(|carry| carry.parse().map_err(|error| Failure::Refused(format!("carry `{carry}`: {error}"))))
            .collect::<Result<_, _>>()?;
        let (target, message) = (self.target.clone(), self.message.clone());
        let reassign = entries(&self.reassign).map(str::to_owned).collect::<Vec<_>>();
        Ok(Seated::operation(move |crew, context| async move { crew.handoff(&context, &target, &message, carries, &reassign).await }))
    }
}

/// Puts a file where the calling crew runs as an artifact of its convoy, read through its vessel.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "artifact.put", subject = "convoy", effect = "write", result = "artifact", crew(own), here)]
struct PutArtifact {
    kind: String,
    /// What the artifact is about; a decision ledger is about its convoy.
    about: Option<String>,
    /// Small scalar facts, comma-separated `key=value`.
    summary: Option<String>,
    media_type: String,
    /// The file's path where the crew runs.
    path: String,
}

impl SeatVerb for PutArtifact {
    fn act(&self, _: &CallerCrew) -> Result<Seated, Failure> {
        let summary = pairs(&self.summary, "summary")?.into_iter().map(|(key, value)| (key, Value::String(value))).collect();
        Ok(Seated::Artifact(ArtifactCall::Put {
            kind: self.kind.clone(),
            subject: self.about.clone().unwrap_or_default(),
            summary,
            media_type: self.media_type.clone(),
            source_path: self.path.clone().into(),
        }))
    }
}

/// The calling crew's convoy's artifacts.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.artifacts", subject = "convoy", effect = "read", idempotent, crew(own), here)]
struct Artifacts {
    kind: Option<String>,
    about: Option<String>,
}

impl SeatVerb for Artifacts {
    fn act(&self, crew: &CallerCrew) -> Result<Seated, Failure> {
        Ok(Seated::Artifact(ArtifactCall::List { convoy: crew.convoy.clone(), kind: self.kind.clone(), subject: self.about.clone() }))
    }
}

/// The artifacts of the calling crew's project, of one of its convoys when named. Read-only: a
/// put stays in the crew's own convoy.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.artifacts", subject = "project", effect = "read", idempotent, crew(project), here)]
struct ListProjectArtifacts {
    /// Only this convoy's, by its record name.
    convoy: Option<String>,
    kind: Option<String>,
    about: Option<String>,
}

impl ProjectArtifactCall for ListProjectArtifacts {
    fn call(&self) -> ArtifactCall {
        ArtifactCall::ListProject { convoy: self.convoy.clone(), kind: self.kind.clone(), subject: self.about.clone() }
    }
}

/// Writes an artifact of the calling crew's project to a path where the crew runs.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.artifact", subject = "project", effect = "read", idempotent, crew(project), here)]
struct GetArtifact {
    /// The artifact, as `artifact/<name>` or its name.
    reference: String,
    /// Where the crew runs, the file to write.
    path: String,
}

impl ProjectArtifactCall for GetArtifact {
    fn call(&self) -> ArtifactCall {
        ArtifactCall::Get { reference: self.reference.clone(), destination: self.path.clone().into() }
    }
}

fn operations(host: &dyn ConvoyCommands) -> Result<CrewOperations, Failure> {
    host.operations().map_err(Failure::Failed)
}

/// The context of a convoy's crew member a read names: the calling crew's own, on its own convoy
/// with no member named; else the member the vessel and role name, in the subject convoy.
fn member_context(call: &Call<'_>, vessel_ref: &Option<String>, role: &Option<String>) -> Result<CrewCommandContext, Failure> {
    let (namespace, name) = convoy(call)?;
    match &call.caller.crew {
        Some(crew) if crew.convoy == name && vessel_ref.is_none() && role.is_none() => {
            Ok(CrewCommandContext { crew_id: Some(crew.crew_id.clone()), ..Default::default() })
        }
        _ => Ok(CrewCommandContext { crew_id: None, namespace, convoy: Some(name), vessel_ref: vessel_ref.clone(), role: role.clone() }),
    }
}

/// The convoy's crew and their state.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.crew", subject = "convoy", effect = "read", idempotent, crew(own, supervised))]
struct CrewList {
    /// A crew member's vessel, by its resource name.
    vessel_ref: Option<String>,
    role: Option<String>,
}

#[async_trait]
impl SubjectVerb for CrewList {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let context = member_context(call, &self.vessel_ref, &self.role)?;
        let list = operations(host)?.crew.crew_list_internal(&context).await.map_err(Failure::Refused)?;
        Ok(CommandValue::CrewList(Box::new(list)))
    }
}

/// A crew member's capability card: its repositories, grants, credentials and endpoints.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.capabilities", subject = "convoy", effect = "read", idempotent, crew(own, supervised))]
struct Capabilities {
    vessel_ref: Option<String>,
    role: Option<String>,
}

#[async_trait]
impl SubjectVerb for Capabilities {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let context = member_context(call, &self.vessel_ref, &self.role)?;
        answer(host.capabilities(call.caller, context).await)
    }
}

/// A crew member's address book: whom it can message, nearest first.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.contacts", subject = "convoy", effect = "read", idempotent, crew(own, supervised))]
struct Contacts {
    vessel_ref: Option<String>,
    role: Option<String>,
    /// Resolve this title to convoy addresses, nearest first.
    title: Option<String>,
}

#[async_trait]
impl SubjectVerb for Contacts {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let context = member_context(call, &self.vessel_ref, &self.role)?;
        let title = given(&self.title);
        operations(host)?.contacts(&context, title.as_deref()).await.map_err(Failure::Refused)
    }
}

/// Rules on a stalled crew member of the convoy: resume it, fail its work, or escalate.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.supervise", subject = "convoy", effect = "write", crew(supervised))]
struct Supervise {
    /// The stalled member's vessel, as its address or its name in the convoy; inferred when exactly
    /// one open stall is about the role.
    #[param(subject = "vessel")]
    vessel: Option<String>,
    /// The stalled member's vessel by its resource name, as `crew fail --vessel-ref` names it.
    vessel_ref: Option<String>,
    role: String,
    #[param(options("resume", "fail", "escalate"))]
    operation: String,
    #[param(text)]
    message: String,
}

#[async_trait]
impl SubjectVerb for Supervise {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let (namespace, name) = convoy(call)?;
        let operation = serde_json::from_value::<CrewSupervisionAction>(Value::String(self.operation.clone()))
            .map_err(|e| Failure::Refused(e.to_string()))?;
        let vessel = match (given(&self.vessel), given(&self.vessel_ref)) {
            (Some(vessel), None) => vessel_name(&call.subjects[0].address, &vessel)?,
            (None, None) => stalled_vessel(host, namespace.as_deref(), &name, &self.role).await?,
            (None, Some(vessel_ref)) => {
                // The member's vessel name, as its convoy's crew list reads it.
                let context = CrewCommandContext {
                    crew_id: None,
                    namespace: namespace.clone(),
                    convoy: Some(name.clone()),
                    vessel_ref: Some(vessel_ref),
                    role: Some(self.role.clone()),
                };
                operations(host)?.crew.crew_list_internal(&context).await.map_err(Failure::Refused)?.vessel
            }
            _ => return Err(Failure::Refused("name the member's vessel by `vessel` or `vessel_ref`, not both".into())),
        };
        let ruling = Ruling::builder()
            .maybe_namespace(namespace)
            .convoy(name)
            .vessel(vessel)
            .role(self.role.clone())
            .operation(operation)
            .message(self.message.clone())
            // A crew rules as itself: the ruling is audited as its, never an operator's.
            .maybe_actor_crew_id(call.caller.crew.as_ref().map(|crew| crew.crew_id.clone()))
            .build();
        let caller = call.caller.clone();
        operate(host, move |crew| async move { crew.supervise(&ruling, Some(&caller)).await }).await
    }
}

/// The vessel of the one open stall about `role` in convoy `name`.
async fn stalled_vessel(host: &dyn ConvoyCommands, namespace: Option<&str>, name: &str, role: &str) -> Result<String, Failure> {
    let reads = host.wait_reads().await.map_err(Failure::Failed)?;
    let namespace = namespace.ok_or_else(|| Failure::Failed("the convoy's namespace is not known".into()))?;
    let convoy = reads.convoys.get(namespace, name).await.map_err(|error| Failure::Refused(error.to_string()))?;
    let stalls = convoy.status.iter().flat_map(|status| &status.stalls).filter_map(|stall| stall.seat());
    let vessels: Vec<&str> = stalls.filter(|(_, stalled)| *stalled == role).map(|(vessel, _)| vessel).collect();
    match vessels.as_slice() {
        [vessel] => Ok((*vessel).to_owned()),
        [] => Err(Failure::Refused(format!("no open stall of `{name}` is about `{role}`; name its vessel"))),
        _ => Err(Failure::Refused(format!("`{role}` is stalled in several vessels ({}); name one", vessels.join(", ")))),
    }
}

/// Rules on a promise of the convoy in its crew's place: keep it as met, or retract it.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.promise_verdict", subject = "convoy", effect = "write")]
struct PromiseVerdict {
    /// The promise, by the name the convoy lists it under.
    promise: String,
    #[param(options("keep", "retract"))]
    ruling: String,
    #[param(text)]
    reason: String,
}

#[async_trait]
impl SubjectVerb for PromiseVerdict {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let keep = match self.ruling.as_str() {
            "keep" => true,
            "retract" => false,
            other => return Err(Failure::Refused(format!("ruling `{other}` is not keep or retract"))),
        };
        let (_, convoy) = convoy(call)?;
        let (caller, promise, reason) = (call.caller.clone(), self.promise.clone(), self.reason.clone());
        operate(host, move |crew| async move {
            crew.promise_verdict(&convoy, &promise, keep, &reason, Some(&caller)).await.map(|()| CommandValue::Ok)
        })
        .await
    }
}

/// The project the verb's one subject is.
fn project<'a>(call: &'a Call<'_>) -> Result<&'a str, Failure> {
    let [subject] = call.subjects else { return Err(Failure::Failed("a project verb runs on one project at a time".into())) };
    Ok(subject.address.name())
}

/// Explains a project: its charter, repositories, supervision and convoys.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.explain", subject = "project", effect = "read", idempotent, crew(supervised))]
struct ExplainProject {}

#[async_trait]
impl SubjectVerb for ExplainProject {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        host.explain_project(project(call)?).await.map(CommandValue::ProjectExplanation).map_err(Failure::Refused)
    }
}

/// The project's dispatch board: its tracked issues and how each ranks.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.dispatch_board", subject = "project", effect = "read", idempotent, crew(supervised))]
struct DispatchBoard {}

#[async_trait]
impl SubjectVerb for DispatchBoard {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let board = host.dispatch_board(project(call)?).await.map_err(Failure::Refused)?;
        Ok(CommandValue::DispatchBoard(Box::new(board)))
    }
}

/// The project's dispatch queue: what it would start next.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.dispatch_queue", subject = "project", effect = "read", idempotent, crew(supervised))]
struct DispatchQueue {}

#[async_trait]
impl SubjectVerb for DispatchQueue {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let queue = host.dispatch_queue(project(call)?).await.map_err(Failure::Refused)?;
        Ok(CommandValue::DispatchQueue(Box::new(queue)))
    }
}

/// The project's fleet: its convoys' crews and where they run.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.fleet", subject = "project", effect = "read", idempotent, crew(supervised))]
struct Fleet {
    /// One convoy of the project, by name.
    convoy: Option<String>,
}

#[async_trait]
impl SubjectVerb for Fleet {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let convoy = self.convoy.as_deref().filter(|convoy| !convoy.is_empty());
        let fleet = host.fleet(project(call)?, convoy).await.map_err(Failure::Refused)?;
        Ok(CommandValue::FleetList(Box::new(fleet)))
    }
}

/// The project's stalled crew work, with each stall's cause and supervisor.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "project.stalls", subject = "project", effect = "read", idempotent, crew(supervised))]
struct Stalls {
    /// Complete evidence for each stall.
    full: Option<bool>,
}

#[async_trait]
impl SubjectVerb for Stalls {
    /// The fleet's stalls, narrowed to the project's: a shared cause counts only the project's
    /// stalls, so the listing reveals nothing of another project.
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let project = project(call)?;
        let mut stalls = host.stalls(self.full.unwrap_or(false)).await.map_err(Failure::Refused)?;
        let namespace = call.caller.crew.as_ref().map(|crew| crew.namespace.as_str());
        stalls.rows.retain(|row| row.project.as_deref() == Some(project) && namespace.is_none_or(|namespace| row.namespace == namespace));
        let mut counts = BTreeMap::new();
        for row in &stalls.rows {
            *counts.entry(row.cause_group.clone()).or_insert(0) += 1;
        }
        for row in &mut stalls.rows {
            row.shared_cause_count = counts[&row.cause_group];
        }
        Ok(CommandValue::CrewStalls(Box::new(stalls)))
    }
}

/// The convoy's shipped session logs, one per thread (#4960): only the threads of its sessions.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.session_logs", subject = "convoy", effect = "read", idempotent, crew(own))]
struct SessionLogs {}

#[async_trait]
impl SubjectVerb for SessionLogs {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let (_, name) = convoy(call)?;
        host.session_logs(&name).await.map(|streams| CommandValue::SessionLogs { streams }).map_err(Failure::Refused)
    }
}

/// A page of one of the convoy's threads' shipped session log (#4960), from a cursor.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.session_log", subject = "convoy", effect = "read", idempotent, crew(own))]
struct SessionLog {
    /// The thread's harness, as `session-log list` names it before the colon.
    harness: String,
    thread: String,
    /// Where the page starts (`<generation>.<seq>`); the log's start when absent.
    from: Option<String>,
}

#[async_trait]
impl SubjectVerb for SessionLog {
    async fn answer(&self, call: &Call<'_>, host: &dyn ConvoyCommands) -> Result<CommandValue, Failure> {
        let (_, name) = convoy(call)?;
        let page = host.session_log(&name, &self.harness, &self.thread, self.from.as_deref()).await.map_err(Failure::Refused)?;
        Ok(CommandValue::SessionLog(Box::new(page)))
    }
}
