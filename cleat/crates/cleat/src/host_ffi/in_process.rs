//! A session whose terminal this process runs.
use std::path::Path;

use cleat_client::ffi::{geometry_cell_size_to_backend, HostedSession, Wake};
use cleat_protocol::{
    clipboard::ClipboardEvent,
    protocol::ChildExit,
    provider::{
        DirtyState, TerminalGeometry, TerminalInputEvent, TerminalRenderUpdate, TerminalScrollbackExtent, TerminalScrollbarState,
        TerminalSnapshot, ViewportCommand, ViewportCommandOutcome,
    },
};

use super::{CleatSessionDesc, Program};
use crate::{
    host::actor::{PointerEvent, SessionActor, SessionCommand},
    runtime::{validate_program, RuntimeLayout, TerminalSize},
    session_runtime::SessionRuntime,
    vt,
};

pub(super) struct InProcessSession {
    pub(super) actor: SessionActor,
}

impl InProcessSession {
    pub(super) fn spawn(runtime_root: &Path, desc: CleatSessionDesc, geometry: TerminalGeometry, wake: &Wake) -> Result<Self, String> {
        let layout = RuntimeLayout::new(runtime_root.join(".embedded"));
        let program = Program::read(desc)?;
        let (vt_engine, colors) = (program.vt_engine, program.colors);
        vt::ensure_available(vt_engine)?;
        validate_program(program.command.as_deref(), program.argv.as_deref())?;
        let mut metadata = layout.create_session(program.id, vt_engine, program.cwd, program.command)?;
        metadata.argv = program.argv;
        metadata.record = desc.record;
        metadata.colors = colors;
        metadata.tags = program.tags;
        let (cols, rows) = (desc.cols.max(1), desc.rows.max(1));
        metadata.initial_size = TerminalSize { cols, rows };
        let session_dir = layout.session_dir(&metadata.id);
        let (cell_width_px, cell_height_px) = geometry_cell_size_to_backend(geometry);
        let actor = SessionActor::spawn(rows, wake.callback(), move || {
            let mut vt_engine = vt::make_vt_engine_with_colors(vt_engine, cols, rows, colors)?;
            vt_engine.set_cell_size(cell_width_px, cell_height_px)?;
            let mut runtime = SessionRuntime::spawn(session_dir, &metadata, vt_engine)?;
            runtime.resize(cols, rows)?;
            Ok(runtime)
        })
        .map_err(|err| err.replace("session actor", "in-process session actor"))?;
        actor.set_query_passthrough(false)?;
        actor.set_clipboard_target(Some(0))?;
        Ok(Self { actor })
    }

    pub(super) fn snapshot(&self) -> Option<TerminalSnapshot> {
        self.actor.request_result(|reply| SessionCommand::Snapshot { reply }).ok()
    }

    fn write(&self, bytes: Vec<u8>) -> Option<usize> {
        self.actor.request_result(|reply| SessionCommand::WriteInput { bytes, reply }).ok().map(|_| 1)
    }
}

impl HostedSession for InProcessSession {
    fn exit(&self) -> Option<ChildExit> {
        self.actor.observation().exit()
    }

    fn resize(&mut self, cols: u16, rows: u16) -> bool {
        self.actor.request_result(|reply| SessionCommand::Resize { cols, rows, reply }).is_ok()
    }

    fn set_cell_size(&mut self, cell_width_px: u32, cell_height_px: u32) -> bool {
        self.actor.request_result(|reply| SessionCommand::SetCellSize { cell_width_px, cell_height_px, reply }).is_ok()
    }

    fn input(&mut self, event: TerminalInputEvent) -> Option<usize> {
        match event {
            TerminalInputEvent::Key(event) => self.actor.key(0, event).ok(),
            TerminalInputEvent::Text(event) => self.write(event.text.into_bytes()),
            TerminalInputEvent::RawBytes(bytes) => self.write(bytes),
            TerminalInputEvent::Paste(event) => {
                self.actor.request_result(|reply| SessionCommand::Paste { text: event.text.into_bytes(), reply }).ok()
            }
            TerminalInputEvent::Mouse(event) => match PointerEvent::from(event) {
                PointerEvent::Wheel(event) => self.actor.request_result(|reply| SessionCommand::Wheel { event, reply }).ok(),
                PointerEvent::Mouse(event) => self.actor.request_result(|reply| SessionCommand::Mouse { source: 0, event, reply }).ok(),
            },
            TerminalInputEvent::Focus(_) | TerminalInputEvent::Resize(_) => Some(0),
        }
    }

    fn dirty(&self) -> DirtyState {
        self.actor.observation().dirty()
    }

    fn mark_observed(&mut self, generation: u64) -> bool {
        self.actor.request(|reply| SessionCommand::MarkObserved { generation, reply }, false)
    }

    fn render_update(&mut self) -> Option<TerminalRenderUpdate> {
        self.actor.request_result(|reply| SessionCommand::RenderUpdate { reply }).ok()
    }

    fn scrollback_extent(&self) -> TerminalScrollbackExtent {
        self.actor.request(
            |reply| SessionCommand::ScrollbackExtent { reply },
            TerminalScrollbackExtent { normal_scrollback_rows: 0, live_rows: 0, alternate_screen: false },
        )
    }

    fn scrollbar(&self) -> TerminalScrollbarState {
        self.actor.request(|reply| SessionCommand::ScrollbarState { reply }, TerminalScrollbarState::default())
    }

    fn scroll(&mut self, command: ViewportCommand) -> ViewportCommandOutcome {
        let moved = self.actor.request_result(|reply| SessionCommand::ScrollViewport { command, reply });
        moved.unwrap_or(ViewportCommandOutcome::Unsupported)
    }

    fn with_image_data(&self, image_id: u32, generation: u64, callback: Box<dyn FnMut(&[u8]) -> bool + Send>) -> bool {
        self.actor.request_result(|reply| SessionCommand::ImageResourceData { image_id, generation, callback, reply }).unwrap_or(false)
    }

    fn clipboard_supported(&self) -> bool {
        self.actor.clipboard().supported()
    }

    fn take_clipboard(&mut self) -> Option<ClipboardEvent> {
        self.actor.clipboard().lock().pop_for(0)
    }

    fn clipboard_dropped(&self) -> u64 {
        self.actor.clipboard().lock().queue.dropped
    }
}
