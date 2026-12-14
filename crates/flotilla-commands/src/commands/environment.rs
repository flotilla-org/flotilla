use std::{ffi::OsString, fmt};

use clap::{Parser, Subcommand};
use flotilla_protocol::{Command, CommandAction, EnvironmentId, RepoSelector};

use crate::{
    noun::NounCommand,
    resolved::{HostResolution, RepoContext},
    Resolved, SubjectArgs,
};

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(about = "Manage environments", visible_alias = "env")]
#[command(subcommand_precedence_over_arg = true, subcommand_negates_reqs = true)]
pub struct EnvironmentNoun {
    #[command(flatten)]
    pub subjects: SubjectArgs,

    #[command(subcommand)]
    pub verb: Option<EnvironmentVerb>,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum EnvironmentVerb {
    /// Start an ad-hoc shell in the environment and attach to it
    Shell,
    /// Refresh environment data
    Refresh { repo: Option<String> },
    /// Route a command to an environment (captures remaining args)
    #[command(external_subcommand)]
    Route(Vec<OsString>),
}

impl EnvironmentNoun {
    pub fn resolve(self) -> Result<Resolved, String> {
        let subject = self.subjects.resolve()?.map(|subject| subject.value);
        match (subject, self.verb) {
            (Some(subject), Some(EnvironmentVerb::Shell)) => {
                let environment_id = EnvironmentId::parse(&subject)?;
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::EnvironmentShell { environment: environment_id.canonical_string() },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::ExplicitEnvironment(environment_id),
                })
            }
            (Some(subject), Some(EnvironmentVerb::Refresh { repo })) => {
                let environment_id = EnvironmentId::parse(&subject)?;
                Ok(Resolved::NeedsContext {
                    command: Command {
                        node_id: None,
                        provisioning_target: None,
                        context_repo: None,
                        action: CommandAction::Refresh { repo: repo.map(RepoSelector::Query) },
                    },
                    repo: RepoContext::None,
                    host: HostResolution::ExplicitEnvironment(environment_id),
                })
            }
            (Some(subject), Some(EnvironmentVerb::Route(tokens))) => {
                let environment_id = EnvironmentId::parse(&subject)?;
                let cmd = clap::Command::new("environment-route").no_binary_name(true);
                let cmd = <NounCommand as Subcommand>::augment_subcommands(cmd);
                let matches = cmd.try_get_matches_from(&tokens).map_err(crate::subject::format_parse_error)?;
                let noun = <NounCommand as clap::FromArgMatches>::from_arg_matches(&matches).map_err(crate::subject::format_parse_error)?;
                let mut resolved = noun.resolve()?;
                let is_checkout =
                    matches!(&resolved, Resolved::NeedsContext { command, .. } if matches!(command.action, CommandAction::Checkout { .. }));
                if is_checkout && !environment_id.is_host() {
                    return Err(format!(
                        "a checkout is created on a host, not in environment {environment_id}: run it as `host <name> checkout ...`"
                    ));
                }
                resolved.set_explicit_environment(environment_id);
                Ok(resolved)
            }
            (None, Some(EnvironmentVerb::Shell | EnvironmentVerb::Refresh { .. } | EnvironmentVerb::Route(_))) => {
                Err("environment command requires an environment id subject".into())
            }
            (_, None) => Err("missing environment command".into()),
        }
    }
}

impl fmt::Display for EnvironmentNoun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "environment")?;
        self.subjects.write(f)?;
        if let Some(verb) = &self.verb {
            match verb {
                EnvironmentVerb::Shell => write!(f, " shell")?,
                EnvironmentVerb::Refresh { repo } => {
                    write!(f, " refresh")?;
                    if let Some(repo) = repo {
                        write!(f, " {repo}")?;
                    }
                }
                EnvironmentVerb::Route(tokens) => {
                    for token in tokens {
                        write!(f, " {}", token.to_string_lossy())?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use flotilla_protocol::{qualified_path::HostId, CommandAction, EnvironmentId, RepoSelector};

    use super::EnvironmentNoun;
    use crate::{
        resolved::{HostResolution, RepoContext},
        Resolved,
    };

    fn parse(args: &[&str]) -> EnvironmentNoun {
        EnvironmentNoun::try_parse_from(args).expect("should parse")
    }

    // A shell is started at the environment's home; a missing subject fails before any daemon.
    #[test]
    fn shell_resolves_to_a_shell_started_at_the_environments_home() {
        let resolved = parse(&["environment", "prov:crew-one", "shell"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::EnvironmentShell { environment: "prov:crew-one".into() },
            RepoContext::None,
            HostResolution::ExplicitEnvironment(EnvironmentId::new("crew-one")),
        );
        assert!(parse(&["environment", "shell"]).resolve().is_err());
    }

    #[test]
    fn environment_refresh_resolves_by_environment_identity() {
        let resolved = parse(&["environment", "host:alpha-env", "refresh"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::Refresh { repo: None },
            RepoContext::None,
            HostResolution::ExplicitEnvironment(EnvironmentId::host(HostId::new("alpha-env"))),
        );
    }

    #[test]
    fn marked_subject_disambiguates_environment_named_refresh() {
        let resolved = parse(&["environment", "@refresh", "refresh"]).resolve().expect("resolve marked environment subject");
        assert!(matches!(resolved, Resolved::NeedsContext {
            host: HostResolution::ExplicitEnvironment(EnvironmentId::Provisioned(id)), ..
        } if id == "refresh"));
    }

    #[test]
    fn explicit_subject_preserves_environment_beginning_with_marker() {
        let resolved = parse(&["environment", "--subject", "@refresh", "refresh"]).resolve().expect("resolve explicit environment subject");
        assert!(matches!(resolved, Resolved::NeedsContext {
            host: HostResolution::ExplicitEnvironment(EnvironmentId::Provisioned(id)), ..
        } if id == "@refresh"));
    }

    #[test]
    fn environment_refresh_with_repo() {
        let resolved = parse(&["env", "prov:builder-1", "refresh", "my-repo"]).resolve().expect("resolve");
        crate::test_utils::assert_needs_context(
            resolved,
            CommandAction::Refresh { repo: Some(RepoSelector::Query("my-repo".into())) },
            RepoContext::None,
            HostResolution::ExplicitEnvironment(EnvironmentId::new("builder-1")),
        );
    }

    #[test]
    fn environment_route_sets_explicit_environment() {
        let resolved = parse(&["environment", "host:alpha-env", "repo", "example", "refresh"]).resolve().expect("resolve");
        assert!(matches!(
            resolved,
            Resolved::NeedsContext {
                host: HostResolution::ExplicitEnvironment(ref environment_id),
                ..
            } if environment_id == &EnvironmentId::host(HostId::new("alpha-env"))
        ));
    }

    #[test]
    fn checkout_routed_to_a_non_host_environment_is_refused() {
        let refused = parse(&["environment", "builder-1", "checkout", "create", "--branch", "feat"]).resolve().expect_err("refused");
        assert!(refused.contains("not in environment builder-1"), "{refused}");
        let at_host = parse(&["environment", "host:alpha-env", "checkout", "create", "--branch", "feat"]).resolve().expect("host route");
        assert!(matches!(at_host, Resolved::NeedsContext { host: HostResolution::ExplicitEnvironment(_), .. }));
    }
}
