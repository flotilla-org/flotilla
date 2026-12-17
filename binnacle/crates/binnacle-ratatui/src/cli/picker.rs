//! The Subject Picker in the terminal: a modal Grid over the picker's
//! Table Source, drawn over the table, with sort, find and the filters.
//! Enter fills the form's pending field with the focused row's subject
//! address; Esc goes back with the field unchanged.

use std::time::SystemTime;

use binnacle_core::{Axis, Grid, PickSubject};
use binnacle_format::Timestamp;
use binnacle_layout::Layout;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;

use super::CliTable;
use super::inline::{Session, Status};
use crate::Theme;
use crate::width::{fit, put_text, width};

/// The keys the picker's status line names.
const KEYS: &str = "Enter pick  s sort  m menu  ^F find  ^L filter  Esc cancel";

/// The Subject Picker a host opens for an [`binnacle_core::Effect::PickSubject`],
/// over the Table Source it builds for it. The host gives it the keys
/// while it is open, and draws it over the table each frame.
pub struct SubjectPicker {
    session: Session,
    title: String,
}

impl SubjectPicker {
    /// The picker for `pick` over `source`, focused on its first row.
    pub fn new<T: CliTable>(pick: &PickSubject, source: &mut T, theme: Theme) -> Self {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let origin = Timestamp::from_unix_nanos(now.map_or(0, |d| d.as_nanos() as i128));
        SubjectPicker {
            session: Session::new(source, &Layout::default(), theme, origin),
            title: format!(" Pick a {} ", pick.kind),
        }
    }

    /// Takes a key while the picker is open: the popups and bars over its
    /// table first, then Enter fills the pending field of `form` with the
    /// focused row's subject address ([`CliTable::subject`]) and Esc ends
    /// the pick with the field unchanged, each closing the picker. Space
    /// picks rows, which Enter ignores; Enter on a row with no subject does
    /// nothing. Returns whether the picker is still open.
    pub fn key<T: CliTable>(&mut self, event: &KeyEvent, source: &mut T, form: &mut Grid) -> bool {
        if event.kind == KeyEventKind::Release || self.session.widget_key(event, source) {
            return true;
        }
        let plain = event.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        match event.code {
            KeyCode::Enter if plain => {
                let focused = self.session.grid.snapshot().focus(Axis::Rows);
                let address = focused.and_then(|f| source.subject(f.key?));
                let field = form.snapshot().row_form().map(|f| f.field);
                match (address, field) {
                    (Some(address), Some(field)) => {
                        form.fill_param(field, address);
                        false
                    }
                    (_, None) => false,
                    (None, _) => true,
                }
            }
            KeyCode::Esc => {
                form.pick_cancelled();
                false
            }
            _ => {
                self.session.table_key(event);
                true
            }
        }
    }

    /// Draws the picker over `area`, inset a little, in a box titled with
    /// the subject kind.
    pub fn render<T: CliTable>(&mut self, source: &mut T, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        let (dx, dy) = (area.width.min(8) / 2, area.height.min(4) / 2);
        let outer = Rect::new(
            area.x + dx,
            area.y + dy,
            area.width - 2 * dx,
            area.height - 2 * dy,
        );
        if outer.width < 4 || outer.height < 4 {
            return;
        }
        let theme = &self.session.theme;
        let (body, border) = (theme.body, theme.body.patch(theme.border));
        let inner = usize::from(outer.width - 2);
        let title = fit(&self.title, inner as u32);
        let rule = inner - width(&title) as usize;
        let right = outer.right();
        let mut put =
            |y: u16, text: &str, style| put_text(buf, &mut { outer.x }, y, right, text, style);
        put(outer.y, &format!("┌{title}{}┐", "─".repeat(rule)), border);
        for y in outer.y + 1..outer.bottom() - 1 {
            put(y, &format!("│{}│", " ".repeat(inner)), border);
        }
        put(
            outer.bottom() - 1,
            &format!("└{}┘", "─".repeat(inner)),
            border,
        );
        let table = Rect::new(outer.x + 1, outer.y + 1, outer.width - 2, outer.height - 2);
        buf.set_style(table, body);
        let status = Status {
            note: None,
            keys: KEYS.into(),
        };
        self.session.draw(source, &status, table, buf);
        // The picker's table runs nothing.
        self.session.effects.clear();
    }
}
