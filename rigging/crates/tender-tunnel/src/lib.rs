//! One connection between two Tender instances that they encrypt themselves, so
//! that whatever carries it can neither read nor change it.
//!
//! It is TLS 1.3 with each end's own Tender key, as a raw public key
//! (RFC 7250): no certificates, and no weaker form that either end accepts.

mod tls;

pub use tls::{NotProven, accept, connect};
