use std::path::PathBuf;

use clap::{Parser, Subcommand};
use flotilla_protocol::{
    AgentOverride, Command, CommandAction, ConvoyAutoAttach, ConvoyStartIntent, DispatchPromiseRequest, IssueRef, IssueSelector,
    IssueSource,
};

use crate::{
    quote::quote_value,
    resolved::{HostResolution, RepoContext},
    Resolved,
};

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(about = "Manage convoys", subcommand_precedence_over_arg = true)]
pub struct ConvoyNoun {
    /// Convoy role or role@project address
    pub subject: Option<String>,

    #[command(subcommand)]
    pub verb: ConvoyVerb,
}

// Variants with arguments take an `Args` struct so clap builds each in its
// own call; inline fields share one frame that overflowed Windows' 1 MiB
// main thread in unoptimised builds (flotilla-org/flotilla#2588).
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConvoyVerb {
    /// List convoys and their crew across the fleet
    List,
    /// Explain why this convoy is holding in its current phase
    Explain(ConvoyExplainArgs),
    /// Manage the work aboard a convoy's vessels
    Work(ConvoyWorkNoun),
    /// An operator's attributed verdict on one promise
    Promise(ConvoyPromiseNoun),
    /// Link an issue or change request to a convoy
    Link(ConvoyLinkArgs),
    /// Unlink a discovered subject and suppress automatic rediscovery
    Unlink(ConvoyUnlinkArgs),
    /// Give a convoy a title, or an empty one to remove it; its name and address never change
    Rename(ConvoyRenameArgs),
    /// Abandon a convoy; its teardown archives any work its checkouts hold
    Abandon(ConvoyAbandonArgs),
    /// End a convoy as delivered: Landed with disposition `ended`, not Abandoned. An operator's
    /// end retracts the promises still open; a crew may end its own convoy
    End(ConvoyEndArgs),
    /// Close a crew's account binding and open a new one; its harness restarts on it and continues its conversation
    Rebind(ConvoyRebindArgs),
    /// Send crew a message; use --reopen to reactivate a settled completion
    Resume(ConvoyResumeArgs),
    /// Start a convoy through Project-scoped admission completion
    Start(Box<ConvoyStartArgs>),
    /// Create a convoy from a workflow template
    Create(ConvoyCreateArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyExplainArgs {
    /// Convoy name or role@project address (also accepted before `explain`)
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyLinkArgs {
    pub name: String,
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyRenameArgs {
    pub name: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyUnlinkArgs {
    pub name: String,
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyAbandonArgs {
    /// Convoy role or role@project address
    pub name: String,
    /// Why the convoy is abandoned
    #[arg(long)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyEndArgs {
    /// Convoy role or role@project address
    pub name: String,
    /// Why the convoy ends; recorded on each promise the end retracts
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyRebindArgs {
    /// Convoy role or role@project address
    pub name: String,
    /// The crew role whose account is rebound
    #[arg(long)]
    pub role: String,
    /// Pin the new binding to this authorized credential; otherwise a random draw
    #[arg(long)]
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyResumeArgs {
    /// Convoy role or role@project address
    pub name: String,
    /// Message for the existing crew; Done work in Landing or with all promises terminal stays complete unless --reopen is set
    #[arg(long, required_unless_present = "withdraw", conflicts_with = "withdraw")]
    pub prompt: Option<String>,
    /// Withdraw the brief waiting for the next turn boundary
    #[arg(long, conflicts_with_all = ["prompt", "vessel", "role"])]
    pub withdraw: bool,
    /// Vessel name; inferred when exactly one active or completed crew member matches
    #[arg(long)]
    pub vessel: Option<String>,
    /// Crew role; inferred when exactly one active or completed crew member matches
    #[arg(long)]
    pub role: Option<String>,
    /// Explicitly reopen an accepted crew completion
    #[arg(long, conflicts_with = "withdraw")]
    pub reopen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyStartArgs {
    /// Project whose definitions and repository set admission snapshots
    #[arg(long)]
    pub project: String,
    /// Existing pull request number to adopt
    #[arg(
        long = "pr",
        conflicts_with_all = ["branch", "issue", "issue_service", "issue_scope"],
        value_parser = parse_pr_number
    )]
    pub change_request: Option<String>,
    /// Continue an existing remote branch (requires a single-repository project)
    #[arg(long, conflicts_with_all = ["branch", "change_request", "continue_pr"])]
    pub continue_branch: Option<String>,
    /// Continue an existing open PR and its current remote head
    #[arg(long, conflicts_with_all = ["branch", "change_request", "continue_branch"], value_parser = parse_pr_number)]
    pub continue_pr: Option<String>,
    /// Opaque external issue ID
    #[arg(long)]
    pub issue: Option<String>,
    /// Portable issue service identity; requires --issue and --issue-scope
    #[arg(long)]
    pub issue_service: Option<String>,
    /// Portable issue scope identity; requires --issue and --issue-service
    #[arg(long)]
    pub issue_scope: Option<String>,
    /// Human-facing convoy role within the project
    #[arg(long)]
    pub name: Option<String>,
    /// Complete git branch name
    #[arg(long)]
    pub branch: Option<String>,
    /// Workflow template; defaults from the Project
    #[arg(long)]
    pub workflow: Option<String>,
    /// Workflow input value (repeatable): --input key=value
    #[arg(long = "input", value_parser = parse_input_kv)]
    pub inputs: Vec<(String, String)>,
    /// Human free-text appended to the crew Brief
    #[arg(long)]
    pub instruction: Option<String>,
    /// Pin a fulfilment kind for vessel provisioning
    #[arg(long = "fulfilment")]
    pub placement_policy: Option<String>,
    /// Add a capability need (repeatable)
    #[arg(long = "need")]
    pub needs: Vec<String>,
    /// Reason for a pin above the least privileged alternatives
    #[arg(long = "escalation-reason")]
    pub escalation_reason: Option<String>,
    /// Agent harness override (repeatable): --agent [capability=]harness[:segment]...,
    /// each segment a model or shape the harness declares; the bare form applies to the
    /// `code` capability, e.g. --agent claude-code:opus:sdk
    #[arg(long = "agent", value_parser = parse_agent_override)]
    pub agent_overrides: Vec<AgentOverride>,
    /// Exclude a template promise at admission (repeatable): --exclude-promise role=kind
    #[arg(long = "exclude-promise", value_parser = parse_promise_exclusion)]
    pub promise_exclusions: Vec<(String, String)>,
    /// Pin a role's account (repeatable): --account role=credential. An
    /// authorized pin wins over the random draw; an unauthorized one refuses.
    #[arg(long = "account", value_parser = parse_account_pin)]
    pub account_pins: Vec<(String, String)>,
    /// Dispatch a promise (repeatable): --promise kind:label[@vessel/role].
    /// The owner defaults to the workflow's deliverer, e.g. --promise pr:api-split
    #[arg(long = "promise", value_parser = parse_dispatch_promise)]
    pub promises: Vec<DispatchPromiseRequest>,
    /// Explicit skill import or -name removal (repeatable)
    #[arg(long = "skill", allow_hyphen_values = true)]
    pub skills: Vec<String>,
    /// Add a feature to the model draw (repeatable), beside the issue's labels: each multiplies
    /// the models' weights by its row in the dispatch weights, e.g. --feature frontier
    #[arg(long = "feature")]
    pub features: Vec<String>,
    /// Which session shapes the model and harness draw keeps: cli, agent-view or any. The
    /// dispatch weights' default applies without it
    #[arg(long = "surface", value_parser = ["cli", "agent-view", "any"])]
    pub surface: Option<String>,
    /// What people call the convoy; `convoy rename` changes it later. The name and address
    /// never change
    #[arg(long)]
    pub title: Option<String>,
    /// Create the convoy without attaching the caller to its first crew session
    #[arg(long, conflicts_with = "attach")]
    pub no_attach: bool,
    /// Attach to the convoy's first crew session even when a presentation surface is connected
    #[arg(long, conflicts_with = "no_attach")]
    pub attach: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyCreateArgs {
    /// Workflow template to instantiate
    #[arg(long)]
    pub template: String,
    /// Input value (repeatable): --input key=value
    #[arg(long = "input", value_parser = parse_input_kv)]
    pub inputs: Vec<(String, String)>,
    /// Git ref (branch/tag/commit) within the repository
    #[arg(long = "ref")]
    pub r#ref: Option<String>,
    /// Project this convoy belongs to; its repositories come from the project
    #[arg(long = "project", value_name = "NAME")]
    pub project_ref: String,
    /// Pin a fulfilment kind for vessel provisioning
    #[arg(long = "fulfilment")]
    pub placement_policy: Option<String>,
    /// Reason for a pin above the least privileged alternatives
    #[arg(long = "escalation-reason", conflicts_with = "adopted_checkout")]
    pub escalation_reason: Option<String>,
    /// Existing local checkout/worktree to adopt as the convoy vessel
    #[arg(long = "adopt-checkout")]
    pub adopted_checkout: Option<PathBuf>,
}

fn parse_promise_exclusion(raw: &str) -> Result<(String, String), String> {
    let (role, kind) = raw
        .split_once('=')
        .filter(|(role, kind)| !role.is_empty() && !kind.is_empty())
        .ok_or_else(|| format!("promise exclusion must be role=kind: {raw}"))?;
    Ok((role.to_string(), kind.to_string()))
}

fn parse_account_pin(raw: &str) -> Result<(String, String), String> {
    let (role, credential) = raw
        .split_once('=')
        .filter(|(role, credential)| !role.is_empty() && !credential.is_empty())
        .ok_or_else(|| format!("account pin must be role=credential: {raw}"))?;
    Ok((role.to_string(), credential.to_string()))
}

fn parse_dispatch_promise(raw: &str) -> Result<DispatchPromiseRequest, String> {
    raw.parse()
}

fn parse_input_kv(raw: &str) -> Result<(String, String), String> {
    let (key, value) = raw.split_once('=').ok_or_else(|| format!("input must be key=value: {raw}"))?;
    if key.is_empty() {
        return Err(format!("input key cannot be empty: {raw}"));
    }
    Ok((key.to_string(), value.to_string()))
}

/// `[capability=]adapter[:model]` — bare adapter applies to the `code`
/// capability, the one every stock coding workflow's crew selects on.
fn parse_agent_override(raw: &str) -> Result<AgentOverride, String> {
    raw.parse()
}

fn parse_pr_number(raw: &str) -> Result<String, String> {
    match raw.parse::<u64>() {
        Ok(number) if number > 0 => Ok(number.to_string()),
        _ => Err(format!("pull request number must be a positive integer: {raw}")),
    }
}

fn resolve_adopted_checkout(path: PathBuf) -> Result<Box<PathBuf>, String> {
    std::fs::canonicalize(&path).map(Box::new).map_err(|err| format!("adopted checkout path {} cannot be resolved: {err}", path.display()))
}

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
pub struct ConvoyWorkNoun {
    /// Vessel (work) name within the convoy
    pub subject: String,

    #[command(subcommand)]
    pub verb: ConvoyWorkVerb,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConvoyWorkVerb {
    /// Mark the work aboard a vessel complete
    Complete {
        /// Optional completion message recorded on the work entry
        #[arg(long)]
        message: Option<String>,
        /// Override agent-owned completion state
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
pub struct ConvoyPromiseNoun {
    /// The promise's label within the convoy
    pub subject: String,

    #[command(subcommand)]
    pub verb: ConvoyPromiseVerb,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConvoyPromiseVerb {
    /// Keep the promise by an operator's verdict
    Keep(ConvoyPromiseVerdictArgs),
    /// Retract the promise by an operator's verdict
    Retract(ConvoyPromiseVerdictArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ConvoyPromiseVerdictArgs {
    /// Why, recorded with the verdict
    #[arg(long)]
    pub reason: String,
}

impl ConvoyNoun {
    pub fn resolve(self) -> Result<Resolved, String> {
        match self.verb {
            ConvoyVerb::List => {
                if self.subject.is_some() {
                    return Err("convoy list takes no subject".to_string());
                }
                Ok(Resolved::Ready(Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::QueryFleetList { project: None, crew_id: None, convoy: None },
                }))
            }
            ConvoyVerb::Explain(args) => Ok(Resolved::NeedsContext {
                command: Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::QueryExplainConvoy {
                        namespace: None,
                        name: match (self.subject, args.name) {
                            (Some(name), None) | (None, Some(name)) => name,
                            (None, None) => return Err("convoy name is required for `explain`".to_string()),
                            (Some(_), Some(_)) => return Err("provide only one convoy name for `explain`".to_string()),
                        },
                    },
                },
                repo: RepoContext::None,
                host: HostResolution::Local,
            }),
            ConvoyVerb::Work(work) => match work.verb {
                ConvoyWorkVerb::Complete { message: _, force: false } => Err("human work completion requires --force".to_string()),
                ConvoyWorkVerb::Complete { message, force: true } => Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyWorkForceComplete {
                            convoy: self.subject.ok_or_else(|| "convoy name is required before `work`".to_string())?,
                            work: work.subject,
                            message,
                        },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                }),
            },
            ConvoyVerb::Promise(promise) => {
                let (keep, args) = match promise.verb {
                    ConvoyPromiseVerb::Keep(args) => (true, args),
                    ConvoyPromiseVerb::Retract(args) => (false, args),
                };
                if args.reason.trim().is_empty() {
                    return Err("a promise verdict requires a non-empty --reason".to_string());
                }
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyPromiseVerdict {
                            convoy: self.subject.ok_or_else(|| "convoy name is required before `promise`".to_string())?,
                            promise: promise.subject,
                            keep,
                            reason: args.reason,
                        },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::Link(ConvoyLinkArgs { name, reference }) => Ok(Resolved::NeedsContext {
                command: Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::ConvoyLink { namespace: None, name, reference },
                },
                repo: RepoContext::None,
                host: HostResolution::Local,
            }),
            ConvoyVerb::Rename(ConvoyRenameArgs { name, title }) => Ok(Resolved::NeedsContext {
                command: Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::ConvoyRename { namespace: None, name, title },
                },
                repo: RepoContext::None,
                host: HostResolution::Local,
            }),
            ConvoyVerb::Unlink(ConvoyUnlinkArgs { name, reference }) => Ok(Resolved::NeedsContext {
                command: Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::ConvoyUnlink { namespace: None, name, reference },
                },
                repo: RepoContext::None,
                host: HostResolution::Local,
            }),
            ConvoyVerb::Abandon(ConvoyAbandonArgs { name, reason }) => {
                if self.subject.is_some() {
                    return Err("convoy abandon takes its name after `abandon`".to_string());
                }
                if reason.trim().is_empty() {
                    return Err("convoy abandon requires a non-empty --reason".to_string());
                }
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyAbandon { namespace: None, name, reason },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::End(ConvoyEndArgs { name, reason }) => {
                if self.subject.is_some() {
                    return Err("convoy end takes its name after `end`".to_string());
                }
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyEnd {
                            namespace: None,
                            name,
                            reason: reason.map(|reason| reason.trim().to_owned()).filter(|reason| !reason.is_empty()),
                        },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::Rebind(ConvoyRebindArgs { name, role, account }) => {
                if self.subject.is_some() {
                    return Err("convoy rebind takes its name after `rebind`".to_string());
                }
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyRebind { namespace: None, name, role, account },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::Resume(ConvoyResumeArgs { name, prompt, withdraw, vessel, role, reopen }) => {
                if self.subject.is_some() {
                    return Err("convoy resume takes its name after `resume`".to_string());
                }
                if prompt.as_ref().is_some_and(|prompt| prompt.trim().is_empty()) {
                    return Err("convoy resume requires a non-empty --prompt".to_string());
                }
                let action = match prompt {
                    Some(prompt) => CommandAction::ConvoyResume { invocation: None, reopen, namespace: None, name, prompt, vessel, role },
                    None if withdraw => CommandAction::ConvoyWithdrawPendingBrief { namespace: None, name },
                    None => return Err("convoy resume requires --prompt or --withdraw".to_string()),
                };
                Ok(Resolved::NeedsContext {
                    command: Command { node_id: None, provisioning_target: None, context_repo: None, action },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::Start(args) => {
                let ConvoyStartArgs {
                    project,
                    change_request,
                    continue_branch,
                    continue_pr,
                    issue,
                    issue_service,
                    issue_scope,
                    name,
                    branch,
                    workflow,
                    inputs,
                    instruction,
                    placement_policy,
                    needs,
                    escalation_reason,
                    agent_overrides,
                    promise_exclusions,
                    account_pins,
                    promises,
                    skills,
                    features,
                    surface,
                    title,
                    no_attach,
                    attach,
                } = *args;
                if self.subject.is_some() {
                    return Err("convoy start does not take a positional convoy name; use --name".to_string());
                }
                let issues = match (issue, issue_service, issue_scope) {
                    (None, None, None) => Vec::new(),
                    (Some(value), None, None) => {
                        let selector = match value.split_once('#') {
                            Some((alias, id)) if !alias.is_empty() && !id.is_empty() => {
                                IssueSelector::Alias { alias: alias.to_string(), id: id.to_string() }
                            }
                            Some(_) => return Err("alias-qualified --issue must be ALIAS#ID".to_string()),
                            None => IssueSelector::Id(value),
                        };
                        vec![selector]
                    }
                    (Some(id), Some(service), Some(scope)) => {
                        vec![IssueSelector::Reference(IssueRef { source: IssueSource { service, scope }, id })]
                    }
                    (None, Some(_), _) | (None, _, Some(_)) => {
                        return Err("--issue-service and --issue-scope require --issue".to_string());
                    }
                    (Some(_), Some(_), None) | (Some(_), None, Some(_)) => {
                        return Err("--issue-service and --issue-scope must be supplied together".to_string());
                    }
                };
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyStart {
                            intent: Box::new(ConvoyStartIntent {
                                continuation: continue_branch
                                    .map(flotilla_protocol::ConvoyContinuation::Branch)
                                    .or_else(|| continue_pr.map(flotilla_protocol::ConvoyContinuation::ChangeRequest)),
                                standing_role: None,
                                namespace: None,
                                project_ref: project,
                                change_request,
                                issues,
                                name,
                                branch,
                                workflow_ref: workflow,
                                inputs,
                                instruction,
                                placement_policy,
                                needs,
                                escalation_reason,
                                agent_overrides,
                                promise_exclusions,
                                promises,
                                skills,
                                auto_attach: match (attach, no_attach) {
                                    (true, false) => ConvoyAutoAttach::Always,
                                    (false, true) => ConvoyAutoAttach::Never,
                                    (false, false) => ConvoyAutoAttach::Default,
                                    (true, true) => unreachable!("clap rejects conflicting attach flags"),
                                },
                                account_pins,
                                features,
                                surface,
                                invocation: None,
                                title,
                                started_by: None,
                            }),
                        },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
            ConvoyVerb::Create(ConvoyCreateArgs {
                template,
                inputs,
                r#ref,
                project_ref,
                placement_policy,
                escalation_reason,
                adopted_checkout,
            }) => {
                let name = self.subject.ok_or_else(|| "convoy role is required before `create`".to_string())?;
                if adopted_checkout.is_none() {
                    return Ok(Resolved::NeedsContext {
                        command: Command {
                            node_id: None,
                            provisioning_target: None,
                            context_repo: None,
                            action: CommandAction::ConvoyStart {
                                intent: Box::new(ConvoyStartIntent {
                                    started_by: None,
                                    title: None,
                                    continuation: None,
                                    standing_role: None,
                                    namespace: None,
                                    project_ref,
                                    change_request: None,
                                    issues: Vec::new(),
                                    name: Some(name),
                                    branch: r#ref,
                                    workflow_ref: Some(template),
                                    inputs,
                                    instruction: None,
                                    placement_policy,
                                    needs: Vec::new(),
                                    escalation_reason,
                                    agent_overrides: Vec::new(),
                                    promise_exclusions: Vec::new(),
                                    promises: Vec::new(),
                                    skills: Vec::new(),
                                    auto_attach: ConvoyAutoAttach::Never,
                                    account_pins: Vec::new(),
                                    features: Vec::new(),
                                    surface: None,
                                    invocation: None,
                                }),
                            },
                        },
                        repo: RepoContext::None,
                        host: HostResolution::Local,
                    });
                }
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::ConvoyCreate {
                            name,
                            workflow_ref: template,
                            inputs,
                            r#ref,
                            project_ref,
                            placement_policy,
                            adopted_checkout: adopted_checkout.map(resolve_adopted_checkout).transpose()?,
                        },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::Local,
                })
            }
        }
    }
}

impl std::fmt::Display for ConvoyNoun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "convoy")?;
        if let Some(subject) = &self.subject {
            write!(f, " {subject}")?;
        }
        match &self.verb {
            ConvoyVerb::List => write!(f, " list")?,
            ConvoyVerb::Explain(args) => {
                write!(f, " explain")?;
                if let Some(name) = &args.name {
                    write!(f, " {}", quote_value(name))?;
                }
            }
            ConvoyVerb::Work(work) => {
                write!(f, " work {}", work.subject)?;
                match &work.verb {
                    ConvoyWorkVerb::Complete { message, force } => {
                        write!(f, " complete")?;
                        if *force {
                            write!(f, " --force")?;
                        }
                        if let Some(message) = message {
                            write!(f, " --message {message}")?;
                        }
                    }
                }
            }
            ConvoyVerb::Promise(promise) => {
                write!(f, " promise {}", quote_value(&promise.subject))?;
                match &promise.verb {
                    ConvoyPromiseVerb::Keep(args) => write!(f, " keep --reason {}", quote_value(&args.reason))?,
                    ConvoyPromiseVerb::Retract(args) => write!(f, " retract --reason {}", quote_value(&args.reason))?,
                }
            }
            ConvoyVerb::Link(ConvoyLinkArgs { name, reference }) => {
                write!(f, " link {} {}", quote_value(name), quote_value(reference))?;
            }
            ConvoyVerb::Unlink(ConvoyUnlinkArgs { name, reference }) => {
                write!(f, " unlink {} {}", quote_value(name), quote_value(reference))?;
            }
            ConvoyVerb::Rename(ConvoyRenameArgs { name, title }) => {
                write!(f, " rename {} {}", quote_value(name), quote_value(title))?;
            }
            ConvoyVerb::Abandon(ConvoyAbandonArgs { name, reason }) => {
                write!(f, " abandon {} --reason {}", quote_value(name), quote_value(reason))?;
            }
            ConvoyVerb::End(ConvoyEndArgs { name, reason }) => {
                write!(f, " end {}", quote_value(name))?;
                if let Some(reason) = reason {
                    write!(f, " --reason {}", quote_value(reason))?;
                }
            }
            ConvoyVerb::Rebind(ConvoyRebindArgs { name, role, account }) => {
                write!(f, " rebind {} --role {}", quote_value(name), quote_value(role))?;
                if let Some(account) = account {
                    write!(f, " --account {}", quote_value(account))?;
                }
            }
            ConvoyVerb::Resume(ConvoyResumeArgs { name, prompt, withdraw, vessel, role, reopen }) => {
                write!(f, " resume {}", quote_value(name))?;
                if *reopen {
                    write!(f, " --reopen")?;
                }
                if let Some(prompt) = prompt {
                    write!(f, " --prompt {}", quote_value(prompt))?;
                }
                if *withdraw {
                    write!(f, " --withdraw")?;
                }
                if let Some(vessel) = vessel {
                    write!(f, " --vessel {}", quote_value(vessel))?;
                }
                if let Some(role) = role {
                    write!(f, " --role {}", quote_value(role))?;
                }
            }
            ConvoyVerb::Start(args) => {
                let ConvoyStartArgs {
                    project,
                    change_request,
                    continue_branch,
                    continue_pr,
                    issue,
                    issue_service,
                    issue_scope,
                    name,
                    branch,
                    workflow,
                    inputs,
                    instruction,
                    placement_policy,
                    needs,
                    escalation_reason,
                    agent_overrides,
                    promise_exclusions,
                    account_pins,
                    promises,
                    skills,
                    features,
                    surface,
                    title,
                    no_attach,
                    attach,
                } = args.as_ref();
                write!(f, " start --project {}", quote_value(project))?;
                if let Some(title) = title {
                    write!(f, " --title {}", quote_value(title))?;
                }
                if let Some(branch) = continue_branch {
                    write!(f, " --continue-branch {}", quote_value(branch))?;
                }
                if let Some(pr) = continue_pr {
                    write!(f, " --continue-pr {}", quote_value(pr))?;
                }
                if let Some(change_request) = change_request {
                    write!(f, " --pr {}", quote_value(change_request))?;
                }
                if let Some(issue) = issue {
                    write!(f, " --issue {}", quote_value(issue))?;
                }
                if let Some(service) = issue_service {
                    write!(f, " --issue-service {}", quote_value(service))?;
                }
                if let Some(scope) = issue_scope {
                    write!(f, " --issue-scope {}", quote_value(scope))?;
                }
                if let Some(name) = name {
                    write!(f, " --name {}", quote_value(name))?;
                }
                if let Some(branch) = branch {
                    write!(f, " --branch {}", quote_value(branch))?;
                }
                if let Some(workflow) = workflow {
                    write!(f, " --workflow {}", quote_value(workflow))?;
                }
                for (key, value) in inputs {
                    write!(f, " --input {}", quote_value(&format!("{key}={value}")))?;
                }
                if let Some(instruction) = instruction {
                    write!(f, " --instruction {}", quote_value(instruction))?;
                }
                if let Some(placement_policy) = placement_policy {
                    write!(f, " --fulfilment {}", quote_value(placement_policy))?;
                }
                for need in needs {
                    write!(f, " --need {}", quote_value(need))?;
                }
                if let Some(reason) = escalation_reason {
                    write!(f, " --escalation-reason {}", quote_value(reason))?;
                }
                for (role, kind) in promise_exclusions {
                    write!(f, " --exclude-promise {}", quote_value(&format!("{role}={kind}")))?;
                }
                for (role, credential) in account_pins {
                    write!(f, " --account {}", quote_value(&format!("{role}={credential}")))?;
                }
                for promise in promises {
                    write!(f, " --promise {}", quote_value(&promise.to_string()))?;
                }
                for skill in skills {
                    write!(f, " --skill {}", quote_value(skill))?;
                }
                for choice in agent_overrides {
                    write!(f, " --agent {}", quote_value(&choice.to_string()))?;
                }
                for feature in features {
                    write!(f, " --feature {}", quote_value(feature))?;
                }
                if let Some(surface) = surface {
                    write!(f, " --surface {}", quote_value(surface))?;
                }
                if *no_attach {
                    write!(f, " --no-attach")?;
                }
                if *attach {
                    write!(f, " --attach")?;
                }
            }
            ConvoyVerb::Create(ConvoyCreateArgs {
                template,
                inputs,
                r#ref,
                project_ref,
                placement_policy,
                escalation_reason,
                adopted_checkout,
            }) => {
                write!(f, " create --template {}", quote_value(template))?;
                for (k, v) in inputs {
                    write!(f, " --input {}", quote_value(&format!("{k}={v}")))?;
                }
                if let Some(reference) = r#ref {
                    write!(f, " --ref {}", quote_value(reference))?;
                }
                write!(f, " --project {}", quote_value(project_ref))?;
                if let Some(placement_policy) = placement_policy {
                    write!(f, " --fulfilment {}", quote_value(placement_policy))?;
                }
                if let Some(reason) = escalation_reason {
                    write!(f, " --escalation-reason {}", quote_value(reason))?;
                }
                if let Some(adopted_checkout) = adopted_checkout {
                    write!(f, " --adopt-checkout {}", quote_value(&adopted_checkout.display().to_string()))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use flotilla_protocol::{
        AgentOverride, Command, CommandAction, ConvoyAutoAttach, ConvoyStartIntent, DispatchPromiseRequest, IssueRef, IssueSelector,
        IssueSource, PromiseOwner,
    };

    use super::ConvoyNoun;
    use crate::{
        resolved::{HostResolution, RepoContext},
        test_utils::assert_round_trip,
        Resolved,
    };

    fn parse(args: &[&str]) -> ConvoyNoun {
        ConvoyNoun::try_parse_from(args).expect("should parse")
    }

    // Glue: the CLI must preserve explicit opt-in through resolution and display.
    #[test]
    fn convoy_continuation_flags_resolve_and_round_trip() {
        for (flag, value, expected) in [
            ("--continue-branch", "wip/old", flotilla_protocol::ConvoyContinuation::Branch("wip/old".into())),
            ("--continue-pr", "7", flotilla_protocol::ConvoyContinuation::ChangeRequest("7".into())),
        ] {
            let args = ["convoy", "start", "--project", "flotilla", flag, value];
            assert_round_trip::<ConvoyNoun>(&args);
            let Resolved::NeedsContext { command, .. } = parse(&args).resolve().expect("resolve") else { panic!("context command") };
            let CommandAction::ConvoyStart { intent } = command.action else { panic!("start") };
            assert_eq!(intent.continuation, Some(expected));
            for conflicting in ["--branch", "--pr", if flag == "--continue-pr" { "--continue-branch" } else { "--continue-pr" }] {
                assert!(ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", flag, value, conflicting, "8"]).is_err());
            }
        }
    }

    #[test]
    fn convoy_list_resolves_as_fleet_query() {
        let resolved = parse(&["convoy", "list"]).resolve().expect("resolve");
        assert!(matches!(resolved, Resolved::Ready(Command { action: CommandAction::QueryFleetList { .. }, .. })));
        assert_round_trip::<ConvoyNoun>(&["convoy", "list"]);
    }

    #[test]
    fn convoy_explain_resolves_as_a_query() {
        // Glue: both supported argument orders resolve to the same query.
        let prefix = parse(&["convoy", "explain", "held-work"]).resolve().expect("name after explain");
        let resolved = parse(&["convoy", "held-work", "explain"]).resolve().expect("resolve");
        assert_eq!(prefix, resolved);
        assert_round_trip::<ConvoyNoun>(&["convoy", "explain", "held-work"]);
        assert!(parse(&["convoy", "one", "explain", "two"]).resolve().is_err());
        assert!(matches!(resolved, Resolved::NeedsContext { command, .. }
            if command.action == CommandAction::QueryExplainConvoy { namespace: None, name: "held-work".to_string() }));
    }

    #[test]
    fn convoy_subject_link_and_unlink_resolve() {
        let link = parse(&["convoy", "link", "work@lab", "lab:robert/project-map!12"]).resolve().expect("link command");
        crate::test_utils::assert_needs_context(
            link,
            CommandAction::ConvoyLink { namespace: None, name: "work@lab".into(), reference: "lab:robert/project-map!12".into() },
            RepoContext::None,
            HostResolution::Local,
        );
        assert_round_trip::<ConvoyNoun>(&["convoy", "link", "work@lab", "lab:robert/project-map!12"]);
        let unlink = parse(&["convoy", "unlink", "work@lab", "lab:robert/project-map!12"]).resolve().expect("unlink command");
        crate::test_utils::assert_needs_context(
            unlink,
            CommandAction::ConvoyUnlink { namespace: None, name: "work@lab".into(), reference: "lab:robert/project-map!12".into() },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_rename_resolves_and_round_trips() {
        let rename = parse(&["convoy", "rename", "work#3", "Title with spaces"]).resolve().expect("rename command");
        crate::test_utils::assert_needs_context(
            rename,
            CommandAction::ConvoyRename { namespace: None, name: "work#3".into(), title: "Title with spaces".into() },
            RepoContext::None,
            HostResolution::Local,
        );
        assert_round_trip::<ConvoyNoun>(&["convoy", "rename", "work#3", "Title with spaces"]);
        assert_round_trip::<ConvoyNoun>(&["convoy", "rename", "work#3", ""]);
        assert_round_trip::<ConvoyNoun>(&["convoy", "start", "--project", "flotilla", "--title", "A title"]);
    }

    #[test]
    fn round_trip_explain() {
        assert_round_trip::<ConvoyNoun>(&["convoy", "held-work", "explain"]);
    }

    #[test]
    fn convoy_work_complete_resolves() {
        let error = parse(&["convoy", "convoy-a", "work", "implement", "complete"])
            .resolve()
            .expect_err("human completion requires an explicit force flag");
        assert_eq!(error, "human work completion requires --force");

        let resolved = parse(&["convoy", "convoy-a", "work", "implement", "complete", "--force"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyWorkForceComplete { convoy: "convoy-a".into(), work: "implement".into(), message: None },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    // Behaviour (#3587 layer 6): an operator keeps or retracts one promise by its label, with a
    // reason; an empty reason is refused before anything is sent.
    #[test]
    fn convoy_promise_verdicts_resolve() {
        for (verb, keep) in [("keep", true), ("retract", false)] {
            let resolved =
                parse(&["convoy", "convoy-a", "promise", "template/pr", verb, "--reason", "merged by hand"]).resolve().expect("resolve");
            crate::test_utils::assert_needs_context(
                resolved,
                CommandAction::ConvoyPromiseVerdict {
                    convoy: "convoy-a".into(),
                    promise: "template/pr".into(),
                    keep,
                    reason: "merged by hand".into(),
                },
                RepoContext::None,
                HostResolution::Local,
            );
        }
        let error = parse(&["convoy", "convoy-a", "promise", "template/pr", "keep", "--reason", " "]).resolve().expect_err("empty reason");
        assert_eq!(error, "a promise verdict requires a non-empty --reason");
    }

    // Behaviour (#4958): `convoy end <convoy>` ends the convoy it names, with the reason given; a
    // blank reason is none, and a convoy named before the verb is refused.
    #[test]
    fn convoy_end_resolves() {
        for (args, reason) in [
            (&["convoy", "end", "grill@fleet", "--reason", " done talking "][..], Some("done talking")),
            (&["convoy", "end", "grill@fleet", "--reason", " "][..], None),
            (&["convoy", "end", "grill@fleet"][..], None),
        ] {
            crate::test_utils::assert_needs_context(
                parse(args).resolve().expect("resolve"),
                CommandAction::ConvoyEnd { namespace: None, name: "grill@fleet".into(), reason: reason.map(str::to_owned) },
                RepoContext::None,
                HostResolution::Local,
            );
        }
        assert!(parse(&["convoy", "convoy-a", "end", "grill@fleet"]).resolve().is_err());
    }

    #[test]
    fn convoy_work_complete_with_message_resolves() {
        let resolved =
            parse(&["convoy", "convoy-a", "work", "implement", "complete", "--force", "--message", "done"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyWorkForceComplete { convoy: "convoy-a".into(), work: "implement".into(), message: Some("done".into()) },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn round_trip_complete() {
        assert_round_trip::<ConvoyNoun>(&["convoy", "convoy-a", "work", "implement", "complete"]);
    }

    #[test]
    fn convoy_resume_resolves_with_optional_crew_selector() {
        let resolved = parse(&[
            "convoy",
            "resume",
            "convoy-a",
            "--prompt",
            "Rebase onto main and shepherd the PR",
            "--vessel",
            "implement",
            "--role",
            "coder",
        ])
        .resolve()
        .expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyResume {
                invocation: None,
                reopen: false,
                namespace: None,
                name: "convoy-a".into(),
                prompt: "Rebase onto main and shepherd the PR".into(),
                vessel: Some("implement".into()),
                role: Some("coder".into()),
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    // CLI glue: the opt-in survives display/parse and command resolution.
    #[test]
    fn convoy_resume_reopen_is_explicit() {
        assert_round_trip::<ConvoyNoun>(&["convoy", "resume", "convoy-a", "--prompt", "continue", "--reopen"]);
        crate::test_utils::assert_needs_context(
            parse(&["convoy", "resume", "convoy-a", "--prompt", "continue", "--reopen"]).resolve().unwrap(),
            CommandAction::ConvoyResume {
                invocation: None,
                namespace: None,
                name: "convoy-a".into(),
                prompt: "continue".into(),
                vessel: None,
                role: None,
                reopen: true,
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_resume_withdraw_resolves_to_pending_brief_withdrawal() {
        let resolved = parse(&["convoy", "resume", "convoy-a", "--withdraw"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyWithdrawPendingBrief { namespace: None, name: "convoy-a".into() },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_start_agent_overrides_parse_in_bare_and_scoped_forms() {
        let resolved = parse(&["convoy", "start", "--project", "flotilla", "--agent", "claude-code:opus", "--agent", "review=codex"])
            .resolve()
            .expect("resolve");
        let Resolved::NeedsContext { command: Command { action: CommandAction::ConvoyStart { intent }, .. }, .. } = resolved else {
            panic!("start resolves to a convoy start intent");
        };
        assert_eq!(
            intent.agent_overrides,
            vec![
                AgentOverride { capability: "code".into(), adapter: "claude-code".into(), model: Some("opus".into()), shape: None },
                AgentOverride { capability: "review".into(), adapter: "codex".into(), model: None, shape: None },
            ]
        );

        for malformed in ["", ":opus", "code=", "claude-code:", "claude-code:opus; rm -rf ~", "cl$(whoami):opus", "claude code"] {
            ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--agent", malformed])
                .expect_err("malformed agent override must fail");
        }
    }

    // Glue: the CLI must carry every explicit exclusion into admission and
    // reproduce it when rendering a command for another surface.
    #[test]
    fn start_template_promise_exclusions_reach_admission() {
        let args = [
            "convoy",
            "start",
            "--project",
            "flotilla",
            "--exclude-promise",
            "coder=decision-ledger",
            "--exclude-promise",
            "reviewer=decision-ledger",
        ];
        assert_round_trip::<ConvoyNoun>(&args);
        let Resolved::NeedsContext { command, .. } = parse(&args).resolve().expect("resolve exclusions") else {
            panic!("command expected")
        };
        let CommandAction::ConvoyStart { intent } = command.action else { panic!("start expected") };
        assert_eq!(
            intent.promise_exclusions,
            vec![("coder".into(), "decision-ledger".into()), ("reviewer".into(), "decision-ledger".into())]
        );
    }

    // Glue (#3907): account pins reach admission per role and render back to
    // the same command for other surfaces.
    #[test]
    fn start_account_pins_reach_admission() {
        let args = ["convoy", "start", "--project", "flotilla", "--account", "coder=claude-jseo-oauth"];
        assert_round_trip::<ConvoyNoun>(&args);
        let Resolved::NeedsContext { command, .. } = parse(&args).resolve().expect("resolve pins") else { panic!("command expected") };
        let CommandAction::ConvoyStart { intent } = command.action else { panic!("start expected") };
        assert_eq!(intent.account_pins, vec![("coder".into(), "claude-jseo-oauth".into())]);
        let error =
            ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--account", "coder"]).expect_err("malformed pin");
        assert!(error.to_string().contains("role=credential"));
    }

    // Glue (#3907): rebind names the convoy, the role and an optional pin.
    #[test]
    fn rebind_carries_role_and_pin() {
        let args = ["convoy", "rebind", "coder@flotilla", "--role", "coder", "--account", "claude-jseo-oauth"];
        assert_round_trip::<ConvoyNoun>(&args);
        let Resolved::NeedsContext { command, .. } = parse(&args).resolve().expect("resolve rebind") else { panic!("command expected") };
        assert_eq!(
            command.action,
            CommandAction::ConvoyRebind {
                namespace: None,
                name: "coder@flotilla".into(),
                role: "coder".into(),
                account: Some("claude-jseo-oauth".into())
            }
        );
    }

    // Glue: malformed exclusions explain the required authoring syntax. Kind
    // and owner validity depend on the admitted template, covered at that seam.
    #[test]
    fn malformed_promise_exclusions_explain_role_kind_syntax() {
        for malformed in ["foo", "=pr", "coder="] {
            let error = ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--exclude-promise", malformed])
                .expect_err("malformed promise exclusion");
            assert!(error.to_string().contains("role=kind"));
        }
    }

    // Glue: dispatch promises reach admission in order, with and without an
    // explicit owner, and render back to the same command for other surfaces.
    // The kind stays raw so admission reports unknown kinds loudly.
    #[test]
    fn start_dispatch_promises_reach_admission() {
        let args = [
            "convoy",
            "start",
            "--project",
            "flotilla",
            "--promise",
            "pr:api-split",
            "--promise",
            "decision-ledger:notes@work/reviewer",
            "--promise",
            "demo-video:walkthrough",
            "--promise",
            "pr:ui_split.v2@coder[linux]/coder",
        ];
        assert_round_trip::<ConvoyNoun>(&args);
        let Resolved::NeedsContext { command, .. } = parse(&args).resolve().expect("resolve promises") else { panic!("command expected") };
        let CommandAction::ConvoyStart { intent } = command.action else { panic!("start expected") };
        assert_eq!(
            intent.promises,
            vec![
                DispatchPromiseRequest { kind: "pr".into(), label: "api-split".into(), owner: None },
                DispatchPromiseRequest {
                    kind: "decision-ledger".into(),
                    label: "notes".into(),
                    owner: Some(PromiseOwner { vessel: "work".into(), role: "reviewer".into() }),
                },
                DispatchPromiseRequest { kind: "demo-video".into(), label: "walkthrough".into(), owner: None },
                DispatchPromiseRequest {
                    kind: "pr".into(),
                    label: "ui_split.v2".into(),
                    owner: Some(PromiseOwner { vessel: "coder[linux]".into(), role: "coder".into() }),
                },
            ]
        );
    }

    // Glue: malformed dispatch promises explain the required syntax. Kind,
    // owner and label rules depend on the admitted workflow and are checked there.
    #[test]
    fn malformed_dispatch_promises_explain_syntax() {
        for malformed in ["pr", "pr:", ":label", "pr:@work/coder", "pr:label@", "pr:label@work", "pr:label@/coder", "pr:label@work/"] {
            let error = ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--promise", malformed])
                .expect_err("malformed dispatch promise");
            assert!(error.to_string().contains("kind:label[@vessel/role]"), "{malformed}: {error}");
        }
        // The owner follows the last `@`: an `@` in a label either reaches
        // admission's label refusal intact or is explained here.
        let error = ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--promise", "pr:team@api"])
            .expect_err("owner without role");
        assert!(error.to_string().contains("labels cannot contain `@`"), "{error}");
        let request: DispatchPromiseRequest = "pr:team@api@work/coder".parse().expect("owner after last @");
        assert_eq!(request.label, "team@api");
        assert_eq!(request.owner, Some(PromiseOwner { vessel: "work".into(), role: "coder".into() }));
    }

    #[test]
    fn round_trip_start_with_agent_overrides() {
        assert_round_trip::<ConvoyNoun>(&["convoy", "start", "--project", "flotilla", "--agent", "code=claude-code:sonnet"]);
    }

    #[test]
    fn create_carries_the_escalation_reason_its_placement_refusal_asks_for() {
        let args = ["convoy", "reviewer", "create", "--template", "review", "--project", "flotilla", "--fulfilment", "host-direct-feta"];
        let with_reason = [&args[..], &["--escalation-reason", "desktop verification"]].concat();
        let Resolved::NeedsContext { command: Command { action: CommandAction::ConvoyStart { intent }, .. }, .. } =
            parse(&with_reason).resolve().expect("resolve")
        else {
            panic!("create resolves to a convoy start intent");
        };
        assert_eq!(intent.escalation_reason.as_deref(), Some("desktop verification"));
        assert_round_trip::<ConvoyNoun>(&with_reason);
    }

    #[test]
    fn start_resolves_capability_additions_and_a_recorded_pin() {
        let resolved = parse(&[
            "convoy",
            "start",
            "--project",
            "flotilla",
            "--need",
            "platform:windows",
            "--fulfilment",
            "host-direct-windows",
            "--escalation-reason",
            "desktop verification",
        ])
        .resolve()
        .expect("resolve");
        let Resolved::NeedsContext { command: Command { action: CommandAction::ConvoyStart { intent }, .. }, .. } = resolved else {
            panic!("start resolves to a convoy start intent");
        };
        assert_eq!(intent.needs, ["platform:windows"]);
        assert_eq!(intent.placement_policy.as_deref(), Some("host-direct-windows"));
        assert_eq!(intent.escalation_reason.as_deref(), Some("desktop verification"));
    }

    #[test]
    fn round_trip_resume() {
        assert_round_trip::<ConvoyNoun>(&[
            "convoy",
            "resume",
            "convoy-a",
            "--prompt",
            "rebase",
            "--vessel",
            "implement",
            "--role",
            "coder",
        ]);
    }

    #[test]
    fn round_trip_resume_withdraw() {
        assert_round_trip::<ConvoyNoun>(&["convoy", "resume", "convoy-a", "--withdraw"]);
    }

    #[test]
    fn convoy_start_fully_specified_issue_intent_resolves() {
        let resolved = parse(&[
            "convoy",
            "start",
            "--project",
            "widgets",
            "--issue",
            "WIDGET-732",
            "--issue-service",
            "https://linear.app",
            "--issue-scope",
            "WIDGET",
            "--name",
            "repair-widget-admission",
            "--branch",
            "fix/repair-widget-admission",
            "--workflow",
            "single-agent",
            "--instruction",
            "Preserve the public API.",
            "--no-attach",
        ])
        .resolve()
        .expect("resolve");

        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyStart {
                intent: Box::new(ConvoyStartIntent {
                    started_by: None,
                    title: None,
                    continuation: None,
                    standing_role: None,
                    namespace: None,
                    project_ref: "widgets".into(),
                    change_request: None,
                    issues: vec![IssueSelector::Reference(IssueRef {
                        source: IssueSource { service: "https://linear.app".into(), scope: "WIDGET".into() },
                        id: "WIDGET-732".into(),
                    })],
                    name: Some("repair-widget-admission".into()),
                    branch: Some("fix/repair-widget-admission".into()),
                    workflow_ref: Some("single-agent".into()),
                    inputs: vec![],
                    instruction: Some("Preserve the public API.".into()),
                    placement_policy: None,
                    needs: Vec::new(),
                    escalation_reason: None,
                    agent_overrides: Vec::new(),
                    promise_exclusions: Vec::new(),
                    promises: Vec::new(),
                    skills: Vec::new(),
                    auto_attach: ConvoyAutoAttach::Never,
                    account_pins: Vec::new(),
                    features: Vec::new(),
                    surface: None,
                    invocation: None,
                }),
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_start_interactive_workflow_with_bare_issue_resolves() {
        let resolved = parse(&["convoy", "start", "--project", "flotilla", "--workflow", "interactive-single", "--issue", "834"])
            .resolve()
            .expect("resolve");

        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyStart {
                intent: Box::new(ConvoyStartIntent {
                    started_by: None,
                    title: None,
                    continuation: None,
                    standing_role: None,
                    namespace: None,
                    project_ref: "flotilla".into(),
                    change_request: None,
                    issues: vec![IssueSelector::Id("834".into())],
                    name: None,
                    branch: None,
                    workflow_ref: Some("interactive-single".into()),
                    inputs: vec![],
                    instruction: None,
                    placement_policy: None,
                    needs: Vec::new(),
                    escalation_reason: None,
                    agent_overrides: Vec::new(),
                    promise_exclusions: Vec::new(),
                    promises: Vec::new(),
                    skills: Vec::new(),
                    auto_attach: ConvoyAutoAttach::Default,
                    account_pins: Vec::new(),
                    features: Vec::new(),
                    surface: None,
                    invocation: None,
                }),
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_start_bare_issue_resolves_to_project_defaulted_selector() {
        let resolved = parse(&["convoy", "start", "--project", "flotilla", "--issue", "834"]).resolve().expect("resolve");

        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyStart {
                intent: Box::new(ConvoyStartIntent {
                    started_by: None,
                    title: None,
                    continuation: None,
                    standing_role: None,
                    namespace: None,
                    project_ref: "flotilla".into(),
                    change_request: None,
                    issues: vec![IssueSelector::Id("834".into())],
                    name: None,
                    branch: None,
                    workflow_ref: None,
                    inputs: vec![],
                    instruction: None,
                    placement_policy: None,
                    needs: Vec::new(),
                    escalation_reason: None,
                    agent_overrides: Vec::new(),
                    promise_exclusions: Vec::new(),
                    promises: Vec::new(),
                    skills: Vec::new(),
                    auto_attach: ConvoyAutoAttach::Default,
                    account_pins: Vec::new(),
                    features: Vec::new(),
                    surface: None,
                    invocation: None,
                }),
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_start_alias_qualified_issue_resolves_without_guessing() {
        let resolved = parse(&["convoy", "start", "--project", "flotilla", "--issue", "zellij#12"]).resolve().expect("resolve");
        let Resolved::NeedsContext { command, .. } = resolved else { panic!("start needs context") };
        let CommandAction::ConvoyStart { intent } = command.action else { panic!("start command") };
        assert_eq!(intent.issues, vec![IssueSelector::Alias { alias: "zellij".into(), id: "12".into() }]);
    }

    #[test]
    fn convoy_start_pr_adoption_resolves_without_branch_discovery() {
        let resolved =
            parse(&["convoy", "start", "--project", "flotilla", "--pr", "1071", "--no-attach"]).resolve().expect("resolve PR adoption");

        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyStart {
                intent: Box::new(ConvoyStartIntent {
                    started_by: None,
                    title: None,
                    continuation: None,
                    standing_role: None,
                    namespace: None,
                    project_ref: "flotilla".into(),
                    change_request: Some("1071".into()),
                    issues: Vec::new(),
                    name: None,
                    branch: None,
                    workflow_ref: None,
                    inputs: Vec::new(),
                    instruction: None,
                    placement_policy: None,
                    needs: Vec::new(),
                    escalation_reason: None,
                    agent_overrides: Vec::new(),
                    promise_exclusions: Vec::new(),
                    promises: Vec::new(),
                    skills: Vec::new(),
                    auto_attach: ConvoyAutoAttach::Never,
                    account_pins: Vec::new(),
                    features: Vec::new(),
                    surface: None,
                    invocation: None,
                }),
            },
            RepoContext::None,
            HostResolution::Local,
        );
        assert!(
            ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--pr", "1071", "--branch", "feat/wrong",]).is_err(),
            "--pr must be the branch identity authority"
        );
        assert!(
            ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--pr", "1071", "--issue", "42"]).is_err(),
            "--pr adoption must remain PR-first"
        );
    }

    #[test]
    fn convoy_start_attach_flags_are_explicit_overrides() {
        for (flag, expected) in [("--attach", ConvoyAutoAttach::Always), ("--no-attach", ConvoyAutoAttach::Never)] {
            let Resolved::NeedsContext { command, .. } =
                parse(&["convoy", "start", "--project", "flotilla", flag]).resolve().expect("resolve attach override")
            else {
                panic!("expected daemon command");
            };
            let CommandAction::ConvoyStart { intent } = command.action else { panic!("expected convoy start") };
            assert_eq!(intent.auto_attach, expected);
        }

        assert!(
            ConvoyNoun::try_parse_from(["convoy", "start", "--project", "flotilla", "--attach", "--no-attach"]).is_err(),
            "opposing attach flags must conflict"
        );
    }

    #[test]
    fn convoy_create_requires_a_project() {
        let error = ConvoyNoun::try_parse_from(["convoy", "scratch-1", "create", "--template", "scratch"])
            .expect_err("a create that names no project must not parse");
        assert!(error.to_string().contains("--project <NAME>"), "{error}");
    }

    #[test]
    fn convoy_create_takes_no_repository() {
        let error = ConvoyNoun::try_parse_from([
            "convoy",
            "scratch-1",
            "create",
            "--template",
            "scratch",
            "--project",
            "flotilla",
            "--repo",
            "https://github.com/flotilla-org/flotilla.git",
        ])
        .expect_err("the repository comes from the project");
        assert!(error.to_string().contains("--repo"), "{error}");
    }

    #[test]
    fn project_backed_legacy_create_collapses_into_start_admission() {
        let resolved =
            parse(&["convoy", "project-work", "create", "--template", "single-agent", "--project", "widgets", "--ref", "fix/widgets"])
                .resolve()
                .expect("resolve");

        let Resolved::NeedsContext { command, .. } = resolved else { panic!("expected daemon command") };
        assert_eq!(
            command.action,
            CommandAction::ConvoyStart {
                intent: Box::new(ConvoyStartIntent {
                    started_by: None,
                    title: None,
                    continuation: None,
                    standing_role: None,
                    namespace: None,
                    project_ref: "widgets".into(),
                    change_request: None,
                    issues: Vec::new(),
                    name: Some("project-work".into()),
                    branch: Some("fix/widgets".into()),
                    workflow_ref: Some("single-agent".into()),
                    inputs: Vec::new(),
                    instruction: None,
                    placement_policy: None,
                    needs: Vec::new(),
                    escalation_reason: None,
                    agent_overrides: Vec::new(),
                    promise_exclusions: Vec::new(),
                    promises: Vec::new(),
                    skills: Vec::new(),
                    auto_attach: ConvoyAutoAttach::Never,
                    account_pins: Vec::new(),
                    features: Vec::new(),
                    surface: None,
                    invocation: None,
                }),
            }
        );
    }

    #[test]
    fn convoy_create_with_placement_policy_resolves() {
        let resolved = parse(&[
            "convoy",
            "scratch-1",
            "create",
            "--template",
            "scratch",
            "--project",
            "flotilla",
            "--input",
            "topic=demo",
            "--fulfilment",
            "host-direct-local",
        ])
        .resolve()
        .expect("resolve");
        let Resolved::NeedsContext { command, .. } = resolved else { panic!("expected daemon command") };
        let CommandAction::ConvoyStart { intent } = command.action else { panic!("expected start admission: {:?}", command.action) };
        assert_eq!(intent.project_ref, "flotilla");
        assert_eq!(intent.inputs, vec![("topic".to_string(), "demo".to_string())]);
        assert_eq!(intent.placement_policy.as_deref(), Some("host-direct-local"));
    }

    #[test]
    fn convoy_create_with_adopted_checkout_resolves() {
        let cwd = std::env::current_dir().expect("current dir");
        let resolved = parse(&["convoy", "scratch-1", "create", "--template", "scratch", "--project", "flotilla", "--adopt-checkout", "."])
            .resolve()
            .expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::ConvoyCreate {
                name: "scratch-1".into(),
                workflow_ref: "scratch".into(),
                inputs: vec![],
                r#ref: None,
                project_ref: "flotilla".into(),
                placement_policy: None,
                adopted_checkout: Some(Box::new(cwd)),
            },
            RepoContext::None,
            HostResolution::Local,
        );
    }

    #[test]
    fn convoy_create_with_missing_adopted_checkout_fails_resolution() {
        let err = parse(&[
            "convoy",
            "scratch-1",
            "create",
            "--template",
            "scratch",
            "--project",
            "flotilla",
            "--adopt-checkout",
            "/tmp/flotilla-missing-checkout",
        ])
        .resolve()
        .expect_err("missing checkout should fail before daemon handoff");
        assert!(err.contains("adopted checkout path /tmp/flotilla-missing-checkout cannot be resolved"), "{err}");
    }

    // Display quoting must preserve whitespace-bearing values when re-parsed.
    #[test]
    fn round_trip_create() {
        assert_round_trip::<ConvoyNoun>(&[
            "convoy",
            "my-convoy",
            "create",
            "--template",
            "scratch",
            "--input",
            "topic=my work",
            "--ref",
            "main",
            "--project",
            "flotilla",
            "--fulfilment",
            "host-direct-local",
            "--adopt-checkout",
            "/tmp/my repo",
        ]);
    }

    #[test]
    fn create_display_quotes_values_with_whitespace() {
        let parsed = parse(&[
            "convoy",
            "my-convoy",
            "create",
            "--template",
            "scratch",
            "--input",
            "topic=my work",
            "--project",
            "flotilla",
            "--adopt-checkout",
            "/tmp/my repo",
        ]);
        let displayed = parsed.to_string();
        assert!(displayed.contains("--input \"topic=my work\""), "expected quoted input in {displayed:?}");
        assert!(displayed.contains("--adopt-checkout \"/tmp/my repo\""), "expected quoted checkout in {displayed:?}");
    }
    #[test]
    fn explicit_skills_round_trip_into_the_dispatch_intent() {
        // Intended: repeated --skill preserves order, including explicit removal.
        let args = ["convoy", "start", "--project", "demo", "--skill", "a/b@testing", "--skill", "-research"];
        assert_round_trip::<ConvoyNoun>(&args);
        let resolved = parse(&args).resolve().expect("resolve skills");
        let Resolved::NeedsContext { command: Command { action: CommandAction::ConvoyStart { intent }, .. }, .. } = resolved else {
            panic!("start intent");
        };
        assert_eq!(intent.skills, ["a/b@testing", "-research"]);
    }
}
