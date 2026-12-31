//! The status codes of the C ABI (`JS_STATUS_*` in jackstay.h).

pub type JsStatus = i32;

pub const JS_STATUS_OK: JsStatus = 0;
pub const JS_STATUS_EMPTY: JsStatus = 1;
pub const JS_STATUS_INVALID_ARGUMENT: JsStatus = 2;
pub const JS_STATUS_ERROR: JsStatus = 3;
pub const JS_STATUS_TIMEOUT: JsStatus = 4;
pub const JS_STATUS_CLOSED: JsStatus = 5;
pub const JS_STATUS_UNSUPPORTED: JsStatus = 6;
pub const JS_STATUS_INVALID_STATE: JsStatus = 7;
pub const JS_STATUS_HOLDING_LIMIT: JsStatus = 8;
pub const JS_STATUS_RECONFIGURATION: JsStatus = 9;
pub const JS_STATUS_MISS: JsStatus = 10;
pub const JS_STATUS_GAP: JsStatus = 11;
pub const JS_STATUS_CANCELLED: JsStatus = 12;
pub const JS_STATUS_STALE: JsStatus = 13;
pub const JS_STATUS_DRAINING: JsStatus = 14;
pub const JS_STATUS_DROPPED: JsStatus = 15;
pub const JS_STATUS_PAUSED_CAPACITY: JsStatus = 16;
pub const JS_STATUS_CAPACITY: JsStatus = 17;
pub const JS_STATUS_RECOVERY_REQUIRED: JsStatus = 18;
/// A Local Endpoint is already served; it is never shared or taken over.
pub const JS_STATUS_ADDRESS_IN_USE: JsStatus = 19;
/// A server or peer failed identity verification (owner or session).
pub const JS_STATUS_UNTRUSTED_PEER: JsStatus = 20;
/// A D3D11 producer refused a consumer whose device is on another adapter.
/// Nothing was admitted; attach again on the producer's adapter, or use a CPU
/// publication.
pub const JS_STATUS_ADAPTER_MISMATCH: JsStatus = 21;
