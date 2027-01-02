use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
};

use serde::Serialize;
use tender_types::Fingerprint;

use crate::{
    log::Event,
    message::{JOINED, LIMIT, Message, cost},
};

/// The joined connections, and how much waits for each.
#[derive(Debug)]
pub(crate) struct Joins<C> {
    joined: BTreeMap<C, Joined<C>>,
}

#[derive(Debug)]
struct Joined<C> {
    other: C,
    /// The cost of what was passed to this one and it hasn't said it took.
    untaken: usize,
    /// It sends no more of the stream.
    ended: bool,
    /// What was untaken before the program forgot is not known.
    resumed: bool,
}

/// What the program does next, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Act<C> {
    /// Keep this before anything that follows. If that fails, do [`unkept`] in
    /// place of the rest.
    Store(Kept),
    /// Send it this message of the hub's own.
    Say(C, Vec<u8>),
    /// Send it the message just given, as it is.
    Pass(C),
    /// Close it. It is forgotten here already.
    Close(C, Why),
    /// What [`crate::Place::standing`] gives of it has changed.
    Keep(C),
    Log(Event),
}

/// What a fleet's store has of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kept {
    /// One more home.
    Home(Fingerprint),
    /// What a home accepts, in place of what it did. This and [`Kept::Gone`] are only
    /// for a program that loses its memory while its connections last.
    Accepts(Fingerprint, BTreeSet<Fingerprint>),
    /// That home's connection ended, and with it what it accepts. The rest goes on
    /// if this fails: nothing is read for a home that isn't connected.
    Gone(Fingerprint),
}

/// What to do of `acts` when something couldn't be kept: nobody is told that it
/// was. Close the connection that the message came from too, so that it says it again.
pub fn unkept<C>(acts: Vec<Act<C>>) -> Vec<Act<C>> {
    acts.into_iter().filter(|act| matches!(act, Act::Close(..))).collect()
}

/// Why the hub closes a connection.
#[derive(Serialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Both ends have ended the stream.
    Done,
    /// The other end went.
    Left,
    /// More waited for one of the two than may.
    SlowReader,
    /// One of the two sent what it may not.
    NotUnderstood,
    /// The hub said why in its last message.
    Refused,
    /// The home no longer accepts the other's key.
    TakenOut,
    /// The same home connected again.
    Replaced,
    /// Too many callers were greeting the hub at once.
    Crowded,
}

impl Why {
    /// The WebSocket close code that says it.
    pub fn code(self) -> u16 {
        match self {
            Self::Done => 1000,
            Self::Left => 4000,
            Self::SlowReader => 4001,
            Self::NotUnderstood => 4002,
            Self::Refused => 4003,
            Self::TakenOut => 4004,
            Self::Replaced => 4005,
            Self::Crowded => 4006,
        }
    }

    /// Whether what still waits for it should reach it first.
    pub fn after_the_rest(self) -> bool {
        matches!(self, Self::Done | Self::Left | Self::Refused)
    }
}

impl Display for Why {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Done => "done",
            Self::Left => "the other end left",
            Self::SlowReader => "too much waited for a reader",
            Self::NotUnderstood => "a message that an end may not send",
            Self::Refused => "refused",
            Self::TakenOut => "the home no longer accepts the key",
            Self::Replaced => "connected again",
            Self::Crowded => "too many callers at once",
        })
    }
}

impl<C> Default for Joins<C> {
    fn default() -> Self {
        Self { joined: BTreeMap::new() }
    }
}

impl<C: Copy + Ord> Joins<C> {
    /// Joins two, which are told so.
    pub fn join(&mut self, one: C, other: C) -> Vec<Act<C>> {
        for (one, other) in [(one, other), (other, one)] {
            self.joined.insert(one, Joined { other, untaken: 0, ended: false, resumed: false });
        }
        [one, other].map(|one| Act::Say(one, JOINED.to_vec())).into()
    }

    pub fn message(&mut self, from: C, message: &[u8]) -> Vec<Act<C>> {
        let Some(sender) = self.joined.get_mut(&from) else {
            // Of one just closed, whose last words were on their way.
            return Vec::new();
        };
        let other = sender.other;
        let allowed = match Message::read(message) {
            Ok(Message::Data(_)) => !sender.ended,
            Ok(Message::Taken(count)) => {
                let allowed = sender.resumed || count <= sender.untaken;
                sender.untaken = sender.untaken.saturating_sub(count);
                allowed
            }
            Ok(Message::End) => !std::mem::replace(&mut sender.ended, true),
            Err(_) => false,
        };
        if !allowed {
            return self.close(from, other, Why::NotUnderstood);
        }
        let sender_ended = sender.ended;
        let Some(receiver) = self.joined.get_mut(&other) else { return self.close(from, other, Why::Left) };
        receiver.untaken += cost(message);
        if receiver.untaken > LIMIT {
            return self.close(from, other, Why::SlowReader);
        }
        let mut acts = vec![Act::Pass(other)];
        if sender_ended && receiver.ended {
            acts.extend(self.close(from, other, Why::Done));
        }
        acts
    }

    /// The connection is gone, or is to go. Gives the other one.
    pub fn forget(&mut self, connection: C) -> Option<C> {
        let other = self.joined.remove(&connection)?.other;
        self.joined.remove(&other).map(|_| other)
    }

    /// The one it is joined to, and whether it has ended.
    pub fn standing(&self, connection: C) -> Option<(C, bool)> {
        self.joined.get(&connection).map(|joined| (joined.other, joined.ended))
    }

    /// Goes on with one that outlived the program's memory. What waited for it
    /// isn't counted, so up to twice [`LIMIT`] may wait.
    pub fn resume(&mut self, connection: C, other: C, ended: bool) {
        self.joined.insert(connection, Joined { other, untaken: 0, ended, resumed: true });
    }

    fn close(&mut self, one: C, other: C, why: Why) -> Vec<Act<C>> {
        [one, other].into_iter().filter(|connection| self.joined.remove(connection).is_some()).map(|one| Act::Close(one, why)).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use hegel::{TestCase, generators as gs};

    use super::*;
    use crate::{Flow, MAX_DATA, Received};

    const DATA: &[u8] = &[0, 7];

    fn joined() -> Joins<u8> {
        let mut joins = Joins::default();
        assert_eq!(joins.join(1, 2), [Act::Say(1, JOINED.to_vec()), Act::Say(2, JOINED.to_vec())]);
        joins
    }

    /// One end, as a program would be: it sends `left`, and reads when told to.
    #[derive(Default)]
    struct Program {
        flow: Flow,
        arriving: VecDeque<Vec<u8>>,
        left: usize,
        ended: bool,
        got: usize,
        got_end: bool,
    }

    impl Program {
        fn send(&mut self, most: usize) -> Option<Vec<u8>> {
            let size = self.left.min(self.flow.room()).min(most);
            self.left -= size;
            if size > 0 {
                return Some(self.flow.data(&vec![7; size]));
            }
            (self.left == 0 && !std::mem::replace(&mut self.ended, true)).then(|| self.flow.end())
        }

        fn read(&mut self) -> Option<Vec<u8>> {
            let message = self.arriving.pop_front()?;
            match self.flow.receive(&message).expect("understood") {
                Received::Data(data) => {
                    self.got += data.len();
                    self.flow.took(data);
                }
                Received::Room => {}
                Received::End => self.got_end = true,
            }
            self.flow.tell()
        }
    }

    // Two ends that keep to their room lose nothing and are never closed for
    // it, whoever is slow and however small the pieces, and what the hub holds
    // for each stays within the limit.
    #[hegel::test]
    fn whatever_the_pace_all_of_it_arrives(tc: TestCase) {
        let mut joins = joined();
        let sizes = [0, 1].map(|_| tc.draw(gs::integers::<usize>().max_value(3 * LIMIT)));
        let mut programs = sizes.map(|left| Program { left, ..Program::default() });
        let mut steps = tc.draw(gs::vecs(gs::integers::<usize>().max_value(3)).max_size(200)).into_iter();
        let most = tc.draw(gs::sampled_from(vec![100, 5000, MAX_DATA]));
        let mut done = false;
        let mut idle = 0;
        let mut turn = 0;
        while !done && idle < 4 {
            let step = steps.next().unwrap_or_else(|| {
                turn += 1;
                turn % 4
            });
            let side = step % 2;
            let message = if step < 2 { programs[side].send(most) } else { programs[side].read() };
            idle = if message.is_some() || turn == 0 || !programs.iter().all(|program| program.arriving.is_empty()) { 0 } else { idle + 1 };
            let Some(message) = message else { continue };
            for act in joins.message(side as u8 + 1, &message) {
                match act {
                    Act::Pass(_) => programs[1 - side].arriving.push_back(message.clone()),
                    Act::Close(_, why) => {
                        assert_eq!(why, Why::Done);
                        done = true;
                    }
                    _ => unreachable!("both are joined"),
                }
            }
            for program in &programs {
                assert!(program.arriving.iter().map(|message| cost(message)).sum::<usize>() <= LIMIT);
            }
        }
        for program in &mut programs {
            while !program.arriving.is_empty() {
                program.read();
            }
        }
        assert!(done && programs.iter().all(|program| program.got_end));
        assert_eq!([programs[1].got, programs[0].got], sizes);
    }

    #[test]
    fn what_goes_on_past_the_limit_closes_both_and_nobody_else() {
        let mut joins = joined();
        joins.join(3, 4);
        let message = [&[0][..], &[7; MAX_DATA]].concat();
        let mut passed = 0;
        let acts = loop {
            let acts = joins.message(1, &message);
            if acts != [Act::Pass(2)] {
                break acts;
            }
            passed += cost(&message);
        };
        assert_eq!(acts, [Act::Close(1, Why::SlowReader), Act::Close(2, Why::SlowReader)]);
        assert!(passed <= LIMIT && passed + cost(&message) > LIMIT);
        assert_eq!(joins.message(1, &message), [], "what was on its way goes nowhere");
        assert_eq!(joins.message(3, DATA), [Act::Pass(4)]);
    }

    #[test]
    fn small_messages_count_too() {
        let mut joins = joined();
        let passed = (0..).take_while(|_| joins.message(1, DATA) == [Act::Pass(2)]).count();
        assert!(passed <= LIMIT / cost(DATA));
    }

    #[test]
    fn what_an_end_may_not_send_closes_both() {
        let taken = |count: u32| [&[1][..], &count.to_be_bytes()].concat();
        let too_long = [&[0][..], &[7; MAX_DATA + 1]].concat();
        for message in [&[][..], &[0], &[9], &[1, 2], &[2, 2], JOINED, &taken(1), &too_long] {
            let closed = [Act::Close(1, Why::NotUnderstood), Act::Close(2, Why::NotUnderstood)];
            assert_eq!(joined().message(1, message), closed, "{message:?}");
        }
        let mut joins = joined();
        assert_eq!(joins.message(1, &[2]), [Act::Pass(2)]);
        assert_eq!(joins.message(1, DATA).len(), 2, "after its end");
    }

    #[test]
    fn a_program_that_forgot_goes_on() {
        let mut joins = joined();
        joins.message(1, DATA);
        joins.message(1, &[2]);
        let mut again = Joins::default();
        for connection in [1, 2] {
            let (other, ended) = joins.standing(connection).expect("joined");
            again.resume(connection, other, ended);
        }
        let taken = [&[1][..], &(cost(DATA) as u32).to_be_bytes()].concat();
        assert_eq!(again.message(2, &taken), [Act::Pass(1)], "it was sent before");
        assert_eq!(again.message(2, &[2]), [Act::Pass(1), Act::Close(2, Why::Done), Act::Close(1, Why::Done)]);
    }
}
