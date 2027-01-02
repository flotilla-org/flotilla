//! Seating a ready vessel's crews (#3108): each crew's terminal session in the vessel's
//! environment. Eager crews start once the vessel is ready, a latent one once its work goes
//! Working; a session its pool lost starts its next launch, and an exited agent's next launch
//! starts when its work resumes. Crews start in order, each once the one before it runs.
//!
//! Seating runs in the vessel's plan once it is realised, and writes only terminal requests: the
//! Vessel controller writes the vessel's edges. Each crew session is a holding of the realised
//! vessel, so its commits plan the vessel again. A crew that cannot be seated breaks the vessel.

use std::path::PathBuf;

use flotilla_agent::adapter::{seat_members, AgentRequirement, BriefShape, CrewBriefMember, SeatBrief};
use flotilla_protocol::{agent_choice::fed_shape, LifecycleReading};
use flotilla_resources::{
    address::artifact_slot_record_name,
    crew_sessions::CrewState,
    feeder_records::{FeederLaunchRequest, FeederRecord},
    terminal_records::{launched, TerminalLaunchRequest, TerminalLaunchSource, TerminalRecord},
    terminal_session_name,
    vessel_planning::{Held, HeldKind},
    vessel_reads::VesselRead,
    CrewSource, CrewWorkPhase, ResourceError, TerminalBrief, WorkPhase,
};

use super::{legible_waiting_for, Seating, VesselPlanning};

/// What seating a vessel's crews found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Seated {
    /// Every crew that should run is running.
    All,
    /// A crew waits for what this names.
    Waiting(String),
    /// A crew cannot be seated: the vessel breaks.
    Failed(String),
}

impl Seating {
    fn waiting(&self, waiting_for: impl Into<String>) -> Seated {
        Seated::Waiting(legible_waiting_for(waiting_for.into(), self.placement_decision.as_ref()))
    }
}

/// Crew session `record` as a holding of its vessel: the session, so that each of its launches
/// is followed.
fn held_terminal(record: &TerminalRecord) -> Held {
    Held { kind: HeldKind::Terminal, launch: launched(&record.name).to_owned(), home: record.home.clone(), ready: record.is_running() }
}

impl VesselPlanning {
    /// Seats `obj`'s crews with `seating`: what the first crew not yet running waits for, starting
    /// its session when `act`, else only reading what it would do. When `act`, each session it
    /// found or started is added to `held`.
    pub(super) async fn seat(&self, obj: &VesselRead, seating: &Seating, act: bool, held: &mut Vec<Held>) -> Result<Seated, ResourceError> {
        let (convoy, requirement) = (&seating.convoy, &seating.requirement);
        let starts_active = |index: usize, process: &flotilla_resources::CrewSpec| {
            requirement.starts_eagerly(index)
                || convoy
                    .seat(obj.work(), &process.role)
                    .is_some_and(|work| matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Interrupted))
        };
        for (crew_index, process) in requirement.crew.iter().enumerate() {
            let should_start = starts_active(crew_index, process);
            if let Some(choice) = feeder_choice(process).map_err(ResourceError::invalid)? {
                match self.seat_feeder(obj, seating, act, held, process, &choice, should_start, &starts_active).await? {
                    Some(seated) => return Ok(seated),
                    None => continue,
                }
            }
            let terminal_name = terminal_session_name(&obj.launch.name, &process.role);
            match self.terminals()?.get(&terminal_name, None).map_err(ResourceError::other)? {
                Some(record) => {
                    if act {
                        held.push(held_terminal(&record));
                    }
                    let state = record.state();
                    let stopped = || record.not_running().unwrap_or_else(|| format!("terminal session {terminal_name} stopped"));
                    if state == CrewState::Failed {
                        return Ok(Seated::Failed(stopped()));
                    }
                    // A crew agent that exited or whose launch its pool lost interrupts its work:
                    // its next launch waits for the convoy to record that interruption.
                    let agent = matches!(process.source, CrewSource::Agent { .. });
                    if state == CrewState::Stopped || (agent && state == CrewState::Lost) {
                        if agent {
                            let (active, work_phase) = wanted_running(seating, obj.work(), &process.role, should_start);
                            if !active {
                                continue;
                            }
                            // A resumed crew's interrupted agent starts its next launch.
                            if act && work_phase == Some(WorkPhase::Interrupted) {
                                self.terminals()?.renew(&terminal_name).map_err(ResourceError::other)?;
                            }
                            return Ok(Seated::Waiting(format!("crew {}'s terminal session {terminal_name} to relaunch", process.role)));
                        }
                        return Ok(Seated::Failed(stopped()));
                    }
                    // A tool's launch its pool lost is never revived: the next launch replaces it.
                    if state == CrewState::Lost {
                        if act {
                            self.terminals()?.renew(&terminal_name).map_err(ResourceError::other)?;
                        }
                        return Ok(seating.waiting(format!("terminal session {terminal_name} to relaunch")));
                    }
                    if state == CrewState::Starting || (should_start && state != CrewState::Running) {
                        return Ok(seating.waiting(format!("terminal session {terminal_name} to become running")));
                    }
                }
                None => {
                    if !should_start {
                        continue;
                    }
                    // #3907: a requester whose binding was revoked waits with the
                    // reason; only a rebind or a new authorization starts it again.
                    if let Some(reason) = self.account_wait(&obj.launch.convoy, process).await? {
                        return Ok(seating.waiting(reason));
                    }
                    let source = match &process.source {
                        CrewSource::Tool { command } => TerminalLaunchSource::Tool { command: command.clone() },
                        CrewSource::Agent { selector, prompt, brief_template } => {
                            let members = crew_members(seating, obj.work(), &starts_active);
                            let mut brief = match self
                                .agent_brief(obj, seating, &process.role, prompt.as_deref(), brief_template.as_deref(), &members)
                                .await?
                            {
                                Ok(brief) => brief,
                                Err(seated) => return Ok(seated),
                            };
                            brief.copies = seating.brief_copies.clone();
                            TerminalLaunchSource::Agent {
                                capability: selector.capability.clone(),
                                adapter: selector.adapter.clone(),
                                model: selector.model.clone(),
                                brief,
                            }
                        }
                    };
                    // Its credentials are delivered at launch from the vessel's requirement, never
                    // stored with the request.
                    if !act {
                        return Ok(seating.waiting(format!("terminal session {terminal_name} to start")));
                    }
                    self.terminals()?
                        .request(TerminalLaunchRequest {
                            session: terminal_name.clone(),
                            environment: seating.environment.clone(),
                            vessel: Some(obj.launch.name.clone()),
                            role: process.role.clone(),
                            pool: seating.pool.clone(),
                            cwd: seating.terminal_cwd.clone(),
                            env: Default::default(),
                            source,
                        })
                        .map_err(ResourceError::other)?;
                    // Followed from its request: its commits plan the vessel again.
                    if let Some(record) = self.terminals()?.get(&terminal_name, None).map_err(ResourceError::other)? {
                        held.push(held_terminal(&record));
                    }
                    return Ok(seating.waiting(format!("terminal session {terminal_name} to become running")));
                }
            }
        }

        Ok(Seated::All)
    }

    /// Seats crew `process` as a feeder of its vessel's Fearnought server, as [`Self::seat`]
    /// seats a terminal: `None` once it runs or need not, else what seating waits for or why it
    /// cannot.
    #[allow(clippy::too_many_arguments)]
    async fn seat_feeder(
        &self,
        obj: &VesselRead,
        seating: &Seating,
        act: bool,
        held: &mut Vec<Held>,
        process: &flotilla_resources::CrewSpec,
        choice: &FeederChoice,
        should_start: bool,
        starts_active: &(dyn Fn(usize, &flotilla_resources::CrewSpec) -> bool + Sync),
    ) -> Result<Option<Seated>, ResourceError> {
        let name = feeder_name(&obj.launch.name, &process.role);
        let record = self.feeders()?.get(&name).map_err(ResourceError::other)?;
        if let Some(record) = &record {
            if act {
                held.push(held_feeder(record));
            }
            match &record.reading {
                LifecycleReading::Ready { .. } => return Ok(None),
                LifecycleReading::InProgress | LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. } => {
                    return Ok(Some(seating.waiting(format!("feeder {name} to become running"))));
                }
                LifecycleReading::Failed { reason } => return Ok(Some(Seated::Failed(format!("feeder {name} failed: {reason}")))),
                LifecycleReading::GaveUp { cause, .. } => return Ok(Some(Seated::Failed(format!("feeder {name} gave up: {cause}")))),
                // An agent whose feeder ended starts its next launch at once while its crew is
                // still wanted running; the convoy reads it Interrupted until that launch runs.
                LifecycleReading::Lost { .. } | LifecycleReading::Released => {
                    if !wanted_running(seating, obj.work(), &process.role, should_start).0 {
                        return Ok(None);
                    }
                }
            }
        } else if !should_start {
            return Ok(None);
        }
        if let Some(reason) = self.account_wait(&obj.launch.convoy, process).await? {
            return Ok(Some(seating.waiting(reason)));
        }
        let CrewSource::Agent { prompt, brief_template, .. } = &process.source else { unreachable!("only an agent is fed") };
        let members = crew_members(seating, obj.work(), starts_active);
        let mut brief = match self.agent_brief(obj, seating, &process.role, prompt.as_deref(), brief_template.as_deref(), &members).await? {
            Ok(brief) => brief,
            Err(seated) => return Ok(Some(seated)),
        };
        brief.copies = seating.brief_copies.clone();
        if !act {
            return Ok(Some(seating.waiting(format!("feeder {name} to start"))));
        }
        let feeders = self.feeders()?;
        feeders
            .request(FeederLaunchRequest {
                process: name.clone(),
                environment: seating.environment.clone(),
                vessel: obj.launch.name.clone(),
                role: process.role.clone(),
                cwd: seating.terminal_cwd.clone(),
                harness: choice.harness.clone(),
                model: choice.model.clone(),
                shape: choice.shape.clone(),
                effort: None,
                brief,
            })
            .map_err(ResourceError::other)?;
        // Followed from its request: its commits plan the vessel again.
        if let Some(record) = feeders.get(&name).map_err(ResourceError::other)? {
            held.push(held_feeder(&record));
        }
        Ok(Some(seating.waiting(format!("feeder {name} to become running"))))
    }

    /// The brief of crew `role` aboard `obj`: its brief artifact's, once replicated, else one
    /// rendered here, as a whole prompt always is: it says where the crew was placed. `Err` is what
    /// seating it waits for or why it cannot be seated.
    async fn agent_brief(
        &self,
        obj: &VesselRead,
        seating: &Seating,
        role: &str,
        prompt: Option<&str>,
        brief_template: Option<&str>,
        members: &[CrewBriefMember],
    ) -> Result<Result<TerminalBrief, Seated>, ResourceError> {
        let (convoy, requirement) = (&seating.convoy, &seating.requirement);
        let context = flotilla_resources::TerminalCrewContext {
            namespace: self.namespace.clone(),
            convoy: obj.launch.convoy.clone(),
            vessel_ref: obj.launch.name.clone(),
        };
        let mut render_options = self.brief_templates.render_options_with_fork_stance(
            brief_template,
            Some(&convoy.launch.project),
            seating.checkout_paths.iter().map(PathBuf::from),
            seating.fork_stance,
        );
        render_options.apply_cascade(convoy.workflow().cascade.as_deref(), role);
        render_options.has_credential_scope = !requirement.credential_scopes.is_empty();
        let shape = BriefShape::of_template(brief_template);
        let artifacts = convoy.launch.admission.as_ref().is_some_and(|admission| admission.brief_artifacts);
        let brief = if artifacts && shape == BriefShape::Sectioned {
            let name = artifact_slot_record_name(&context.convoy, role, "brief", &context.convoy).map_err(ResourceError::invalid)?;
            let artifact = match self.reads.artifacts.get_read(&self.namespace, &name).await {
                Ok(artifact) => artifact.object,
                Err(ResourceError::NotFound { .. }) => {
                    return Ok(Err(seating.waiting(format!("brief artifact {name} to replicate"))));
                }
                Err(error) => return Err(error),
            };
            flotilla_resources::TerminalBrief {
                path: flotilla_agent::adapter::crew_brief_path(role),
                content: String::new(),
                artifact_digest: Some(artifact.spec.digest),
                copies: Vec::new(),
            }
        } else {
            let address = flotilla_resources::crew_role_address(&convoy.launch.project, convoy.name(), obj.work(), role);
            let book = flotilla_messaging::crew_address_book(self.lifecycle_reads.as_ref(), &self.reads.cascade, &self.namespace, &address)
                .await?;
            let place = match shape {
                BriefShape::Sectioned => None,
                BriefShape::Whole => {
                    let name = &seating.environment;
                    let environment = self.environment(name)?;
                    let environment = environment.ok_or_else(|| ResourceError::other(format!("environment {name} is no longer held")))?;
                    let repositories = self.reads.repositories.as_ref();
                    let place = self.reads.place.place(&self.namespace, &environment, requirement, repositories, &seating.repository_refs);
                    Some(place.await.map_err(ResourceError::other)?)
                }
            };
            let brief = SeatBrief {
                convoy: &convoy.launch,
                context: &context,
                vessel: obj.work(),
                role,
                prompt,
                members,
                options: &render_options,
                repository_refs: &seating.repository_refs,
                credential_scopes: &requirement.credential_scopes,
                work_dir: Some(&seating.terminal_cwd),
                place: place.as_ref(),
            }
            .render(&book);
            match brief {
                Ok(brief) => brief,
                Err(message) => return Ok(Err(Seated::Failed(message))),
            }
        };
        Ok(Ok(brief))
    }
}

/// Each crew member aboard the vessel and the other vessels, for a brief's crew table.
fn crew_members(
    seating: &Seating,
    vessel_name: &str,
    starts_active: &(dyn Fn(usize, &flotilla_resources::CrewSpec) -> bool + Sync),
) -> Vec<CrewBriefMember> {
    seat_members(Some(&seating.requirement), vessel_name, &seating.convoy.workflow().vessels, starts_active)
}

/// The choice a crew agent runs as a feeder by: its harness, model and shape, every segment its
/// connector fills filled.
pub(crate) struct FeederChoice {
    pub harness: String,
    pub model: Option<String>,
    pub shape: String,
}

/// `process`'s choice when its shape is fed to Fearnought; none for a tool or a terminal shape.
pub(crate) fn feeder_choice(process: &flotilla_resources::CrewSpec) -> Result<Option<FeederChoice>, String> {
    let CrewSource::Agent { selector, .. } = &process.source else { return Ok(None) };
    let requirement = AgentRequirement::of_selector(selector)?;
    let Some(shape) = fed_shape(&requirement.adapter, selector.shape.as_deref()) else { return Ok(None) };
    Ok(Some(FeederChoice { harness: requirement.adapter, model: requirement.model, shape }))
}

/// The process a crew's feeder launches are of: `feeder-<vessel launch>-<role>`.
pub(crate) fn feeder_name(vessel: &str, role: &str) -> String {
    format!("feeder-{vessel}-{role}")
}

/// Crew feeder `record` as a holding of its vessel.
fn held_feeder(record: &FeederRecord) -> Held {
    Held { kind: HeldKind::Feeder, launch: launched(&record.name).to_owned(), home: record.home.clone(), ready: record.is_running() }
}

/// Whether crew `role` aboard work `vessel` is wanted running, being Working or Interrupted or
/// starting with its work while it launches or runs; and the work's phase.
fn wanted_running(seating: &Seating, vessel: &str, role: &str, should_start: bool) -> (bool, Option<WorkPhase>) {
    let work_phase = seating.convoy.work.get(vessel).map(|work| work.phase);
    let crew_phase = seating.convoy.seat(vessel, role).map(|work| work.phase);
    let active = matches!(crew_phase, Some(CrewWorkPhase::Working | CrewWorkPhase::Interrupted))
        || (matches!(crew_phase, None | Some(CrewWorkPhase::Pending))
            && should_start
            && matches!(work_phase, Some(WorkPhase::Launching | WorkPhase::Running)));
    (active, work_phase)
}
