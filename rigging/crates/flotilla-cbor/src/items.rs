//! A message too large to hold, written and read one item at a time.
//!
//! A writer sends [`map_head`] or [`array_head`], then each key, value or element encoded by
//! [`to_vec`](crate::to_vec); in canonical key order, the bytes are those `to_vec` gives the whole.
//! [`Items`] reads them back.

use std::io::Read;

use cbor2::core::{Encoder, Header};

use crate::{item_len, scan, Error, ErrorKind, Limits};

/// Bytes asked of the reader at a time.
const PIECE: usize = 64 * 1024;

/// What an array of `len` elements begins with.
pub fn array_head(len: usize) -> Vec<u8> {
    head(Header::Array(Some(len)))
}

/// What a map of `len` entries begins with.
pub fn map_head(len: usize) -> Vec<u8> {
    head(Header::Map(Some(len)))
}

fn head(header: Header) -> Vec<u8> {
    let mut head = Vec::new();
    Encoder::from(&mut head).push(header).expect("a vector takes every byte");
    head
}

/// Reads one message's items from `from`, holding no more than a piece of it or its largest item.
///
/// Each item is held to the profile and the limits alone, not the message as a whole: the caller
/// steps into the containers it knows, and finds a repeated key or bytes left over itself.
pub struct Items<'l, R> {
    from: R,
    limits: &'l Limits,
    held: Vec<u8>,
    /// Where in `held` the next item begins.
    at: usize,
}

impl<'l, R: Read> Items<'l, R> {
    pub fn new(from: R, limits: &'l Limits) -> Self {
        Self { from, limits, held: Vec::new(), at: 0 }
    }

    /// Steps into an array: how many elements follow.
    pub fn array(&mut self) -> Result<usize, Error> {
        match self.head()? {
            Header::Array(len) => self.count(len),
            _ => Err(Error::detail(ErrorKind::Schema, "not an array")),
        }
    }

    /// Steps into a map: how many entries follow, each a key and its value.
    pub fn map(&mut self) -> Result<usize, Error> {
        match self.head()? {
            Header::Map(len) => self.count(len),
            _ => Err(ErrorKind::NotAMap.into()),
        }
    }

    /// The next item's bytes, whole: what [`from_slice`](crate::from_slice) reads.
    pub fn item(&mut self) -> Result<&[u8], Error> {
        let len = loop {
            if let Some(len) = item_len(&self.held[self.at..], self.limits)? {
                break len;
            }
            self.more()?;
        };
        self.at += len;
        Ok(&self.held[self.at - len..self.at])
    }

    fn head(&mut self) -> Result<Header, Error> {
        loop {
            if let Some((header, len)) = scan::head(&self.held[self.at..])? {
                self.at += len;
                return Ok(header);
            }
            self.more()?;
        }
    }

    fn count(&self, len: Option<usize>) -> Result<usize, Error> {
        let len = len.ok_or(ErrorKind::IndefiniteLength)?;
        if len > self.limits.max_elements {
            return Err(Error::detail(ErrorKind::ElementLimit, format!("{len}, limit {}", self.limits.max_elements)));
        }
        Ok(len)
    }

    /// Reads on, as much again as is held of the item under way: one scanned again from its start
    /// each time it falls short is scanned a few times, however large it is.
    fn more(&mut self) -> Result<(), Error> {
        self.held.drain(..self.at);
        self.at = 0;
        let wanted = self.held.len().max(PIECE) as u64;
        match self.from.by_ref().take(wanted).read_to_end(&mut self.held)? {
            0 => Err(ErrorKind::Truncated.into()),
            _ => Ok(()),
        }
    }
}
