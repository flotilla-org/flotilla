use crate::message::{LIMIT, MAX_DATA, Message, NotUnderstood, cost};

/// Data goes while this much or less is untaken. The rest of [`LIMIT`] is for
/// what the far end has taken and not yet said, and for `Taken` and `End`.
const ROOM: usize = LIMIT / 4 * 3;
/// An end says what it has taken once it is this much.
const TELL: usize = LIMIT / 8;

/// One end of a joined pair: what it may send, and what it has to say. Every
/// message it gives must be sent, in order.
#[derive(Debug, Default)]
pub struct Flow {
    untaken: usize,
    owed: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Received<'a> {
    /// Bytes of the stream. Say so with [`Flow::took`] once the program has them.
    Data(&'a [u8]),
    /// There may be more room to send.
    Room,
    /// The far end sends no more.
    End,
}

impl Flow {
    /// How many bytes the next message may carry; 0 until the far end takes some.
    pub fn room(&self) -> usize {
        ROOM.saturating_sub(self.untaken + cost(&[0])).min(MAX_DATA)
    }

    /// The message that carries `data`, which is not empty and fits in [`Flow::room`].
    pub fn data(&mut self, data: &[u8]) -> Vec<u8> {
        debug_assert!((1..=self.room()).contains(&data.len()), "no room for it");
        self.sent(Message::Data(data))
    }

    pub fn end(&mut self) -> Vec<u8> {
        self.sent(Message::End)
    }

    /// Reads a message from the far end. [`Flow::tell`] may have something to say then.
    pub fn receive<'a>(&mut self, message: &'a [u8]) -> Result<Received<'a>, NotUnderstood> {
        let received = match Message::read(message)? {
            Message::Data(data) => return Ok(Received::Data(data)),
            Message::Taken(count) => {
                self.untaken = self.untaken.checked_sub(count).ok_or(NotUnderstood)?;
                Received::Room
            }
            Message::End => Received::End,
        };
        self.owed += cost(message);
        Ok(received)
    }

    /// The program has the whole of a [`Received::Data`].
    pub fn took(&mut self, data: &[u8]) {
        self.owed += cost(&[0]) + data.len();
    }

    /// The message that says what was taken, once it is worth one.
    pub fn tell(&mut self) -> Option<Vec<u8>> {
        (self.owed >= TELL).then(|| {
            let taken = Message::Taken(self.owed);
            self.owed = 0;
            self.sent(taken)
        })
    }

    fn sent(&mut self, message: Message<'_>) -> Vec<u8> {
        let message = message.write();
        self.untaken += cost(&message);
        message
    }
}
