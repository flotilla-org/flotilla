//! The provisioning and crew kinds' load benchmarks (#3629 layers 2 and 6), each ignored by
//! default and run on its own, in release (the crew one also runs small, as an ordinary test):
//!
//! ```text
//! cargo test -p flotilla-provisioning --release --locked --test provisioning_bench provisioning:: -- --ignored --nocapture
//! cargo test -p flotilla-provisioning --release --locked --test provisioning_bench crew_bench:: -- --ignored --nocapture
//! ```
//!
//! Each reports its process's peak resident memory, so run one at a time.

mod crew_bench;
mod provisioning;
