//! This machine, as one of a person's devices. It has a key of its own, in a private file, that
//! signs what they change; its Tender instance's key, that others see it by; and a copy of what its
//! person's fleets hold. Where a flotillad runs here, that copy is flotillad's.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_client::{fleets::Fleets, DaemonEndpoint};
use flotilla_muster::{
    ask,
    muster::{
        begin_fleet, begin_person, Author, ChangeId, Choices, Device, DeviceAction, Fingerprint, FleetId, Have, Key, Membership, Offer,
        OfferedThing, PersonId, RecoveryCode, RosterAction, SecretKey, ShortName, Signature, Signed, Unsettled, Unsigned,
    },
    roster_label, Asker, Caller, Charter, Exchange, Exchanged, FleetPerson, FleetSays, NotKept, People,
};
use flotilla_protocol::{result_set::FLEET_HEADER, versions::Interface, versions::HEADER};
use rigging_process::EnvVars;
use rigging_stream::{local, Open};
use tender_client::TenderControl;
use tender_types::{
    api::{SignDevice, TrustedInstance},
    PublicKey,
};

pub use crate::offers::Packet;

/// The device key's file, in flotilla's state directory: 32 bytes in hex, readable by its account
/// alone.
pub const KEY_FILE: &str = "device.key";

/// Where this machine keeps things and reaches the rest.
pub struct Places {
    pub state_dir: PathBuf,
    /// The socket of this machine's own flotillad, if one runs.
    pub daemon_socket: PathBuf,
    /// This account's Tender.
    pub tender: Result<PathBuf, String>,
}

pub struct Machine {
    places: Places,
    people: People,
    /// This machine's own flotillad, which holds the records in this one's place.
    daemon: Option<Arc<dyn Open>>,
}

/// A fleet this machine reached, and what the home it reached says of it.
pub struct FleetLink {
    pub label: String,
    /// What the fleet calls itself.
    pub name: String,
    pub says: FleetSays,
    /// What the home had when it was asked.
    have: Have,
    home: Arc<dyn Open>,
}

/// A new person: what to show them, once.
pub struct Begun {
    pub person: PersonId,
    /// The 12 words that get them back in when every device is lost.
    pub words: String,
}

/// What an offer is, for whoever is asked to approve it.
pub struct Offered {
    pub packet: Packet,
    /// "The device `kiwi`", or "`ada`".
    pub what: String,
    /// What both machines show for it.
    pub check: String,
}

/// The lines that move a fleet's charter, and what is left out of it.
pub struct Move {
    pub roster: FleetId,
    pub names_before: BTreeMap<String, PersonId>,
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| format!("this machine gave no random bytes: {error}"))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let pairs = text.is_ascii() && text.len().is_multiple_of(2);
    pairs.then(|| (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok()).collect())?
}

fn nonce() -> Result<String, String> {
    random::<16>().map(|bytes| hex(&bytes))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn said(refusal: impl ToString) -> String {
    refusal.to_string()
}

fn kept(not_kept: Vec<NotKept>, by: &str) -> Result<(), String> {
    let whys: BTreeSet<_> = not_kept.into_iter().map(|refused| refused.why).collect();
    if whys.is_empty() {
        return Ok(());
    }
    Err(format!("{by} did not keep every change: {}", whys.into_iter().collect::<Vec<_>>().join("; ")))
}

/// This machine's copy, and flotillad's here, take any change that is good. One that waits for what
/// it follows is not lost: it comes again with that.
async fn asked(home: &dyn Open, fleet: Option<&str>, exchange: &Exchange) -> Result<Exchanged, String> {
    let stream = home.open().await.map_err(said)?;
    let versions = (HEADER, Interface::Hosts.range().to_string());
    let headers = [versions].into_iter().chain(fleet.map(|fleet| (FLEET_HEADER, fleet.to_owned())));
    ask(stream, headers, exchange).await.map_err(|unanswered| {
        if unanswered.is_older_build() {
            return "it runs a build of flotilla from before `flotilla people`: update it first".to_owned();
        }
        unanswered.to_string()
    })
}

impl Machine {
    /// This machine's records: its flotillad's where one runs, else its own file.
    pub async fn open(places: Places) -> Result<Self, String> {
        if local::connect(&places.daemon_socket).await.is_err() {
            let state_dir = places.state_dir.clone();
            fs::create_dir_all(&state_dir).map_err(|error| format!("{}: {error}", state_dir.display()))?;
            let people = People::open(&state_dir);
            people.read(|_| ())?;
            return Ok(Self { places, people, daemon: None });
        }
        let daemon: Arc<dyn Open> = Arc::new(local::LocalEndpoint(places.daemon_socket.clone()));
        let people = People::in_memory();
        let all = asked(&*daemon, None, &Exchange { everything: true, ..Exchange::default() }).await;
        let all = all.map_err(|error| format!("this machine's own flotillad did not say which people it holds: {error}"))?;
        kept(people.take(Asker::Account, all.changes)?, "this machine")?;
        Ok(Self { places, people, daemon: Some(daemon) })
    }

    pub fn people(&self) -> &People {
        &self.people
    }

    /// Keeps `changes` here for good.
    pub async fn keep(&self, changes: Vec<Signed>) -> Result<(), String> {
        if self.daemon.is_none() && local::connect(&self.places.daemon_socket).await.is_ok() {
            return Err("this machine's flotillad has started meanwhile and keeps the records now: run that again".into());
        }
        kept(self.people.take(Asker::Account, changes.clone())?, "this machine")?;
        if let Some(daemon) = &self.daemon {
            let have = self.people.have()?;
            let answer = asked(&**daemon, None, &Exchange { have, changes, everything: false }).await;
            kept(answer.map_err(|error| format!("this machine's own flotillad: {error}"))?.not_kept, "this machine's own flotillad")?;
        }
        Ok(())
    }

    // Fleets.

    /// Every fleet this machine can use that answers, and why each other one doesn't.
    pub async fn meet_all(&self, known: &Fleets, config_dir: &Path, env: &dyn EnvVars) -> (Vec<FleetLink>, Vec<String>) {
        let (mut links, mut silent) = (Vec::new(), Vec::new());
        for fleet in &known.fleets {
            let mut why = "none of its homes can be reached".to_owned();
            let mut link = None;
            for endpoint in known.endpoints(fleet, config_dir, env) {
                match self.reach(&fleet.label, &fleet.name, &endpoint).await {
                    Ok(reached) => {
                        link = Some(reached);
                        break;
                    }
                    Err(reason) => why = reason,
                }
            }
            match link {
                Some(link) => links.push(link),
                None => silent.push(format!("{}: {why}", fleet.label)),
            }
        }
        (links, silent)
    }

    async fn reach(&self, label: &str, name: &str, endpoint: &DaemonEndpoint) -> Result<FleetLink, String> {
        let home = endpoint.http().ok_or("a home over ssh has no way to exchange people")?;
        self.meet(label, name, home).await
    }

    /// Meets the fleet called `name` at `home`: takes what it holds, and says what it lacks.
    pub async fn meet(&self, label: &str, name: &str, home: Arc<dyn Open>) -> Result<FleetLink, String> {
        let answer = asked(&*home, Some(name), &Exchange::default()).await?;
        if !answer.changes.is_empty() {
            self.keep(answer.changes).await?;
        }
        Ok(FleetLink { label: label.to_owned(), name: name.to_owned(), says: answer.fleet, have: answer.have, home })
    }

    /// Gives the fleet what it lacks of its own people. Returns how many changes that was.
    pub async fn give(&self, link: &FleetLink) -> Result<usize, String> {
        let changes = self.people.owed_to(&link.says, &link.have)?;
        let count = changes.len();
        if count > 0 {
            let exchange = Exchange { have: link.have.clone(), changes, everything: false };
            kept(asked(&*link.home, Some(&link.name), &exchange).await?.not_kept, &format!("the fleet {}", link.label))?;
        }
        Ok(count)
    }

    /// The roster of the fleet `link`: the one its charter names, or before the move the one
    /// started at one of its homes.
    pub fn roster(&self, link: &FleetLink) -> Result<Option<FleetId>, String> {
        self.people.roster_of(&link.says)
    }

    /// Goes by `link`'s roster in what [`People`] answers next.
    pub fn look_at(&self, link: &FleetLink) -> Result<FleetId, String> {
        let roster = self.roster(link)?.ok_or_else(|| {
            format!("the fleet {} has no roster yet: `flotilla people start --name <your name>` starts it with you", link.label)
        })?;
        self.people.chartered(Charter {
            fleet: link.says.name.clone(),
            homes: link.says.home_instances.clone(),
            roster: Some(roster.clone()),
            names_before: link.says.names_before.clone(),
            listed: link.says.listed.clone(),
        });
        Ok(roster)
    }

    /// Has this machine's Tender trust the fleet's homes, so that it reaches each through the one it
    /// dials. A member already there is left as it is. Returns how many were new.
    pub async fn trust_homes(&self, link: &FleetLink) -> Result<usize, String> {
        let control = self.tender()?;
        let own = control.identity().await.map_err(said)?.fingerprint;
        let trusted: BTreeSet<_> = control.trusted().await.map_err(said)?.into_iter().map(|member| member.fingerprint).collect();
        let mut new = 0;
        for home in &link.says.homes {
            let key = PublicKey(home.key.clone());
            let Some(fingerprint) = key.fingerprint().filter(|fingerprint| *fingerprint != own && !trusted.contains(fingerprint)) else {
                continue;
            };
            let name = if home.name.is_empty() { fingerprint.0[..8].to_owned() } else { home.name.clone() };
            control.trust(&TrustedInstance { key, name, route: None }).await.map_err(said)?;
            new += 1;
        }
        Ok(new)
    }

    // This device.

    fn tender(&self) -> Result<TenderControl, String> {
        let runtime = self.places.tender.as_ref().map_err(|reason| format!("this account has no Tender: {reason}"))?;
        TenderControl::open(runtime)
    }

    async fn tender_key(&self) -> Result<Key, String> {
        let identity = self.tender()?.identity().await;
        let identity =
            identity.map_err(|error| format!("this account's Tender did not answer, and others see this device by its key: {error}"))?;
        format!("ed25519:{}", identity.key.0).parse().map_err(said)
    }

    /// Signs `draft` with `key`, and with Tender's key where the draft needs that too.
    async fn sign(&self, draft: Unsigned, key: &SecretKey) -> Result<Signed, String> {
        let mut signatures: Vec<Signature> = vec![draft.signature(key)];
        if draft.signers().iter().any(|signer| *signer != key.key()) {
            let request = SignDevice { payload_type: draft.payload_type().to_owned(), payload: hex(draft.payload()) };
            let signed =
                self.tender()?.sign_device(&request).await.map_err(|error| format!("this account's Tender did not sign: {error}"))?;
            let sig = unhex(&signed.signature).ok_or("Tender's signature is not hex")?;
            let key = format!("ed25519:{}", signed.key.0).parse().map_err(said)?;
            signatures.push(Signature { key, sig: flotilla_cbor::Bytes(sig) });
        }
        draft.with(signatures).map_err(said)
    }

    fn key_file(&self) -> PathBuf {
        self.places.state_dir.join(KEY_FILE)
    }

    /// This device's key, if it has one.
    fn key(&self) -> Result<Option<SecretKey>, String> {
        let path = self.key_file();
        let mut text = String::new();
        match fs::File::open(&path) {
            Ok(mut file) => file.read_to_string(&mut text).map_err(|error| format!("{}: {error}", path.display()))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let seed = unhex(text.trim()).and_then(|bytes| <[u8; 32]>::try_from(bytes).ok());
        seed.map(|seed| Some(SecretKey::from_seed(seed))).ok_or_else(|| format!("{} does not hold a device key", path.display()))
    }

    /// Makes this device's key, or takes the one an offer nobody has approved yet was made with.
    fn new_key(&self) -> Result<SecretKey, String> {
        if let Some(key) = self.key()? {
            return Ok(key);
        }
        let seed = random::<32>()?;
        let path = self.key_file();
        fs::create_dir_all(&self.places.state_dir).map_err(|error| format!("{}: {error}", self.places.state_dir.display()))?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // Written beside it and then named, so no run finds half a key.
        let unnamed = path.with_extension("new");
        let written = options.open(&unnamed).and_then(|mut file| {
            file.write_all(hex(&seed).as_bytes())?;
            file.sync_all()?;
            fs::rename(&unnamed, &path)
        });
        written.map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(SecretKey::from_seed(seed))
    }

    /// Whose device this machine is, and its key; none before it is one.
    pub fn me(&self) -> Result<Option<(PersonId, Key)>, String> {
        let Some(key) = self.key()?.map(|key| key.key()) else { return Ok(None) };
        self.people.read(|records| {
            let mine = |person: &&PersonId| records.devices(person).is_some_and(|devices| devices.contains_key(&key));
            records.known().find(mine).cloned().map(|person| (person, key.clone()))
        })
    }

    /// This device, which can sign.
    fn signer(&self) -> Result<(Author, SecretKey), String> {
        let none = "this machine is not one of your devices: become a person with `flotilla people begin`, or offer this machine to yourself \
                    with `flotilla people device offer <your id>` and approve it on a device you have. A server added with `--server` approves \
                    nothing";
        let (person, device) = self.me()?.ok_or(none)?;
        Ok((Author { person, device }, self.key()?.ok_or(none)?))
    }

    // Being a person.

    /// Makes a new person, whose first device is this machine. Where this account's Tender is already
    /// known as somebody's, that is refused unless it is `anew`.
    pub async fn begin(&self, label: &str, anew: bool) -> Result<Begun, String> {
        if let Some((person, _)) = self.me()? {
            return Err(format!("this machine is already a device of the person {person}"));
        }
        let tender = self.tender_key().await?;
        let whose = self.people.read(|records| {
            let theirs = |person: &&PersonId| {
                records.devices(person).is_some_and(|devices| devices.values().any(|device| device.seen_as.contains(&tender)))
            };
            records.known().find(theirs).cloned()
        })?;
        if let Some(person) = whose.filter(|_| !anew) {
            return Err(format!(
                "this machine connects as a device of the person {person}, whose device key is not here. If that is you and you have \
                 another device, remove this one there and offer it again with `flotilla people device offer {person}`. If you have none, \
                 `flotilla people begin --anew` makes you a new person, whom someone in each fleet adds after removing the old one"
            ));
        }
        let key = self.new_key()?;
        let code = RecoveryCode::from_entropy(random()?);
        let device = Device { label: label.to_owned(), key: key.key(), seen_as: vec![tender] };
        let begin = self.sign(begin_person(device, &code.secret().key(), &now()).map_err(said)?, &key).await?;
        let person = PersonId(begin.id());
        let words = code.words().to_string();
        // It may have been kept all the same, and the words are nowhere else.
        let unsure =
            |error| format!("{error}\nIf `flotilla people me` says you are the person {person} after all, your twelve words are: {words}");
        self.keep(vec![begin]).await.map_err(unsure)?;
        Ok(Begun { person, words })
    }

    /// The person's devices, as this machine has them.
    pub fn devices(&self) -> Result<Vec<Device>, String> {
        let (person, _) = self.me()?.ok_or("this machine is not one of your devices")?;
        self.people.read(|records| records.devices(&person).into_iter().flat_map(|devices| devices.values().cloned()).collect())
    }

    /// Offers this machine to `person` as a device of theirs. A `server` is offered with a key that
    /// is gone once it has signed that: what is done there counts as theirs, and it can sign nothing.
    pub async fn offer_device(&self, person: &str, label: &str, server: bool) -> Result<Offered, String> {
        let to: ChangeId =
            person.parse().map_err(|_| format!("`{person}` is not a person's id: `flotilla people me` shows it on a device you have"))?;
        if let Some((person, _)) = self.me()? {
            return Err(format!("this machine is already a device of the person {person}"));
        }
        let tender = self.tender_key().await?;
        let key = if server { SecretKey::from_seed(random()?) } else { self.new_key()? };
        let device = Device { label: label.to_owned(), key: key.key(), seen_as: vec![tender] };
        let draft = Offer { to, nonce: nonce()?, offer: device }.draft().map_err(said)?;
        offered(Packet { offer: self.sign(draft, &key).await?, with: Vec::new() })
    }

    /// Approves a device's offer, from a device the person has.
    pub async fn add_device(&self, offered: Offered) -> Result<(), String> {
        let (author, key) = self.signer()?;
        let (to, thing) = OfferedThing::read(&offered.packet.offer).map_err(said)?;
        if !matches!(thing, OfferedThing::Device(_)) {
            return Err("that offer is of a person, not a device: `flotilla people add` takes it".into());
        }
        if to != author.person.0 {
            return Err(format!("that device was offered to another person, {to}; you are {}", author.person));
        }
        self.device_change(&author, &key, DeviceAction::AddDevice { offer: offered.packet.offer }).await
    }

    async fn device_change(&self, author: &Author, key: &SecretKey, action: DeviceAction) -> Result<(), String> {
        let draft = self.people.read(|records| records.draft_device_change(&author.person, &author.device, action, &now()))?;
        let change = self.sign(draft.map_err(said)?, key).await?;
        self.keep(vec![change]).await
    }

    /// Removes the device called `label`, or with that key, from the person's own.
    pub async fn remove_device(&self, label: &str) -> Result<(), String> {
        let (author, key) = self.signer()?;
        let mut named = self.devices()?.into_iter().filter(|device| device.label == label || device.key.to_string() == label);
        let device = match (named.next(), named.next()) {
            (Some(device), None) => device,
            (None, _) => return Err(format!("none of your devices is called `{label}`")),
            _ => return Err(format!("several of your devices are called `{label}`: say which by its key (`flotilla people device list`)")),
        };
        if device.key == author.device {
            return Err("this machine can't remove itself: do it on another of your devices".into());
        }
        self.device_change(&author, &key, DeviceAction::RemoveDevice { device: device.key }).await
    }

    // A fleet's people.

    /// Starts the fleet's roster at the home met, with this person called `name` in it. It is kept
    /// here only once that home has it, so one that was never told of leaves nothing behind.
    pub async fn start(&self, link: &FleetLink, name: &str) -> Result<FleetId, String> {
        if let Some(roster) = self.roster(link)? {
            return Err(format!("the fleet {} has a roster already, {roster}: offer to join it with `flotilla people offer`", link.label));
        }
        let (author, key) = self.signer()?;
        let home = link.says.home_instances.first().ok_or_else(|| format!("the fleet {}'s charter lists no home", link.label))?;
        let label = roster_label(link.says.name.as_deref().unwrap_or(&link.name), home);
        let mut changes = self.device_list(&author.person)?;
        let first = Membership { person: author.person, name: short(name)? };
        let begin = begin_fleet(&label, &nonce()?, first, &author.device, &now()).map_err(said)?;
        let begin = self.sign(begin, &key).await?;
        let fleet = FleetId(begin.id());
        changes.push(begin.clone());
        let exchange = Exchange { have: link.have.clone(), changes, everything: false };
        kept(asked(&*link.home, Some(&link.name), &exchange).await?.not_kept, &format!("the fleet {}", link.label))?;
        self.keep(vec![begin]).await?;
        Ok(fleet)
    }

    /// Every change to `person`'s own list.
    fn device_list(&self, person: &PersonId) -> Result<Vec<Signed>, String> {
        let none = Have { device_lists: [(person.clone(), BTreeSet::new())].into(), ..Have::default() };
        self.people.read(|records| records.lacking(&none))
    }

    /// Offers this person to the roster `fleet` as `name`.
    pub async fn offer_person(&self, fleet: &str, name: &str) -> Result<Offered, String> {
        let to =
            fleet.parse().map_err(|_| format!("`{fleet}` is not a roster's id: whoever is in the fleet sees it with `flotilla people`"))?;
        let (author, key) = self.signer()?;
        let membership = Membership { person: author.person.clone(), name: short(name)? };
        let draft = Offer { to, nonce: nonce()?, offer: membership }.draft(&author.device).map_err(said)?;
        let with = self.device_list(&author.person)?;
        offered(Packet { offer: self.sign(draft, &key).await?, with })
    }

    /// Adds the person who offered themselves to the fleet's roster.
    pub async fn add(&self, link: &FleetLink, offered: Offered) -> Result<(), String> {
        let roster = self.look_at(link)?;
        let (to, thing) = OfferedThing::read(&offered.packet.offer).map_err(said)?;
        if !matches!(thing, OfferedThing::Membership(..)) {
            return Err("that offer is of a device, not a person: `flotilla people device add` takes it".into());
        }
        if to != roster.0 {
            return Err(format!("that offer is to another fleet's roster, {to}; the fleet {}'s is {roster}", link.label));
        }
        self.keep(offered.packet.with).await?;
        self.roster_change(&roster, RosterAction::AddPerson { offer: offered.packet.offer }).await
    }

    /// Removes the person called `name`, from every home that hears of it.
    pub async fn remove(&self, link: &FleetLink, name: &str) -> Result<(), String> {
        let roster = self.look_at(link)?;
        let person = self.named(name)?;
        self.roster_change(&roster, RosterAction::RemovePerson { person }).await
    }

    pub async fn rename(&self, link: &FleetLink, name: &str, new: &str) -> Result<(), String> {
        let roster = self.look_at(link)?;
        let person = self.named(name)?;
        self.roster_change(&roster, RosterAction::RenamePerson { person, name: short(new)? }).await
    }

    fn named(&self, name: &str) -> Result<PersonId, String> {
        Ok(PersonId(self.people.typed(name)?.parse().map_err(said)?))
    }

    async fn roster_change(&self, roster: &FleetId, action: RosterAction) -> Result<(), String> {
        let (author, key) = self.signer()?;
        let draft = self.people.read(|records| records.draft_roster_change(roster, &author, action, &now()))?;
        let change = self.sign(draft.map_err(said)?, &key).await?;
        self.keep(vec![change]).await
    }

    /// Settles what is unsettled about `name`, or about this person, as this machine has it: which
    /// changes a device that is gone made before it went. What counts now goes on counting.
    pub async fn settle(&self, link: &FleetLink, name: Option<&str>, recovery: Option<ChangeId>) -> Result<usize, String> {
        let roster = self.look_at(link)?;
        let (author, key) = self.signer()?;
        let person = name.map_or_else(|| Ok(author.person.clone()), |name| self.named(name))?;
        let mut settled = 0;
        // Each settles as many devices as it has room for.
        while self.unsettled(&roster)?.iter().any(|unsettled| whose(unsettled) == &person) && settled < 32 {
            let choices = Choices { recovery: recovery.clone(), ..Choices::default() };
            let draft = self.people.read(|records| records.draft_settlement(&roster, &author, &person, &choices, &now()))?;
            let change = self.sign(draft.map_err(said)?, &key).await?;
            self.keep(vec![change]).await?;
            settled += 1;
        }
        Ok(settled)
    }

    /// What someone in the fleet should settle.
    pub fn unsettled(&self, roster: &FleetId) -> Result<Vec<Unsettled>, String> {
        self.people.read(|records| records.unsettled(roster).cloned().collect())
    }

    /// Whether this person is in the fleet.
    pub fn is_in(&self, roster: &FleetId) -> Result<bool, String> {
        let Some((person, _)) = self.me()? else { return Ok(false) };
        self.people.read(|records| records.member(roster, &person).is_some())
    }

    // Moving a fleet.

    /// What replaces `people` in the fleet's charter. It is refused while anyone the charter lets in
    /// would be left out, unless `leave_out` names them or their instance. `called` says what the
    /// roster calls someone whose name in the charter it can't have, such as one with a capital.
    pub fn charter(&self, link: &FleetLink, leave_out: &[String], called: &BTreeMap<String, String>) -> Result<Move, String> {
        if link.says.roster.is_some() {
            return Err(format!("the fleet {}'s charter names its roster already", link.label));
        }
        let roster = self.look_at(link)?;
        let people = self.people.people();
        let mut names_before = BTreeMap::new();
        let mut missing = Vec::new();
        for (name, instances) in &link.says.listed {
            let left_out = |what: &str| leave_out.iter().any(|out| out == what);
            let name_now = called.get(name).unwrap_or(name);
            let mut have_it = people.iter().filter(|person| person.name.as_str() == name_now);
            let person = match (have_it.next(), have_it.next()) {
                (Some(person), None) => Some(person),
                (Some(_), Some(_)) => {
                    missing.push(format!("two people in the roster are called `{name_now}`: `flotilla people rename` one"));
                    continue;
                }
                _ => None,
            };
            if let Some(person) = person {
                names_before.insert(name.clone(), person.id.clone());
            }
            if left_out(name) {
                continue;
            }
            let Some(person) = person else {
                let other = if short(name_now).is_err() {
                    format!(", which is no name a roster can give: say what it calls them with `--called {name}=<name>`")
                } else {
                    String::new()
                };
                missing.push(format!("nobody in the roster is called `{name_now}`{other}"));
                continue;
            };
            for instance in instances.iter().filter(|instance| !left_out(instance)) {
                match self.people.caller(instance)? {
                    Caller::Person(whose) if whose == person.id => {}
                    Caller::Person(whose) => {
                        missing.push(format!(
                            "instance {instance} is `{name}`'s in the charter and {}'s in the roster",
                            self.people.shown(&whose.to_string())
                        ));
                    }
                    Caller::NotKnown => missing.push(format!("instance {instance} is none of `{name}`'s devices")),
                    Caller::Contested => missing.push(format!("instance {instance} is listed by two people")),
                }
            }
        }
        for name in called.keys().filter(|name| !link.says.listed.contains_key(*name)) {
            missing.push(format!("--called {name}: the charter lists no such person"));
        }
        for name in leave_out {
            let known = link.says.listed.iter().any(|(listed, instances)| listed == name || instances.contains(name));
            if !known {
                missing.push(format!("--leave-out {name}: the charter lists no such person or instance"));
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "the charter lets in some the roster does not. Add them, or leave each out with `--leave-out <name or instance>`:\n  {}",
                missing.join("\n  ")
            ));
        }
        Ok(Move { roster, names_before })
    }

    /// Everyone in the fleet `link`.
    pub fn listed(&self, link: &FleetLink) -> Result<Vec<FleetPerson>, String> {
        self.look_at(link)?;
        Ok(self.people.people())
    }
}

impl Move {
    /// The lines for the charter's FleetDesignation, in place of `people`.
    pub fn lines(&self) -> String {
        let mut lines = format!("  roster: {}\n", self.roster);
        if !self.names_before.is_empty() {
            lines.push_str("  names_before:\n");
            for (name, id) in &self.names_before {
                // Quoted, so a name such as `no` or `7` stays a name.
                lines.push_str(&format!("    \"{name}\": {id}\n"));
            }
        }
        lines
    }
}

/// Whom something unsettled is about.
pub fn whose(unsettled: &Unsettled) -> &PersonId {
    match unsettled {
        Unsettled::Recovery { person, .. } | Unsettled::GoneDevice { person, .. } => person,
    }
}

fn short(name: &str) -> Result<ShortName, String> {
    name.parse().map_err(|error| format!("`{name}`: {error}"))
}

/// Reads what `packet` offers, for someone to compare and approve.
pub fn offered(packet: Packet) -> Result<Offered, String> {
    let (_, thing) = OfferedThing::read(&packet.offer).map_err(said)?;
    let what = match thing {
        OfferedThing::Device(device) => {
            let seen: Vec<_> = device.seen_as.iter().map(|key| Fingerprint::to_string(&key.fingerprint())).collect();
            format!("the device `{}`, which connects as {}", device.label, seen.join(", "))
        }
        OfferedThing::Membership(membership, _) => format!("`{}`, the person {}", membership.name, membership.person),
        OfferedThing::Worker(worker) => return Err(format!("`{}` is an agent or a service, which this can't add", worker.label)),
    };
    let check = packet.check_number();
    Ok(Offered { packet, what, check })
}
