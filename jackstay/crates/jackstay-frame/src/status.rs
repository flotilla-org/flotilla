//! The status codes of the C ABI (`FT_STATUS_*` in capture_transfer.h).

pub type FtStatus = i32;

pub const FT_STATUS_OK: FtStatus = 0;
pub const FT_STATUS_EMPTY: FtStatus = 1;
pub const FT_STATUS_INVALID_ARGUMENT: FtStatus = 2;
pub const FT_STATUS_ERROR: FtStatus = 3;
pub const FT_STATUS_TIMEOUT: FtStatus = 4;
pub const FT_STATUS_CLOSED: FtStatus = 5;
pub const FT_STATUS_UNSUPPORTED: FtStatus = 6;
pub const FT_STATUS_INVALID_STATE: FtStatus = 7;
pub const FT_STATUS_HOLDING_LIMIT: FtStatus = 8;
pub const FT_STATUS_RECONFIGURATION: FtStatus = 9;
pub const FT_STATUS_MISS: FtStatus = 10;
pub const FT_STATUS_GAP: FtStatus = 11;
pub const FT_STATUS_CANCELLED: FtStatus = 12;
pub const FT_STATUS_STALE: FtStatus = 13;
pub const FT_STATUS_DRAINING: FtStatus = 14;
pub const FT_STATUS_DROPPED: FtStatus = 15;
pub const FT_STATUS_PAUSED_CAPACITY: FtStatus = 16;
pub const FT_STATUS_CAPACITY: FtStatus = 17;
pub const FT_STATUS_RECOVERY_REQUIRED: FtStatus = 18;
/// A Local Endpoint is already served; it is never shared or taken over.
pub const FT_STATUS_ADDRESS_IN_USE: FtStatus = 19;
/// A server or peer failed identity verification (owner or session).
pub const FT_STATUS_UNTRUSTED_PEER: FtStatus = 20;
/// A D3D11 producer refused a consumer whose device is on another adapter.
/// Nothing was admitted; attach again on the producer's adapter, or use a CPU
/// publication.
pub const FT_STATUS_ADAPTER_MISMATCH: FtStatus = 21;
