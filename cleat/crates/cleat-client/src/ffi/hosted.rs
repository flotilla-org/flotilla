use std::any::Any;

use cleat_protocol::{
    clipboard::ClipboardEvent,
    protocol::ChildExit,
    provider::{
        DirtyState, TerminalInputEvent, TerminalRenderUpdate, TerminalScrollbackExtent, TerminalScrollbarState, ViewportCommand,
        ViewportCommandOutcome,
    },
};

/// What a C caller does with an image's bytes, and whether it could.
pub type ImageReader = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// A session that runs in this process, behind the same handle as one a daemon
/// runs. Its handle always controls it.
pub trait HostedSession: Any {
    /// How the program ended, once it has.
    fn exit(&self) -> Option<ChildExit>;
    fn resize(&mut self, cols: u16, rows: u16) -> bool;
    fn set_cell_size(&mut self, width_px: u32, height_px: u32) -> bool;
    /// How many inputs the event came to, or `None` when it was refused.
    fn input(&mut self, event: TerminalInputEvent) -> Option<usize>;
    fn dirty(&self) -> DirtyState;
    fn mark_observed(&mut self, generation: u64) -> bool;
    fn render_update(&mut self) -> Option<TerminalRenderUpdate>;
    fn scrollback_extent(&self) -> TerminalScrollbackExtent;
    fn scrollbar(&self) -> TerminalScrollbarState;
    fn scroll(&mut self, command: ViewportCommand) -> ViewportCommandOutcome;
    /// What `read` says to an image's bytes. False when there is no such image.
    fn with_image_data(&self, image_id: u32, generation: u64, read: ImageReader) -> bool;
    fn clipboard_supported(&self) -> bool;
    fn take_clipboard(&mut self) -> Option<ClipboardEvent>;
    fn clipboard_dropped(&self) -> u64;
}
