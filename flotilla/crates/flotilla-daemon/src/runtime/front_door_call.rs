//! Another home's flotillad front door, reached through the Binding this account's Tender holds of
//! its publication: the way a message is admitted at, and an operator command run at, the home
//! that owns it. This host's Tender says whether its Binding reaches it. The home sees the call as
//! this host's, by the name its Trusted Group gives this host's instance.

use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_core::owner_calls::{Called, OwnerCalls};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{result_set::front_door_home, Command, CommandAction, CommandValue};
use tender_types::{api::BindingEntry, BindingState, UnavailableReason};

use super::tender_link::TenderControl;

/// How another home's front door is opened.
#[async_trait]
pub trait FrontDoors: Send + Sync {
    /// A client of `home`'s front door, or why it is known unreachable.
    async fn open(&self, home: &str) -> Result<Arc<dyn DaemonHandle>, String>;

    /// The name of the host behind `home`'s front door, if this host's way there knows one.
    async fn name_of(&self, _home: &str) -> Option<String> {
        None
    }
}

/// Calls other homes' front doors, as `doors` opens them.
pub struct FrontDoorCalls {
    doors: Arc<dyn FrontDoors>,
}

impl FrontDoorCalls {
    pub fn new(doors: Arc<dyn FrontDoors>) -> Self {
        Self { doors }
    }
}

#[async_trait]
impl OwnerCalls for FrontDoorCalls {
    /// Runs `action` at `home`'s front door, waiting `deadline` for its answer.
    async fn call(&self, home: &str, action: CommandAction, deadline: Duration) -> Called {
        // Tender and the home behind it are other processes: the runtime waits on them as its own work.
        let _busy = rigging_process::busy::busy();
        let client = match self.doors.open(home).await {
            Ok(client) => client,
            Err(reason) => return Called::Unreachable(reason),
        };
        let command = Command::builder().action(action).build();
        match tokio::time::timeout(deadline, flotilla_client::wait_for_command(&*client, command, |_| {})).await {
            Ok(Ok(value)) => Called::Answered(Box::new(value)),
            Ok(Err(error)) => Called::Answered(Box::new(CommandValue::Error { message: error })),
            Err(_) => Called::Unanswered,
        }
    }

    async fn name_of(&self, home: &str) -> Option<String> {
        self.doors.name_of(home).await
    }
}

/// Other homes' front doors through the Bindings this account's Tender instance holds of their
/// publications.
pub struct TenderDoors {
    daemon: Weak<InProcessDaemon>,
    /// This account's Tender runtime directory, or why there is none.
    tender: Result<PathBuf, String>,
}

impl TenderDoors {
    pub fn new(daemon: &Arc<InProcessDaemon>, tender: Result<PathBuf, String>) -> Self {
        Self { daemon: Arc::downgrade(daemon), tender }
    }

    /// The name Tender's trusted group gives the member that publishes `home`'s front door.
    async fn member_name(&self, home: &str) -> Option<String> {
        let control = TenderControl::open(self.tender.as_ref().ok()?).ok()?;
        let bindings = control.bindings().await.ok()?;
        let owner = bindings
            .iter()
            .find(|binding| front_door_home(&binding.publication.name) == Some(home))
            .and_then(|binding| binding.publication.scope.owner())?;
        let members = control.trusted().await.ok()?;
        members.into_iter().find(|member| member.fingerprint == owner).map(|member| member.instance.name)
    }

    /// The local endpoint of the Binding that reaches `home`'s front door, or why none does.
    async fn front_door(&self, named: &str, home: &str) -> Result<PathBuf, String> {
        let door = door_of(named, home);
        let runtime = self.tender.as_ref().map_err(|reason| format!("this host reaches no Tender instance: {reason}"))?;
        let bindings = TenderControl::open(runtime)?
            .bindings()
            .await
            .map_err(|error| format!("this host's Tender instance did not list its Bindings: {error}"))?;
        // The Binding whose publication names `home`; of several, an available one first.
        let binding = bindings
            .into_iter()
            .filter(|binding: &BindingEntry| front_door_home(&binding.publication.name) == Some(home))
            .min_by_key(|binding| !matches!(binding.state, BindingState::Available { .. }));
        match binding.map(|binding| (binding.state, binding.local_endpoint)) {
            Some((BindingState::Available { .. }, endpoint)) => Ok(endpoint),
            Some((BindingState::Unavailable { reason, .. }, _)) => Err(format!(
                "{door}: {}",
                match reason {
                    UnavailableReason::PublisherUnavailable => "its publisher is unavailable",
                    UnavailableReason::RouteUnavailable => "no route reaches it",
                    UnavailableReason::Withdrawn => "it is withdrawn",
                }
            )),
            Some((BindingState::Revoked, _)) => Err(format!("{door}: its audience no longer admits this machine")),
            None => Err(format!("{door}: this host holds no Binding of it")),
        }
    }
}

#[async_trait]
impl FrontDoors for TenderDoors {
    async fn name_of(&self, home: &str) -> Option<String> {
        self.member_name(home).await
    }

    async fn open(&self, home: &str) -> Result<Arc<dyn DaemonHandle>, String> {
        let daemon = self.daemon.upgrade().ok_or("the daemon is shutting down")?;
        let named = daemon.home_named(home).await;
        let socket = self.front_door(&named, home).await?;
        let client =
            flotilla_client::SocketDaemon::connect(&socket).await.map_err(|error| format!("{}: {error}", door_of(&named, home)))?;
        Ok(client)
    }
}

/// `home`'s front door as a refusal names it: by the host behind it, and by the home too when the
/// host is named otherwise, since one host's Tender can carry several homes' doors.
fn door_of(named: &str, home: &str) -> String {
    if named == home {
        format!("{home}'s front door")
    } else {
        format!("{named}'s front door for home {home}")
    }
}
