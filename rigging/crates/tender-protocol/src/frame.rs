use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    mem::take,
};

use serde::{Serialize, de::DeserializeOwned};

const MAX_BODY: usize = 64 * 1024;
const LENGTH: usize = size_of::<u32>();

/// Bytes that are no message, or a message that makes none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotAFrame {
    TooLarge,
    /// Not the JSON of the message expected.
    Unreadable(String),
}

impl Display for NotAFrame {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("control frame too large"),
            Self::Unreadable(detail) => f.write_str(detail),
        }
    }
}

impl Error for NotAFrame {}

/// The whole frame of `message`: its length, then its JSON.
pub fn encode(message: &impl Serialize) -> Result<Vec<u8>, NotAFrame> {
    let body = serde_json::to_vec(message).map_err(|error| NotAFrame::Unreadable(error.to_string()))?;
    if body.len() > MAX_BODY {
        return Err(NotAFrame::TooLarge);
    }
    Ok([&(body.len() as u32).to_be_bytes(), &body[..]].concat())
}

/// The message in a frame's body, as [`Frames`] gives it.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, NotAFrame> {
    serde_json::from_slice(body).map_err(|error| NotAFrame::Unreadable(error.to_string()))
}

/// Puts frames together from the bytes of a stream, in pieces of any size. It
/// says how many it still needs, so that a reader never takes bytes that
/// follow the last frame and belong to the service.
#[derive(Debug, Default)]
pub struct Frames {
    /// The body's length, once all of it has come.
    length: Option<usize>,
    bytes: Vec<u8>,
}

impl Frames {
    /// The most bytes to read next; never 0.
    pub fn wants(&self) -> usize {
        self.length.unwrap_or(LENGTH) - self.bytes.len()
    }

    /// Takes up to [`Frames::wants`] bytes, and gives a frame's body once it is whole.
    pub fn take(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, NotAFrame> {
        debug_assert!(bytes.len() <= self.wants(), "more bytes than asked for");
        self.bytes.extend_from_slice(bytes);
        if self.length.is_none() {
            let Ok(length) = self.bytes[..].try_into().map(u32::from_be_bytes) else { return Ok(None) };
            if length as usize > MAX_BODY {
                return Err(NotAFrame::TooLarge);
            }
            self.length = Some(length as usize);
            self.bytes.clear();
        }
        if self.length != Some(self.bytes.len()) {
            return Ok(None);
        }
        self.length = None;
        Ok(Some(take(&mut self.bytes)))
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    // However a stream is cut up, its frames come out whole and in order, and
    // what follows the last is never taken.
    #[hegel::test]
    fn frames_come_out_of_any_pieces(tc: TestCase) {
        let messages: Vec<String> = tc.draw(gs::vecs(gs::text().max_size(40)).min_size(1).max_size(5));
        let mut stream: Vec<u8> = messages.iter().flat_map(|message| encode(message).expect("a frame")).collect();
        stream.extend_from_slice(b"the service's");
        let (mut frames, mut read, mut rest) = (Frames::default(), Vec::new(), &stream[..]);
        while read.len() < messages.len() {
            let size = tc.draw(gs::integers::<usize>().min_value(1).max_value(frames.wants()));
            let (piece, after) = rest.split_at(size);
            rest = after;
            if let Some(body) = frames.take(piece).expect("a frame") {
                read.push(decode::<String>(&body).expect("text"));
            }
        }
        assert_eq!((read, rest), (messages, &b"the service's"[..]));
    }

    // A frame over the bound is neither written nor waited for.
    #[test]
    fn a_frame_is_bounded() {
        assert!(encode(&"x".repeat(MAX_BODY - 2)).is_ok());
        assert_eq!(encode(&"x".repeat(MAX_BODY - 1)), Err(NotAFrame::TooLarge));
        assert_eq!(Frames::default().take(&(MAX_BODY as u32 + 1).to_be_bytes()), Err(NotAFrame::TooLarge));
        assert_eq!(Frames::default().take(&[0; 4]), Ok(Some(Vec::new())));
    }
}
