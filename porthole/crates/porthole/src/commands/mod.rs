pub mod agents;
pub mod attach;
pub mod attention;
pub mod capture_session;
pub mod click;
pub mod close;
pub mod content_rect;
pub mod displays;
pub mod focus;
pub mod info;
pub mod install;
pub mod interrupt;
pub mod key;
pub mod kwin;
pub mod launch;
pub mod mcp;
pub mod onboard;
pub mod place;
pub mod pointer;
pub mod publications;
pub mod record;
#[cfg(target_os = "macos")]
mod record_av_writer;
#[cfg(not(target_os = "macos"))]
mod record_av_writer_stub;
pub mod replace;
pub mod screenshot;
pub mod scroll;
pub mod search;
pub mod send;
pub mod send_keys;
pub mod status;
pub mod text;
pub mod track;
pub mod wait;

mod approvals;
mod permission_display;
