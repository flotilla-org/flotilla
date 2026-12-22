//! Waiting for the views reads are answered from to hold some writes (#4662).

use flotilla_schema::Tokens;

/// Where a reader's reads are answered from, as far as each home it holds has reached: a reader
/// that must see some writes asks for their tokens first, and then reads.
#[async_trait::async_trait]
pub trait Reached: Send + Sync {
    /// Resolves once every write `tokens` name is held here. Woken by what moves the views, never
    /// on a timer.
    async fn at_least(&self, tokens: &Tokens);

    /// Whether reads here hold any of `home`'s writes: this home's own, or a home this host
    /// follows. [`Self::at_least`] a home that is not held never resolves.
    fn holds(&self, _home: &str) -> bool {
        true
    }
}
