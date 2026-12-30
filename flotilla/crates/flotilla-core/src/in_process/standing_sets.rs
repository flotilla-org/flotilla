//! The standing roles this host read of each project's git, and their way to the project's home
//! (#5633). A home applies a set whole, and the same set again changes nothing there, so the set
//! last read is sent whenever its home is linked anew, a run of the home's daemon first answers, or
//! the project's home is another: whatever the home did meanwhile, on whichever build, it is told
//! what git says. A host that learns it is now a project's home asks the host that reads its git, so
//! which of the two hears of the move first makes no difference.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_admission::{
    homes::{project_home, DefinitionHome},
    project_ops::{RolesReadAt, RolesTaken, StandingRolesNotDeclared},
};
use flotilla_protocol::{call::CommandCall, qualified_path::HostId, Command, CommandAction, CommandValue, NodeId};
use flotilla_resources::{DeclaredRole, Project, ResourceProvenance};
use flotilla_store::StoreQuery;
use tracing::{debug, info, warn};

use super::InProcessDaemon;
use crate::owner_calls::Called;

/// A project, by namespace and name.
type ProjectKey = (String, String);

/// Every standing role of a project as this host last read them, and what its home made of them.
#[derive(Default)]
struct ReadRoles {
    roles: Vec<DeclaredRole>,
    /// The home they were last sent to.
    home: Option<NodeId>,
    /// Whether that home took them, since a run of its daemon last first answered here.
    taken: bool,
    /// Whether a home ever took them.
    ever_taken: bool,
    /// Why that home last did not, or which it could not apply, as logged: it is said once.
    told: Option<String>,
}

#[derive(Default)]
pub(super) struct StandingSets {
    read: std::sync::Mutex<BTreeMap<ProjectKey, ReadRoles>>,
    /// The home of each project as last seen here.
    homes: std::sync::Mutex<BTreeMap<ProjectKey, NodeId>>,
    /// Held while a set is sent, so a home is given a project's sets in the order they were read.
    sending: tokio::sync::Mutex<()>,
    /// A home answers that may be owed a set.
    due: tokio::sync::Notify,
    /// The homes whose build this host has said does not take a call, since each last linked.
    told_incompatible: std::sync::Mutex<BTreeSet<NodeId>>,
}

impl StandingSets {
    fn with<T>(&self, change: impl FnOnce(&mut BTreeMap<ProjectKey, ReadRoles>) -> T) -> T {
        change(&mut self.read.lock().expect("standing role sets"))
    }
}

impl InProcessDaemon {
    /// `home` answers this host's calls again: `anew` when it is linked anew or another run of its
    /// daemon answers, which may be of another build and hold what an earlier one wrote. The sets it
    /// owes an answer for are then sent.
    pub fn home_answers(&self, home: &NodeId, anew: bool) {
        if anew {
            self.standing_sets.told_incompatible.lock().expect("homes told of").remove(home);
            self.standing_sets.with(|sets| {
                for set in sets.values_mut().filter(|set| set.home.as_ref() == Some(home)) {
                    set.taken = false;
                    set.told = None;
                }
            });
        }
        self.standing_sets.due.notify_one();
    }

    /// Resolves once a home answers that may be owed a set of standing roles.
    pub async fn standing_roles_due(&self) {
        self.standing_sets.due.notified().await;
    }

    /// Logs that `home`'s build does not take this host's call, for `reason`, once until it links
    /// again.
    pub fn tell_incompatible(&self, home: &str, reason: &str) {
        if self.standing_sets.told_incompatible.lock().expect("homes told of").insert(NodeId::new(home)) {
            warn!(%home, %reason, "a home does not take this host's calls");
        }
    }

    /// Whether `project`'s home took just these `roles` since it last linked.
    pub(super) fn took_standing_roles(&self, namespace: &str, project: &str, roles: &[DeclaredRole]) -> bool {
        let key = (namespace.to_owned(), project.to_owned());
        self.standing_sets.with(|sets| sets.get(&key).is_some_and(|set| set.taken && set.roles == roles))
    }

    /// Keeps `roles` as those last read of `project`'s git, and sends them to its home.
    pub(super) async fn send_read_roles(
        &self,
        namespace: &str,
        project: &str,
        roles: Vec<DeclaredRole>,
    ) -> Result<RolesTaken, StandingRolesNotDeclared> {
        let _sending = self.standing_sets.sending.lock().await;
        let key = (namespace.to_owned(), project.to_owned());
        self.standing_sets.with(|sets| {
            let set = sets.entry(key.clone()).or_default();
            if set.roles != roles {
                *set = ReadRoles { roles: roles.clone(), ..Default::default() };
            }
        });
        self.send_kept_roles(&key, roles).await
    }

    /// Sends every kept set its home has not taken since it linked.
    pub async fn send_standing_roles_due(&self) {
        let due: Vec<ProjectKey> =
            self.standing_sets.with(|sets| sets.iter().filter(|(_, set)| !set.taken).map(|(key, _)| key.clone()).collect());
        for key in due {
            self.send_roles_due(&key).await;
        }
    }

    /// Notes the home of every project held here, as [`Self::project_home_seen`] does for one: at the
    /// start, and when changes to them were missed.
    pub async fn project_homes_seen(&self, namespace: &str) {
        let projects = match self.listed::<Project>().query(namespace, &StoreQuery { include_replicas: true, ..Default::default() }).await {
            Ok(projects) => projects,
            Err(error) => {
                warn!(%error, "the homes of the projects held here could not be read");
                return;
            }
        };
        let held = projects.into_iter().map(|project| project.object.metadata.name);
        let seen = self.standing_sets.homes.lock().expect("project homes").keys().cloned().collect::<Vec<_>>();
        let names: BTreeSet<String> =
            held.chain(seen.into_iter().filter(|(held_in, _)| held_in == namespace).map(|(_, name)| name)).collect();
        for name in names {
            self.project_home_seen(namespace, &name).await;
        }
    }

    /// Project `name` was written or removed at some home. Where its home is now another, a set this
    /// host read of its git goes there; and where that home is this host, the host that reads its
    /// git is asked for its set, which this one refused if it was sent before this one knew.
    pub async fn project_home_seen(&self, namespace: &str, name: &str) {
        let key = (namespace.to_owned(), name.to_owned());
        let home = match self.home_of_project(namespace, name).await {
            Ok(DefinitionHome::At(home)) => home,
            Ok(DefinitionHome::Unheld) => {
                self.standing_sets.homes.lock().expect("project homes").remove(&key);
                self.standing_sets.with(|sets| sets.remove(&key));
                return;
            }
            Ok(DefinitionHome::Undecided(_)) | Err(_) => return,
        };
        let before = self.standing_sets.homes.lock().expect("project homes").insert(key.clone(), home.clone());
        let (read_here, sent_elsewhere) = self.standing_sets.with(|sets| {
            let Some(set) = sets.get_mut(&key) else { return (false, false) };
            let elsewhere = set.home.as_ref() != Some(&home);
            if elsewhere {
                set.taken = false;
                set.told = None;
            }
            (true, elsewhere)
        });
        if sent_elsewhere {
            self.send_roles_due(&key).await;
        } else if !read_here && home == self.node_id && before.is_some_and(|before| before != home) {
            match self.ask_reader_of_roles(namespace, name).await {
                Ok(asked) => {
                    for RolesReadAt { host, read } in asked {
                        if let Err(reason) = read {
                            warn!(project = %name, %host, %reason, "the host that reads a project's git did not send its standing roles to their new home");
                        }
                    }
                }
                Err(error) => warn!(project = %name, %error, "the host that reads a project's git could not be found"),
            }
        }
    }

    /// Sends the kept set of project `key`, if its home has not taken it.
    async fn send_roles_due(&self, key: &ProjectKey) {
        let _sending = self.standing_sets.sending.lock().await;
        // Another set may have been read, or this one taken, meanwhile.
        let owed = self.standing_sets.with(|sets| sets.get(key).filter(|set| !set.taken).map(|set| (set.roles.clone(), set.ever_taken)));
        let Some((roles, ever_taken)) = owed else { return };
        let home = match self.home_of_project(&key.0, &key.1).await {
            Ok(DefinitionHome::At(home)) => home,
            // It is sent once the project's home is known here.
            _ => return,
        };
        if home != self.node_id && !self.linked_homes.borrow().contains(&home) {
            return;
        }
        match self.speaks_for_roles(key, &home, ever_taken).await {
            Ok(true) => {}
            Ok(false) => {
                debug!(project = %key.1, "this host no longer reads a project's standing roles for its home");
                self.standing_sets.with(|sets| sets.remove(key));
                return;
            }
            Err(error) => {
                warn!(project = %key.1, %error, "a project's standing roles were not sent: the project could not be read");
                return;
            }
        }
        // What came of it is kept and logged there.
        let _ = self.send_kept_roles(key, roles).await;
    }

    /// Whether what this host last read of a project's git is still its home's to apply: the home is
    /// here, or the project's charter is bound to this host. One bound to no host is read by whoever
    /// holds a checkout of it; a set of it that was once taken gives way to a home that reads its own.
    async fn speaks_for_roles(&self, key: &ProjectKey, home: &NodeId, ever_taken: bool) -> Result<bool, String> {
        if *home == self.node_id {
            return Ok(true);
        }
        let bound = self.bound_readers(&key.0, &key.1).await?;
        if !bound.is_empty() {
            return Ok(bound.contains(self.environment_manager.local_host_id().as_str()));
        }
        Ok(!ever_taken || !self.project_readers(&key.0, &key.1).await?.contains(home))
    }

    /// The hosts `project`'s ops members are bound to, whose daemons read its git.
    async fn bound_readers(&self, namespace: &str, project: &str) -> Result<BTreeSet<String>, String> {
        let project = self.listed::<Project>().get(namespace, project).await.map_err(|error| error.to_string())?;
        Ok(project.spec.repositories.into_iter().filter_map(|member| Some(member.charter_store?.host)).collect())
    }

    /// The homes whose own copy of `project` says they read its operational entries.
    async fn project_readers(&self, namespace: &str, project: &str) -> Result<BTreeSet<NodeId>, String> {
        let copies = self.listed::<Project>().query(namespace, &StoreQuery::names([project.to_owned()], true)).await;
        let copies = copies.map_err(|error| error.to_string())?.into_iter();
        let reads = copies.filter(|copy| {
            let status = copy.object.status.as_ref();
            copy.object.metadata.deletion_timestamp.is_none()
                && status.and_then(|status| status.operational_entries.as_ref()).is_some_and(|entries| entries.ready)
        });
        Ok(reads
            .map(|copy| match copy.provenance {
                ResourceProvenance::Local => self.node_id.clone(),
                ResourceProvenance::Replica { origin_root, .. } => origin_root,
            })
            .collect())
    }

    async fn home_of_project(&self, namespace: &str, project: &str) -> Result<DefinitionHome, String> {
        project_home(&*self.listed::<Project>(), &*self.manifest_roots, namespace, project, &self.node_id).await
    }

    /// Sends `roles`, those kept of project `key`, to its home, or declares them here when this is
    /// it, and records and logs what came of it.
    async fn send_kept_roles(&self, key: &ProjectKey, roles: Vec<DeclaredRole>) -> Result<RolesTaken, StandingRolesNotDeclared> {
        let (namespace, project) = key;
        let here = self.environment_manager.local_host_id().to_string();
        let (home, mut said) = (self.home_of_project(namespace, project).await, true);
        let (home, sent) = match home {
            Ok(DefinitionHome::At(home)) if home != self.node_id => {
                let action = CommandAction::StandingRolesDeclare {
                    namespace: namespace.clone(),
                    project: project.clone(),
                    host: here,
                    roles: roles.into_iter().map(Into::into).collect(),
                };
                let sent = match self.owner_calls() {
                    Ok(calls) => {
                        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
                        match calls.call(home.as_str(), call, &mut |_| {}).await {
                            Called::Answered(answer, _) => match *answer {
                                CommandValue::StandingRolesDeclared { changes, unapplied } => Ok(RolesTaken { changes, unapplied }),
                                CommandValue::Error { message } => Err(StandingRolesNotDeclared::Refused(message)),
                                value => Err(StandingRolesNotDeclared::Refused(format!("unexpected answer: {value:?}"))),
                            },
                            Called::Refused(reason) => Err(StandingRolesNotDeclared::Refused(reason)),
                            Called::Incompatible(reason) => {
                                // The way to that home says it, once.
                                said = false;
                                Err(StandingRolesNotDeclared::NotSent(reason))
                            }
                            Called::Unreachable(reason) | Called::Unheard(reason) | Called::Lost(reason) => {
                                Err(StandingRolesNotDeclared::NotSent(reason))
                            }
                        }
                    }
                    Err(reason) => Err(StandingRolesNotDeclared::NotSent(reason)),
                };
                (Some(home), sent)
            }
            Ok(DefinitionHome::Undecided(why)) => {
                (None, Err(StandingRolesNotDeclared::NotSent(format!("project {project}'s home is not known here: {why}"))))
            }
            Err(error) => (None, Err(StandingRolesNotDeclared::NotSent(error))),
            Ok(DefinitionHome::At(_) | DefinitionHome::Unheld) => {
                let declared = self.standing.declare(namespace, project, &here, &roles, self).await;
                (Some(self.node_id.clone()), declared.map_err(StandingRolesNotDeclared::Refused))
            }
        };
        let news = self.standing_sets.with(|sets| {
            let set = sets.entry(key.clone()).or_default();
            set.home = home;
            set.taken = sent.is_ok();
            set.ever_taken |= set.taken;
            let reason = match &sent {
                Ok(taken) => (!taken.unapplied.is_empty()).then(|| taken.unapplied.join("; ")),
                Err(reason) => Some(reason.to_string()),
            };
            let news = reason != set.told;
            set.told = reason;
            news
        });
        match &sent {
            Ok(RolesTaken { changes, unapplied }) => {
                if !changes.is_empty() {
                    info!(%project, changes = %changes.join("; "), "a project's home took its standing roles");
                }
                if news && !unapplied.is_empty() {
                    warn!(%project, unapplied = %unapplied.join("; "), "a project's home could not apply some of its standing roles");
                }
            }
            Err(reason) if news && said => warn!(%project, %reason, "a project's standing roles were not taken by its home"),
            _ => {}
        }
        sent
    }

    /// Has the host that reads `project`'s git, another than this, read it again and send its
    /// standing roles here: each host asked, until one did. None is asked when none is known.
    pub(super) async fn ask_reader_of_roles(&self, namespace: &str, project: &str) -> Result<Vec<RolesReadAt>, String> {
        let mut asked = Vec::new();
        let mut homes = Vec::new();
        let mut bound = self.bound_readers(namespace, project).await?;
        let unbound = bound.is_empty();
        bound.remove(self.environment_manager.local_host_id().as_str());
        for host in bound {
            match self.home_of_host(&HostId::new(&host)).await? {
                Some(home) => homes.push(home),
                None => asked.push(RolesReadAt { host, read: Err("this host does not know it yet".into()) }),
            }
        }
        if unbound {
            homes.extend(self.project_readers(namespace, project).await?.into_iter().filter(|home| *home != self.node_id));
        }
        for home in homes {
            let command = Command::builder().action(CommandAction::ProjectRolesRead { project: project.to_owned() }).build();
            let called = self.owner_calls()?.call(home.as_str(), CommandCall { command, on_behalf_of: None }, &mut |_| {}).await;
            let read = match called {
                Called::Answered(answer, _) => match *answer {
                    CommandValue::StandingRolesDeclared { changes, unapplied } => Ok(RolesTaken { changes, unapplied }),
                    CommandValue::Error { message } => Err(message),
                    value => Err(format!("unexpected answer: {value:?}")),
                },
                Called::Unreachable(reason)
                | Called::Unheard(reason)
                | Called::Incompatible(reason)
                | Called::Refused(reason)
                | Called::Lost(reason) => Err(reason),
            };
            let done = read.is_ok();
            asked.push(RolesReadAt { host: self.home_named(home.as_str()).await, read });
            if done {
                break;
            }
        }
        Ok(asked)
    }
}
