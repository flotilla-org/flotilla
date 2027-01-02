use std::ops::Range;

use crate::{Key, KeyCode, Mods, Point, Rect};

/// Something the system's text input writes in: a text field, or a
/// terminal's cursor. The system asks and writes between turns, whenever it
/// likes, and asks for what the last turn left.
///
/// Offsets count UTF-16 units, as Apple's and Windows' do. Rects and points
/// are in the window.
///
/// Every method may change the implementer, as many lay text out only when
/// they are asked where it is.
pub trait TextInput {
    fn state(&mut self) -> TextState;
    /// Appends what there is of `range` to `out`, and says how much that is.
    fn text(&mut self, range: Range<u32>, out: &mut String) -> Range<u32>;
    /// Where the first line of `range` is, and how much of it that is.
    fn rect(&mut self, range: Range<u32>) -> (Rect, Range<u32>);
    fn index_at(&mut self, at: Point) -> u32;
    /// Finished text, over `over`, else over the marked text, else over the
    /// selection.
    fn insert(&mut self, text: &str, over: Option<Range<u32>>);
    /// Half-typed text, over the same. `selected`, and the `clause` being
    /// converted, are within `text`. Empty text ends it.
    fn mark(&mut self, text: &str, selected: Range<u32>, clause: Option<Range<u32>>, over: Option<Range<u32>>);
    /// Keeps the marked text as it stands.
    fn finish(&mut self);
    fn select(&mut self, range: Range<u32>);
    /// Erases the selection, or the character before the caret.
    fn delete_back(&mut self);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextState {
    /// Another id is another input.
    pub id: u64,
    /// Changes with the text, the selection or the marked text.
    pub revision: u64,
    pub kind: TextKind,
    pub len: u32,
    pub selected: Range<u32>,
    /// Half-typed text.
    pub marked: Option<Range<u32>>,
    pub caret: Rect,
}

/// What is typed, which picks the on-screen keyboard and whether it corrects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextKind {
    #[default]
    Prose,
    /// Nothing corrected or capitalised: a terminal, or source.
    Code,
    Address,
    Number,
    /// A password: not shown to the keyboard's suggestions.
    Secret,
}

/// What the system was last told of a window's text input.
#[derive(Clone, Debug, Default)]
pub(crate) struct Told {
    input: Option<TextState>,
    /// The user put the keyboard away from this one.
    ended: Option<u64>,
}

/// What to tell the system after a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tell {
    /// Some(true): the input takes the keyboard. Some(false): there is none.
    pub focus: Option<bool>,
    pub kind: Option<TextKind>,
    /// What was half-typed is over, and the input method doesn't know.
    pub unmarked: bool,
    /// The program changed the text or the selection.
    pub edited: bool,
    pub moved: bool,
}

impl Told {
    pub fn has_input(&self) -> bool {
        self.input.is_some()
    }

    pub fn marked(&self) -> bool {
        self.input.as_ref().is_some_and(|state| state.marked.is_some())
    }

    /// Takes in what the program's input is after a turn.
    pub fn turned(&mut self, now: Option<TextState>) -> Tell {
        if now.as_ref().map(|state| state.id) != self.ended {
            self.ended = None;
        }
        let now = now.filter(|_| self.ended.is_none());
        if now.is_none() && self.input.is_none() {
            return Tell::default();
        }
        let was = self.input.take();
        let same = matches!((&was, &now), (Some(a), Some(b)) if a.id == b.id);
        let was_marked = was.as_ref().is_some_and(|state| state.marked.is_some());
        let tell = Tell {
            focus: (was.is_some() != now.is_some()).then_some(now.is_some()),
            kind: now.as_ref().map(|state| state.kind).filter(|kind| was.as_ref().map(|state| state.kind) != Some(*kind)),
            unmarked: was_marked && !(same && now.as_ref().is_some_and(|state| state.marked.is_some())),
            edited: was.is_some() && now.is_some() && !(same && was.as_ref().map(|s| s.revision) == now.as_ref().map(|s| s.revision)),
            moved: was.is_some() && now.is_some() && !(same && was.as_ref().map(|s| s.caret) == now.as_ref().map(|s| s.caret)),
        };
        self.input = now;
        tell
    }

    /// The system made this change itself, and needs no telling.
    pub fn wrote(&mut self, now: Option<TextState>) {
        if self.input.is_some() {
            self.input = now;
        }
    }

    /// The user put the keyboard away. Says whether there was an input.
    pub fn ended(&mut self) -> bool {
        let was = self.input.take();
        if let Some(state) = &was {
            self.ended = Some(state.id);
        }
        was.is_some()
    }
}

/// Whether a key press is the program's, where a text input has the keys and
/// the system would otherwise act on them itself (iPad and iPhone). It
/// matches what the Mac's text input hands back.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn key_is_the_programs(code: KeyCode, key: Key, mods: Mods, marked: bool) -> bool {
    if marked && !mods.contains(Mods::SUPER) {
        return false;
    }
    code.modifier().is_some() || mods.intersects(Mods::SUPER | Mods::CTRL) || !matches!(key, Key::Char(_) | Key::Unknown)
}
