//! A session with no program, for tests of a host.
use cleat_client::ffi::{HostedSession, Wake};
use cleat_protocol::{
    clipboard::ClipboardEvent,
    protocol::ChildExit,
    provider::{
        DirtyState, TerminalCell, TerminalCellFlags, TerminalCellWidth, TerminalCursor, TerminalCursorStyle, TerminalGeometry,
        TerminalInputEvent, TerminalKeyAction, TerminalRenderUpdate, TerminalRgb, TerminalScrollbackExtent, TerminalScrollbarState,
        TerminalSnapshot, TerminalViewportKind, ViewportCommand, ViewportCommandOutcome,
    },
    vt::TerminalModeState,
};

use crate::host::actor::ObservationState;

pub(super) struct MockSession {
    cols: u16,
    rows: u16,
    observation: ObservationState,
    input_count: u64,
    wake: Wake,
}

impl MockSession {
    pub(super) fn new(cols: u16, rows: u16, wake: Wake) -> Self {
        Self { cols, rows, observation: ObservationState::new(rows), input_count: 0, wake }
    }

    pub(super) fn snapshot(&self) -> TerminalSnapshot {
        let mut snapshot = mock_snapshot(self.cols, self.rows, self.observation.dirty(), self.input_count);
        self.observation.annotate_snapshot(&mut snapshot);
        snapshot
    }

    fn mark_full(&mut self) {
        if self.observation.mark_full(self.rows) {
            self.wake.notify();
        }
    }
}

impl HostedSession for MockSession {
    fn exit(&self) -> Option<ChildExit> {
        None
    }

    fn resize(&mut self, cols: u16, rows: u16) -> bool {
        (self.cols, self.rows) = (cols, rows);
        self.mark_full();
        true
    }

    fn set_cell_size(&mut self, _width_px: u32, _height_px: u32) -> bool {
        self.mark_full();
        true
    }

    fn input(&mut self, event: TerminalInputEvent) -> Option<usize> {
        let typed = match event {
            TerminalInputEvent::Key(key) => key.action != TerminalKeyAction::Release,
            TerminalInputEvent::Paste(paste) => !paste.text.is_empty(),
            TerminalInputEvent::Text(_) | TerminalInputEvent::RawBytes(_) => true,
            TerminalInputEvent::Mouse(_) | TerminalInputEvent::Focus(_) | TerminalInputEvent::Resize(_) => false,
        };
        if !typed {
            return Some(0);
        }
        self.input_count = self.input_count.saturating_add(1);
        if self.observation.mark_partial_rows([0]) {
            self.wake.notify();
        }
        Some(1)
    }

    fn dirty(&self) -> DirtyState {
        self.observation.dirty()
    }

    fn mark_observed(&mut self, generation: u64) -> bool {
        // Like the in-process actor: a stale observation that leaves the
        // session dirty re-arms the edge-triggered wake.
        let marked = self.observation.mark_observed(generation);
        if marked && self.observation.dirty() != DirtyState::Clean {
            self.wake.notify();
        }
        marked
    }

    fn render_update(&mut self) -> Option<TerminalRenderUpdate> {
        Some(TerminalRenderUpdate::from_snapshot(self.snapshot()))
    }

    fn scrollback_extent(&self) -> TerminalScrollbackExtent {
        TerminalScrollbackExtent { normal_scrollback_rows: 0, live_rows: self.rows, alternate_screen: false }
    }

    fn scrollbar(&self) -> TerminalScrollbarState {
        TerminalScrollbarState::for_live_viewport(TerminalViewportKind::LiveNormal, self.rows)
    }

    fn scroll(&mut self, _command: ViewportCommand) -> ViewportCommandOutcome {
        ViewportCommandOutcome::NoOp
    }

    fn with_image_data(&self, _image_id: u32, _generation: u64, _read: Box<dyn FnMut(&[u8]) -> bool + Send>) -> bool {
        false
    }

    fn clipboard_supported(&self) -> bool {
        false
    }

    fn take_clipboard(&mut self) -> Option<ClipboardEvent> {
        None
    }

    fn clipboard_dropped(&self) -> u64 {
        0
    }
}

pub(super) fn mock_snapshot(cols: u16, rows: u16, dirty: DirtyState, input_count: u64) -> TerminalSnapshot {
    let mut cells = Vec::with_capacity(cols as usize * rows as usize);
    for row in 0..rows {
        for col in 0..cols {
            let ch = if row == 0 && col < 5 {
                b"cleat"[col as usize] as u32
            } else if row == 1 && col < 4 {
                b"mock"[col as usize] as u32
            } else {
                ' ' as u32
            };
            cells.push(TerminalCell {
                graphemes: vec![ch],
                fg: TerminalRgb { r: 230, g: 230, b: 230 },
                bg: TerminalRgb { r: 0, g: 0, b: 0 },
                flags: if input_count > 0 { TerminalCellFlags::BOLD } else { TerminalCellFlags::empty() },
                width: TerminalCellWidth::Narrow,
                ..TerminalCell::default()
            });
        }
    }
    TerminalSnapshot {
        virtual_placements: Vec::new(),
        cols,
        rows,
        geometry: TerminalGeometry::default(),
        viewport_kind: TerminalViewportKind::LiveNormal,
        scrollback_offset_rows: 0,
        scrollbar: TerminalScrollbarState::for_live_viewport(TerminalViewportKind::LiveNormal, rows),
        terminal_modes: TerminalModeState::default(),
        render_generation: 0,
        cells,
        cursor: TerminalCursor {
            col: (input_count as u16) % cols,
            row: 0,
            visible: true,
            style: TerminalCursorStyle::Block,
            blink: false,
            wide_tail: false,
        },
        dirty,
        dirty_rows: Vec::new(),
    }
}
