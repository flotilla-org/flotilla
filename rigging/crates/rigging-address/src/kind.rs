use std::fmt;

use crate::Error;

/// The kind of a segment: the token before its `:`.
///
/// Kinds are open. A publisher declares its own as constants, checked when they compile, and
/// [`Kind::read`] takes one off the wire. A token is a lowercase letter, then lowercase letters,
/// digits and `-`, and is no [`Qualifier`].
///
/// ```
/// # use rigging_address::Kind;
/// const PUBLICATION: Kind = Kind::new("publication");
/// assert_eq!(Kind::read("publication"), Ok(PUBLICATION));
/// ```
///
/// ```compile_fail
/// # use rigging_address::Kind;
/// const ABOUT: Kind = Kind::new("about");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Kind<'a>(&'a str);

impl Kind<'static> {
    /// Declares a kind. Panics, at compile time in a constant, on a token that cannot be one.
    pub const fn new(token: &'static str) -> Self {
        assert!(is_kind(token), "a kind is a lowercase letter, then lowercase letters, digits and `-`, and is not reserved");
        Self(token)
    }
}

impl<'a> Kind<'a> {
    /// The kind `token` names, whether or not this program knows it.
    pub fn read(token: &'a str) -> Result<Self, Error> {
        if is_kind(token) { Ok(Self(token)) } else { Err(Error::InvalidKind(token.to_owned())) }
    }

    pub const fn as_str(self) -> &'a str {
        self.0
    }
}

impl fmt::Display for Kind<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

const fn is_kind(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() || Qualifier::read(token).is_some() {
        return false;
    }
    let mut index = 1;
    while index < bytes.len() {
        if !matches!(bytes[index], b'a'..=b'z' | b'0'..=b'9' | b'-') {
            return false;
        }
        index += 1;
    }
    true
}

/// The reserved token that may end an address: `…/artifact:review/about:<subject>`. It says what
/// the segment before it is about, so the address's kind is that segment's. Its value is any
/// non-empty text; a subject that is itself an address is that address's canonical text, encoded
/// as one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Qualifier {
    /// `about:`, the spelling every publisher writes.
    About,
    /// `of:`, which flotilla's artifact addresses ended in before `about:`. Reserved so that every
    /// reader finds the kind of one it still holds; nothing writes it.
    Of,
}

impl Qualifier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Qualifier::About => "about",
            Qualifier::Of => "of",
        }
    }

    /// The qualifier `token` spells, if it is one.
    pub const fn read(token: &str) -> Option<Self> {
        match token.as_bytes() {
            b"about" => Some(Qualifier::About),
            b"of" => Some(Qualifier::Of),
            _ => None,
        }
    }
}

impl fmt::Display for Qualifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
