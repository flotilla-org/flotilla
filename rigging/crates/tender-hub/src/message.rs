use std::{
    error::Error,
    fmt::{self, Display, Formatter},
};

/// The most that waits for one end, by [`cost`].
pub const LIMIT: usize = 256 * 1024;
/// The most bytes of the stream in one message.
pub const MAX_DATA: usize = 16 * 1024;
/// The hub's own first message to each end, once both are there.
pub const JOINED: &[u8] = &[3];

const DATA: u8 = 0;
const TAKEN: u8 = 1;
const END: u8 = 2;
/// What keeping a message costs beyond its bytes, so that many small ones count too.
const OVERHEAD: usize = 64;

/// What a message counts for while it waits.
pub fn cost(message: &[u8]) -> usize {
    message.len() + OVERHEAD
}

/// No message that one end of a pair may send.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotUnderstood;

impl Display for NotUnderstood {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a message that an end may not send")
    }
}

impl Error for NotUnderstood {}

/// What one end says to the other.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Message<'a> {
    Data(&'a [u8]),
    /// The sender has taken messages of this cost since it last said so.
    Taken(usize),
    /// The sender sends no more of the stream.
    End,
}

impl<'a> Message<'a> {
    pub(crate) fn read(message: &'a [u8]) -> Result<Self, NotUnderstood> {
        match message.split_first() {
            Some((&DATA, data)) if (1..=MAX_DATA).contains(&data.len()) => Ok(Self::Data(data)),
            Some((&TAKEN, count)) => {
                count.try_into().map(|count| Self::Taken(u32::from_be_bytes(count) as usize)).map_err(|_| NotUnderstood)
            }
            Some((&END, [])) => Ok(Self::End),
            _ => Err(NotUnderstood),
        }
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        match self {
            Self::Data(data) => [&[DATA], *data].concat(),
            Self::Taken(count) => [&[TAKEN], &(*count as u32).to_be_bytes()[..]].concat(),
            Self::End => vec![END],
        }
    }
}
