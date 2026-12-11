use std::sync::Arc;

use flotilla_protocol::{CommandValue, DaemonEvent, NodeId, RepoIdentity, StepStatus};
pub use flotilla_protocol::{Step, StepAction, StepOutcome};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

use flotilla_daemon_api::event_sink::EventSink;
use flotilla_paths::path_context::ExecutionEnvironmentPath;

/// Resolves symbolic step actions into outcomes.
#[async_trait::async_trait]
pub trait StepResolver: Send + Sync {
    async fn resolve(&self, description: &str, action: StepAction, prior: &[StepOutcome]) -> Result<StepOutcome, String>;
}

/// A plan of steps to execute for a command.
pub struct StepPlan {
    pub steps: Vec<Step>,
}

impl StepPlan {
    pub fn new(steps: Vec<Step>) -> Self {
        Self { steps }
    }
}

/// Execute a step plan on this host, emitting progress events and checking cancellation between steps.
#[allow(clippy::too_many_arguments)]
pub async fn run_step_plan(
    plan: StepPlan,
    command_id: u64,
    local_host: NodeId,
    repo_identity: RepoIdentity,
    repo: ExecutionEnvironmentPath,
    cancel: CancellationToken,
    event_sink: Arc<dyn EventSink>,
    resolver: &dyn StepResolver,
) -> CommandValue {
    let step_count = plan.steps.len();
    info!(%command_id, %step_count, %local_host, "running step plan");
    let mut outcomes: Vec<StepOutcome> = Vec::new();
    let progress = |index: usize, description: &str, status: StepStatus| {
        debug!(%command_id, step_index = index, step_count, %description, ?status, "emit_step_update");
        event_sink.emit(DaemonEvent::CommandStepUpdate {
            command_id,
            node_id: local_host.clone(),
            repo_identity: repo_identity.clone(),
            repo: Some(repo.as_path().to_path_buf()),
            step_index: index,
            step_count,
            description: description.to_owned(),
            status,
        });
    };

    for (index, step) in plan.steps.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return CommandValue::Cancelled;
        }
        progress(index, &step.description, StepStatus::Started);
        let outcome = resolver.resolve(&step.description, step.action, &outcomes).await;
        // Cancellation wins over a successful in-flight step, but provider
        // errors still surface so we don't hide the underlying failure.
        if cancel.is_cancelled() && outcome.is_ok() {
            return CommandValue::Cancelled;
        }
        match outcome {
            Ok(step_outcome) => {
                let status = match &step_outcome {
                    StepOutcome::Skipped => StepStatus::Skipped,
                    _ => StepStatus::Succeeded,
                };
                progress(index, &step.description, status);
                outcomes.push(step_outcome);
            }
            Err(e) => {
                progress(index, &step.description, StepStatus::Failed { message: e.clone() });
                return prior_result_or_error(&outcomes, e);
            }
        }
    }

    // Return the last meaningful result, or Ok if no step produced one
    outcomes
        .into_iter()
        .rev()
        .find_map(|o| match o {
            StepOutcome::CompletedWith(r) => Some(r),
            _ => None,
        })
        .unwrap_or(CommandValue::Ok)
}

fn prior_result_or_error(outcomes: &[StepOutcome], error: String) -> CommandValue {
    let prior_result = outcomes.iter().rev().find_map(|o| match o {
        StepOutcome::CompletedWith(r) => Some(r.clone()),
        _ => None,
    });
    prior_result.unwrap_or(CommandValue::Error { message: error })
}

#[cfg(test)]
mod tests;
