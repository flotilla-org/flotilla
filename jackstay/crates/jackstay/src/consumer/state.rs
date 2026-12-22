//! What a consumer session reports to its viewer: copied out whole on every
//! snapshot, so every field is fixed-size and copying never allocates.

use std::fmt;

use crate::ffi_input::FtInputConfig;

/// UTF-8 text in a fixed buffer, NUL-terminated for C readers.
#[derive(Clone, Copy)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self { bytes: [0; N], len: 0 }
    }
}

impl<const N: usize> Text<N> {
    pub fn as_str(&self) -> &str {
        // Only `set` and `set_fmt` write, and both cut at a character boundary.
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }

    /// The text and its terminating NUL, exactly as a `char[N]` holds it.
    pub fn as_c_bytes(&self) -> &[u8; N] {
        &self.bytes
    }

    pub fn clear(&mut self) {
        self.bytes[0] = 0;
        self.len = 0;
    }

    /// Copy `text`, cut at a character boundary to fit.
    pub fn set(&mut self, text: &str) {
        self.clear();
        self.push(text);
    }

    /// Format in place, cut at a character boundary to fit.
    pub fn set_fmt(&mut self, args: fmt::Arguments<'_>) {
        self.clear();
        let _ = fmt::Write::write_fmt(self, args);
    }

    fn push(&mut self, text: &str) {
        let room = N - 1 - self.len;
        let mut take = text.len().min(room);
        while !text.is_char_boundary(take) {
            take -= 1;
        }
        self.bytes[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
        self.len += take;
        self.bytes[self.len] = 0;
    }
}

impl<const N: usize> fmt::Write for Text<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text);
        Ok(())
    }
}

impl<const N: usize> fmt::Debug for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// How frames arrive.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Path {
    #[default]
    None = 0,
    /// CPU publication.
    Cpu = 1,
    /// GPU textures imported on the viewer's device.
    Import = 2,
    /// GPU frames read back to the CPU.
    Readback = 3,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub connected: bool,
    pub connecting: bool,
    pub control: bool,
    pub resetting: bool,
    /// Both workers have finished; only a snapshot fills this in.
    pub stopped: bool,
    pub cleanup_confirmed: bool,
    pub input: FtInputConfig,
    pub media_status: Text<128>,
    pub input_status: Text<128>,
    /// How frames arrive and the producer's adapter. Empty before setup.
    pub path_status: Text<256>,
    pub path: Path,
    pub producer_adapter: u64,
    pub frame_version: u64,
    pub input_epoch: u64,
    pub pointer_epoch: u64,
    pub width: u32,
    pub height: u32,
    /// A frame remains in the mailbox after this snapshot; only a snapshot
    /// fills this in.
    pub frame_pending: bool,
    /// What the producer reports through its affordances track, when it
    /// offers one. `affordance_version` changes whenever any of it does.
    pub affordances: bool,
    pub ready: bool,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// Bit `1 << (verb - 1)` for each navigation verb the producer takes.
    pub navigation_capabilities: u32,
    pub window_title: Text<256>,
    pub page_title: Text<256>,
    pub url: Text<2048>,
    pub affordance_version: u64,
}

impl fmt::Debug for FtInputConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FtInputConfig")
            .field("modes", &self.modes)
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::Text;

    #[test]
    fn text_is_cut_at_a_character_boundary_and_stays_terminated() {
        let mut text = Text::<6>::default();
        text.set("abcd\u{e9}f");
        assert_eq!(text.as_str(), "abcd");
        assert_eq!(text.as_c_bytes()[4], 0);
        text.set_fmt(format_args!("{}{}", 12, "xyz"));
        assert_eq!(text.as_str(), "12xyz");
        text.set("");
        assert_eq!(text.as_str(), "");
    }
}
