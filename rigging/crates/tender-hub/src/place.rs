use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use tender_protocol::{Challenge, Key};
use tender_types::Fingerprint;

use crate::{
    joins::{Act, Joins, Kept, Why},
    log::{Event, Role},
    message::{LIMIT, NotUnderstood, cost},
    talk::{Answer, Ask, HEARD, MAX_HOMES, MAX_KEYS, MAX_WATCHED, Refused, STILL_THERE, Tell, challenge, read},
};

/// The most watches and streams one key may have open. A home's own connection,
/// and the ones it takes streams with, aren't counted.
pub const MAX_EACH: usize = 64;
/// The most a whole place may have of those.
const MAX_ALL: usize = 1024;
/// The most watches, and machines waiting to be made a home, of one key and of a
/// whole place, for keys that no connected home accepts. One more closes the oldest.
pub const MAX_UNKNOWN_EACH: usize = 4;
pub const MAX_UNKNOWN: usize = 64;
/// The most callers that haven't yet proven a key and said what they want. One
/// more closes the one that has been at it longest.
pub const MAX_GREETING: usize = 64;
/// The most a caller may send before it has.
const MAX_HELLO: usize = 16 * 1024;

/// One fleet's place on the hub: its homes, and what each of them that is connected
/// says it accepts. Nobody speaks for another, so nothing here is put together
/// from two homes' words. `C` is the program's own name for a connection,
/// larger for each new one, which it never uses for another.
///
/// The program does each [`Act`] a call gives, in order, before the next call.
pub struct Place<C> {
    key: Key,
    homes: BTreeSet<Fingerprint>,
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
    /// It would be a home, and nobody has said that it is one.
    NoHome(Fingerprint),
    Home {
        by: Fingerprint,
        accepts: BTreeSet<Fingerprint>,
        /// The cost of each message it hasn't said it read.
        unheard: VecDeque<usize>,
    },
    Watch {
        by: Fingerprint,
        /// Each with whether it was last said to be connected and to accept this key.
        machines: BTreeMap<Fingerprint, bool>,
        /// Whether it was last told [`Answer::NotApproved`].
        refused: bool,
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
    /// What it accepts is in the store, as it may be long.
    Home {
        by: Fingerprint,
    },
    NoHome {
        by: Fingerprint,
    },
    Watch {
        by: Fingerprint,
        machines: BTreeMap<Fingerprint, bool>,
        refused: bool,
        unheard: bool,
    },
    Reaching {
        pair: Pair,
        ticket: u64,
    },
    Joined {
        pair: Pair,
        asked: bool,
        other: C,
        ended: bool,
    },
}

impl Doing {
    /// The key it is counted to.
    fn counted(&self) -> Option<&Fingerprint> {
        match self {
            Self::NoHome(by) | Self::Watch { by, .. } => Some(by),
            Self::Reaching(pair, _) | Self::Joined(pair, true) => Some(&pair.from),
            _ => None,
        }
    }

    fn by(&self) -> Option<&Fingerprint> {
        match self {
            Self::Greeting(_) | Self::Proving(_) => None,
            Self::Asking(by) | Self::NoHome(by) | Self::Home { by, .. } | Self::Watch { by, .. } => Some(by),
            Self::Reaching(pair, _) | Self::Joined(pair, true) => Some(&pair.from),
            Self::Joined(pair, false) => Some(&pair.to),
        }
    }

    fn greeting(&self) -> bool {
        matches!(self, Self::Greeting(_) | Self::Proving(_) | Self::Asking(_))
    }
}

impl<C: Copy + Ord> Place<C> {
    /// The place whose key is `key`, with the homes its store has.
    pub fn new(key: Key, homes: impl IntoIterator<Item = Fingerprint>) -> Self {
        let homes = homes.into_iter().collect();
        Self { key, homes, connections: BTreeMap::new(), joins: Joins::default(), next_ticket: 0 }
    }

    /// Goes on with connections that outlived this program's memory, and with what
    /// the store says each home `accepts`. One with no [`Standing`] can't go on, and
    /// is for the program to close.
    pub fn resume(
        &mut self,
        connections: impl IntoIterator<Item = (C, Standing<C>)>,
        mut accepts: BTreeMap<Fingerprint, BTreeSet<Fingerprint>>,
    ) -> Vec<Act<C>> {
        let mut lost = Vec::new();
        for (connection, standing) in connections {
            let doing = match standing {
                Standing::Home { by } => {
                    let Some(accepts) = accepts.remove(&by) else {
                        // It says it again when it connects again.
                        lost.push(Act::Close(connection, Why::Left));
                        continue;
                    };
                    Doing::Home { by, accepts, unheard: VecDeque::new() }
                }
                Standing::NoHome { by } => Doing::NoHome(by),
                Standing::Watch { by, machines, refused, unheard } => Doing::Watch { by, machines, refused, unheard },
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
        // Of homes that went while nobody was there to hear it.
        lost.extend(accepts.into_keys().map(|home| Act::Store(Kept::Gone(home))));
        lost
    }

    pub fn standing(&self, connection: C) -> Option<Standing<C>> {
        Some(match self.connections.get(&connection)? {
            Doing::Greeting(_) | Doing::Proving(_) | Doing::Asking(_) => return None,
            Doing::Home { by, .. } => Standing::Home { by: by.clone() },
            Doing::NoHome(by) => Standing::NoHome { by: by.clone() },
            Doing::Watch { by, machines, refused, unheard } => {
                Standing::Watch { by: by.clone(), machines: machines.clone(), refused: *refused, unheard: *unheard }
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
        // Only once it has proven a key may it say as much as a home does.
        if matches!(doing, Doing::Greeting(_) | Doing::Proving(_)) && message.len() > MAX_HELLO {
            return Err(NotUnderstood);
        }
        match doing {
            Doing::Greeting(random) => {
                let (answer, challenge) = challenge(&self.key, *random, message)?;
                *doing = Doing::Proving(challenge);
                Ok(vec![Act::Say(from, answer)])
            }
            Doing::Proving(_) => {
                let Some(Doing::Proving(challenge)) = self.connections.insert(from, Doing::Greeting([0; 32])) else {
                    return Err(NotUnderstood);
                };
                let by = challenge.verify(message).map_err(|_| NotUnderstood)?;
                self.connections.insert(from, Doing::Asking(by));
                Ok(Vec::new())
            }
            Doing::Asking(by) => {
                let by = by.clone();
                self.asked(from, by, read(message)?)
            }
            Doing::NoHome(_) if message == HEARD => Ok(Vec::new()),
            Doing::NoHome(by) => {
                let by = by.clone();
                match read(message)? {
                    ask @ Ask::Home(_) if self.homes.contains(&by) => self.asked(from, by, ask),
                    _ => Err(NotUnderstood),
                }
            }
            Doing::Home { unheard, .. } if message == HEARD => {
                unheard.pop_front();
                Ok(Vec::new())
            }
            Doing::Home { by, .. } => {
                let by = by.clone();
                Ok(self.told(from, by, read(message)?))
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
        match ask {
            Ask::Home(_) if !self.homes.contains(&by) => {
                if self.too_many(&by) {
                    return Ok(self.refuse(from, Refused::TooMany));
                }
                let crowded = if self.known(&by) { Vec::new() } else { self.make_room(&by) };
                let log = Act::Log(Event::Refused { key: (&by).into(), why: Refused::NotApproved });
                self.connections.insert(from, Doing::NoHome(by));
                Ok([crowded, vec![Act::Keep(from), Act::Say(from, Answer::NotApproved.write()), log]].concat())
            }
            Ask::Home(accepts) if accepts.len() > MAX_KEYS => Ok(self.refuse(from, Refused::TooMany)),
            Ask::Home(accepts) => Ok(self.home(from, by, accepts)),
            Ask::Take(ticket) => Ok(self.take(from, by, ticket)),
            Ask::Watch(machines) if machines.len() > MAX_WATCHED => Err(NotUnderstood),
            Ask::Watch(_) | Ask::Reach(_) if self.too_many(&by) => Ok(self.refuse(from, Refused::TooMany)),
            Ask::Watch(machines) => {
                let known = self.known(&by);
                let role = match known {
                    _ if self.homes.contains(&by) => Role::Home,
                    true => Role::Device,
                    false => Role::Unknown,
                };
                let log = Act::Log(Event::Connected { key: (&by).into(), role });
                let crowded = if known { Vec::new() } else { self.make_room(&by) };
                let machines = machines.into_iter().map(|machine| (machine, false)).collect();
                self.connections.insert(from, Doing::Watch { by, machines, refused: false, unheard: false });
                // The first list is told whatever it is.
                Ok([crowded, vec![log], self.tell_watch(from)].concat())
            }
            Ask::Reach(to) => {
                let Some((home, accepts)) = self.connected(&to) else { return Ok(self.refuse(from, Refused::NotConnected)) };
                if !accepts.contains(&by) {
                    return Ok(self.refuse(from, Refused::NotApproved));
                }
                let ticket = self.next_ticket;
                self.next_ticket += 1;
                self.connections.insert(from, Doing::Reaching(Pair { from: by, to }, ticket));
                Ok([vec![Act::Keep(from)], self.say_home(home, &Answer::Wanted { ticket })].concat())
            }
        }
    }

    fn home(&mut self, from: C, by: Fingerprint, accepts: BTreeSet<Fingerprint>) -> Vec<Act<C>> {
        let old = self.connected(&by).map(|(old, _)| old);
        let mut acts = vec![Act::Store(Kept::Accepts(by.clone(), accepts.clone()))];
        self.connections.insert(from, Doing::Home { by: by.clone(), accepts, unheard: VecDeque::new() });
        // Nobody hears that the home went, as it didn't.
        if let Some(old) = old {
            self.connections.remove(&old);
            acts.push(Act::Close(old, Why::Replaced));
        }
        acts.extend([Act::Keep(from), Act::Log(Event::Connected { key: (&by).into(), role: Role::Home })]);
        // What stayed open while it was gone goes by what it says now.
        acts.extend(self.close_unaccepted(&by, BTreeSet::new()));
        acts.extend(self.say_home(from, &Answer::Told));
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

    fn told(&mut self, from: C, by: Fingerprint, tell: Tell) -> Vec<Act<C>> {
        let mut acts = Vec::new();
        match tell {
            Tell::Accepts(keys) if keys.len() > MAX_KEYS => return self.refuse(from, Refused::TooMany),
            Tell::Accepts(keys) => {
                let Some(Doing::Home { accepts, .. }) = self.connections.get_mut(&from) else { return acts };
                let before = std::mem::replace(accepts, keys.clone());
                let gone = before.difference(&keys).cloned().collect();
                acts.push(Act::Store(Kept::Accepts(by.clone(), keys)));
                acts.extend(self.close_unaccepted(&by, gone));
                acts.extend(self.refresh_all());
            }
            Tell::AddHome(key) if self.homes.contains(&key) => {}
            Tell::AddHome(_) if self.homes.len() >= MAX_HOMES => return self.refuse(from, Refused::TooMany),
            Tell::AddHome(key) => {
                acts.push(Act::Store(Kept::Home(key.clone())));
                acts.push(Act::Log(Event::HomeAdded { key: (&key).into(), by: (&by).into() }));
                acts.extend(self.connections.iter().filter_map(|(waiting, doing)| match doing {
                    Doing::NoHome(by) if *by == key => Some(Act::Say(*waiting, Answer::Told.write())),
                    _ => None,
                }));
                self.homes.insert(key);
            }
        }
        acts.extend(self.say_home(from, &Answer::Told));
        acts
    }

    /// Closes what is open to `home`, or asked for, from any key that it doesn't
    /// accept. `gone` are the keys that it did accept until now.
    fn close_unaccepted(&mut self, home: &Fingerprint, gone: BTreeSet<Fingerprint>) -> Vec<Act<C>> {
        let Some((_, accepts)) = self.connected(home) else { return Vec::new() };
        let mut closing: BTreeMap<Fingerprint, Vec<C>> = gone.into_iter().map(|key| (key, Vec::new())).collect();
        for (connection, doing) in &self.connections {
            if let Doing::Reaching(pair, _) | Doing::Joined(pair, true) = doing
                && pair.to == *home
                && !accepts.contains(&pair.from)
            {
                closing.entry(pair.from.clone()).or_default().push(*connection);
            }
        }
        let mut acts = Vec::new();
        for (key, connections) in closing {
            acts.push(Act::Log(Event::TakenOut { key: (&key).into(), by: home.into(), closed: connections.len() }));
            for connection in connections {
                acts.extend(match self.connections.get(&connection) {
                    // Nothing more of what it carried is for this key.
                    Some(Doing::Joined(..)) => self.close(connection, Why::TakenOut),
                    _ => self.refuse(connection, Refused::NotApproved),
                });
            }
        }
        acts
    }

    /// Whether any home that is connected accepts `key`.
    fn known(&self, key: &Fingerprint) -> bool {
        self.connections.values().any(|doing| matches!(doing, Doing::Home { accepts, .. } if accepts.contains(key)))
    }

    /// Closes the oldest that waits with a key that nobody here accepts, if there are
    /// too many for one more of `by`.
    fn make_room(&mut self, by: &Fingerprint) -> Vec<Act<C>> {
        let unknown: Vec<(C, bool)> = self
            .connections
            .iter()
            .filter_map(|(connection, doing)| match doing {
                Doing::NoHome(key) | Doing::Watch { by: key, .. } if !self.known(key) => Some((*connection, key == by)),
                _ => None,
            })
            .collect();
        let mine = || unknown.iter().filter(|(_, mine)| *mine);
        let oldest =
            if mine().count() >= MAX_UNKNOWN_EACH { mine().next() } else { unknown.first().filter(|_| unknown.len() >= MAX_UNKNOWN) };
        oldest.map_or_else(Vec::new, |(oldest, _)| self.close(*oldest, Why::Crowded))
    }

    fn refuse(&mut self, connection: C, refused: Refused) -> Vec<Act<C>> {
        let Some(by) = self.connections.get(&connection).and_then(Doing::by).cloned() else { return Vec::new() };
        let mut acts =
            vec![Act::Say(connection, Answer::Refused(refused).write()), Act::Log(Event::Refused { key: (&by).into(), why: refused })];
        acts.extend(self.close(connection, Why::Refused));
        acts
    }

    /// Forgets and closes it, with what can't go on without it.
    fn close(&mut self, connection: C, why: Why) -> Vec<Act<C>> {
        let Some(doing) = self.connections.remove(&connection) else { return Vec::new() };
        let mut acts = vec![Act::Close(connection, why)];
        match doing {
            Doing::Home { by, .. } => {
                acts.push(Act::Store(Kept::Gone(by.clone())));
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

    /// A home's own connection, and what it accepts.
    fn connected(&self, home: &Fingerprint) -> Option<(C, &BTreeSet<Fingerprint>)> {
        self.connections.iter().find_map(|(connection, doing)| match doing {
            Doing::Home { by, accepts, .. } if by == home => Some((*connection, accepts)),
            _ => None,
        })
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
        let Some(Doing::Watch { by, machines, refused, unheard: false }) = self.connections.get(&watch) else { return Vec::new() };
        let changed = machines.iter().any(|(home, told)| self.standing_with(home, by).unwrap_or(false) != *told);
        if changed || self.refused_by_all(by, machines) != *refused { self.tell_watch(watch) } else { Vec::new() }
    }

    fn tell_watch(&mut self, watch: C) -> Vec<Act<C>> {
        let Some(Doing::Watch { by, machines, .. }) = self.connections.get(&watch) else { return Vec::new() };
        let all_refuse = self.refused_by_all(by, machines);
        let log = all_refuse.then(|| Act::Log(Event::Refused { key: by.into(), why: Refused::NotApproved }));
        let now: BTreeMap<_, _> = machines.keys().map(|home| (home.clone(), self.standing_with(home, by).unwrap_or(false))).collect();
        let connected = || now.iter().filter(|(_, accepts)| **accepts).map(|(home, _)| home.clone()).collect();
        let answer = if all_refuse { Answer::NotApproved } else { Answer::Connected(connected()) };
        if let Some(Doing::Watch { machines, refused, unheard, .. }) = self.connections.get_mut(&watch) {
            (*machines, *refused, *unheard) = (now, all_refuse, true);
        }
        [Act::Keep(watch), Act::Say(watch, answer.write())].into_iter().chain(log).collect()
    }

    /// Whether `home` accepts `key`, which only it can say, while it is connected.
    fn standing_with(&self, home: &Fingerprint, key: &Fingerprint) -> Option<bool> {
        self.connected(home).map(|(_, accepts)| accepts.contains(key))
    }

    /// Whether every one of `machines` is there to say that it doesn't accept `key`.
    fn refused_by_all(&self, key: &Fingerprint, machines: &BTreeMap<Fingerprint, bool>) -> bool {
        !machines.is_empty() && machines.keys().all(|home| self.standing_with(home, key) == Some(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Flow, Hello, JOINED, MAX_DATA, Received, Short};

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

    /// A hub's program as plain data: what it sent, closed, kept and logged.
    struct Program {
        place: Place<u32>,
        name: Fingerprint,
        next: u32,
        sent: BTreeMap<u32, Vec<Vec<u8>>>,
        closed: BTreeMap<u32, Why>,
        /// The store.
        homes: BTreeSet<Fingerprint>,
        accepts: BTreeMap<Fingerprint, BTreeSet<Fingerprint>>,
        log: Vec<Event>,
        kept: BTreeMap<u32, Standing<u32>>,
    }

    fn hubs() -> Key {
        key(77)
    }

    impl Program {
        fn new() -> Self {
            Self::with([ATTIC])
        }

        fn with<const N: usize>(homes: [u8; N]) -> Self {
            let homes = prints(homes);
            Self {
                place: Place::new(hubs(), homes.clone()),
                name: hubs().fingerprint(),
                next: 0,
                sent: BTreeMap::new(),
                closed: BTreeMap::new(),
                homes,
                accepts: BTreeMap::new(),
                log: Vec::new(),
                kept: BTreeMap::new(),
            }
        }

        /// A fleet of two homes, both connected, that accept each other and a device.
        fn lab() -> (Self, u32, u32) {
            let mut hub = Self::with([ATTIC, CELLAR]);
            let attic = hub.home(ATTIC, [CELLAR, IPAD]);
            let cellar = hub.home(CELLAR, [ATTIC, IPAD]);
            hub.sent.clear();
            hub.log.clear();
            (hub, attic, cellar)
        }

        fn home<const N: usize>(&mut self, secret: u8, accepts: [u8; N]) -> u32 {
            let home = self.ask(secret, &Ask::Home(prints(accepts)));
            if !self.closed.contains_key(&home) {
                assert_eq!(Answer::read(&self.sent[&home][0]), Ok(Answer::Told));
            }
            home
        }

        fn act(&mut self, acts: Vec<Act<u32>>, message: &[u8]) {
            for act in acts {
                match act {
                    Act::Store(Kept::Home(home)) => assert!(self.homes.insert(home)),
                    Act::Store(Kept::Accepts(home, keys)) => drop(self.accepts.insert(home, keys)),
                    Act::Store(Kept::Gone(home)) => assert!(self.accepts.remove(&home).is_some()),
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

        fn accept<const N: usize>(&mut self, home: u32, keys: [u8; N]) {
            self.tell(home, &Tell::Accepts(prints(keys)));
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
            self.place = Place::new(hubs(), self.homes.clone());
            let acts = self.place.resume(self.kept.clone(), self.accepts.clone());
            self.act(acts, &[]);
        }
    }

    #[test]
    fn a_first_home_adds_the_rest_and_they_reach_each_other() {
        let mut hub = Program::new();
        let as_home = Ask::Home(prints([ATTIC]));
        let cellar = hub.ask(CELLAR, &as_home);
        let attic = hub.home(ATTIC, [CELLAR, IPAD]);
        assert_eq!(hub.answers(cellar), [Answer::NotApproved], "that a home accepts a key makes it no home");
        hub.say(cellar, HEARD);
        hub.sent.clear();
        hub.forget();
        hub.tell(attic, &Tell::AddHome(print(CELLAR)));
        assert_eq!([attic, cellar].map(|home| hub.answers(home)), [[Answer::Told], [Answer::Told]]);
        assert_eq!(hub.homes, prints([ATTIC, CELLAR]));
        hub.say(cellar, HEARD);
        hub.say(cellar, &as_home.write());
        assert_eq!(hub.answers(cellar), [Answer::Told]);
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
        for says in [Ask::Home(prints([ATTIC])).write(), Tell::AddHome(print(IPAD)).write()] {
            let device = hub.ask(IPAD, &Ask::Home(prints([ATTIC])));
            assert_eq!(hub.answers(device), [Answer::NotApproved]);
            hub.say(device, &says);
            assert_eq!(hub.closed[&device], Why::NotUnderstood);
        }
        assert_eq!(hub.homes, prints([ATTIC, CELLAR]));
        let to_device = hub.ask(ATTIC, &Ask::Reach(print(IPAD)));
        assert_eq!(hub.refused(to_device), Refused::NotConnected);
        let asking = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        let Answer::Wanted { ticket } = hub.answers(attic)[0] else { panic!("nobody is wanted") };
        for other in [IPAD, CELLAR, STRANGER] {
            let taking = hub.ask(other, &Ask::Take(ticket));
            assert_eq!(hub.refused(taking), Refused::NotConnected, "only the home that was asked takes it");
        }
        assert!(!hub.closed.contains_key(&asking));
    }

    #[test]
    fn each_home_speaks_for_itself_alone() {
        let (mut hub, attic, cellar) = Program::lab();
        hub.accept(cellar, [ATTIC]);
        let to_cellar = hub.ask(IPAD, &Ask::Reach(print(CELLAR)));
        assert_eq!(hub.refused(to_cellar), Refused::NotApproved, "the attic's word opens nothing here");
        hub.stream(IPAD, ATTIC, attic);
        // Whatever one says, the other's list is as it was.
        for keys in [&[STRANGER, IPAD][..], &[]] {
            let attics = hub.accepts[&print(ATTIC)].clone();
            hub.tell(cellar, &Tell::Accepts(keys.iter().map(|key| print(*key)).collect()));
            assert_eq!(hub.accepts[&print(ATTIC)], attics);
            let stranger = hub.ask(STRANGER, &Ask::Reach(print(ATTIC)));
            assert_eq!(hub.refused(stranger), Refused::NotApproved);
        }
    }

    #[test]
    fn a_key_that_a_home_drops_loses_what_it_has_open_there_and_nothing_else() {
        let (mut hub, attic, cellar) = Program::lab();
        let (one, other) = hub.stream(IPAD, ATTIC, attic);
        let (from_cellar, _) = hub.stream(CELLAR, ATTIC, attic);
        let (to_cellar, _) = hub.stream(IPAD, CELLAR, cellar);
        let [alone, both] =
            [&[ATTIC][..], &[ATTIC, CELLAR]].map(|homes| hub.ask(IPAD, &Ask::Watch(homes.iter().map(|home| print(*home)).collect())));
        hub.say(both, HEARD);
        hub.say(alone, HEARD);
        let waiting = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        hub.sent.clear();
        hub.log.clear();
        hub.accept(attic, [CELLAR]);
        assert_eq!([&one, &other].map(|end| hub.closed[end]), [Why::TakenOut; 2]);
        assert_eq!(hub.refused(waiting), Refused::NotApproved);
        assert_eq!(hub.answers(alone), [Answer::NotApproved]);
        hub.say(alone, HEARD);
        assert_eq!(hub.answers(both), [Answer::Connected(prints([CELLAR]))]);
        assert!([from_cellar, to_cellar, both].iter().all(|open| !hub.closed.contains_key(open)));
        assert_eq!(hub.log[0], Event::TakenOut { key: short(IPAD), by: short(ATTIC), closed: 2 });
        assert_eq!(hub.answers(attic), [Answer::Told]);
        hub.accept(attic, [CELLAR, IPAD]);
        assert_eq!(hub.answers(alone), [Answer::Connected(prints([ATTIC]))], "it hears that it may again");
        hub.stream(IPAD, ATTIC, attic);
    }

    #[test]
    fn a_home_that_returns_closes_what_it_no_longer_accepts() {
        let (mut hub, attic, _) = Program::lab();
        let (from_ipad, _) = hub.stream(IPAD, ATTIC, attic);
        let (from_cellar, _) = hub.stream(CELLAR, ATTIC, attic);
        hub.leave(attic);
        assert!(!hub.closed.contains_key(&from_ipad), "a stream goes on without the home's own connection");
        assert_eq!(hub.accepts.keys().cloned().collect::<BTreeSet<_>>(), prints([CELLAR]), "and its list is forgotten");
        hub.home(ATTIC, [CELLAR]);
        assert_eq!(hub.closed[&from_ipad], Why::TakenOut);
        assert!(!hub.closed.contains_key(&from_cellar));
    }

    // An approved device must never be told that it isn't because its homes are off.
    #[test]
    fn a_key_isnt_refused_for_a_home_that_cant_be_asked() {
        let (mut hub, attic, cellar) = Program::lab();
        let watch = hub.ask(STRANGER, &Ask::Watch(prints([ATTIC])));
        assert_eq!(hub.answers(watch), [Answer::NotApproved]);
        hub.say(watch, HEARD);
        hub.leave(attic);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([]))], "nobody is there to say so now");
        for who in [IPAD, STRANGER] {
            let stream = hub.ask(who, &Ask::Reach(print(ATTIC)));
            assert_eq!(hub.refused(stream), Refused::NotConnected);
            let watch = hub.ask(who, &Ask::Watch(prints([ATTIC])));
            assert_eq!(hub.answers(watch), [Answer::Connected(prints([]))]);
            hub.say(watch, HEARD);
        }
        let (stranger, ipad) = (hub.next, hub.next - 2);
        let some_off = hub.ask(STRANGER, &Ask::Watch(prints([ATTIC, CELLAR])));
        assert_eq!(hub.answers(some_off), [Answer::Connected(prints([]))], "the attic may know it");
        hub.say(some_off, HEARD);
        hub.home(ATTIC, [IPAD]);
        assert_eq!(hub.answers(ipad), [Answer::Connected(prints([ATTIC]))]);
        assert_eq!([stranger, some_off].map(|watch| hub.answers(watch)), [[Answer::NotApproved], [Answer::NotApproved]]);
        assert!(!hub.closed.contains_key(&cellar));
    }

    #[test]
    fn keys_that_nobody_knows_make_room_for_each_other() {
        let (mut hub, attic, _) = Program::lab();
        let known = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        hub.leave(attic);
        let watch = Ask::Watch(prints([ATTIC]));
        let asks = [Ask::Home(prints([])), watch.clone()];
        let mine: Vec<u32> = (0..=MAX_UNKNOWN_EACH).map(|each| hub.ask(STRANGER, &asks[each % 2])).collect();
        assert_eq!(hub.closed[&mine[0]], Why::Crowded);
        let others: Vec<u32> = (0..MAX_UNKNOWN).map(|other| hub.ask(100 + other as u8, &watch)).collect();
        assert!(mine.iter().all(|old| hub.closed.contains_key(old)));
        assert!(others.iter().all(|new| !hub.closed.contains_key(new)));
        assert!(!hub.closed.contains_key(&known), "the cellar knows it");
    }

    #[test]
    fn what_a_home_may_say_is_limited() {
        let (mut hub, attic, cellar) = Program::lab();
        let keys = |count: usize| (0..count).map(|key| Fingerprint(format!("{key:064x}"))).collect::<BTreeSet<_>>();
        hub.tell(attic, &Tell::Accepts(keys(MAX_KEYS)));
        assert_eq!(hub.answers(attic), [Answer::Told]);
        hub.tell(attic, &Tell::Accepts(keys(MAX_KEYS + 1)));
        assert_eq!(hub.refused(attic), Refused::TooMany);
        let again = hub.ask(ATTIC, &Ask::Home(keys(MAX_KEYS + 1)));
        assert_eq!(hub.refused(again), Refused::TooMany);
        for home in keys(MAX_HOMES - 2) {
            hub.tell(cellar, &Tell::AddHome(home));
            hub.say(cellar, HEARD);
        }
        hub.tell(cellar, &Tell::AddHome(print(CELLAR)));
        assert!(!hub.closed.contains_key(&cellar), "it is a home already");
        hub.tell(cellar, &Tell::AddHome(print(STRANGER)));
        assert_eq!((hub.refused(cellar), hub.homes.len()), (Refused::TooMany, MAX_HOMES));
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
        let attic = hub.home(ATTIC, [CELLAR, IPAD]);
        assert_eq!(hub.answers(watch), [Answer::Connected(prints([ATTIC]))]);
        hub.say(watch, HEARD);
        let again = hub.home(ATTIC, [IPAD]);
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
        let attic = hub.home(ATTIC, [CELLAR, IPAD]);
        let asking = hub.ask(IPAD, &Ask::Reach(print(ATTIC)));
        let wanted = hub.answers(attic).pop();
        let attic = hub.home(ATTIC, [CELLAR, IPAD]);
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
        let [proof, _] = greeting.take().expect("unused").ask(&key(ATTIC), &hub.name, answer, &Ask::Take(0)).expect("the hub's key");
        hub.say(ends[1].0, &proof);
        assert_eq!(hub.closed[&ends[1].0], Why::NotUnderstood);
        let greeting = ends[1].1.take().expect("unused");
        assert!(greeting.ask(&key(ATTIC), &print(STRANGER), &ends[1].2, &Ask::Take(0)).is_err(), "another hub's key");
    }

    #[test]
    fn a_program_that_forgot_goes_on() {
        let (mut hub, attic, cellar) = Program::lab();
        let (one, other) = hub.stream(IPAD, ATTIC, attic);
        let watch = hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        let waiting = hub.ask(CELLAR, &Ask::Reach(print(ATTIC)));
        let Some(Answer::Wanted { ticket }) = hub.answers(attic).pop() else { panic!("nobody is wanted") };
        let to_cellar = hub.stream(IPAD, CELLAR, cellar).0;
        hub.accept(cellar, [IPAD]);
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
        let from_attic = hub.ask(ATTIC, &Ask::Reach(print(CELLAR)));
        assert_eq!(hub.refused(from_attic), Refused::NotApproved, "it knows what the cellar accepts");
        hub.accept(cellar, []);
        assert_eq!(hub.closed[&to_cellar], Why::TakenOut);
    }

    #[test]
    fn a_home_whose_list_wasnt_kept_connects_again() {
        let (mut hub, attic, cellar) = Program::lab();
        hub.accepts.remove(&print(ATTIC));
        hub.kept.remove(&cellar);
        hub.forget();
        assert_eq!(hub.closed[&attic], Why::Left);
        assert_eq!(hub.accepts.len(), 0, "what a home said that went meanwhile is forgotten");
        hub.home(ATTIC, [IPAD]);
    }

    // A line has a key's first digits alone, as the log's examples in the README.
    #[test]
    fn a_log_line_cuts_keys_short() {
        let (mut hub, _, cellar) = Program::lab();
        hub.ask(IPAD, &Ask::Watch(prints([ATTIC])));
        hub.accept(cellar, [ATTIC]);
        let refused = hub.ask(IPAD, &Ask::Reach(print(CELLAR)));
        assert!(hub.closed.contains_key(&refused));
        let [place, ipad, by] = [&hub.name, &print(IPAD), &print(CELLAR)].map(|key| key.0[..12].to_owned());
        assert_eq!(
            hub.log.iter().map(|event| event.line(&hub.name, Some("now"))).collect::<Vec<_>>(),
            [
                format!(r#"{{"at":"now","place":"{place}","event":"connected","key":"{ipad}","as":"device"}}"#),
                format!(r#"{{"at":"now","place":"{place}","event":"taken_out","key":"{ipad}","by":"{by}","closed":0}}"#),
                format!(r#"{{"at":"now","place":"{place}","event":"refused","key":"{ipad}","why":"not_approved"}}"#),
            ]
        );
    }

    #[test]
    fn what_wasnt_kept_is_told_to_nobody() {
        let (mut hub, _, cellar) = Program::lab();
        let reaching = hub.ask(IPAD, &Ask::Reach(print(CELLAR)));
        let acts = crate::unkept(hub.place.message(cellar, &Tell::Accepts(prints([ATTIC])).write()));
        assert_eq!(acts, [Act::Close(reaching, Why::Refused)]);
    }
}
