//! `flotilla people`: the commands, and what they print.

use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

use clap::{Parser, Subcommand};
use flotilla_client::fleets::Fleets;
use flotilla_muster::{
    muster::{Device, Unsettled},
    FleetPerson,
};
use rigging_process::ProcessEnvVars;
use serde_json::{json, Value};
use tender_types::paths::runtime_dir;

use crate::machine::{offered, whose, FleetLink, Machine, Offered, Packet, Places};

/// Who you are, the devices you use, and the people of your fleets
#[derive(Debug, Parser)]
// The version names the build id, as `flotilla --version` does, so a release can check its siblings.
#[command(
    name = "flotilla people",
    version = concat!(env!("CARGO_PKG_VERSION"), " (wire=", env!("FLOTILLA_BUILD_ID"), ")"),
    about
)]
pub struct Args {
    /// This machine's own flotillad, as `flotilla` resolved it
    #[arg(long, hide = true)]
    socket: PathBuf,
    #[arg(long, hide = true)]
    config_dir: PathBuf,
    #[arg(long, hide = true)]
    state_dir: PathBuf,
    /// The fleet to act on, as `flotilla fleet list` names it
    #[arg(long, global = true)]
    fleet: Option<String>,
    /// Print JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the fleet's people and their devices (the default)
    List,
    /// Show who you are on this machine
    Me,
    /// Become a person, with this machine as your first device
    ///
    /// Prints twelve words, once. Keep them somewhere other than your devices: they are what says you
    /// are you when every device is lost.
    Begin {
        /// What to call this machine [default: its host name]
        #[arg(long)]
        label: Option<String>,
        /// Start again as somebody new on a machine that was already a person's, when no device is left
        #[arg(long)]
        anew: bool,
    },
    /// Your own devices: list them, offer this machine as one, add or remove one
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// Start the roster of a fleet that has none, with you in it
    Start {
        /// What the fleet calls you
        #[arg(long)]
        name: String,
    },
    /// Offer yourself to a fleet, for someone in it to add you
    Offer {
        /// The fleet's roster, as `flotilla people` shows it to whoever is in the fleet
        roster: String,
        /// What the fleet will call you
        #[arg(long)]
        name: String,
    },
    /// Add someone to the fleet, from the offer they made
    Add(Approval),
    /// Remove someone from the fleet, and close what they have open there
    Remove { name: String },
    /// Change what the fleet calls someone
    Rename { name: String, new: String },
    /// Settle what homes can't: whether a device that is gone made its changes before it went
    Settle {
        /// Whose devices [default: yours]
        name: Option<String>,
        /// Of two recoveries made with the same twelve words, the one to go by
        #[arg(long)]
        recovery: Option<String>,
    },
    /// Print the lines that move the fleet's people from its charter to its roster
    Move {
        /// A person or an instance the charter lets in, and the roster is not to
        #[arg(long)]
        leave_out: Vec<String>,
        /// What the roster calls someone whose name in the charter it can't have, such as Ada=ada
        #[arg(long, value_name = "NAME=ROSTER NAME", value_parser = renamed)]
        called: Vec<(String, String)>,
    },
    /// Compare this machine's records with every fleet it can reach, and give each what it lacks
    Sync,
}

#[derive(Debug, Subcommand)]
enum DeviceCommand {
    /// List your devices
    List,
    /// Offer this machine to yourself, for one of your devices to add
    Offer {
        /// Your id, as `flotilla people me` shows it on a device you have
        person: String,
        /// What to call this machine [default: its host name]
        #[arg(long)]
        label: Option<String>,
        /// This is a server you use, not a machine you hold: what is done there counts as yours, and
        /// it can add nobody
        #[arg(long)]
        server: bool,
    },
    /// Add a device of yours, from the offer it made
    Add(Approval),
    /// Remove a device of yours from every fleet you are in
    Remove {
        /// Its label, or its key
        device: String,
    },
}

#[derive(Debug, clap::Args)]
struct Approval {
    /// The offer, as the other machine printed it
    offer: String,
    /// The number the other machine shows [default: ask]
    #[arg(long)]
    check: Option<String>,
}

/// This machine and the fleets it can use.
struct Here {
    machine: Machine,
    known: Fleets,
    links: Vec<FleetLink>,
    silent: Vec<String>,
    asked: Option<String>,
}

/// The state of a run: what is printed is one JSON value, or lines.
pub async fn run(args: Args) -> Result<(), String> {
    let Args { socket, config_dir, state_dir, fleet, json, command } = args;
    let places = Places { state_dir, daemon_socket: socket, tender: runtime_dir(&ProcessEnvVars).map_err(|error| error.to_string()) };
    let machine = Machine::open(places).await?;
    let print = |value: Value, lines: String| {
        if json {
            println!("{value:#}");
        } else {
            println!("{}", lines.trim_end());
        }
    };
    let command = command.unwrap_or(Command::List);
    // Those that are about this machine alone reach no fleet.
    match &command {
        Command::Me => {
            let (value, lines) = me(&machine)?;
            print(value, lines);
            return Ok(());
        }
        Command::Begin { label, anew } => {
            // A fleet that answers may know this machine already. One that doesn't is no reason to wait.
            if let Ok(known) = Fleets::ask(&config_dir, &ProcessEnvVars).await {
                machine.meet_all(&known, &config_dir, &ProcessEnvVars).await;
            }
            let begun = machine.begin(&labelled(label.clone())?, *anew).await?;
            let lines = format!(
                "You are the person {}, and this machine is your first device.\n\nKeep these words somewhere other than your devices. They are \
                 shown this once, and say you are you when every device is lost:\n\n  {}\n\nNext: start a fleet's roster with `flotilla people \
                 start --name <your name>`, or offer yourself to one with `flotilla people offer`.",
                begun.person, begun.words
            );
            print(json!({ "person": begun.person, "words": begun.words }), lines);
            return Ok(());
        }
        Command::Device { command: DeviceCommand::Offer { person, label, server } } => {
            let offer = machine.offer_device(person, &labelled(label.clone())?, *server).await?;
            let (value, lines) = shown_offer(&offer, "On a device you have, run `flotilla people device add` with this offer")?;
            print(value, lines);
            return Ok(());
        }
        Command::Offer { roster, name } => {
            let offer = machine.offer_person(roster, name).await?;
            let (value, lines) = shown_offer(&offer, "Give this offer to someone in the fleet, who runs `flotilla people add` with it")?;
            print(value, lines);
            return Ok(());
        }
        _ => {}
    }
    let known = Fleets::ask(&config_dir, &ProcessEnvVars).await?;
    let (links, silent) = machine.meet_all(&known, &config_dir, &ProcessEnvVars).await;
    let here = Here { machine, known, links, silent, asked: fleet };
    let (value, lines) = here.act(command).await?;
    for silent in &here.silent {
        eprintln!("not reached: {silent}");
    }
    print(value, lines);
    Ok(())
}

impl Here {
    async fn act(&self, command: Command) -> Result<(Value, String), String> {
        let machine = &self.machine;
        match command {
            Command::List => self.list(),
            Command::Device { command: DeviceCommand::List } => {
                let devices = machine.devices()?;
                Ok((json!({ "devices": devices.iter().map(device_json).collect::<Vec<_>>() }), devices.iter().map(device_line).collect()))
            }
            Command::Device { command: DeviceCommand::Add(approval) } => {
                let offer = approved(approval)?;
                let what = offer.what.clone();
                machine.add_device(offer).await?;
                self.spread(&format!("{what} is yours")).await
            }
            Command::Device { command: DeviceCommand::Remove { device } } => {
                machine.remove_device(&device).await?;
                let mut done = format!("the device `{device}` is no longer yours");
                for link in &self.links {
                    // What it did before it went goes on counting, as every home then agrees. The
                    // homes are told that it is gone whatever comes of that.
                    let roster = machine.roster(link).ok().flatten();
                    if roster.is_some_and(|roster| machine.is_in(&roster).unwrap_or(false)) {
                        if let Err(error) = machine.settle(link, None, None).await {
                            done.push_str(&format!("\nin the fleet {}, `flotilla people settle` is still to do: {error}", link.label));
                        }
                    }
                }
                self.spread(&done).await
            }
            Command::Start { name } => {
                let link = self.fleet()?;
                let roster = machine.start(link, &name).await?;
                self.spread(&format!("the fleet {} has the roster {roster}, with you in it as `{name}`", link.label)).await
            }
            Command::Add(approval) => {
                let link = self.fleet()?;
                let offer = approved(approval)?;
                let what = offer.what.clone();
                machine.add(link, offer).await?;
                self.spread(&format!("{what}, is in the fleet {}", link.label)).await
            }
            Command::Remove { name } => {
                let link = self.fleet()?;
                machine.remove(link, &name).await?;
                self.spread(&format!("`{name}` is no longer in the fleet {}", link.label)).await
            }
            Command::Rename { name, new } => {
                let link = self.fleet()?;
                machine.rename(link, &name, &new).await?;
                self.spread(&format!("the fleet {} calls `{name}` `{new}`", link.label)).await
            }
            Command::Settle { name, recovery } => {
                let link = self.fleet()?;
                let recovery = recovery.map(|id| id.parse().map_err(|_| format!("`{id}` is not a change's id"))).transpose()?;
                match machine.settle(link, name.as_deref(), recovery).await? {
                    0 => Ok((json!({ "settled": 0 }), "nothing there is unsettled".to_owned())),
                    _ => self.spread(&format!("settled in the fleet {}", link.label)).await,
                }
            }
            Command::Move { leave_out, called } => {
                let link = self.fleet()?;
                let moved = machine.charter(link, &leave_out, &called.into_iter().collect())?;
                // Every home has to hold the roster before its charter names it.
                machine.give(link).await?;
                let lines = format!(
                    "In the charter of the fleet {}, replace `people` in the FleetDesignation's spec with these lines, in one commit. Undoing \
                     that commit goes back.\n\n{}",
                    link.label,
                    moved.lines()
                );
                Ok((json!({ "roster": moved.roster, "names_before": moved.names_before }), lines))
            }
            Command::Sync => {
                for link in &self.links {
                    machine.trust_homes(link).await?;
                }
                self.spread("this machine holds what they do").await
            }
            Command::Me | Command::Begin { .. } | Command::Offer { .. } | Command::Device { command: DeviceCommand::Offer { .. } } => {
                unreachable!("done before any fleet is reached")
            }
        }
    }

    /// The fleet acted on: the one asked for, else the default, else the only one.
    fn fleet(&self) -> Result<&FleetLink, String> {
        let none = "this machine can use no fleet: `flotilla fleet list`";
        let fleet = self.known.choose(self.asked.as_deref())?.ok_or(none)?;
        self.links.iter().find(|link| link.label == fleet.label).ok_or_else(|| {
            let why = self.silent.iter().find(|silent| silent.starts_with(&fleet.label));
            why.map_or_else(|| none.to_owned(), |why| format!("not reached: {why}"))
        })
    }

    /// Gives every fleet what it lacks now, and says what came of `done`.
    async fn spread(&self, done: &str) -> Result<(Value, String), String> {
        let mut told = BTreeMap::new();
        let mut lines = format!("{done}\n");
        for link in &self.links {
            match self.machine.give(link).await {
                Ok(given) => {
                    told.insert(link.label.clone(), json!({ "given": given }));
                    if given > 0 {
                        lines.push_str(&format!("told the fleet {}, whose homes tell each other\n", link.label));
                    }
                }
                Err(error) => {
                    told.insert(link.label.clone(), json!({ "error": error }));
                    lines.push_str(&format!("the fleet {} was not told: {error}\n", link.label));
                }
            }
        }
        if self.links.is_empty() {
            lines.push_str("no fleet could be reached: it is kept here, and `flotilla people sync` tells them once one can\n");
        }
        Ok((json!({ "done": done, "fleets": told }), lines))
    }

    fn list(&self) -> Result<(Value, String), String> {
        let link = self.fleet()?;
        if self.machine.roster(link)?.is_none() {
            let listed: Vec<_> = link.says.listed.keys().map(String::as_str).collect();
            let lines = format!(
                "the fleet {}'s people are in its charter: {}\n`flotilla people start --name <your name>` starts a roster for them",
                link.label,
                if listed.is_empty() { "nobody".to_owned() } else { listed.join(", ") }
            );
            return Ok((json!({ "fleet": link.label, "roster": null, "charter": link.says.listed }), lines));
        }
        let people = self.machine.listed(link)?;
        let roster = self.machine.look_at(link)?;
        let unsettled = self.machine.unsettled(&roster)?;
        let mut lines = format!("the fleet {}, roster {roster}\n", link.label);
        if link.says.roster.is_none() {
            lines.push_str("its charter still says who gets in: `flotilla people move` prints the lines that change that\n");
        }
        for person in &people {
            let shared = if person.name_shared { " (someone else here has this name too)" } else { "" };
            lines.push_str(&format!("\n{}{shared}  {}\n", person.name, person.id));
            for device in person.devices.values() {
                lines.push_str(&format!("  {}", device_line(device)));
            }
        }
        for unsettled in &unsettled {
            lines.push_str(&format!("\nunsettled: {}\n", self.unsettled(unsettled)));
        }
        let value = json!({
            "fleet": link.label,
            "roster": roster,
            "moved": link.says.roster.is_some(),
            "people": people.iter().map(person_json).collect::<Vec<_>>(),
            "unsettled": unsettled.iter().map(|unsettled| self.unsettled(unsettled)).collect::<Vec<_>>(),
        });
        Ok((value, lines))
    }

    fn unsettled(&self, unsettled: &Unsettled) -> String {
        let name = self.machine.people().shown(&whose(unsettled).to_string());
        match unsettled {
            Unsettled::Recovery { recoveries, .. } => format!(
                "`{name}`'s twelve words were used more than once, so nobody can say which devices are theirs. Ask them, then `flotilla people \
                 settle {name} --recovery <one of {}>`",
                recoveries.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
            ),
            Unsettled::GoneDevice { device, changes, .. } => format!(
                "a device of `{name}`'s that is gone, {device}, made {} changes here that homes may hold differently: `flotilla people settle {name}`",
                changes.len()
            ),
        }
    }
}

fn renamed(said: &str) -> Result<(String, String), String> {
    said.split_once('=').map(|(name, now)| (name.to_owned(), now.to_owned())).ok_or_else(|| "expected NAME=ROSTER NAME".to_owned())
}

fn me(machine: &Machine) -> Result<(Value, String), String> {
    let Some((person, device)) = machine.me()? else {
        let lines = "this machine is not one of your devices. If it was, `flotilla people sync` takes its records back from a fleet; `flotilla people begin` makes you a person with this machine as your first \
                     device; if you are one already, `flotilla people device offer <your id>` offers this machine to yourself";
        return Ok((json!({ "person": null }), lines.to_owned()));
    };
    let devices = machine.devices()?;
    let lines = format!("you are the person {person}\n{}", devices.iter().map(device_line).collect::<String>());
    let devices: Vec<_> = devices.iter().map(device_json).collect();
    Ok((json!({ "person": person, "device": device, "devices": devices }), lines))
}

fn device_line(device: &Device) -> String {
    let seen: Vec<_> = device.seen_as.iter().map(|key| key.fingerprint().to_string()).collect();
    format!("{}  connects as {}  {}\n", device.label, seen.join(", "), device.key)
}

fn device_json(device: &Device) -> Value {
    let instances: Vec<_> = device.seen_as.iter().map(|key| key.fingerprint().to_string()).collect();
    json!({ "label": device.label, "key": device.key, "instances": instances })
}

fn person_json(person: &FleetPerson) -> Value {
    let devices: Vec<_> = person.devices.values().map(device_json).collect();
    json!({ "id": person.id, "name": person.name, "name_shared": person.name_shared, "devices": devices })
}

fn shown_offer(offer: &Offered, next: &str) -> Result<(Value, String), String> {
    let text = offer.packet.text()?;
    let lines = format!("{next}:\n\n{text}\n\nThat machine must show this number too:\n\n  {}", offer.check);
    Ok((json!({ "offer": text, "check": offer.check }), lines))
}

/// Reads an offer and has a person compare its number, unless `--check` already says it.
fn approved(approval: Approval) -> Result<Offered, String> {
    let offer = offered(Packet::read(&approval.offer)?)?;
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    let said = match approval.check {
        Some(said) => said,
        None if io::stdin().is_terminal() => {
            print!(
                "This is {}.\nIt shows the number\n\n  {}\n\nIf the other machine shows the same, type its last four digits: ",
                offer.what, offer.check
            );
            io::stdout().flush().map_err(|error| error.to_string())?;
            let mut said = String::new();
            io::stdin().read_line(&mut said).map_err(|error| error.to_string())?;
            let last = &digits(&offer.check)[20..];
            if digits(&said) != last {
                return Err("that is not the number, so nothing was added".into());
            }
            return Ok(offer);
        }
        None => return Err(format!("this is {}: say the number the other machine shows with --check", offer.what)),
    };
    if digits(&said) != digits(&offer.check) {
        return Err(format!(
            "the other machine shows another number, so this is not its offer, and nothing was added: here it is {}",
            offer.check
        ));
    }
    Ok(offer)
}

fn labelled(label: Option<String>) -> Result<String, String> {
    label.or_else(host_name).ok_or_else(|| "say what to call this machine with --label".to_owned())
}

#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut buffer = [0_u8; 256];
    // SAFETY: the buffer is writable for its whole length.
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let name = buffer.split(|byte| *byte == 0).next().map(|name| String::from_utf8_lossy(name).into_owned())?;
    name.split('.').next().filter(|name| !name.is_empty()).map(str::to_owned)
}

#[cfg(not(unix))]
fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}
