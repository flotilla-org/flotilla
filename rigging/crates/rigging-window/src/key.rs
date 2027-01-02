use bitflags::bitflags;

bitflags! {
    /// Modifier keys held.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Mods: u8 {
        const SHIFT = 1;
        const CTRL = 2;
        const ALT = 4;
        /// Command on a Mac or an iPad.
        const SUPER = 8;
    }
}

/// Which key, by its place on the keyboard: its number on the USB keyboard
/// page. The letter is what a US keyboard has there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyCode(pub u16);

macro_rules! key_codes {
    ($($(#[$doc:meta])* $name:ident = $code:literal,)*) => { impl KeyCode { $($(#[$doc])* pub const $name: KeyCode = KeyCode($code);)* } };
}

key_codes! {
    UNKNOWN = 0x00,
    A = 0x04, B = 0x05, C = 0x06, D = 0x07, E = 0x08, F = 0x09, G = 0x0a, H = 0x0b, I = 0x0c,
    J = 0x0d, K = 0x0e, L = 0x0f, M = 0x10, N = 0x11, O = 0x12, P = 0x13, Q = 0x14, R = 0x15,
    S = 0x16, T = 0x17, U = 0x18, V = 0x19, W = 0x1a, X = 0x1b, Y = 0x1c, Z = 0x1d,
    DIGIT_1 = 0x1e, DIGIT_2 = 0x1f, DIGIT_3 = 0x20, DIGIT_4 = 0x21, DIGIT_5 = 0x22,
    DIGIT_6 = 0x23, DIGIT_7 = 0x24, DIGIT_8 = 0x25, DIGIT_9 = 0x26, DIGIT_0 = 0x27,
    ENTER = 0x28, ESCAPE = 0x29, BACKSPACE = 0x2a, TAB = 0x2b, SPACE = 0x2c,
    MINUS = 0x2d, EQUAL = 0x2e, LEFT_BRACKET = 0x2f, RIGHT_BRACKET = 0x30, BACKSLASH = 0x31,
    SEMICOLON = 0x33, QUOTE = 0x34, BACKQUOTE = 0x35, COMMA = 0x36, PERIOD = 0x37, SLASH = 0x38,
    CAPS_LOCK = 0x39,
    F1 = 0x3a, F2 = 0x3b, F3 = 0x3c, F4 = 0x3d, F5 = 0x3e, F6 = 0x3f,
    F7 = 0x40, F8 = 0x41, F9 = 0x42, F10 = 0x43, F11 = 0x44, F12 = 0x45,
    INSERT = 0x49, HOME = 0x4a, PAGE_UP = 0x4b, DELETE = 0x4c, END = 0x4d, PAGE_DOWN = 0x4e,
    RIGHT = 0x4f, LEFT = 0x50, DOWN = 0x51, UP = 0x52,
    NUM_LOCK = 0x53, NUM_DIVIDE = 0x54, NUM_MULTIPLY = 0x55, NUM_SUBTRACT = 0x56, NUM_ADD = 0x57,
    NUM_ENTER = 0x58, NUM_1 = 0x59, NUM_2 = 0x5a, NUM_3 = 0x5b, NUM_4 = 0x5c, NUM_5 = 0x5d,
    NUM_6 = 0x5e, NUM_7 = 0x5f, NUM_8 = 0x60, NUM_9 = 0x61, NUM_0 = 0x62, NUM_PERIOD = 0x63,
    /// The extra key by the left Shift of European keyboards.
    INTERNATIONAL_BACKSLASH = 0x64, NUM_EQUAL = 0x67,
    F13 = 0x68, F14 = 0x69, F15 = 0x6a, F16 = 0x6b, F17 = 0x6c, F18 = 0x6d,
    F19 = 0x6e, F20 = 0x6f, F21 = 0x70, F22 = 0x71, F23 = 0x72, F24 = 0x73,
    LEFT_CTRL = 0xe0, LEFT_SHIFT = 0xe1, LEFT_ALT = 0xe2, LEFT_SUPER = 0xe3,
    RIGHT_CTRL = 0xe4, RIGHT_SHIFT = 0xe5, RIGHT_ALT = 0xe6, RIGHT_SUPER = 0xe7,
}

impl KeyCode {
    /// The modifier this key is, if it is one.
    pub fn modifier(self) -> Option<Mods> {
        Some(match self {
            Self::LEFT_CTRL | Self::RIGHT_CTRL => Mods::CTRL,
            Self::LEFT_SHIFT | Self::RIGHT_SHIFT => Mods::SHIFT,
            Self::LEFT_ALT | Self::RIGHT_ALT => Mods::ALT,
            Self::LEFT_SUPER | Self::RIGHT_SUPER => Mods::SUPER,
            _ => return None,
        })
    }
}

/// What a key means in the user's keyboard layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Key {
    /// With Shift, and without the other modifiers.
    Char(char),
    F(u8),
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    CapsLock,
    NumLock,
    Shift,
    Ctrl,
    Alt,
    Super,
    #[default]
    Unknown,
}

impl Key {
    /// `typed` is what the layout has on it, for a key that isn't the same on
    /// every keyboard.
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
    pub(crate) fn meaning(code: KeyCode, typed: &str) -> Key {
        match code {
            KeyCode::ENTER | KeyCode::NUM_ENTER => Key::Enter,
            KeyCode::ESCAPE => Key::Escape,
            KeyCode::BACKSPACE => Key::Backspace,
            KeyCode::DELETE => Key::Delete,
            KeyCode::TAB => Key::Tab,
            KeyCode::LEFT => Key::Left,
            KeyCode::RIGHT => Key::Right,
            KeyCode::UP => Key::Up,
            KeyCode::DOWN => Key::Down,
            KeyCode::HOME => Key::Home,
            KeyCode::END => Key::End,
            KeyCode::PAGE_UP => Key::PageUp,
            KeyCode::PAGE_DOWN => Key::PageDown,
            KeyCode::INSERT => Key::Insert,
            KeyCode::CAPS_LOCK => Key::CapsLock,
            KeyCode::NUM_LOCK => Key::NumLock,
            KeyCode(0x3a..=0x45) => Key::F((code.0 - 0x3a) as u8 + 1),
            KeyCode(0x68..=0x73) => Key::F((code.0 - 0x68) as u8 + 13),
            _ => match code.modifier() {
                Some(Mods::SHIFT) => Key::Shift,
                Some(Mods::CTRL) => Key::Ctrl,
                Some(Mods::ALT) => Key::Alt,
                Some(_) => Key::Super,
                None => typed.chars().next().filter(|c| types(*c)).map_or(Key::Unknown, Key::Char),
            },
        }
    }
}

/// Whether a character a key press carries is text. Apple's systems give
/// arrows and function keys characters of their own, from U+F700.
pub(crate) fn types(c: char) -> bool {
    !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&c)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeySet([u64; 4]);

impl KeySet {
    pub fn contains(&self, code: KeyCode) -> bool {
        code.0 < 256 && self.0[code.0 as usize / 64] >> (code.0 % 64) & 1 == 1
    }

    /// Says whether it was in the set. The unknown key never is.
    pub fn set(&mut self, code: KeyCode, held: bool) -> bool {
        let was = self.contains(code);
        if code.0 < 256 && code != KeyCode::UNKNOWN {
            let bit = 1 << (code.0 % 64);
            let word = &mut self.0[code.0 as usize / 64];
            *word = if held { *word | bit } else { *word & !bit };
        }
        was
    }

    pub fn clear_modifiers(&mut self) {
        for code in 0xe0..=0xe7 {
            self.set(KeyCode(code), false);
        }
    }
}
