//! The terminal's own palette, so a conversation looks right on any theme.
use ratatui::style::{Color, Modifier, Style};
use rich_text::{fixed_rgb, Color as Literal, Run, ToolStatus};

pub const PLAIN: Style = Style::new();
pub const DIM: Style = Style::new().add_modifier(Modifier::DIM);
pub const STRONG: Style = Style::new().add_modifier(Modifier::BOLD);
pub const PROMPT: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
pub const HEADING: Style = Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD);
pub const CODE: Style = Style::new().fg(Color::Yellow);
pub const ADDED: Style = Style::new().fg(Color::Green);
pub const REMOVED: Style = Style::new().fg(Color::Red);
pub const HUNK: Style = Style::new().fg(Color::Cyan);
pub const ASKS: Style = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
pub const WRONG: Style = Style::new().fg(Color::Red);
pub const CHOSEN: Style = Style::new().add_modifier(Modifier::REVERSED);
pub const FOUND: Style = Style::new().fg(Color::Black).bg(Color::Yellow);
pub const FOUND_HERE: Style = Style::new().fg(Color::Black).bg(Color::LightRed);
pub const FOCUS: Style = Style::new().fg(Color::Cyan);

pub fn status(status: ToolStatus) -> (&'static str, Style) {
    match status {
        ToolStatus::Ok => ("", DIM),
        ToolStatus::Pending => ("running", DIM),
        ToolStatus::Waiting => ("? waiting", ASKS),
        ToolStatus::Failed => ("failed", WRONG),
        ToolStatus::Cancelled => ("cancelled", DIM),
    }
}

fn literal(color: Literal) -> Color {
    match (fixed_rgb(color), color) {
        (Some((r, g, b)), _) => Color::Rgb(r, g, b),
        (None, Literal::Palette(n)) => Color::Indexed(n),
        (None, _) => Color::Reset,
    }
}

pub fn run(run: &Run) -> Style {
    let marks = run.marks;
    let mut style = if marks.code || marks.math { CODE } else { PLAIN };
    let modifiers = [
        (marks.strong, Modifier::BOLD),
        (marks.emphasis, Modifier::ITALIC),
        (marks.strikethrough, Modifier::CROSSED_OUT),
        (marks.underline || run.link.is_some(), Modifier::UNDERLINED),
        // Inverse video, whose colours are the terminal's own swapped.
        (run.color == Some(Literal::Background) || run.background == Some(Literal::Foreground), Modifier::REVERSED),
    ];
    modifiers.into_iter().filter(|(on, _)| *on).for_each(|(_, modifier)| style = style.add_modifier(modifier));
    if let Some(color) = run.color {
        style = style.fg(literal(color));
    }
    if let Some(color) = run.background {
        style = style.bg(literal(color));
    }
    style
}
