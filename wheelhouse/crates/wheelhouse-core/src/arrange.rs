//! Arrange mode: when a window shows its panels' temporary bars, which
//! controls a bar keeps as its room runs out, and which panel fills the
//! workspace. It is per window and never saved
//! (docs/design/arrange-mode.md).

/// How long the look keys are held before the bars show, so that typing a
/// shortcut with the same modifiers shows nothing.
pub const LOOK_DELAY_US: u64 = 400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LookKeys {
    #[default]
    Up,
    /// Down, or another key was last pressed with them, since this time.
    Waiting(u64),
    Showing,
    /// Let go during a drag, which the bars stay for.
    Dragging,
    /// Still down after the mode was left: they show nothing until pressed again.
    Spent,
}

/// What a frame of the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The Visible Workspace, or 0 while the window shows none of its own size.
    pub workspace: u64,
    /// Its Active Panel.
    pub panel: u64,
    pub dragging: bool,
    pub now_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrange {
    on: bool,
    keys: LookKeys,
    workspace: u64,
    filled: Option<u64>,
}

impl Arrange {
    /// Whether the bars show.
    pub fn arranging(&self) -> bool {
        self.on || matches!(self.keys, LookKeys::Showing | LookKeys::Dragging)
    }

    /// Whether they show only while the look keys are held.
    pub fn looking(&self) -> bool {
        !self.on && self.arranging()
    }

    /// The command: on, or off again. While the look keys show the bars, it
    /// keeps them.
    pub fn toggle(&mut self) {
        if self.on {
            self.leave();
        } else {
            self.on = true;
        }
    }

    pub fn leave(&mut self) {
        self.on = false;
        self.keys = match self.keys {
            LookKeys::Up | LookKeys::Dragging => LookKeys::Up,
            _ => LookKeys::Spent,
        };
    }

    /// Whether the look keys, and no other modifier, are down now.
    pub fn look_keys(&mut self, down: bool, dragging: bool, now_us: u64) {
        self.keys = match (self.keys, down) {
            (LookKeys::Up, true) => LookKeys::Waiting(now_us),
            (LookKeys::Dragging, true) => LookKeys::Showing,
            (LookKeys::Showing, false) if dragging => LookKeys::Dragging,
            (LookKeys::Dragging, false) => LookKeys::Dragging,
            (_, false) => LookKeys::Up,
            (keys, true) => keys,
        };
    }

    /// Another key was pressed: a shortcut being typed starts the wait again.
    pub fn key_pressed(&mut self, now_us: u64) {
        if let LookKeys::Waiting(since) = &mut self.keys {
            *since = now_us;
        }
    }

    /// When the wait for the look keys ends, while there is one.
    pub fn due_us(&self) -> Option<u64> {
        match self.keys {
            LookKeys::Waiting(since) => Some(since.saturating_add(LOOK_DELAY_US)),
            _ => None,
        }
    }

    /// Fills the workspace with `panel`, or shows them all again when it
    /// already does. It ends when another panel becomes the Active Panel.
    pub fn fill(&mut self, workspace: u64, panel: u64) {
        let filled = self.workspace == workspace && self.filled == Some(panel);
        self.filled = (!filled).then_some(panel);
        self.workspace = workspace;
    }

    pub fn filled(&self) -> Option<u64> {
        self.filled
    }

    /// Settles the state for a frame, before it is built.
    pub fn frame(&mut self, shown: Shown) {
        if shown.workspace != self.workspace || shown.workspace == 0 {
            if self.arranging() {
                self.leave();
            }
            self.workspace = shown.workspace;
            self.filled = None;
        }
        if self.filled.is_some_and(|panel| panel != shown.panel) {
            self.filled = None;
        }
        if self.due_us().is_some_and(|due| shown.now_us >= due) && shown.workspace != 0 {
            self.keys = LookKeys::Showing;
        }
        if self.keys == LookKeys::Dragging && !shown.dragging {
            self.keys = LookKeys::Up;
        }
    }
}

/// A bar's controls after its drag handle, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Control {
    Swap,
    Dock,
    Fill,
    More,
    Close,
}

pub const CONTROLS: usize = 5;

/// Which controls a panel's bar has: `panels` is how many its area shows or
/// would, `docks` whether its View has a View Dock, and `fills` whether it
/// is one that can fill the workspace.
pub fn offered(panels: usize, docks: bool, fills: bool) -> [bool; CONTROLS] {
    let several = panels > 1;
    [several, docks, several && fills, true, true]
}

/// The room a bar has, in any one unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub length: f32,
    /// The handle showing enough of its name, and with none of it.
    pub handle: f32,
    pub grip: f32,
    /// Each control's length, or 0 where the bar has none.
    pub controls: [f32; CONTROLS],
}

/// A bar laid out: the lengths of its handle and controls, 0 for a control
/// that is only in the ⋯ menu.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    pub handle: f32,
    pub controls: [f32; CONTROLS],
}

/// Lays out a bar. As its room runs out Fill, Dock and Swap go to the ⋯
/// menu, then the handle gives up its name, then ⋯ goes; the handle and
/// Close always stay, sharing what there is when it is less than they ask.
pub fn bar(room: &Room) -> Bar {
    let length = room.length.max(0.0);
    let mut controls = room.controls;
    let used = |controls: &[f32; CONTROLS]| controls.iter().sum::<f32>();
    for control in [Control::Fill, Control::Dock, Control::Swap] {
        if used(&controls) + room.handle > length {
            controls[control as usize] = 0.0;
        }
    }
    if used(&controls) + room.grip > length {
        controls[Control::More as usize] = 0.0;
    }
    let least = used(&controls) + room.grip;
    if least > length {
        let share = length / least;
        controls.iter_mut().for_each(|c| *c *= share);
    }
    Bar { handle: length - used(&controls), controls }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u64 = 1_000_000;

    fn shown(now_us: u64) -> Shown {
        Shown { workspace: 1, panel: 10, dragging: false, now_us }
    }

    fn settled() -> Arrange {
        let mut a = Arrange::default();
        a.frame(shown(AT));
        a
    }

    #[test]
    fn the_command_turns_it_on_and_off_and_escape_leaves() {
        let mut a = settled();
        a.toggle();
        a.frame(shown(AT));
        assert!(a.arranging() && !a.looking());
        a.toggle();
        assert!(!a.arranging());
        a.toggle();
        a.leave();
        assert!(!a.arranging());
    }

    #[test]
    fn holding_the_keys_shows_it_after_a_wait_until_they_are_let_go() {
        let mut a = settled();
        a.look_keys(true, false, AT);
        assert_eq!(a.due_us(), Some(AT + LOOK_DELAY_US));
        a.frame(shown(AT + LOOK_DELAY_US - 1));
        assert!(!a.arranging());
        a.frame(shown(AT + LOOK_DELAY_US));
        assert!(a.looking() && a.due_us().is_none());
        a.look_keys(false, false, AT + LOOK_DELAY_US + 1);
        assert!(!a.arranging());
    }

    #[test]
    fn typing_a_shortcut_with_the_keys_starts_the_wait_again() {
        let mut a = settled();
        a.look_keys(true, false, AT);
        a.key_pressed(AT + LOOK_DELAY_US - 1);
        a.frame(shown(AT + LOOK_DELAY_US));
        assert!(!a.arranging());
        a.frame(shown(AT + 2 * LOOK_DELAY_US));
        assert!(a.looking());
        a.key_pressed(AT + 2 * LOOK_DELAY_US);
        assert!(a.looking(), "the arrows keep working while it shows");
    }

    #[test]
    fn letting_go_during_a_drag_keeps_it_until_the_drag_ends() {
        let mut a = settled();
        a.look_keys(true, false, AT);
        a.frame(shown(AT + LOOK_DELAY_US));
        a.look_keys(false, true, AT + LOOK_DELAY_US);
        a.frame(Shown { dragging: true, ..shown(AT + LOOK_DELAY_US) });
        assert!(a.arranging());
        a.frame(shown(AT + LOOK_DELAY_US));
        assert!(!a.arranging());
    }

    #[test]
    fn keys_held_past_leaving_show_nothing_until_pressed_again() {
        let mut a = settled();
        a.look_keys(true, false, AT);
        a.frame(shown(AT + LOOK_DELAY_US));
        a.leave();
        a.look_keys(true, false, AT + LOOK_DELAY_US);
        a.frame(shown(AT + 9 * LOOK_DELAY_US));
        assert!(!a.arranging());
        a.look_keys(false, false, AT + 9 * LOOK_DELAY_US);
        a.look_keys(true, false, AT + 9 * LOOK_DELAY_US);
        a.frame(shown(AT + 10 * LOOK_DELAY_US));
        assert!(a.arranging());
    }

    #[test]
    fn the_command_keeps_what_the_held_keys_show() {
        let mut a = settled();
        a.look_keys(true, false, AT);
        a.frame(shown(AT + LOOK_DELAY_US));
        a.toggle();
        a.look_keys(false, false, AT + LOOK_DELAY_US);
        assert!(a.arranging() && !a.looking());
    }

    #[test]
    fn switching_workspace_leaves_it_and_shows_every_panel() {
        let mut a = settled();
        a.toggle();
        a.fill(1, 10);
        a.frame(shown(AT));
        assert_eq!((a.arranging(), a.filled()), (true, Some(10)));
        a.frame(Shown { workspace: 2, ..shown(AT) });
        assert_eq!((a.arranging(), a.filled()), (false, None));
    }

    #[test]
    fn a_panel_fills_the_workspace_until_asked_again_or_another_is_active() {
        let mut a = settled();
        a.fill(1, 10);
        a.frame(shown(AT));
        assert_eq!(a.filled(), Some(10));
        a.fill(1, 10);
        assert_eq!(a.filled(), None);
        a.fill(1, 10);
        a.frame(Shown { panel: 11, ..shown(AT) });
        assert_eq!(a.filled(), None);
    }

    #[test]
    fn a_bar_offers_only_what_its_panel_can_do() {
        assert_eq!(offered(1, false, true), [false, false, false, true, true]);
        assert_eq!(offered(2, true, true), [true, true, true, true, true]);
        assert_eq!(offered(2, false, false), [true, false, false, true, true]);
    }

    #[test]
    fn a_bar_sheds_controls_as_its_room_runs_out_but_never_the_handle_or_close() {
        let room = |length| Room { length, handle: 60.0, grip: 20.0, controls: [20.0; CONTROLS] };
        let kept = |length| bar(&room(length)).controls.map(|c| c > 0.0);
        assert_eq!(kept(160.0), [true; CONTROLS]);
        assert_eq!(kept(159.0), [true, true, false, true, true]);
        assert_eq!(kept(139.0), [true, false, false, true, true]);
        assert_eq!(kept(119.0), [false, false, false, true, true]);
        assert_eq!(kept(60.0), [false, false, false, true, true]);
        assert_eq!(kept(59.0), [false, false, false, false, true]);
        for length in 1..200 {
            let bar = bar(&room(length as f32));
            assert!(bar.handle > 0.0 && bar.controls[Control::Close as usize] > 0.0, "{length}");
            assert!((bar.handle + bar.controls.iter().sum::<f32>() - length as f32).abs() < 0.001, "{length}");
        }
    }
}
