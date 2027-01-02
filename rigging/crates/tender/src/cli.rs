//! The `tender` command: the daemon, and a client of its control API for
//! people and scripts.

use std::{
    collections::BTreeSet,
    io::{IsTerminal, stdin},
    path::{Path, PathBuf, absolute},
    process::exit,
    sync::Arc,
};

use clap::{Args, Parser, Subcommand};
#[cfg(unix)]
use libc::gethostname;
use reqwest::{Method, Request, StatusCode, Url, header};
use rigging_http_client::{HttpClient, ReqwestHttpClient, http_channel_label};
use rigging_process::{EnvVars, ProcessCommandRunner, ProcessEnvVars};
use rigging_service::{Installed, Manager, Program, Service};
use rigging_ssh::{DEFAULT_CONNECT_TIMEOUT, OpenSsh, SshSession, Target};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{from_slice, to_string, to_string_pretty, to_vec};
use tender_types::{hub::HubAddress, reason::NoStream};
use tokio::io::join;

use crate::{
    BindingState, Fingerprint, Label, PublicKey, Publication, PublicationId, Unnamed,
    api::{
        self, AddHubHome, ApproveReply, BindingEntry, ConfirmInvite, Diagnostics, ErrorBody, HubState, HubStatus, Instance, Invite,
        MakeInvite, OpenInvite, Parts, PeerRoute, PinnedSsh, PublicationList, PublishEndpoint, ReadReply, Reply, TrustedInstance,
        TrustedMember, Untrust,
    },
    authorized::{self, installed_tender, quote},
    bridge,
    daemon::{self, Paths},
    paths,
    ssh::FAR_TENDER,
};

#[derive(Parser)]
#[command(name = "tender", about = "Publish this account's local endpoints and keep Bindings to the Trusted Group's publications")]
struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run this account's daemon until SIGINT or SIGTERM, or on Windows
    /// until Ctrl+C or the console closes.
    Serve,
    /// This instance's key, fingerprint and peer socket.
    Identity,
    /// Publish an existing Unix socket, or on Windows a named pipe. Tender
    /// never starts it.
    Publish(Publish),
    /// Withdraw a publication this instance made.
    Withdraw(Identity),
    /// The publications this instance hosts.
    Publications,
    /// This machine's Bindings, with their state and Local Endpoint.
    Bindings,
    /// The Local Endpoint of an identity's Binding, computed without the daemon.
    Path(Identity),
    /// Invite another machine to join this one's Tender. Prints a message to
    /// send to whoever runs it. Nothing in it is secret, and it admits nobody:
    /// their reply has to be approved here.
    Invite {
        /// Where the other machine reaches this one's sshd, as host,
        /// host:port or user@host:port. Default user: this account.
        address: String,
        /// What this machine is called. Default: its host name.
        #[arg(long)]
        name: Option<String>,
        /// This machine's public SSH host key. Default: the one in /etc/ssh.
        #[arg(long)]
        host_key: Option<String>,
        #[command(flatten)]
        parts: OwnParts,
    },
    /// Open an invite on the machine that joins. Prints the reply to send
    /// back, and the check number to compare with the one shown where it is
    /// approved. Nobody is trusted until the two are the same.
    Join {
        #[arg(required_unless_present = "check")]
        invite: Option<String>,
        /// Whose machine this is, for the person who approves, such as
        /// "Ada's Mac". Default: its host name.
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        parts: OwnParts,
        /// Finish joining by an invite opened before: the check number that
        /// the inviting machine shows.
        #[arg(long, conflicts_with_all = ["invite", "name", "part"])]
        check: Option<String>,
    },
    /// Approve a reply to an invite made here. Shows whose machine it says it
    /// is, its fingerprint and the check number to compare with the one that
    /// machine shows, then trusts it and lets its SSH key open this Tender.
    /// `tender trust remove` undoes both.
    Approve {
        reply: String,
        /// Approve without asking, if this is the check number. With --json
        /// and without it, what the reply says is printed and nothing changes.
        #[arg(long)]
        check: Option<String>,
        /// The `tender` sshd runs. Default: the one on PATH, else this one.
        #[arg(long)]
        tender: Option<PathBuf>,
    },
    /// Manage the Trusted Group.
    #[command(subcommand)]
    Trust(Trust),
    /// The fleet's place on a hub, for machines that can only dial out.
    #[command(subcommand)]
    Hub(HubCommand),
    /// Carry another machine's streams over stdin and stdout to this
    /// account's daemon. SSH runs it; it takes nothing from who runs it.
    Bridge,
    /// Print the `authorized_keys` line that lets a key open this account's
    /// Tender over SSH and do nothing else. It changes no file.
    AuthorizedKey {
        /// The public key's own line, such as `"$(cat ada.pub)"`.
        key: String,
        /// Whose key it is. Default: the key's own comment.
        #[arg(long)]
        name: Option<String>,
        /// The `tender` sshd runs. Default: the one on PATH, else this one.
        #[arg(long)]
        tender: Option<PathBuf>,
    },
    Diagnostics,
    /// Keep this account's daemon running: a systemd user unit on Linux, a
    /// LaunchAgent on macOS, a logon task on Windows.
    #[command(subcommand, name = "service")]
    Service(ServiceCommand),
}

#[derive(Subcommand)]
enum HubCommand {
    /// The hub that this instance is a home of its fleet on, and whether it is connected.
    Status,
    /// Ask a hub for the place of the fleet whose first home is this instance,
    /// and print the line that names it in the fleet's designation. Whoever runs
    /// the hub adds this instance's fingerprint there first.
    Address {
        /// The hub, such as https://hub.example.
        hub: String,
    },
    /// Have the hub take another instance for a home of this fleet too, so that
    /// it may stay connected. Any home that is connected can.
    AddHome { fingerprint: String },
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Set up the service and start it, now and whenever this account logs
    /// in. One this command did not set up is reported and left alone.
    Install {
        /// The `tender` it runs. Default: the one on PATH, else this one.
        #[arg(long)]
        tender: Option<PathBuf>,
    },
    /// Stop the service and remove it. Tender's own state stays.
    Uninstall,
    /// Whether the service is installed and running, and the binary it runs.
    Status,
}

/// What a program built on Tender adds to a message.
#[derive(Args)]
struct OwnParts {
    /// A program's own part, as NAME=TEXT. Tender carries it unread; repeat
    /// for more.
    #[arg(long = "part", value_parser = own_part)]
    part: Vec<(String, String)>,
}

fn own_part(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, text)) if !name.is_empty() => Ok((name.into(), text.into())),
        _ => Err("expected NAME=TEXT".into()),
    }
}

#[derive(Args)]
struct Identity {
    scope: String,
    name: String,
}

#[derive(Args)]
struct Publish {
    scope: String,
    name: String,
    #[arg(long)]
    endpoint: PathBuf,
    /// The protocol the endpoint speaks, such as `cleat` or `http`.
    #[arg(long)]
    label: String,
    #[arg(long, default_value = "")]
    display: String,
    /// A fingerprint that may bind it; repeat for more. Default: the Trusted Group.
    #[arg(long = "audience")]
    audience: Vec<String>,
}

#[derive(Subcommand)]
enum Trust {
    List,
    /// Trust an instance's public key, and hold a link to it if a route is given;
    /// it is followed over whatever route reaches it.
    Add {
        key: String,
        #[arg(long, default_value = "")]
        name: String,
        /// The member's peer socket on this machine. With --ssh, the one on
        /// its own machine, which only a Tender without `bridge` needs.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// An SSH destination on the member's machine; with --ssh-key,
        /// user@host or user@host:port.
        #[arg(long)]
        ssh: Option<String>,
        /// This route's own private key, so that it reads no ssh_config.
        #[arg(long, requires_all = ["ssh", "ssh_host_key"])]
        ssh_key: Option<PathBuf>,
        /// The machine's public host key, as `ssh-ed25519 AAAA…`.
        #[arg(long, requires = "ssh_key")]
        ssh_host_key: Option<String>,
        /// How to run `tender` on the far side, if its PATH does not say. A
        /// key that can only open Tender runs its own.
        #[arg(long, requires = "ssh")]
        remote_tender: Option<String>,
        /// The fleet's place on a hub that the member is connected to, as
        /// https://hub.example/<64 hex digits>.
        #[arg(long, conflicts_with_all = ["ssh", "socket"])]
        hub: Option<HubAddress>,
    },
    /// Stop trusting an instance, which closes what it has open, and take out
    /// the `authorized_keys` line that `tender approve` added for it.
    Remove {
        fingerprint: String,
    },
    /// Pair with the instance at an SSH destination: each trusts the other's
    /// key, and this one holds a link to the other over SSH, which both
    /// follow over. The far instance's fingerprint is shown and must be
    /// confirmed, or match --expect-fingerprint, before either side trusts
    /// anything.
    Pair {
        destination: String,
        /// What this instance calls the other one. Default: the destination.
        #[arg(long)]
        name: Option<String>,
        /// What the other one calls this instance. Default: this host's name.
        #[arg(long)]
        as_name: Option<String>,
        /// An SSH destination the other one dials this instance at too.
        /// Default: none, so it reaches this one over the link this one holds.
        #[arg(long = "return")]
        return_destination: Option<String>,
        /// Pair without asking, if the far instance has this fingerprint.
        #[arg(long)]
        expect_fingerprint: Option<String>,
        /// How to run `tender` on the far side, now and whenever the link is
        /// dialed. Default: `tender` on its PATH or in ~/.local/bin.
        #[arg(long)]
        remote_tender: Option<String>,
    },
    /// The far side of `pair`: trust the key, dialing it at the given route,
    /// or at the route it already has, if any; print this instance as JSON.
    Accept {
        key: String,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        ssh: Option<String>,
    },
}

pub async fn main() -> Result<(), String> {
    let cli = Cli::parse();
    let runtime = paths::runtime_dir_from_env()?;
    let control = Control::new(&paths::control_socket(&runtime))?;
    let json = cli.json;
    match cli.command {
        Command::Serve => {
            let paths = Paths::from_env(&ProcessEnvVars)?;
            daemon::serve(paths).await.map_err(|error| error.to_string())
        }
        Command::Identity => {
            let instance: Instance = control.get(api::IDENTITY).await?;
            show(json, &instance, || {
                format!("{}\nfingerprint {}\npeer socket {}", instance.key.0, instance.fingerprint.0, instance.peer_socket.display())
            })
        }
        Command::Publish(publish) => {
            let audience = (!publish.audience.is_empty()).then(|| publish.audience.into_iter().map(Fingerprint).collect::<BTreeSet<_>>());
            let request = PublishEndpoint {
                id: PublicationId::new(publish.scope, publish.name),
                label: Label(publish.label),
                display: publish.display,
                // The daemon resolves nothing against this shell's directory.
                endpoint: absolute(&publish.endpoint).map_err(|error| format!("{}: {error}", publish.endpoint.display()))?,
                audience,
                needs_caller: false,
            };
            let publication: Publication = control.post(api::PUBLISH, &request).await?;
            show(json, &publication, || format!("{} {:?} generation {}", publication.id, publication.availability, publication.generation))
        }
        Command::Withdraw(identity) => {
            let () = control.post(api::WITHDRAW, &PublicationId::new(identity.scope, identity.name)).await?;
            Ok(())
        }
        Command::Publications => {
            let list: PublicationList = control.get(api::PUBLICATIONS).await?;
            show(json, &list, || {
                list.publications
                    .iter()
                    .map(|entry| {
                        let publication = &entry.publication;
                        format!("{}\t{}\t{:?}\t{}", publication.id, publication.label.0, publication.availability, publication.display)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Bindings => {
            let entries: Vec<BindingEntry> = control.get(api::BINDINGS).await?;
            show(json, &entries, || {
                entries
                    .iter()
                    .map(|BindingEntry { publication, label, state, unnamed, local_endpoint, protection, .. }| {
                        // A Binding no route leads to has no path to describe.
                        let protection = protection.clone().unwrap_or_default();
                        format!("{publication}\t{}\t{}\t{}\t{protection}", label.0, describe(state, *unnamed), local_endpoint.display())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Path(identity) => {
            let path = paths::binding_path(&runtime, &PublicationId::new(identity.scope, identity.name));
            if path.as_os_str().len() > paths::MAX_ENDPOINT {
                #[cfg(unix)]
                let what = "a Unix socket path may be";
                #[cfg(windows)]
                let what = "a pipe name may be";
                eprintln!("warning: {} is longer than {what} ({}); the runtime directory is too deep", path.display(), paths::MAX_ENDPOINT);
            }
            show(json, &path, || path.display().to_string())
        }
        Command::Bridge => {
            let served = bridge::serve(join(tokio::io::stdin(), tokio::io::stdout()), paths::peer_socket(&runtime)).await;
            // Not a return: that would wait for the thread still reading stdin.
            exit(match served {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("tender: {error}");
                    1
                }
            })
        }
        Command::AuthorizedKey { key, name, tender } => {
            let tender = chosen_tender(tender)?;
            println!("{}", authorized::line(&key, name.as_deref(), &authorized::command(&tender, &ProcessEnvVars))?);
            Ok(())
        }
        Command::Service(command) => service(&control, json, command).await,
        Command::Invite { address, name, host_key, parts } => {
            let request = MakeInvite { address, name: name.unwrap_or_else(hostname), host_key, parts: parts.collect() };
            let invite: Invite = control.post(api::INVITES, &request).await?;
            show(json, &invite, || {
                eprintln!("Send this to whoever runs the machine that joins. It reaches {} here.\n", invite.address);
                invite.link.clone()
            })
        }
        Command::Join { invite, name, parts, check } => {
            let check = match (check, invite) {
                (Some(check), _) => check,
                (None, invite) => {
                    let request =
                        OpenInvite { invite: invite.unwrap_or_default(), name: name.unwrap_or_else(hostname), parts: parts.collect() };
                    let reply: Reply = control.post(api::OPEN_INVITE, &request).await?;
                    let Invite { name, address, fingerprint, parts, .. } = &reply.invite;
                    let name = quoted(name);
                    if json {
                        return show(json, &reply, String::new);
                    }
                    eprintln!("The invite says it is from {name}, at {address}, instance {}{}", fingerprint.0, own(parts));
                    eprintln!("Send this reply to the person who invited you:\n");
                    println!("{}", reply.link);
                    eprintln!("\nThe inviting machine shows a check number too when your reply is opened there. {COMPARE}");
                    eprintln!("\nThe check number here is  {}\n", reply.check);
                    if !stdin().is_terminal() {
                        eprintln!("Once you have compared them, run `tender join --check` with the number shown there.");
                        return Ok(());
                    }
                    if !ask("Is it the same number there?")? {
                        return Err(format!(
                            "nothing here trusts {name}. If the numbers differ, start again with a new invite. If you haven't compared them \
                             yet, run `tender join --check` with the number shown there once you have"
                        ));
                    }
                    reply.check
                }
            };
            let member: TrustedMember = control.post(api::CONFIRM_INVITE, &ConfirmInvite { check }).await?;
            show(json, &member, || {
                format!("joined {} ({}); it connects once your reply is approved there", member.instance.name, member.fingerprint.0)
            })
        }
        Command::Approve { reply, check, tender } => {
            let read: Reply = control.post(api::READ_REPLY, &ReadReply { reply: reply.clone() }).await?;
            let check = match check {
                Some(check) => check,
                None if json => return show(json, &read, String::new),
                None => {
                    eprintln!("The reply says it is from {}, instance {}{}", quoted(&read.name), read.fingerprint.0, own(&read.parts));
                    eprintln!("\nThat machine shows a check number too. {COMPARE}");
                    eprintln!("\nThe check number here is  {}\n", read.check);
                    if !stdin().is_terminal() {
                        return Err("nobody to compare the check number: pass --check".into());
                    }
                    if !ask("Is it the same number there, and do you approve it?")? {
                        return Err("not approved; nothing was changed".into());
                    }
                    read.check
                }
            };
            let request = ApproveReply { reply, check, tender: Some(chosen_tender(tender)?) };
            let member: TrustedMember = control.post(api::APPROVE_REPLY, &request).await?;
            show(json, &member, || format!("approved {} ({})", member.instance.name, member.fingerprint.0))
        }
        Command::Trust(trust) => self::trust(&control, json, trust).await,
        Command::Hub(command) => hub(&control, json, command).await,
        Command::Diagnostics => {
            let diagnostics: Diagnostics = control.get(api::DIAGNOSTICS).await?;
            show(json, &diagnostics, || {
                let mut lines = vec![
                    format!("instance {}", diagnostics.instance.fingerprint.0),
                    format!(
                        "publications {}, bindings {}, trusted {}",
                        diagnostics.publications, diagnostics.bindings, diagnostics.trusted
                    ),
                ];
                lines.extend(diagnostics.peers.iter().map(|peer| format!("peer {} {}: {:?}", peer.fingerprint.0, peer.name, peer.state)));
                lines.extend(diagnostics.routes.iter().map(|route| {
                    let fallbacks: Vec<_> = route.fallbacks.iter().map(|hop| hop.0.as_str()).collect();
                    format!(
                        "route {} via {} ({} hops), fallbacks [{}]",
                        route.instance.0,
                        route.next_hop.0,
                        route.hops,
                        fallbacks.join(", ")
                    )
                }));
                lines.join("\n")
            })
        }
    }
}

/// How to compare two check numbers so that it means something.
const COMPARE: &str = "Compare all of it with them by voice or in person, not in the chat that carried the messages. If it \
                       differs, a message was altered on its way: stop, and start again with a new invite.";

impl OwnParts {
    fn collect(self) -> Parts {
        self.part.into_iter().collect()
    }
}

/// Which programs have a part of a message. What they say is theirs to show:
/// here it could pass for something Tender says, such as a check number.
fn own(parts: &Parts) -> String {
    let names: Vec<_> = parts.keys().map(String::as_str).collect();
    if names.is_empty() { String::new() } else { format!(", with a part for {}", names.join(", ")) }
}

/// A name as its sender's words, not Tender's.
fn quoted(name: &str) -> String {
    format!("“{name}”")
}

/// The same label as fleet-install's agent and Tender.app's, so that a Mac
/// never runs two.
const SERVICE: Service =
    Service { unit: "tender", label: "work.flotilla.tender", task: "Tender", description: "Tender daemon", command: "tender service" };

async fn service(control: &Control, json: bool, command: ServiceCommand) -> Result<(), String> {
    let manager = Manager::for_this_account(Arc::new(ProcessCommandRunner), &ProcessEnvVars)?;
    match command {
        ServiceCommand::Install { tender } => {
            let program = Program { path: chosen_tender(tender)?, args: vec!["serve".into()], environment: environment(&ProcessEnvVars)? };
            if !program.path.is_file() {
                return Err(format!("there is no tender at {}", program.path.display()));
            }
            let before = manager.status(&SERVICE).await?;
            // The service's daemon would only fail beside it, again and again.
            if before.installed != Installed::ByAnother && !before.running && control.get::<Instance>(api::IDENTITY).await.is_ok() {
                return Err("a Tender that is not this service already runs for this account. Stop it, then install the service".into());
            }
            let status = manager.install(&SERVICE, &program).await?;
            show(json, &status, || status.to_string())
        }
        ServiceCommand::Uninstall => {
            let removed = manager.uninstall(&SERVICE).await?;
            show(json, &removed, || if removed { "uninstalled" } else { "not installed" }.into())
        }
        ServiceCommand::Status => {
            let status = manager.status(&SERVICE).await?;
            show(json, &status, || status.to_string())
        }
    }
}

/// What of this shell's environment `tender serve` reads and a service
/// manager would not give it: where its directories are and, off Windows, the
/// PATH it finds `ssh` on. A Windows task gets the account's own PATH.
fn environment(env: &dyn EnvVars) -> Result<Vec<(String, String)>, String> {
    let mut names = vec!["TENDER_ROOT", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR"];
    if env.host_os() != "windows" {
        names.push("PATH");
    }
    let set = names.into_iter().filter_map(|name| Some((name, env.get_os(name)?)));
    set.map(|(name, value)| Ok((name.into(), value.into_string().map_err(|value| format!("{name} is not UTF-8: {}", value.display()))?)))
        .collect()
}

async fn hub(control: &Control, json: bool, command: HubCommand) -> Result<(), String> {
    match command {
        HubCommand::Status => {
            let status: Option<HubStatus> = control.get(api::HUB).await?;
            show(json, &status, || status.as_ref().map_or("this instance is a home on no hub".into(), on_hub))
        }
        HubCommand::Address { hub } => {
            let instance: Instance = control.get(api::IDENTITY).await?;
            let hub = hub.trim_end_matches('/');
            let url = Url::parse(&format!("{hub}/address/{}", instance.fingerprint.0)).map_err(|error| format!("{hub}: {error}"))?;
            let response = ReqwestHttpClient::new()
                .execute(Request::new(Method::GET, url), &http_channel_label("GET", "/address"))
                .await
                .map_err(|error| format!("{hub} can't be reached: {error}"))?;
            if response.status() == StatusCode::NOT_FOUND {
                return Err(format!(
                    "{hub} has no fleet that began with this instance. Whoever runs it adds {} first",
                    instance.fingerprint.0
                ));
            }
            let place = Fingerprint(String::from_utf8_lossy(response.body()).trim().to_owned());
            let address = HubAddress::new(hub, &place).map_err(|error| format!("{hub} answered {}: {error}", response.status()))?;
            show(json, &address, || format!("hub: {address}"))
        }
        HubCommand::AddHome { fingerprint } => control.post(api::HUB_HOMES, &AddHubHome { home: Fingerprint(fingerprint) }).await,
    }
}

fn on_hub(HubStatus { address, state }: &HubStatus) -> String {
    match state {
        HubState::Connecting => format!("{address}: connecting"),
        HubState::Connected => format!("{address}: connected"),
        HubState::Unconnected { cause: NoStream::NotApproved } => format!(
            "{address}: the hub doesn't know this instance as a home of the fleet. On a home that is connected there, run: \
             tender hub add-home <the fingerprint that `tender identity` prints here>"
        ),
        HubState::Unconnected { cause } => format!("{address}: not connected, trying again: {cause}"),
    }
}

async fn trust(control: &Control, json: bool, trust: Trust) -> Result<(), String> {
    match trust {
        Trust::List => {
            let members: Vec<TrustedMember> = control.get(api::TRUSTED).await?;
            show(json, &members, || {
                members
                    .iter()
                    .map(|member| format!("{}\t{}\t{}", member.fingerprint.0, member.instance.name, route(&member.instance.route)))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Trust::Add { key, name, socket, ssh, ssh_key, ssh_host_key, remote_tender, hub } => {
            let pinned = match ssh_key.zip(ssh_host_key) {
                None => None,
                Some((file, host_key)) => {
                    Some(PinnedSsh { identity_file: absolute(&file).map_err(|error| format!("{}: {error}", file.display()))?, host_key })
                }
            };
            let given = socket.is_some() || ssh.is_some() || hub.is_some();
            let route = given.then_some(PeerRoute { ssh, socket, tender: remote_tender, pinned, hub });
            let instance = TrustedInstance { key: PublicKey(key), name, route };
            let member: TrustedMember = control.post(api::TRUSTED, &instance).await?;
            show(json, &member, || member.fingerprint.0.clone())
        }
        Trust::Remove { fingerprint } => {
            let () = control.post(api::UNTRUST, &Untrust { fingerprint: Fingerprint(fingerprint) }).await?;
            Ok(())
        }
        Trust::Accept { key, name, socket, ssh } => {
            let key = PublicKey(key);
            // Without a route given, a member this side already reaches keeps
            // its route.
            let members: Vec<TrustedMember> = control.get(api::TRUSTED).await?;
            let existing = members.into_iter().find(|member| member.instance.key == key).and_then(|member| member.instance.route);
            let given = (socket.is_some() || ssh.is_some()).then_some(PeerRoute { ssh, socket, ..PeerRoute::default() });
            let route = given.or(existing);
            let _: TrustedMember = control.post(api::TRUSTED, &TrustedInstance { key, name, route }).await?;
            let instance: Instance = control.get(api::IDENTITY).await?;
            println!("{}", to_string(&instance).map_err(|error| error.to_string())?);
            Ok(())
        }
        Trust::Pair { destination, name, as_name, return_destination, expect_fingerprint, remote_tender } => {
            let own: Instance = control.get(api::IDENTITY).await?;
            let far = remote_tender.as_deref().unwrap_or(FAR_TENDER);
            let session = OpenSsh::connect(Target::Ambient { destination: destination.clone() }, DEFAULT_CONNECT_TIMEOUT)
                .await
                .map_err(|error| format!("ssh {destination}: {error}"))?;
            let remote: Instance = from_slice(&remotely(&session, &destination, &format!("{far} --json identity")).await?)
                .map_err(|error| format!("{destination} answered something other than an instance: {error}"))?;
            let fingerprint = remote
                .key
                .fingerprint()
                .filter(|fingerprint| fingerprint == &remote.fingerprint)
                .ok_or_else(|| format!("{destination} presented a fingerprint that is not its key's"))?;
            confirm(&destination, &fingerprint, expect_fingerprint.as_deref())?;
            // SSH carries the exchange; each side's trust is the other's key.
            let mut accept = format!("{far} trust accept {} --name {}", quote(&own.key.0), quote(&as_name.unwrap_or_else(hostname)));
            if let Some(back) = return_destination {
                accept.push_str(&format!(" --socket {} --ssh {}", quote(&own.peer_socket.to_string_lossy()), quote(&back)));
            }
            // This side first, so a failure on either leaves neither changed:
            // a far refusal undoes this side's new trust.
            let members: Vec<TrustedMember> = control.get(api::TRUSTED).await?;
            let known = members.iter().any(|member| member.fingerprint == fingerprint);
            let instance = TrustedInstance {
                key: remote.key,
                name: name.unwrap_or_else(|| destination.clone()),
                // The far socket is for the roll that brings `tender bridge`:
                // either side may be older than it (see `ForwardDial`).
                route: Some(PeerRoute { socket: Some(remote.peer_socket), tender: remote_tender, ..PeerRoute::ssh(destination.clone()) }),
            };
            let member: TrustedMember = control.post(api::TRUSTED, &instance).await?;
            if let Err(error) = remotely(&session, &destination, &accept).await {
                if !known {
                    let _: Result<(), _> = control.post(api::UNTRUST, &Untrust { fingerprint }).await;
                }
                return Err(error);
            }
            show(json, &member, || format!("paired with {} ({})", member.instance.name, member.fingerprint.0))
        }
    }
}

async fn remotely(session: &OpenSsh, destination: &str, command: &str) -> Result<Vec<u8>, String> {
    let output = session.exec(command).await.map_err(|error| format!("ssh {destination}: {error}"))?;
    if !output.status.success() {
        return Err(format!("{destination}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

/// The far instance is trusted only once a person, or a script that knows
/// its fingerprint, says so.
fn confirm(destination: &str, fingerprint: &Fingerprint, expected: Option<&str>) -> Result<(), String> {
    eprintln!("{destination} is instance {}", fingerprint.0);
    if let Some(expected) = expected {
        return if expected.eq_ignore_ascii_case(&fingerprint.0) {
            Ok(())
        } else {
            Err(format!("{destination} is not instance {expected}"))
        };
    }
    if !stdin().is_terminal() {
        return Err("nobody to confirm the fingerprint: pass --expect-fingerprint".into());
    }
    if ask("Pair with it, so each trusts the other?")? { Ok(()) } else { Err("not paired".into()) }
}

fn ask(question: &str) -> Result<bool, String> {
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    stdin().read_line(&mut answer).map_err(|error| error.to_string())?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn show<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> Result<(), String> {
    if json {
        println!("{}", to_string_pretty(value).map_err(|error| error.to_string())?);
    } else {
        let text = text();
        if !text.is_empty() {
            println!("{text}");
        }
    }
    Ok(())
}

fn describe(state: &BindingState, unnamed: Option<Unnamed>) -> String {
    match state {
        BindingState::Available { route } => format!("available via {}", route.instance.0),
        BindingState::Unavailable { .. } if let Some(cause) = unnamed => {
            format!("refused: it needs its callers named, and its publisher's Tender can't name them: {cause}")
        }
        BindingState::Unavailable { reason, .. } => format!("unavailable ({reason:?})"),
        BindingState::Revoked => "revoked".into(),
    }
}

fn route(route: &Option<PeerRoute>) -> String {
    let Some(PeerRoute { ssh, socket, pinned, hub, .. }) = route else { return "not followed".into() };
    if let Some(address) = hub {
        return format!("hub {address}");
    }
    match (ssh, pinned, socket) {
        (Some(destination), Some(pinned), _) => format!("ssh {destination} with {}", pinned.identity_file.display()),
        (Some(destination), None, _) => format!("ssh {destination}"),
        (None, _, Some(socket)) => socket.display().to_string(),
        (None, _, None) => "nowhere".into(),
    }
}

fn chosen_tender(tender: Option<PathBuf>) -> Result<PathBuf, String> {
    match tender {
        Some(tender) => absolute(&tender).map_err(|error| format!("{}: {error}", tender.display())),
        None => installed_tender(&ProcessEnvVars),
    }
}

#[cfg(windows)]
fn hostname() -> String {
    ProcessEnvVars.get("COMPUTERNAME").unwrap_or_default()
}

#[cfg(unix)]
fn hostname() -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is writable for its whole length.
    if unsafe { gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return String::new();
    }
    let end = buffer.iter().position(|&byte| byte == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

struct Control(ReqwestHttpClient);

impl Control {
    fn new(socket: &Path) -> Result<Self, String> {
        Ok(Self(ReqwestHttpClient::local(socket)?))
    }

    async fn get<R: DeserializeOwned>(&self, path: &str) -> Result<R, String> {
        self.call::<(), R>(Method::GET, path, None).await
    }

    async fn post<T: Serialize, R: DeserializeOwned>(&self, path: &str, body: &T) -> Result<R, String> {
        self.call(Method::POST, path, Some(body)).await
    }

    async fn call<T: Serialize, R: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&T>) -> Result<R, String> {
        let url = Url::parse(&format!("http://tender{path}")).map_err(|error| error.to_string())?;
        let mut request = Request::new(method.clone(), url);
        request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static("application/json"));
        if let Some(body) = body {
            request.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
            *request.body_mut() = Some(to_vec(body).map_err(|error| error.to_string())?.into());
        }
        let response = self
            .0
            .execute(request, &http_channel_label(method.as_str(), path))
            .await
            .map_err(|error| format!("cannot reach the Tender daemon (is `tender serve` running?): {error}"))?;
        if response.status().is_success() {
            from_slice(response.body()).map_err(|error| format!("unexpected answer from the daemon: {error}"))
        } else {
            let error: ErrorBody = from_slice(response.body()).unwrap_or_else(|_| ErrorBody {
                code: response.status().as_str().into(),
                message: String::from_utf8_lossy(response.body()).into(),
            });
            Err(format!("{}: {}", error.code, error.message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_read_as_written() {
        assert_eq!(route(&None), "not followed");
        assert_eq!(route(&Some(PeerRoute::local("/run/peer".into()))), "/run/peer");
        assert_eq!(route(&Some(PeerRoute::ssh("me@kiwi".into()))), "ssh me@kiwi");
    }

    // The service gets the directories this shell's clients look in, and
    // nothing else of its environment: some of it is secret.
    #[test]
    fn a_service_gets_what_the_daemon_reads() {
        struct Shell(&'static str);
        impl EnvVars for Shell {
            fn get(&self, name: &str) -> Option<String> {
                ["PATH", "TENDER_ROOT", "GITHUB_TOKEN"].contains(&name).then(|| format!("/{name}"))
            }
            fn host_os(&self) -> &str {
                self.0
            }
        }
        let names = |os| environment(&Shell(os)).expect("UTF-8").into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names("linux"), ["TENDER_ROOT", "PATH"]);
        assert_eq!(names("windows"), ["TENDER_ROOT"]);
    }

    // A route's own key goes with the one host key it accepts.
    #[test]
    fn arguments() {
        assert!(Cli::try_parse_from(["tender", "trust", "add", "key", "--ssh", "kiwi"]).is_ok());
        for half in [["--ssh-key", "k"], ["--ssh-host-key", "h"]] {
            assert!(Cli::try_parse_from([&["tender", "trust", "add", "key", "--ssh", "f@kiwi"][..], &half].concat()).is_err());
        }
        let Cli { command: Command::Trust(Trust::Pair { destination, remote_tender, .. }), json: true } =
            Cli::try_parse_from(["tender", "trust", "pair", "kiwi", "--json"]).expect("pair")
        else {
            panic!("pair")
        };
        assert_eq!((destination.as_str(), remote_tender), ("kiwi", None));
    }
}
