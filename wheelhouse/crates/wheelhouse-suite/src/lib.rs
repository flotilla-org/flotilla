//! What Wheelhouse.app carries besides itself, and what it does with it on
//! a person's Mac: Tender.app, installed for the account, and the
//! command-line tools. docs/mac-app.md is the design.

mod bundle;
mod tender;
mod tools;
mod worker;

pub use bundle::{Bundle, Version, PROGRAMS, TENDER_PAYLOAD};
pub use tender::{TenderSetup, TenderState};
pub use tools::{is_socket_path, link_tool, link_tools, point, Linked};
pub use worker::Worker;
