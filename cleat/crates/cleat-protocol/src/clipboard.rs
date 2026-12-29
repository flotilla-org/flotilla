//! Live clipboard writes, which are transient effects and never render or
//! replay state.
use std::{collections::VecDeque, io::Write};

use serde::{Deserialize, Serialize};

pub const MAX_CLIPBOARD_PAYLOAD: usize = 64 * 1024;
pub const MAX_CLIPBOARD_EVENTS: usize = 16;
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardEvent {
    /// A fresh identity for each hosting actor, never restored from recordings.
    pub session_epoch: [u8; 16],
    pub connection_epoch: u64,
    pub sequence: u64,
    /// Ghostty's normalized destination: standard=0, selection=1, primary=2.
    pub destination: u32,
    /// None clears the destination. Empty representations are unsupported,
    /// since OSC 52 cannot relay them distinctly from a clear.
    pub text: Option<String>,
}
impl ClipboardEvent {
    pub fn valid(&self) -> bool {
        self.destination <= 2 && self.text.as_ref().is_none_or(|s| !s.is_empty() && s.len() <= MAX_CLIPBOARD_PAYLOAD && !s.contains('\0'))
    }
    fn bytes(&self) -> usize {
        self.text.as_ref().map_or(0, String::len)
    }
    /// Encode one live event. Ghostty treats empty OSC 52 data as clear.
    pub fn write_osc52(&self, out: &mut impl Write) -> std::io::Result<()> {
        if !self.valid() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid clipboard event"));
        }
        let destination = b"csp"[self.destination as usize];
        out.write_all(&[0x1b, b']', b'5', b'2', b';', destination, b';'])?;
        match &self.text {
            None => {}
            Some(text) => {
                const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                for chunk in text.as_bytes().chunks(3) {
                    let a = chunk[0] as usize;
                    let b = chunk.get(1).copied().unwrap_or(0) as usize;
                    let c = chunk.get(2).copied().unwrap_or(0) as usize;
                    out.write_all(&[
                        ALPHABET[a >> 2],
                        ALPHABET[((a & 3) << 4) | (b >> 4)],
                        if chunk.len() > 1 { ALPHABET[((b & 15) << 2) | (c >> 6)] } else { b'=' },
                        if chunk.len() > 2 { ALPHABET[c & 63] } else { b'=' },
                    ])?;
                }
            }
        }
        out.write_all(b"\x1b\\")
    }
}

/// Events waiting for whoever delivers them, bounded in number and bytes.
#[derive(Debug, Default)]
pub struct ClipboardQueue {
    events: VecDeque<ClipboardEvent>,
    bytes: usize,
    pub dropped: u64,
}
impl ClipboardQueue {
    /// Drop newest on invalid input or either bound; never block the parser.
    pub fn push(&mut self, event: ClipboardEvent) -> bool {
        if !event.valid() || self.events.len() >= MAX_CLIPBOARD_EVENTS || self.bytes + event.bytes() > MAX_CLIPBOARD_BYTES {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        self.bytes += event.bytes();
        self.events.push_back(event);
        true
    }
    pub fn pop(&mut self) -> Option<ClipboardEvent> {
        let event = self.events.pop_front()?;
        self.bytes -= event.bytes();
        Some(event)
    }
    pub fn clear(&mut self) {
        self.dropped = self.dropped.saturating_add(self.events.len() as u64);
        self.events.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(text: Option<String>) -> ClipboardEvent {
        ClipboardEvent { session_epoch: [0; 16], connection_epoch: 0, sequence: 0, destination: 0, text }
    }
    #[test]
    fn queue_bounds_drop_newest_and_terminal_work_can_continue() {
        // Explicitly cross payload, event-count and byte bounds; clear events
        // cost zero payload bytes but must still consume an event slot.
        for payload in [0, 1, MAX_CLIPBOARD_PAYLOAD - 1, MAX_CLIPBOARD_PAYLOAD, MAX_CLIPBOARD_PAYLOAD + 1] {
            let mut queue = ClipboardQueue::default();
            let count_limit = MAX_CLIPBOARD_EVENTS.min(MAX_CLIPBOARD_BYTES.checked_div(payload).unwrap_or(MAX_CLIPBOARD_EVENTS));
            let mut accepted = 0;
            for _ in 0..MAX_CLIPBOARD_EVENTS + 2 {
                accepted += usize::from(queue.push(event(if payload == 0 { None } else { Some("x".repeat(payload)) })));
                assert!(queue.bytes <= MAX_CLIPBOARD_BYTES);
                assert!(queue.events.len() <= MAX_CLIPBOARD_EVENTS);
            }
            assert_eq!(accepted, if payload > MAX_CLIPBOARD_PAYLOAD { 0 } else { count_limit });
            assert_eq!(queue.dropped, (MAX_CLIPBOARD_EVENTS + 2 - accepted) as u64);
            for _ in 0..accepted {
                assert_eq!(queue.pop().unwrap().text.as_ref().map_or(0, String::len), payload);
            }
            assert!(queue.pop().is_none());
            assert!(queue.push(event(None)));
            assert_eq!(queue.pop().unwrap().text, None);
        }
        let mut queue = ClipboardQueue::default();
        assert!(!queue.push(event(Some("binary\0text".into()))));
    }
}
