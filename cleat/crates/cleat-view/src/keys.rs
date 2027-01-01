use cleat_protocol::provider::{
    TerminalKey, TerminalKeyAction, TerminalKeyEvent, TerminalModifiers as Modifiers, TerminalNamedKey as Named,
};

/// A key as W3C's UI Events name it: what a browser gives, and what other
/// hosts can.
#[derive(Clone, Copy, Debug)]
pub struct KeyPress<'a> {
    /// What it means in the person's layout (`KeyboardEvent.key`).
    pub key: &'a str,
    /// Where it is (`KeyboardEvent.code`).
    pub code: &'a str,
    pub modifiers: Modifiers,
    /// The modifiers held chose the character rather than change the key.
    pub alt_graph: bool,
    pub repeat: bool,
}

/// What a key that went down is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Meaning {
    Program(TerminalKeyEvent),
    /// Screens to scroll by, down.
    Scroll(i64),
    Copy,
    SelectAll,
    /// The host's: a shortcut of its own, or text, which comes from its text
    /// field once it is composed.
    Host,
}

const CHORD: Modifiers = Modifiers::SHIFT.union(Modifiers::CTRL).union(Modifiers::ALT).union(Modifiers::SUPER);

fn named(key: &str) -> Option<Named> {
    Some(match key {
        "Enter" => Named::Enter,
        "Escape" => Named::Escape,
        "Backspace" => Named::Backspace,
        "Tab" => Named::Tab,
        "Delete" => Named::Delete,
        "Insert" => Named::Insert,
        "Home" => Named::Home,
        "End" => Named::End,
        "PageUp" => Named::PageUp,
        "PageDown" => Named::PageDown,
        "ArrowUp" => Named::ArrowUp,
        "ArrowDown" => Named::ArrowDown,
        "ArrowLeft" => Named::ArrowLeft,
        "ArrowRight" => Named::ArrowRight,
        _ => Named::Function(key.strip_prefix('F')?.parse().ok().filter(|number| (1..=25).contains(number))?),
    })
}

impl KeyPress<'_> {
    pub(crate) fn meaning(self, mac: bool) -> Meaning {
        let chord = self.modifiers & CHORD;
        let (shift, ctrl) = (Modifiers::SHIFT, Modifiers::CTRL);
        let key = self.key.to_ascii_lowercase();
        if chord.contains(Modifiers::SUPER) {
            return match &key[..] {
                "c" if mac && chord == Modifiers::SUPER => Meaning::Copy,
                "a" if mac && chord == Modifiers::SUPER => Meaning::SelectAll,
                _ => Meaning::Host,
            };
        }
        match self.key {
            "PageUp" if chord == shift => return Meaning::Scroll(-1),
            "PageDown" if chord == shift => return Meaning::Scroll(1),
            "Insert" if !mac && chord == shift => return Meaning::Host,
            _ if !mac && chord == ctrl | shift && key == "c" => return Meaning::Copy,
            _ if !mac && chord == ctrl | shift && key == "v" => return Meaning::Host,
            _ => {}
        }
        let mut scalars = self.key.chars();
        let key = match (named(self.key), scalars.next(), scalars.next()) {
            (Some(named), ..) => TerminalKey::Named(named),
            // On a Mac, Option types characters.
            (None, Some(scalar), None) if !self.alt_graph && (chord.contains(ctrl) || (chord.contains(Modifiers::ALT) && !mac)) => {
                TerminalKey::UnicodeScalar(u32::from(if chord.contains(shift) {
                    scalar.to_lowercase().next().unwrap_or(scalar)
                } else {
                    scalar
                }))
            }
            _ => return Meaning::Host,
        };
        Meaning::Program(TerminalKeyEvent {
            key,
            modifiers: self.modifiers,
            consumed_modifiers: Modifiers::empty(),
            action: if self.repeat { TerminalKeyAction::Repeat } else { TerminalKeyAction::Press },
            generated_text: None,
            platform_keycode: 0,
            physical_key: (!self.code.is_empty()).then(|| self.code.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str, modifiers: Modifiers, mac: bool) -> Meaning {
        KeyPress { key, code: "", modifiers, alt_graph: false, repeat: false }.meaning(mac)
    }

    fn program(key: &str, modifiers: Modifiers, mac: bool) -> Option<TerminalKey> {
        match press(key, modifiers, mac) {
            Meaning::Program(event) => Some(event.key),
            _ => None,
        }
    }

    #[test]
    fn text_is_left_to_the_text_field_and_commands_are_keys() {
        for mac in [false, true] {
            for (key, modifiers) in [
                ("a", Modifiers::empty()),
                ("A", Modifiers::SHIFT),
                ("é", Modifiers::empty()),
                ("Dead", Modifiers::empty()),
                ("Shift", Modifiers::SHIFT),
            ] {
                assert_eq!(press(key, modifiers, mac), Meaning::Host, "{key}");
            }
            assert_eq!(program("c", Modifiers::CTRL, mac), Some(TerminalKey::UnicodeScalar('c' as u32)));
            assert_eq!(program("Enter", Modifiers::empty(), mac), Some(TerminalKey::Named(Named::Enter)));
            assert_eq!(program("F12", Modifiers::SHIFT, mac), Some(TerminalKey::Named(Named::Function(12))));
        }
        assert_eq!(program("F", Modifiers::CTRL | Modifiers::SHIFT, false), Some(TerminalKey::UnicodeScalar('f' as u32)));
    }

    #[test]
    fn alt_is_a_command_but_not_where_it_types_characters() {
        assert_eq!(program("b", Modifiers::ALT, false), Some(TerminalKey::UnicodeScalar('b' as u32)));
        assert_eq!(press("∫", Modifiers::ALT, true), Meaning::Host);
        let at = KeyPress { key: "@", code: "KeyQ", modifiers: Modifiers::CTRL | Modifiers::ALT, alt_graph: true, repeat: false };
        assert_eq!(at.meaning(false), Meaning::Host);
    }

    #[test]
    fn each_platform_keeps_its_own_copy_and_paste() {
        let chord = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!((press("C", chord, false), press("V", chord, false)), (Meaning::Copy, Meaning::Host));
        assert_eq!((press("c", Modifiers::SUPER, true), press("v", Modifiers::SUPER, true)), (Meaning::Copy, Meaning::Host));
        assert_eq!(press("c", Modifiers::SUPER, false), Meaning::Host);
        assert!(program("v", Modifiers::CTRL, false).is_some());
        // A lock key held on is not part of a chord.
        assert_eq!(press("PageUp", Modifiers::SHIFT | Modifiers::CAPS_LOCK, true), Meaning::Scroll(-1));
    }
}
