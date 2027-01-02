use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use tender_protocol::{Challenge, Key};
use tender_types::{Fingerprint, hub::Members};

use crate::{
    joins::{Act, Joins, Why},
    log::{Event, Role},
    message::{LIMIT, NotUnderstood, cost},
    settings::Vouched,
    talk::{Answer, Ask, Entry, HEARD, List, MAX_KEYS, MAX_WATCHED, Refused, Row, STILL_THERE, Tell, challenge, read},
};

/// The most watches and streams one key may have open. A home's own connection,
/// and the ones it takes streams with, aren't counted.
pub const MAX_EACH: usize = 64;
/// The most a whole place may have of those.
const MAX_ALL: usize = 1024;
/// The most callers that haven't yet proven a key and said what they want. One
/// more closes the one that has been at it longest.
pub const MAX_GREETING: usize = 64;
/// The most a caller may send before it has.
const MAX_HELLO: usize = 16 * 1024;

/// One fleet's place on the hub. `C` is the program's own name for a connection,
/// larger for each new one, which it never uses for another.
///
/// The program does each [`Act`] a call gives, in order, before the next call.
pub struct Place<C> {
    key: Key,
    store: String,
    list: List,
    connections: BTreeMap<C, Doing>,
    joins: Joins<C>,
    next_ticket: u64,
}

/// What a connection is at.
enum Doing {
    /// Its greeting is awaited, to be answered with this random number.
    Greeting([u8; 32]),
    Proving(Challenge),
    Asking(Fingerprint),
    Home {
        by: Fingerprint,
        /// The cost of each message it hasn't said it read.
        unheard: VecDeque<usize>,
    },
    Watch {
        by: Fingerprint,
        /// Each with whether it was last said to be connected.
        machines: BTreeMap<Fingerprint, bool>,
        unheard: bool,
    },
    Reaching(Pair, u64),
    /// Whether it is the end that asked.
    Joined(Pair, bool),
}

/// Who asked for a stream, and the home it is to.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Pair {
    from: Fingerprint,
    to: Fingerprint,
}

impl Pair {
    fn closed<C>(&self, why: Why) -> Act<C> {
        Act::Log(Event::Closed { from: (&self.from).into(), to: (&self.to).into(), why })
    }
}

/// What to keep of a connection for [`Place::resume`], by a program that loses
/// its memory while its connections last.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Standing<C> {
    Home { by: Fingerprint },
    Watch { by: Fingerprint, machines: BTreeMap<Fingerprint, bool>, unheard: bool },
    Reaching { pair: Pair, ticket: u64 },
    Joined { pair: Pair, asked: bool, other: C, ended: bool },
}

impl Doing {
    /// The key it is counted to.
    fn counted(&self) -> Option<&Fingerprint> {
        match self {
            Self::Watch { by, .. } => Some(by),
            Self::Reaching(pair, _) | Self::Joined(pair, true) => Some(&pair.from),
            _ => None,
        }
    }

    fn by(&self) -> Option<&Fingerprint> {
        match self {
            Self::Greeting(_) | Self::Proving(_) => None,
            Self::Asking(by) | Self::Home { by, .. } | Self::Watch { by, .. } => Some(by),
            Self::Reaching(pair, _) | Self::Joined(pair, true) => Some(&pair.from),
            Self::Joined(pair, false) => Some(&pair.to),
        }
    }

    fn greeting(&self) -> bool {
        matches!(self, Self::Greeting(_) | Self::Proving(_) | Self::Asking(_))
    }
}

impl<C: Copy + Ord> Place<C> {
    /// The place that `vouched` names, with the rows its store has. `store` is a
    /// random name that the store was given when it was made.
    pub fn new(vouched: Vouched, store: String, rows: impl IntoIterator<Item = Row>) -> Self {
        let mut list: List = rows.into_iter().map(|Row { key, home, out }| (key, Entry { home, out })).collect();
        list.entry(vouched.first_home).or_insert(Entry { home: true, out: false });
        Self { key: vouched.key, store, list, connections: BTreeMap::new(), joins: Joins::default(), next_ticket: 0 }
    }

    /// Goes on with connections that outlived this program's memory. One with no
    /// [`Standing`] can't go on, and is for the program to close.
    pub fn resume(&mut self, connections: impl IntoIterator<Item = (C, Standing<C>)>) {
        for (connection, standing) in connections {
            let doing = match standing {
                Standing::Home { by } => Doing::Home { by, unheard: VecDeque::new() },
                Standing::Watch { by, machines, unheard } => Doing::Watch { by, machines, unheard },
                Standing::Reaching { pair, ticket } => {
                    self.next_ticket = self.next_ticket.max(ticket + 1);
                    Doing::Reaching(pair, ticket)
                }
                Standing::Joined { pair, asked, other, ended } => {
                    self.joins.resume(connection, other, ended);
                    Doing::Joined(pair, asked)
                }
            };
            self.connections.insert(connection, doing);
        }
    }

    pub fn standing(&self, connection: C) -> Option<Standing<C>> {
        Some(match self.connections.get(&connection)? {
            Doing::Greeting(_) | Doing::Proving(_) | Doing::Asking(_) => return None,
            Doing::Home { by, .. } => Standing::Home { by: by.clone() },
            Doing::Watch { by, machines, unheard } => {
                Standing::Watch { by: by.clone(), machines: machines.clone(), unheard: *unheard }
            }
            Doing::Reaching(pair, ticket) => Standing::Reaching { pair: pair.clone(), ticket: *ticket },
            Doing::Joined(pair, asked) => {
                let (other, ended) = self.joins.standing(connection)?;
                Standing::Joined { pair: pair.clone(), asked: *asked, other, ended }
            }
        })
    }

    pub fn is_empty(&self) -> bool {
        self.connections.is_empty()
    }

    /// Someone connected. `random` is from a source fit for keys, and never used again.
    pub fn arrive(&mut self, connection: C, random: [u8; 32]) -> Vec<Act<C>> {
        let mut greeting = self.connections.iter().filter(|(_, doing)| doing.greeting()).map(|(connection, _)| *connection);
        let (longest, count) = (greeting.next(), greeting.count() + 1);
        self.connections.insert(connection, Doing::Greeting(random));
        match longest.filter(|_| count >= MAX_GREETING) {
            Some(longest) => self.close(longest, Why::Crowded),
            None => Vec::new(),
        }
    }

    pub fn message(&mut self, from: C, message: &[u8]) -> Vec<Act<C>> {
        // One just closed, whose last words were on their way.
        let Some(doing) = self.connections.get_mut(&from) else { return Vec::new() };
        if message == STILL_THERE && !doing.greeting() {
            return vec![Act::Say(from, STILL_THERE.to_vec())];
        }
        if let Doing::Joined(pair, _) = doing {
            let pair = pair.clone();
            return self.pass(from, pair, message);
        }
        self.control(from, message).unwrap_or_else(|NotUnderstood| self.close(from, Why::NotUnderstood))
    }

    /// The connection is gone. One closed by [`Act::Close`] needs no telling.
    pub fn left(&mut self, connection: C) -> Vec<Act<C>> {
        // The one that left is closed already.
        self.close(connection, Why::Left).into_iter().filter(|act| !matches!(act, Act::Close(which, _) if *which == connection)).collect()
    }

    fn pass(&mut self, from: C, pair: Pair, message: &[u8]) -> Vec<Act<C>> {
        let before = self.joins.standing(from);
        let mut acts = self.joins.message(from, message);
        let mut closed = None;
        for act in &acts {
            if let Act::Close(which, why) = act {
                self.connections.remove(which);
                closed = Some(*why);
            }
        }
        match closed {
            Some(why) => acts.push(pair.closed(why)),
            None if self.joins.standing(from) != before => acts.push(Act::Keep(from)),
            None => {}
        }
        acts
    }

    fn control(&mut self, from: C, message: &[u8]) -> Result<Vec<Act<C>>, NotUnderstood> {
        let Some(doing) = self.connections.get_mut(&from) else { return Ok(Vec::new()) };
        if doing.greeting() && message.len() > MAX_HELLO {
            return Err(NotUnderstood);
        }
        match doing {
            Doing::Greeting(random) => {
                let (answer, challenge) = challenge(&self.key, *random, message)?;
                *doing = Doing::Proving(challenge);
                Ok(vec![Act::Say(from, answer)])
            }
            Doing::Proving(_) => {
                let Some(Doing::Proving(challenge)) = self.connections.insert(from, Doing::Greeting([0; 32])) else { return Err(NotUnderstood) };
                let by = challenge.verify(message).map_err(|_| NotUnderstood)?;
                self.connections.insert(from, Doing::Asking(by));
                Ok(Vec::new())
            }
            Doing::Asking(by) => {
                let by = by.clone();
                self.asked(from, by, read(message)?)
            }
            Doing::Home { unheard, .. } if message == HEARD => {
                unheard.pop_front();
                Ok(Vec::new())
            }
            Doing::Home { by, .. } => {
                let by = by.clone();
                Ok(self.told(from, &by, read(message)?))
            }
            Doing::Watch { unheard, .. } if message == HEARD && *unheard => {
                *unheard = false;
                let acts = self.refresh(from);
                Ok(if acts.is_empty() { vec![Act::Keep(from)] } else { acts })
            }
            Doing::Watch { .. } | Doing::Reaching(..) | Doing::Joined(..) => Err(NotUnderstood),
        }
    }

    fn asked(&mut self, from: C, by: Fingerprint, ask: Ask) -> Result<Vec<Act<C>>, NotUnderstood> {
        let Some(Entry { home, out: false }) = self.list.get(&by).copied() else { return Ok(self.refuse(from, Refused::NotApproved)) };
        match ask {
            Ask::Home if home => Ok(self.home(from, by)),
            Ask::Home => Ok(self.refuse(from, Refused::NotApproved)),
            Ask::Take(ticket) => Ok(self.take(from, by, ticket)),
            Ask::Watch(machines) if machines.len() > MAX_WATCHED => Err(NotUnderstood),
            Ask::Watch(_) | Ask::Reach(_) if self.too_many(&by) => Ok(self.refuse(from, Refused::TooMany)),
            Ask::Watch(machines) => {
                let role = if home { Role::Home } else { Role::Device };
                let log = Act::Log(Event::Connected { key: (&by).into(), role });
                let machines = machines.into_iter().map(|machine| (machine, false)).collect();
                self.connections.insert(from, Doing::Watch { by, machines, unheard: false });
                // The first list is told whatever it is.
                Ok([self.tell_watch(from), vec![log]].concat())
            }
            Ask::Reach(to) => {
                let Some(home) = self.connected(&to) else { return Ok(self.refuse(from, Refused::NotConnected)) };
                let ticket = self.next_ticket;
                self.next_ticket += 1;
                self.connections.insert(from, Doing::Reaching(Pair { from: by, to }, ticket));
                Ok([vec![Act::Keep(from)], self.say_home(home, &Answer::Wanted { ticket })].concat())
            }
        }
    }

    fn home(&mut self, from: C, by: Fingerprint) -> Vec<Act<C>> {
        let mut acts = Vec::new();
        // Before the old one goes, so that nobody hears that the home went.
        let old = self.connected(&by);
        self.connections.insert(from, Doing::Home { by: by.clone(), unheard: VecDeque::new() });
        if let Some(old) = old {
            self.connections.remove(&old);
            acts.push(Act::Close(old, Why::Replaced));
        }
        acts.extend([Act::Keep(from), Act::Log(Event::Connected { key: (&by).into(), role: Role::Home })]);
        acts.extend(self.say_home(from, &Answer::Welcome { store: self.store.clone() }));
        acts.extend(self.say_home(from, &self.out()));
        // The old one may not have heard of these.
        let wanted: Vec<u64> = self
            .connections
            .values()
            .filter_map(|doing| match doing {
                Doing::Reaching(pair, ticket) if pair.to == by => Some(*ticket),
                _ => None,
            })
            .collect();
        acts.extend(wanted.into_iter().flat_map(|ticket| self.say_home(from, &Answer::Wanted { ticket })));
        acts.extend(self.refresh_all());
        acts
    }

    fn take(&mut self, from: C, by: Fingerprint, ticket: u64) -> Vec<Act<C>> {
        let asker = self.connections.iter().find_map(|(connection, doing)| match doing {
            Doing::Reaching(pair, wanted) if *wanted == ticket && pair.to == by => Some((*connection, pair.clone())),
            _ => None,
        });
        let Some((asker, pair)) = asker else { return self.refuse(from, Refused::NotConnected) };
        self.connections.insert(asker, Doing::Joined(pair.clone(), true));
        self.connections.insert(from, Doing::Joined(pair.clone(), false));
        let joined = self.joins.join(asker, from);
        let log = Act::Log(Event::Joined { from: (&pair.from).into(), to: (&pair.to).into() });
        [vec![Act::Keep(asker), Act::Keep(from)], joined, vec![log]].concat()
    }

    fn told(&mut self, from: C, by: &Fingerprint, tell: Tell) -> Vec<Act<C>> {
        let out_before = self.out();
        let (mut rows, mut acts, mut closing) = (BTreeSet::new(), Vec::new(), BTreeSet::new());
        match tell {
            Tell::Changes { into: Members { homes, devices }, out } => {
                for (key, home) in homes.into_iter().map(|key| (key, true)).chain(devices.into_iter().map(|key| (key, false))) {
                    let full = self.list.len() >= MAX_KEYS;
                    match self.list.get_mut(&key) {
                        Some(entry) if entry.out => continue,
                        Some(entry) => {
                            if entry.home && !home {
                                closing.insert(key.clone());
                            }
                            entry.home = home;
                        }
                        None if full => continue,
                        None => {
                            self.list.insert(key.clone(), Entry { home, out: false });
                        }
                    }
                    rows.insert(key);
                }
                for key in out.keys() {
                    let full = self.list.len() >= MAX_KEYS;
                    match self.list.get_mut(key) {
                        Some(entry) if entry.out => {}
                        Some(entry) => {
                            entry.out = true;
                            closing.insert(key.clone());
                            acts.push(Act::Log(Event::TakenOut { key: key.into(), by: by.into(), closed: self.open(key) }));
                        }
                        // Nobody has said that it is in, so it is refused as it is.
                        None if full => continue,
                        // Someone may yet say so, from a list older than this.
                        None => {
                            self.list.insert(key.clone(), Entry { home: out.homes.contains(key), out: true });
                        }
                    }
                    rows.insert(key.clone());
                }
            }
            Tell::LetBack(keys) => {
                for key in keys {
                    let Some(entry) = self.list.get_mut(&key).filter(|entry| entry.out) else { continue };
                    entry.out = false;
                    acts.push(Act::Log(Event::LetBack { key: (&key).into(), by: by.into() }));
                    rows.insert(key);
                }
            }
        }
        if !rows.is_empty() {
            let row = |key: Fingerprint| {
                let Entry { home, out } = self.list[&key];
                Row { key, home, out }
            };
            acts.insert(0, Act::Store(rows.into_iter().map(row).collect()));
        }
        for key in closing {
            acts.extend(self.take_out(&key));
        }
        let out = self.out();
        if out != out_before {
            for home in self.homes() {
                acts.extend(self.say_home(home, &out));
            }
        }
        acts.extend(self.say_home(from, &Answer::Told));
        acts
    }

    /// Closes all that `key` has open.
    fn take_out(&mut self, key: &Fingerprint) -> Vec<Act<C>> {
        let mine: Vec<C> = self.connections.iter().filter(|(_, doing)| doing.by() == Some(key)).map(|(connection, _)| *connection).collect();
        let mut acts = Vec::new();
        for connection in mine {
            acts.extend(match self.connections.get(&connection) {
                // Nothing more of what it carried is for this key.
                Some(Doing::Joined(..)) => self.close(connection, Why::TakenOut),
                Some(_) => self.refuse(connection, Refused::NotApproved),
                None => Vec::new(),
            });
        }
        acts
    }

    fn refuse(&mut self, connection: C, refused: Refused) -> Vec<Act<C>> {
        let Some(by) = self.connections.get(&connection).and_then(Doing::by).cloned() else { return Vec::new() };
        let mut acts = vec![
            Act::Say(connection, Answer::Refused(refused).write()),
            Act::Log(Event::Refused { key: (&by).into(), why: refused }),
        ];
        acts.extend(self.close(connection, Why::Refused));
        acts
    }

    /// Forgets and closes it, with what can't go on without it.
    fn close(&mut self, connection: C, why: Why) -> Vec<Act<C>> {
        let Some(doing) = self.connections.remove(&connection) else { return Vec::new() };
        let mut acts = vec![Act::Close(connection, why)];
        match doing {
            Doing::Home { by, .. } => {
                let waiting: Vec<C> = self
                    .connections
                    .iter()
                    .filter(|(_, doing)| matches!(doing, Doing::Reaching(pair, _) if pair.to == by))
                    .map(|(connection, _)| *connection)
                    .collect();
                for connection in waiting {
                    acts.extend(self.refuse(connection, Refused::NotConnected));
                }
                acts.extend(self.refresh_all());
            }
            Doing::Joined(pair, _) => {
                if let Some(other) = self.joins.forget(connection) {
                    self.connections.remove(&other);
                    acts.push(Act::Close(other, why));
                }
                acts.push(pair.closed(why));
            }
            _ => {}
        }
        acts
    }

    fn too_many(&self, by: &Fingerprint) -> bool {
        let counted = || self.connections.values().filter_map(Doing::counted);
        counted().filter(|key| *key == by).count() >= MAX_EACH || counted().count() >= MAX_ALL
    }

    /// How many connections `key` has open.
    fn open(&self, key: &Fingerprint) -> usize {
        self.connections.values().filter(|doing| doing.by() == Some(key)).count()
    }

    /// A home's own connection.
    fn connected(&self, home: &Fingerprint) -> Option<C> {
        self.connections.iter().find(|(_, doing)| matches!(doing, Doing::Home { by, .. } if by == home)).map(|(connection, _)| *connection)
    }

    fn homes(&self) -> Vec<C> {
        self.connections.iter().filter(|(_, doing)| matches!(doing, Doing::Home { .. })).map(|(connection, _)| *connection).collect()
    }

    fn out(&self) -> Answer {
        Answer::Out(self.list.iter().filter(|(_, entry)| entry.out).map(|(key, _)| key.clone()).collect())
    }

    /// Says it to a home on its own connection, or closes one that doesn't read.
    fn say_home(&mut self, to: C, answer: &Answer) -> Vec<Act<C>> {
        let Some(Doing::Home { unheard, .. }) = self.connections.get_mut(&to) else { return Vec::new() };
        let message = answer.write();
        unheard.push_back(cost(&message));
        if unheard.iter().sum::<usize>() > LIMIT {
            return self.close(to, Why::SlowReader);
        }
        vec![Act::Say(to, message)]
    }

    /// Tells each watch whose homes have come or gone.
    fn refresh_all(&mut self) -> Vec<Act<C>> {
        let watches: Vec<C> =
            self.connections.iter().filter(|(_, doing)| matches!(doing, Doing::Watch { .. })).map(|(connection, _)| *connection).collect();
        watches.into_iter().flat_map(|watch| self.refresh(watch)).collect()
    }

    /// Tells a watch what has changed, unless it has yet to read what it was last told.
    fn refresh(&mut self, watch: C) -> Vec<Act<C>> {
        let homes = self.homes_connected();
        match self.connections.get(&watch) {
            Some(Doing::Watch { machines, unheard: false, .. })
                if machines.iter().any(|(machine, connected)| homes.contains(machine) != *connected) =>
            {
                self.tell_watch(watch)
            }
            _ => Vec::new(),
        }
    }

    fn tell_watch(&mut self, watch: C) -> Vec<Act<C>> {
        let homes = self.homes_connected();
        let Some(Doing::Watch { machines, unheard, .. }) = self.connections.get_mut(&watch) else { return Vec::new() };
        *unheard = true;
        for (machine, connected) in machines.iter_mut() {
            *connected = homes.contains(machine);
        }
        let connected = machines.iter().filter(|(_, connected)| **connected).map(|(machine, _)| machine.clone()).collect();
        vec![Act::Keep(watch), Act::Say(watch, Answer::Connected(connected).write())]
    }

    fn homes_connected(&self) -> BTreeSet<Fingerprint> {
        self.connections.values().filter_map(|doing| if let Doing::Home { by, .. } = doing { Some(by.clone()) } else { None }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Flow, Hello, JOINED, MAX_DATA, Received, Settings, Short};

    const ATTIC: u8 = 1;
    const CELLAR: u8 = 2;
    const IPAD: u8 = 3;
    const STRANGER: u8 = 9;

    fn key(secret: u8) -> Key {
        Key::from_secret([secret; 32])
    }

    fn print(secret: u8) -> Fingerprint {
        key(secret).fingerprint()
    }

    fn short(secret: u8) -> Short {
        (&print(secret)).into()
    }

    fn prints<const N: usize>(secrets: [u8; N]) -> BTreeSet<Fingerprint> {
        secrets.map(print).into()
    }

    fn members<const H: usize, const D: usize>(homes: [u8; H], devices: [u8; D]) -> Members {
        Members { homes: prints(homes), devices: prints(devices) }
    }

    /// A hub's program as plain data: what it sent, closed, kept and logged.
    struct Program {
        place: Place<u32>,
        name: Fingerprint,
        next: u32,
        sent: BTreeMap<u32, Vec<Vec<u8>>>,
        closed: BTreeMap<u32, Why>,
        rows: BTreeMap<Fingerprint, Row>,
        log: Vec<Event>,
        kept: BTreeMap<u32, Standing<u32>>,
    }

    fn vouched() -> Vouched {
        let settings = Settings::new([7; 32], [print(ATTIC)]);
        settings.place(settings.place_of(&print(ATTIC)).expect("named")).expect("vouched for")
    }

    impl Program {
        fn new() -> Self {
            Self::with([])
        }

        fn with(rows: impl IntoIterator<Item = Row>) -> Self {
            let rows: BTreeMap<_, _> = rows.into_iter().map(|row| (row.key.clone(), row)).collect();
            let (vouched, all) = (vouched(), rows.values().cloned().collect::<Vec<_>>());
            let name = vouched.key.fingerprint();
            let place = Place::new(vouched, "store".into(), all);
            Self { place, name, next: 0, sent: BTreeMap::new(), closed: BTreeMap::new(), rows, log: Vec::new(), kept: BTreeMap::new() }
        }

        /// A fleet of two homes and a device, with both homes' own connections.
        fn lab() -> (Self, u32, u32) {
            let mut hub = Self::new();
            let attic = hub.ask(ATTIC, &Ask::Home);
            hub.tell(attic, &Tell::Changes { into: members([ATTIC, CELLAR], [IPAD]), out: Members::default() });
            let cellar = hub.ask(CELLAR, &Ask::Home);
            hub.sent.clear();
            hub.log.clear();
            (hub, attic, cellar)
        }

        fn act(&mut self, acts: Vec<Act<u32>>, message: &[u8]) {
            for act in acts {
                match act {
                    Act::Store(rows) => self.rows.extend(rows.into_iter().map(|row| (row.key.clone(), row))),
                    Act::Say(to, message) => self.sent.entry(to).or_default().push(message),
                    Act::Pass(to) => self.sent.entry(to).or_default().push(message.to_vec()),
                    Act::Close(which, why) => {
                        assert_eq!(self.closed.insert(which, why), None, "closed once");
                        self.kept.remove(&which);
                    }
                    Act::Keep(which) => {
                        if let Some(standing) = self.place.standing(which) {
                            self.kept.insert(which, standing);
                        }
                    }
                    Act::Log(event) => self.log.push(event),
                }
            }
            for (connection, standing) in &self.kept {
                assert_eq!(self.place.standing(*connection).as_ref(), Some(standing), "what is kept is never behind");
            }
        }

        fn say(&mut self, from: u32, message: &[u8]) {
            let acts = self.place.message(from, message);
            self.act(acts, message);
        }

        fn arrive(&mut self) -> u32 {
            self.next += 1;
            let acts = self.place.arrive(self.next, [self.next as u8; 32]);
            self.act(acts, &[]);
            self.next
        }

        fn ask(&mut self, secret: u8, ask: &Ask) -> u32 {
            let connection = self.arrive();
            let (hello, greeting) = Hello::new([42; 32]);
            self.say(connection, &hello);
            let answer = self.sent.remove(&connection).expect("an answer").remove(0);
            for message in greeting.ask(&key(secret), &self.name.clone(), &answer, ask).expect("the hub's key") {
                self.say(connection, &message);
            }
            connection
        }

        fn tell(&mut self, home: u32, tell: &Tell) {
            self.say(home, &tell.write());
        }

        fn remove(&mut self, home: u32, out: Members) {
            self.tell(home, &Tell::Changes { into: Members::default(), out });
        }

        fn leave(&mut self, connection: u32) {
            self.kept.remove(&connection);
            let acts = self.place.left(connection);
            self.act(acts, &[]);
        }

        /// What the connection was told since this was last asked.
        fn answers(&mut self, connection: u32) -> Vec<Answer> {
            let sent = self.sent.remove(&connection).unwrap_or_default();
            sent.iter().map(|message| Answer::read(message).expect("an answer")).collect()
        }

        fn refused(&mut self, connection: u32) -> Refused {
            assert_eq!(self.closed.get(&connection), Some(&Why::Refused));
            match self.answers(connection)[..] {
                [.., Answer::Refused(refused)] => refused,
                ref other => panic!("not refused: {other:?}"),
            }
        }

        /// A stream from `from` to the home whose own connection is `home`, both ends told.
        fn stream(&mut self, from: u8, to: u8, home: u32) -> (u32, u32) {
            self.sent.remove(&home);
            let asking = self.ask(from, &Ask::Reach(print(to)));
            let Answer::Wanted { ticket } = self.answers(home)[0] else { panic!("nobody is wanted") };
            self.say(home, HEARD);
            let taking = self.ask(to, &Ask::Take(ticket));
            for end in [asking, taking] {
                assert_eq!(self.sent.remove(&end), Some(vec![JOINED.to_vec()]));
            }
            (asking, taking)
        }

        /// As a program that lost its memory and not its connections.
        fn forget(&mut self) {
            self.place = Place::new(vouched(), "store".into(), self.rows.values().cloned());
            self.place.resume(self.kept.clone());
        }
    }

    #[test]
    fn a_first_home_brings_the_rest_in_and_they_reach_each_other() {
        let mut hub = Program::new();
        let refused = hub.ask(CELLAR, &Ask::Home);
        assert_eq!(hub.refused(refused), Refused::NotApproved);
        let attic = hub.ask(ATTIC, &Ask::Home);
        assert_eq!(hub.answers(attic), [Answer::Welcome { store: "store".into() }, Answer::Out(prints([]))]);
        hub.tell(attic, &Tell::Changes { into: members([ATTIC, CELLAR], [IPAD]), out: Members::default() });
        assert_eq!(hub.answers(attic), [Answer::Told]);
        assert_eq!(hub.rows.len(), 3);
        let cellar = hub.ask(CELLAR, &Ask::Home);
        for (from, to, home) in [(IPAD, ATTIC, attic), (CELLAR, ATTIC, attic), (ATTIC, CELLAR, cellar)] {
            let (one, other) = hub.stream(from, to, home);
            let (mut flow, mut far) = (Flow::default(), Flow::default());
            let message = flow.data(b"bytes");
            hub.say(one, &message);
            assert_eq!(far.receive(&hub.sent[&other][0]), Ok(Received::Data(b"bytes")));
            let message = far.data(b"back");
            hub.say(other, &message);
            assert_eq!(flow.receive(&hub.sent[&one][0]), Ok(Received::Data(b"back")));
        }
    }

    #[test]
    fn a_device_is_no_home() {
        let (mut hub, attic, _) = Program::lab();
        let device = hub.ask(IPAD, &Ask::Home);
        assert_eq!(hub.refused(device), Refused::NotApproved);
        let to_device = hub.ask(ATTIC, &Ask::Reach(print(IPAD)));
        assert_eq!(hub.refused(to_device), Refused::NotConnected);
        let asking = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        let Answer::Wanted { ticket } = hub.answers(attic)[0] else { panic!("nobody is wanted") };
        for other in [IPAD, CELLAR] {
            let taking = hub.ask(other, &Ask::Take(ticket));
            assert_eq!(hub.refused(taking), Refused::NotConnected, "only the home that was asked takes it");
        }
        assert!(!hub.closed.contains_key(&asking));
    }

    #[test]
    fn a_key_taken_out_loses_all_it_has_open_and_stays_out() {
        let (mut hub, attic, cellar) = Program::lab();
        let (one, other) = hub.stream(IPAD, ATTIC, attic);
        let (kept, _) = hub.stream(CELLAR, ATTIC, attic);
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        let waiting = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        hub.sent.clear();
        hub.log.clear();
        hub.remove(cellar, members([], [IPAD]));
        assert_eq!([&one, &other].map(|end| hub.closed[end]), [Why::TakenOut; 2]);
        assert_eq!([watch, waiting].map(|connection| hub.refused(connection)), [Refused::NotApproved; 2]);
        assert!(!hub.closed.contains_key(&kept));
        assert_eq!(hub.log[0], Event::TakenOut { key: short(IPAD), by: short(CELLAR), closed: 3 });
        let out = Answer::Out(prints([IPAD]));
        assert_eq!(hub.answers(attic), [out.clone()]);
        assert_eq!(hub.answers(cellar), [out, Answer::Told]);

        // An older list, which still has it, at a home that connects again.
        let attic = hub.ask(ATTIC, &Ask::Home);
        hub.tell(attic, &Tell::Changes { into: members([ATTIC, CELLAR], [IPAD]), out: Members::default() });
        let again = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        assert_eq!(hub.refused(again), Refused::NotApproved);
        hub = Program::with(hub.rows.into_values());
        let again = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        assert_eq!(hub.refused(again), Refused::NotApproved, "also once the hub has started again");

        let attic = hub.ask(ATTIC, &Ask::Home);
        hub.tell(attic, &Tell::LetBack(prints([IPAD])));
        assert!(!hub.rows[&print(IPAD)].out);
        let again = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        assert_eq!(hub.answers(again), [Answer::Connected(prints([ATTIC]))]);
    }

    #[test]
    fn a_removal_counts_whatever_came_first() {
        let (mut hub, attic, cellar) = Program::lab();
        hub.remove(cellar, members([], [STRANGER]));
        hub.tell(attic, &Tell::Changes { into: members([], [STRANGER]), out: Members::default() });
        let stranger = hub.ask(STRANGER, &Ask::Watch(prints([ATTIC])));
        assert_eq!(hub.refused(stranger), Refused::NotApproved);
        hub.tell(attic, &Tell::Changes { into: members([], [IPAD]), out: members([], [IPAD]) });
        assert!(hub.rows[&print(IPAD)].out, "both at once is out");
    }

    #[test]
    fn a_home_taken_out_is_cut_off() {
        let (mut hub, attic, cellar) = Program::lab();
        let (one, other) = hub.stream(IPAD, ATTIC, attic);
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC, CELLAR])));
        hub.say(watch, HEARD);
        hub.sent.clear();
        hub.remove(cellar, members([ATTIC], []));
        assert_eq!(hub.refused(attic), Refused::NotApproved);
        assert_eq!([&one, &other].map(|end| hub.closed[end]), [Why::TakenOut; 2]);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([CELLAR]))]);
        let first_home = hub.ask(ATTIC, &Ask::Home);
        assert_eq!(hub.refused(first_home), Refused::NotApproved, "the settings don't bring it back");
        hub.remove(cellar, members([CELLAR], []));
        assert_eq!(hub.refused(cellar), Refused::NotApproved, "nor may it speak again");
    }

    #[test]
    fn a_watch_hears_of_changes_when_it_has_read_the_last() {
        let (mut hub, attic, cellar) = Program::lab();
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC, CELLAR, STRANGER])));
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([ATTIC, CELLAR]))]);
        hub.leave(attic);
        hub.leave(cellar);
        assert_eq!(hub.answers(watch), [], "it hasn't read the last");
        hub.say(watch, HEARD);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([]))]);
        hub.say(watch, HEARD);
        let attic = hub.ask(ATTIC, &Ask::Home);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([ATTIC]))]);
        hub.say(watch, HEARD);
        let again = hub.ask(ATTIC, &Ask::Home);
        assert_eq!(hub.closed[&attic], Why::Replaced);
        assert_eq!(hub.answers(watch), [], "nothing changed for it");
        hub.leave(again);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([]))]);
    }

    #[test]
    fn who_waits_for_a_home_hears_how_that_went() {
        let (mut hub, attic, _) = Program::lab();
        let first = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        hub.leave(attic);
        assert_eq!(hub.refused(first), Refused::NotConnected);
        let attic = hub.ask(ATTIC, &Ask::Home);
        let asking = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        let wanted = hub.answers(attic).pop();
        let attic = hub.ask(ATTIC, &Ask::Home);
        assert_eq!(hub.answers(attic).pop(), wanted, "its new connection is told too");
        hub.leave(asking);
        let Some(Answer::Wanted { ticket }) = wanted else { panic!("nobody is wanted") };
        let taking = hub.ask(ATTIC, &Ask::Take(ticket));
        assert_eq!(hub.refused(taking), Refused::NotConnected);
    }

    #[test]
    fn connections_are_limited_and_nobody_pays_for_another() {
        let (mut hub, attic, _) = Program::lab();
        for _ in 0..MAX_EACH {
            hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        }
        for ask in [Ask::Watch(prints([ATTIC])), Ask::Reach(print(ATTIC))] {
            let one_more = hub.ask(IPAD, &ask);
            assert_eq!(hub.refused(one_more), Refused::TooMany);
        }
        hub.stream(CELLAR, ATTIC, attic);
        let greeting: Vec<u32> = (0..=MAX_GREETING).map(|_| hub.arrive()).collect();
        assert_eq!(hub.closed.get(&greeting[0]), Some(&Why::Crowded));
        assert!(!hub.closed.contains_key(&greeting[1]));
    }

    #[test]
    fn a_home_that_reads_nothing_is_closed() {
        let (mut hub, attic, _) = Program::lab();
        let mut asked = 0;
        while !hub.closed.contains_key(&attic) {
            asked += 1;
            assert!(asked < LIMIT, "the limit holds");
            let asking = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
            if !hub.closed.contains_key(&asking) {
                hub.leave(asking);
            }
        }
        assert_eq!(hub.closed[&attic], Why::SlowReader);
        let waiting: usize = hub.sent[&attic].iter().map(|message| cost(message)).sum();
        assert!(waiting <= LIMIT && waiting > LIMIT / 2);
    }

    #[test]
    fn what_may_not_be_said_closes_who_said_it_alone() {
        let (mut hub, attic, cellar) = Program::lab();
        let (arrived, watch) = (hub.arrive(), hub.ask(IPAD, &Ask::Watch(prints([ATTIC]))));
        let waiting = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        for connection in [arrived, watch, waiting, cellar] {
            hub.say(connection, b"?");
            assert_eq!(hub.closed[&connection], Why::NotUnderstood);
        }
        let flood = hub.arrive();
        hub.say(flood, &vec![b' '; MAX_HELLO + 1]);
        assert_eq!(hub.closed[&flood], Why::NotUnderstood);
        assert!(!hub.closed.contains_key(&attic));
        hub.say(attic, STILL_THERE);
        assert_eq!(hub.sent[&attic].last().expect("an answer"), STILL_THERE);
    }

    // A proof is for one greeting, by the key it names.
    #[test]
    fn a_key_is_proven_afresh() {
        let mut hub = Program::new();
        let mut ends = [(); 2].map(|()| {
            let connection = hub.arrive();
            let (hello, greeting) = Hello::new([42; 32]);
            hub.say(connection, &hello);
            (connection, Some(greeting), hub.sent[&connection][0].clone())
        });
        let (_, greeting, answer) = &mut ends[0];
        let [proof, _] = greeting.take().expect("unused").ask(&key(ATTIC), &hub.name, answer, &Ask::Home).expect("the hub's key");
        hub.say(ends[1].0, &proof);
        assert_eq!(hub.closed[&ends[1].0], Why::NotUnderstood);
        let greeting = ends[1].1.take().expect("unused");
        assert!(greeting.ask(&key(ATTIC), &print(STRANGER), &ends[1].2, &Ask::Home).is_err(), "another hub's key");
    }

    #[test]
    fn a_program_that_forgot_goes_on() {
        let (mut hub, attic, cellar) = Program::lab();
        let (one, other) = hub.stream(IPAD, ATTIC, attic);
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        let waiting = hub.ask(CELLAR, &Ask::Reach(print(ATTIC)));
        let Some(Answer::Wanted { ticket }) = hub.answers(attic).pop() else { panic!("nobody is wanted") };
        hub.remove(cellar, members([], [STRANGER]));
        hub.sent.clear();
        hub.forget();
        let message = [&[0][..], &[7; MAX_DATA]].concat();
        hub.say(one, &message);
        assert_eq!(hub.sent[&other], [message]);
        hub.ask(ATTIC, &Ask::Take(ticket));
        assert_eq!(hub.sent[&waiting], [JOINED]);
        hub.leave(attic);
        hub.say(watch, HEARD);
        assert_eq!(hub.answers(watch).last(), Some(&Answer::Connected(prints([]))));
        let stranger = hub.ask(STRANGER, &Ask::Home);
        assert_eq!(hub.refused(stranger), Refused::NotApproved);
    }

    // A line has a key's first digits alone, as the log's examples in the README.
    #[test]
    fn a_log_line_cuts_keys_short() {
        let (mut hub, _, cellar) = Program::lab();
        hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        hub.remove(cellar, members([], [IPAD]));
        let [place, ipad, by] = [&hub.name, &print(IPAD), &print(CELLAR)].map(|key| key.0[..12].to_owned());
        assert_eq!(
            hub.log.iter().map(|event| event.line(&hub.name, Some("now"))).collect::<Vec<_>>(),
            [
                format!(r#"{{"at":"now","place":"{place}","event":"connected","key":"{ipad}","as":"device"}}"#),
                format!(r#"{{"at":"now","place":"{place}","event":"taken_out","key":"{ipad}","by":"{by}","closed":1}}"#),
                format!(r#"{{"at":"now","place":"{place}","event":"refused","key":"{ipad}","why":"not_approved"}}"#),
            ]
        );
    }

    #[test]
    fn rows_that_werent_kept_are_told_to_nobody() {
        let (mut hub, _, cellar) = Program::lab();
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        let tell = Tell::Changes { into: Members::default(), out: members([], [IPAD]) };
        let acts = crate::unkept(hub.place.message(cellar, &tell.write()));
        assert_eq!(acts, [Act::Close(watch, Why::Refused)]);
    }
}
