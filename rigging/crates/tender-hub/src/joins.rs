use std::{
    collections::BTreeMap,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize};

use crate::message::{JOINED, LIMIT, Message, cost};

/// The connections being joined, and those that are. `C` is the program's own
/// name for one, which it never uses again.
#[derive(Debug)]
pub struct Joins<C> {
    waiting: BTreeMap<String, C>,
    joined: BTreeMap<C, Joined<C>>,
}

#[derive(Debug)]
struct Joined<C> {
    other: C,
    /// The cost of what was passed to this one and it hasn't said it took.
    untaken: usize,
    /// It sends no more of the stream.
    ended: bool,
    /// What was untaken before [`Joins::resume`] is not known.
    resumed: bool,
}

/// What the program does next, in order.
#[derive(Debug, Eq, PartialEq)]
pub enum Act<C> {
    /// Send it this message of the hub's own.
    Say(C, &'static [u8]),
    /// Send it the message just given, as it is.
    Pass(C),
    /// Close it. It is forgotten here already.
    Close(C, Why),
}

/// Why the hub closes a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    /// Both ends have ended the stream.
    Done,
    /// The other end went.
    Left,
    /// More waited for one of the two than may.
    SlowReader,
    /// One of the two sent what it may not.
    NotUnderstood,
}

impl Why {
    /// The WebSocket close code that says it.
    pub fn code(self) -> u16 {
        match self {
            Self::Done => 1000,
            Self::Left => 4000,
            Self::SlowReader => 4001,
            Self::NotUnderstood => 4002,
        }
    }

    /// Whether what still waits for it should reach it first.
    pub fn after_the_rest(self) -> bool {
        matches!(self, Self::Done | Self::Left)
    }
}

impl Display for Why {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Done => "done",
            Self::Left => "the other end left",
            Self::SlowReader => "too much waited for a reader",
            Self::NotUnderstood => "a message that an end may not send",
        })
    }
}

/// What to keep of a connection for [`Joins::resume`], by a program that loses
/// its memory while its connections last.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub enum Standing<C> {
    Waiting { ticket: String },
    Joined { other: C, ended: bool },
}

impl<C> Default for Joins<C> {
    fn default() -> Self {
        Self { waiting: BTreeMap::new(), joined: BTreeMap::new() }
    }
}

impl<C: Copy + Ord> Joins<C> {
    /// The second to come with a ticket is joined to the first.
    pub fn arrive(&mut self, ticket: &str, connection: C) -> Vec<Act<C>> {
        let Some(other) = self.waiting.remove(ticket) else {
            self.waiting.insert(ticket.to_owned(), connection);
            return Vec::new();
        };
        for (one, other) in [(connection, other), (other, connection)] {
            self.joined.insert(one, Joined { other, untaken: 0, ended: false, resumed: false });
        }
        vec![Act::Say(other, JOINED), Act::Say(connection, JOINED)]
    }

    pub fn message(&mut self, from: C, message: &[u8]) -> Vec<Act<C>> {
        let Some(sender) = self.joined.get_mut(&from) else {
            // Of one just closed, whose last words were on their way, or of one that must wait.
            return if self.forget_waiting(from) { vec![Act::Close(from, Why::NotUnderstood)] } else { Vec::new() };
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

    /// The connection is gone. One closed by [`Act::Close`] needs no telling.
    pub fn left(&mut self, connection: C) -> Vec<Act<C>> {
        self.forget_waiting(connection);
        let Some(Joined { other, .. }) = self.joined.remove(&connection) else { return Vec::new() };
        self.joined.remove(&other).map(|_| Act::Close(other, Why::Left)).into_iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.joined.is_empty()
    }

    pub fn standing(&self, connection: C) -> Option<Standing<C>> {
        if let Some(joined) = self.joined.get(&connection) {
            return Some(Standing::Joined { other: joined.other, ended: joined.ended });
        }
        self.waiting.iter().find(|(_, waiting)| **waiting == connection).map(|(ticket, _)| Standing::Waiting { ticket: ticket.clone() })
    }

    /// Goes on with connections that outlived this program's memory. What
    /// waited for them isn't counted, so up to twice [`LIMIT`] may wait.
    pub fn resume(connections: impl IntoIterator<Item = (C, Standing<C>)>) -> Self {
        let mut joins = Self::default();
        for (connection, standing) in connections {
            match standing {
                Standing::Waiting { ticket } => {
                    joins.waiting.insert(ticket, connection);
                }
                Standing::Joined { other, ended } => {
                    joins.joined.insert(connection, Joined { other, untaken: 0, ended, resumed: true });
                }
            }
        }
        joins
    }

    fn forget_waiting(&mut self, connection: C) -> bool {
        let before = self.waiting.len();
        self.waiting.retain(|_, waiting| *waiting != connection);
        self.waiting.len() != before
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
        assert_eq!(joins.arrive("t", 1), []);
        assert_eq!(joins.arrive("t", 2), [Act::Say(1, JOINED), Act::Say(2, JOINED)]);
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
                    Act::Say(..) => unreachable!("both are joined"),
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
        joins.arrive("u", 3);
        joins.arrive("u", 4);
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
        let mut joins = Joins::default();
        joins.arrive("t", 1);
        assert_eq!(joins.message(1, DATA), [Act::Close(1, Why::NotUnderstood)], "before it is joined");
        assert_eq!(joins.arrive("t", 2), [], "and it no longer waits");
    }

    #[test]
    fn one_that_goes_takes_the_other_with_it() {
        let mut joins = joined();
        assert_eq!(joins.left(1), [Act::Close(2, Why::Left)]);
        assert_eq!(joins.left(2), []);
        joins.arrive("t", 3);
        assert_eq!(joins.left(3), []);
        assert_eq!(joins.arrive("t", 4), [], "nobody waits with that ticket");
    }

    #[test]
    fn a_program_that_forgot_goes_on() {
        let mut joins = joined();
        joins.arrive("u", 3);
        joins.message(1, DATA);
        joins.message(1, &[2]);
        let kept = [1, 2, 3].map(|connection| (connection, joins.standing(connection).expect("known")));
        let mut joins = Joins::resume(kept);
        let taken = [&[1][..], &(cost(DATA) as u32).to_be_bytes()].concat();
        assert_eq!(joins.message(2, &taken), [Act::Pass(1)], "it was sent before");
        assert_eq!(joins.arrive("u", 4).len(), 2);
        assert_eq!(joins.message(2, &[2]), [Act::Pass(1), Act::Close(2, Why::Done), Act::Close(1, Why::Done)]);
    }
}
