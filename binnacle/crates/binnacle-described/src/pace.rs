//! How a transport paces its tries, whichever one serves the requests.

use std::time::Duration;

/// How long to wait before opening a watch again: a delay of `initial`,
/// doubling to `max`, back to `initial` once a stream has stayed open for
/// `settle` after its `synced`. Each wait is drawn evenly from the upper
/// half of the delay, `[delay / 2, delay]` (equal jitter), so clients that
/// lost the same server do not all come back at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    /// How long a stream stays open after `synced` before the delay goes
    /// back to `initial`, so a server that fails right after it syncs is
    /// not reloaded at the shortest wait for ever.
    pub settle: Duration,
}

impl Default for Backoff {
    /// 250 ms doubling to 10 s, back to 250 ms after 10 s synced.
    fn default() -> Self {
        Backoff {
            initial: Duration::from_millis(250),
            max: Duration::from_secs(10),
            settle: Duration::from_secs(10),
        }
    }
}

/// How a verb's command is followed: each read `every` after the request
/// for it, until `within` has passed since the run's first, when the run
/// is given up as [`crate::Event::Lost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Follow {
    pub every: Duration,
    pub within: Duration,
}

impl Default for Follow {
    /// A read a second, for five minutes.
    fn default() -> Self {
        Follow {
            every: Duration::from_secs(1),
            within: Duration::from_secs(300),
        }
    }
}

/// How many failed attempts in a row a verb's request retries when a host
/// says nothing else. The server takes the invocation id as the run's
/// identity, so a repeat does nothing new
/// ([`rigging_verbs`' `Invocation`](https://github.com/flotilla-org/rigging/blob/main/crates/rigging-verbs/src/wire.rs)):
/// retrying one the server may have taken is safe.
pub const VERB_RETRIES: u32 = 2;

/// A wait drawn from `[delay / 2, delay]` with `random`.
pub fn jitter(random: &mut u64, delay: Duration) -> Duration {
    let half = delay / 2;
    let span = (delay - half).as_nanos().min(u64::MAX as u128) as u64;
    half + Duration::from_nanos(splitmix(random) % span.saturating_add(1))
}

/// The next of a SplitMix64 sequence: enough to spread waits, not secret.
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_jitter_draws_splitmix64() {
        // The reference sequence from seed 0.
        let mut state = 0;
        let draws: Vec<u64> = (0..3).map(|_| super::splitmix(&mut state)).collect();
        assert_eq!(
            draws,
            [0xE220A8397B1DCDAF, 0x6E789E6AA1B965F4, 0x06C45D188009454F]
        );
    }
}
