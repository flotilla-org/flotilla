use clap::Subcommand;

use crate::{
    commands::{
        agent::AgentNoun, checkout::CheckoutNoun, convoy::ConvoyNoun, cr::CrNoun, crew::CrewNoun, dispatch::DispatchNoun,
        environment::EnvironmentNoun, fulfilment::FulfilmentNoun, issue::IssueNoun, project::ProjectNoun, repo::RepoNoun,
        workflow_template::WorkflowTemplateNoun,
    },
    Resolved,
};

/// All domain noun commands. Used by host routing to parse inner commands,
/// and as the top-level dispatch type.
#[derive(Debug, Subcommand)]
pub enum NounCommand {
    Repo(RepoNoun),
    Environment(EnvironmentNoun),
    Checkout(CheckoutNoun),
    Convoy(ConvoyNoun),
    Dispatch(DispatchNoun),
    Crew(Box<CrewNoun>),
    Cr(CrNoun),
    Issue(IssueNoun),
    Agent(AgentNoun),
    WorkflowTemplate(WorkflowTemplateNoun),
    Project(ProjectNoun),
    Fulfilment(FulfilmentNoun),
    // Host is NOT included — host doesn't nest inside host
}

impl NounCommand {
    pub fn resolve(self) -> Result<Resolved, String> {
        match self {
            NounCommand::Repo(noun) => noun.resolve(),
            NounCommand::Environment(noun) => noun.resolve(),
            NounCommand::Checkout(noun) => noun.resolve(),
            NounCommand::Convoy(noun) => noun.resolve(),
            NounCommand::Dispatch(noun) => noun.resolve(),
            NounCommand::Crew(noun) => noun.resolve(),
            NounCommand::Cr(noun) => noun.resolve(),
            NounCommand::Issue(noun) => noun.resolve(),
            NounCommand::Agent(noun) => noun.resolve(),
            NounCommand::WorkflowTemplate(noun) => noun.resolve(),
            NounCommand::Project(noun) => noun.resolve(),
            NounCommand::Fulfilment(noun) => noun.resolve(),
        }
    }
}
