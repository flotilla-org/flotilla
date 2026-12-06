//! Where a write landed, so a reader that must see it can ask for a view that has.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A write's home and the home sequence it took. A view of that home at or past `position` holds
/// the write.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Token {
    pub home: String,
    pub position: u64,
}

impl Token {
    pub fn new(home: impl Into<String>, position: u64) -> Self {
        Self { home: home.into(), position }
    }
}

/// The furthest position a reader asks for at each home: a read at least this far along sees
/// every write the tokens name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tokens(BTreeMap<String, u64>);

impl Tokens {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for `token` too: each home keeps its furthest position.
    pub fn add(&mut self, token: Token) {
        let position = self.0.entry(token.home).or_default();
        *position = (*position).max(token.position);
    }

    /// Asks for everything `other` asks for too.
    pub fn merge(&mut self, other: Tokens) {
        for (home, position) in other.0 {
            self.add(Token { home, position });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each home and the position asked for there.
    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.0.iter().map(|(home, position)| (home.as_str(), *position))
    }

    /// Whether a view whose position at each home `at` gives has reached every token.
    pub fn reached(&self, mut at: impl FnMut(&str) -> u64) -> bool {
        self.0.iter().all(|(home, position)| at(home) >= *position)
    }
}

impl From<Token> for Tokens {
    fn from(token: Token) -> Self {
        let mut tokens = Tokens::new();
        tokens.add(token);
        tokens
    }
}

impl FromIterator<Token> for Tokens {
    fn from_iter<I: IntoIterator<Item = Token>>(tokens: I) -> Self {
        let mut all = Tokens::new();
        tokens.into_iter().for_each(|token| all.add(token));
        all
    }
}

impl Extend<Token> for Tokens {
    fn extend<I: IntoIterator<Item = Token>>(&mut self, tokens: I) {
        tokens.into_iter().for_each(|token| self.add(token));
    }
}
