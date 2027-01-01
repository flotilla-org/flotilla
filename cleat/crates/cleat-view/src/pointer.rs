use cleat_protocol::{
    provider::{TerminalModifiers as Modifiers, TerminalMouseButton as Button, TerminalMouseButtons as Buttons, TerminalMouseEventKind},
    vt::{MouseReportFormat, MouseTrackingMode},
};

use crate::selection::Place;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Press,
    Release,
    Move,
}

/// A mouse, or what stands in for one.
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    pub kind: PointerKind,
    /// What was pressed or released.
    pub button: Option<Button>,
    /// From the view's top left.
    pub at: (f32, f32),
    pub modifiers: Modifiers,
}

/// Whose a press with the left button is, until it is released. What is held
/// as it goes down decides, whatever changes later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Owner {
    #[default]
    None,
    Link,
    Selection,
    Program,
}

/// What a pointer's event is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gesture {
    Nothing,
    OpenLink,
    SelectFrom { rectangular: bool },
    SelectTo { done: bool },
    Report { kind: TerminalMouseEventKind, button: Option<Button>, buttons: Buttons, modifiers: Modifiers },
}

#[derive(Debug, Default)]
pub(crate) struct Gestures {
    owner: Owner,
    /// Presses the program was told of.
    pub held: Buttons,
    /// The cell last reported.
    reported: Option<Place>,
}

pub(crate) const BUTTONS: [(Button, Buttons); 5] = [
    (Button::Left, Buttons::LEFT),
    (Button::Middle, Buttons::MIDDLE),
    (Button::Right, Buttons::RIGHT),
    (Button::Back, Buttons::BACK),
    (Button::Forward, Buttons::FORWARD),
];

fn flag(button: Button) -> Buttons {
    BUTTONS.iter().find(|(known, _)| *known == button).map_or(Buttons::empty(), |(_, flag)| *flag)
}

/// The key that opens links rather than clicks on them.
pub(crate) fn opens_links(modifiers: Modifiers, mac: bool) -> bool {
    let chord = modifiers & (Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::SUPER);
    chord == if mac { Modifiers::SUPER } else { Modifiers::CTRL }
}

pub(crate) struct Under {
    pub cell: Place,
    pub on_grid: bool,
    pub link: bool,
}

impl Gestures {
    pub fn read(&mut self, event: Pointer, under: &Under, tracking: MouseTrackingMode, format: MouseReportFormat, mac: bool) -> Gesture {
        let shift = event.modifiers.contains(Modifiers::SHIFT);
        let left = event.button == Some(Button::Left);
        if event.kind == PointerKind::Press && !under.on_grid {
            return Gesture::Nothing;
        }
        if left && event.kind == PointerKind::Press {
            if under.link && opens_links(event.modifiers, mac) {
                self.owner = Owner::Link;
                return Gesture::OpenLink;
            }
            if shift || tracking == MouseTrackingMode::None {
                self.owner = Owner::Selection;
                return Gesture::SelectFrom { rectangular: shift && event.modifiers.contains(Modifiers::ALT) };
            }
            self.owner = Owner::Program;
        }
        if left || event.kind == PointerKind::Move {
            let owner = self.owner;
            let done = event.kind == PointerKind::Release;
            if done {
                self.owner = Owner::None;
            }
            match owner {
                Owner::Selection => return Gesture::SelectTo { done },
                Owner::Link => return Gesture::Nothing,
                Owner::Program | Owner::None => {}
            }
        }
        self.report(event, under, tracking, format)
    }

    fn report(&mut self, event: Pointer, under: &Under, tracking: MouseTrackingMode, format: MouseReportFormat) -> Gesture {
        let shift = event.modifiers.contains(Modifiers::SHIFT);
        let flag = event.button.map_or(Buttons::empty(), flag);
        // Shift taken up in the middle of a program's drag changes nothing.
        let modifiers = if self.held.is_empty() { event.modifiers } else { event.modifiers - Modifiers::SHIFT };
        let (kind, button) = match event.kind {
            PointerKind::Press if tracking == MouseTrackingMode::None || shift => return Gesture::Nothing,
            PointerKind::Press => {
                self.held |= flag;
                (TerminalMouseEventKind::Press, event.button)
            }
            // The program never heard of this one.
            PointerKind::Release if !self.held.intersects(flag) => return Gesture::Nothing,
            PointerKind::Release => (TerminalMouseEventKind::Release, event.button),
            PointerKind::Move => {
                let followed = !self.held.is_empty() || (under.on_grid && tracking != MouseTrackingMode::None);
                let moved = self.reported != Some(under.cell) || format == MouseReportFormat::SgrPixels;
                if !followed || !moved {
                    return Gesture::Nothing;
                }
                (TerminalMouseEventKind::Move, BUTTONS.iter().find(|(_, flag)| self.held.contains(*flag)).map(|(button, _)| *button))
            }
        };
        self.reported = Some(under.cell);
        let buttons = self.held;
        if event.kind == PointerKind::Release {
            self.held -= flag;
        }
        Gesture::Report { kind, button, buttons, modifiers }
    }

    pub fn selecting(&self) -> bool {
        self.owner == Owner::Selection
    }

    pub fn busy(&self) -> bool {
        self.owner != Owner::None || !self.held.is_empty()
    }

    /// The pointer is gone. Gives what the program still thinks is held.
    pub fn cancel(&mut self) -> Buttons {
        self.owner = Owner::None;
        std::mem::take(&mut self.held)
    }
}

/// Turns of a wheel, in rows, with what is left of one kept for the next.
#[derive(Debug, Default)]
pub(crate) struct Rows(f32, f32);

impl Rows {
    pub fn take(&mut self, (x, y): (f32, f32)) -> (f32, f32) {
        if !x.is_finite() || !y.is_finite() {
            return (0.0, 0.0);
        }
        (self.0, self.1) = (self.0 + x, self.1 + y);
        let whole = (self.0.trunc(), self.1.trunc());
        (self.0, self.1) = (self.0 - whole.0, self.1 - whole.1);
        whole
    }
}
