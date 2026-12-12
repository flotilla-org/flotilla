use std::sync::Mutex;

use rand::{rngs::StdRng, Rng, SeedableRng};

/// Supplies the uniform draws admission makes: a requester's account (#3884) and each role's
/// model and harness (#4783). Tests fix the seed; production seeds from the operating system.
pub trait RandomSource: Send + Sync {
    /// A uniform draw from `0..bound`. `bound` is never zero.
    fn below(&self, bound: u32) -> u32;

    /// The seed the draws follow, where the source has one, for the draw's span.
    fn seed(&self) -> Option<u64> {
        None
    }
}

#[derive(Debug)]
pub struct SeededRandom {
    seed: u64,
    rng: Mutex<StdRng>,
}

impl SeededRandom {
    pub fn new(seed: u64) -> Self {
        Self { seed, rng: Mutex::new(StdRng::seed_from_u64(seed)) }
    }

    /// Seeded from the operating system, with the seed kept so a draw's span can name it.
    pub fn from_entropy() -> Self {
        Self::new(rand::rng().random())
    }
}

impl RandomSource for SeededRandom {
    fn below(&self, bound: u32) -> u32 {
        self.rng.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).random_range(0..bound)
    }

    fn seed(&self) -> Option<u64> {
        Some(self.seed)
    }
}
