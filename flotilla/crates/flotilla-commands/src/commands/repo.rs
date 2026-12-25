use std::path::PathBuf;

use clap::{Parser, Subcommand};
use flotilla_protocol::{CheckoutTarget, Command, CommandAction, RepoSelector};

use crate::{Resolved, SubjectArgs};

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(about = "Manage repositories")]
#[command(subcommand_precedence_over_arg = true, subcommand_negates_reqs = true)]
pub struct RepoNoun {
    #[command(flatten)]
    pub subjects: SubjectArgs,

    #[command(subcommand)]
    pub verb: Option<RepoVerb>,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RepoVerb {
    /// Adopt a checkout path and start observing it
    Add { path: PathBuf },
    /// Stop observing a checkout; retain Repository and Project resources
    Remove {
        /// Project member alias, forge slug, absolute path, or explicitly relative path (./checkout)
        repo: String,
    },
    /// Remove a declared transport remote from a Repository, at its home
    RemoveRemote {
        /// Exact Repository name (its key)
        name: String,
        /// The remote's URL, or a normalized equivalent of it
        remote: String,
        #[arg(long, default_value = "flotilla")]
        namespace: String,
    },
    /// Refresh repository data (use subject for specific repo, or `repo all refresh` for all)
    Refresh,
    /// Check out a branch in a repository
    Checkout {
        branch: String,
        #[arg(long)]
        fresh: bool,
    },
    /// Show providers for a repository
    Providers,
}

impl RepoNoun {
    pub fn resolve(self) -> Result<Resolved, String> {
        let subject = self.subjects.resolve()?.map(|subject| subject.value);
        match (subject, self.verb) {
            (_, Some(RepoVerb::Add { path })) => Ok(Resolved::Ready(Command {
                node_id: None,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::TrackRepoPath { path },
            })),
            (_, Some(RepoVerb::Remove { repo })) => Ok(Resolved::Ready(Command {
                node_id: None,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::UntrackRepo { repo: RepoSelector::Query(repo) },
            })),
            (_, Some(RepoVerb::RemoveRemote { name, remote, namespace })) => Ok(Resolved::Ready(Command {
                node_id: None,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::RepositoryRemoteRemove { namespace, name, remote },
            })),
            (subject, Some(RepoVerb::Refresh)) => {
                // `repo myslug refresh` → refresh specific, `repo refresh` or `repo all refresh` → refresh all
                let resolved_repo = subject.filter(|s| s != "all").map(RepoSelector::Query);
                Ok(Resolved::Ready(Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::Refresh { repo: resolved_repo },
                }))
            }
            (Some(subject), Some(RepoVerb::Checkout { branch, fresh })) => {
                let target = if fresh { CheckoutTarget::FreshBranch(branch) } else { CheckoutTarget::Branch(branch) };
                Ok(Resolved::Ready(Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::Checkout { repo: RepoSelector::Query(subject), target, issue_ids: vec![] },
                }))
            }
            (None, Some(RepoVerb::Checkout { .. })) => Err("checkout requires a repository subject".into()),
            (Some(subject), Some(RepoVerb::Providers)) => Ok(Resolved::Ready(Command {
                node_id: None,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::QueryRepoProviders { repo: RepoSelector::Query(subject) },
            })),
            (None, Some(RepoVerb::Providers)) => Err("providers requires a repository subject".into()),
            (Some(_), None) => Err("missing repo verb".into()),
            (None, None) => Ok(Resolved::Ready(Command {
                node_id: None,
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::QueryCliList { kind: flotilla_protocol::CliListKind::Repo },
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::Parser;
    use flotilla_protocol::{CheckoutTarget, CommandAction, RepoSelector};

    use super::RepoNoun;
    use crate::Resolved;

    fn parse(args: &[&str]) -> RepoNoun {
        RepoNoun::try_parse_from(args).expect("should parse")
    }

    #[test]
    fn repo_add() {
        let resolved = parse(&["repo", "add", "/tmp/test"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::TrackRepoPath { path: PathBuf::from("/tmp/test") });
    }

    #[test]
    fn repo_without_verb_lists_declared_repositories() {
        let resolved = parse(&["repo"]).resolve().expect("default list");
        crate::test_utils::assert_ready(resolved, CommandAction::QueryCliList { kind: flotilla_protocol::CliListKind::Repo });
    }

    #[test]
    fn repo_remove() {
        let resolved = parse(&["repo", "remove", "owner/repo"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::UntrackRepo { repo: RepoSelector::Query("owner/repo".into()) });
    }

    // Glue: the record's name and the remote reach the command as given.
    #[test]
    fn repo_remove_remote() {
        let resolved = parse(&["repo", "remove-remote", "key", "git@host:a/b"]).resolve().expect("remove-remote");
        crate::test_utils::assert_ready(
            resolved,
            CommandAction::RepositoryRemoteRemove { namespace: "flotilla".into(), name: "key".into(), remote: "git@host:a/b".into() },
        );
    }

    #[test]
    fn repo_refresh_all() {
        let resolved = parse(&["repo", "refresh"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::Refresh { repo: None });
    }

    #[test]
    fn repo_refresh_specific() {
        // noun-subject-verb form: `repo owner/repo refresh`
        let resolved = parse(&["repo", "owner/repo", "refresh"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::Refresh { repo: Some(RepoSelector::Query("owner/repo".into())) });
    }

    #[test]
    fn repo_all_refresh() {
        // `repo all refresh` is the explicit "refresh everything" form
        let resolved = parse(&["repo", "all", "refresh"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::Refresh { repo: None });
    }

    #[test]
    fn repo_query_providers() {
        let resolved = parse(&["repo", "myslug", "providers"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::QueryRepoProviders { repo: RepoSelector::Query("myslug".into()) });
    }

    #[test]
    fn marked_subject_disambiguates_repo_named_refresh() {
        let resolved = parse(&["repo", "@refresh", "providers"]).resolve().expect("resolve marked repo subject");
        crate::test_utils::assert_ready(resolved, CommandAction::QueryRepoProviders { repo: RepoSelector::Query("refresh".into()) });
    }

    #[test]
    fn explicit_subject_preserves_repo_beginning_with_marker() {
        let resolved = parse(&["repo", "--subject", "@refresh", "providers"]).resolve().expect("resolve explicit repo subject");
        crate::test_utils::assert_ready(resolved, CommandAction::QueryRepoProviders { repo: RepoSelector::Query("@refresh".into()) });
    }

    #[test]
    fn repo_checkout_existing_branch() {
        let resolved = parse(&["repo", "myslug", "checkout", "feat-x"]).resolve().unwrap();
        crate::test_utils::assert_ready(
            resolved,
            CommandAction::Checkout {
                repo: RepoSelector::Query("myslug".into()),
                target: CheckoutTarget::Branch("feat-x".into()),
                issue_ids: vec![],
            },
        );
    }

    #[test]
    fn repo_checkout_fresh_branch() {
        let resolved = parse(&["repo", "myslug", "checkout", "--fresh", "feat-x"]).resolve().unwrap();
        crate::test_utils::assert_ready(
            resolved,
            CommandAction::Checkout {
                repo: RepoSelector::Query("myslug".into()),
                target: CheckoutTarget::FreshBranch("feat-x".into()),
                issue_ids: vec![],
            },
        );
    }

    #[test]
    fn repo_subject_form_refresh() {
        // `repo myslug refresh` — subject used as repo (noun-subject-verb canonical form)
        let resolved = parse(&["repo", "myslug", "refresh"]).resolve().unwrap();
        let Resolved::Ready(command) = resolved else { panic!("expected a ready command") };
        assert!(matches!(command.action, CommandAction::Refresh { repo: Some(_) }));
    }

    #[test]
    fn repo_refresh_no_subject_is_all() {
        // `repo refresh` with no subject means refresh all (shorthand for `repo all refresh`)
        let resolved = parse(&["repo", "refresh"]).resolve().unwrap();
        crate::test_utils::assert_ready(resolved, CommandAction::Refresh { repo: None });
    }
}
