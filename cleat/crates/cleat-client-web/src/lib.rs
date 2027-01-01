//! A terminal on a web page, over a socket the page opens. It proves that
//! `cleat-client` attaches, shows a screen and types from a browser
//! (cleat#435); it is not a terminal to use.
//!
//! The page owns the WebSocket and the clock. It hands over what arrives and
//! the time, and does what [`Terminal::step`] says.

use std::time::Duration;

use cleat_client::{
    client::{Action, Client, Retry, Stream},
    handshake::{self, REMOTE_OUTPUT_CONTEXT},
    wire::{Received, Wire},
};
use cleat_protocol::{
    packet::{ChannelRole, PacketSubscribeRequest, DEFAULT_VIEW},
    protocol::{AttachmentIdentity, AttachmentKind},
    provider::{
        TerminalInputEvent, TerminalKey, TerminalKeyAction, TerminalKeyEvent, TerminalModifiers, TerminalNamedKey, TerminalRenderUpdate,
        TerminalRenderUpdateOpKind, TerminalResizeEvent, TerminalTextEvent,
    },
};
use wasm_bindgen::prelude::*;

/// What the page must do next.
#[wasm_bindgen]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Connect,
    Disconnect,
    /// Send [`Terminal::take_output`].
    Send,
}

#[wasm_bindgen]
pub struct Terminal {
    client: Client,
    wire: Option<Wire>,
    channel: u32,
    output: Vec<u8>,
    screen: Vec<String>,
}

fn at(now_ms: f64) -> Duration {
    Duration::from_secs_f64(now_ms.max(0.0) / 1000.0)
}

#[wasm_bindgen]
impl Terminal {
    /// A terminal showing `session`, once the page connects it.
    #[wasm_bindgen(constructor)]
    pub fn new(session: String, cols: u16, rows: u16) -> Result<Terminal, String> {
        let mut client = Client::new(Retry::Always);
        let size = TerminalResizeEvent { cols, rows, cell_width_px: 0.0, cell_height_px: 0.0 };
        let identity = AttachmentIdentity { kind: AttachmentKind::Principal, name: "browser".into() };
        let channel = client.attach(session, identity, Some((size, ChannelRole::Controller)))?;
        Ok(Self { client, wire: None, channel, output: Vec::new(), screen: vec![String::new(); usize::from(rows)] })
    }

    pub fn step(&mut self, now_ms: f64) -> Step {
        self.client.tick(at(now_ms));
        while let Some(action) = self.client.next_action() {
            match action {
                Action::Connect => return Step::Connect,
                Action::Disconnect => return Step::Disconnect,
                Action::Send(message) => match self.wire.as_mut().map(|wire| wire.encode(&message)) {
                    Some(Ok(bytes)) => self.output.extend(bytes),
                    Some(Err(_)) => return Step::Disconnect,
                    None => {}
                },
                // Another machine's files are not here to open.
                Action::OpenImage { channel, file } => self.client.image_opened(channel, &file, None),
            }
        }
        if self.output.is_empty() {
            Step::Wait
        } else {
            Step::Send
        }
    }

    /// When to step again if nothing happens before, in the page's time.
    pub fn deadline(&self) -> Option<f64> {
        self.client.deadline().map(|at| at.as_secs_f64() * 1000.0)
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// The page's socket is open.
    pub fn opened(&mut self) {
        let subscribe = handshake::offer(PacketSubscribeRequest { views: true, ..Default::default() });
        let (wire, first) = Wire::open(&subscribe, REMOTE_OUTPUT_CONTEXT);
        self.wire = Some(wire);
        self.output = first;
    }

    /// Bytes arrived. An error says why the page must close its socket.
    pub fn received(&mut self, now_ms: f64, bytes: &[u8]) -> Result<(), String> {
        let Some(wire) = &mut self.wire else {
            return Ok(());
        };
        for received in wire.receive(bytes).map_err(|err| err.into_reason())? {
            match received {
                Received::Connected(connected) => self.client.connected(at(now_ms), connected),
                Received::Message(message) => self.client.received(message),
                Received::InvalidImage(invalid) => self.client.received_invalid_image(invalid),
            }
        }
        while let Some(frame) = self.client.take_frame(self.channel, DEFAULT_VIEW) {
            self.show(&frame.update);
        }
        Ok(())
    }

    /// The page's socket closed, or never opened.
    pub fn closed(&mut self, now_ms: f64, reason: String) {
        self.wire = None;
        self.output.clear();
        if self.client.status().connected {
            self.client.disconnected(at(now_ms));
        } else {
            self.client.connect_failed(at(now_ms), reason);
        }
    }

    pub fn status(&self) -> String {
        match self.client.stream(self.channel, DEFAULT_VIEW) {
            Stream::Connecting => "connecting",
            Stream::Streaming => "streaming",
            Stream::Disconnected => "disconnected",
            Stream::Closed => "closed",
        }
        .into()
    }

    pub fn screen(&self) -> String {
        self.screen.join("\n")
    }

    pub fn text(&mut self, text: String) -> Result<(), String> {
        self.client.input(self.channel, DEFAULT_VIEW, TerminalInputEvent::Text(TerminalTextEvent { text }))
    }

    pub fn enter(&mut self) -> Result<(), String> {
        let key = TerminalKeyEvent {
            action: TerminalKeyAction::Press,
            key: TerminalKey::Named(TerminalNamedKey::Enter),
            modifiers: TerminalModifiers::empty(),
            consumed_modifiers: TerminalModifiers::empty(),
            generated_text: None,
            physical_key: None,
            platform_keycode: 0,
        };
        self.client.input(self.channel, DEFAULT_VIEW, TerminalInputEvent::Key(key))
    }
}

impl Terminal {
    fn show(&mut self, update: &TerminalRenderUpdate) {
        self.screen.resize(usize::from(update.rows), String::new());
        for op in &update.ops {
            if op.kind == TerminalRenderUpdateOpKind::ScrollCopy {
                let (from, to, count) = (usize::from(op.src_row), usize::from(op.dst_row), usize::from(op.row_count));
                if let Some(rows) = self.screen.get(from..from + count).map(<[String]>::to_vec) {
                    self.screen.iter_mut().skip(to).zip(rows).for_each(|(line, row)| *line = row);
                }
            }
            for row in &op.rows {
                let text: String =
                    row.cells.iter().map(|cell| cell.graphemes.first().and_then(|scalar| char::from_u32(*scalar)).unwrap_or(' ')).collect();
                if let Some(line) = self.screen.get_mut(usize::from(row.row)) {
                    *line = text.trim_end().to_owned();
                }
            }
        }
    }
}
