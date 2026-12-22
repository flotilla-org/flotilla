use ratatui::style::{Color, Modifier, Style};

// ---------------------------------------------------------------------------
// Text transform
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    Uppercase,
    Capitalize,
    AsIs,
}

impl TextTransform {
    pub fn apply(&self, text: &str) -> String {
        match self {
            Self::Uppercase => text.to_uppercase(),
            Self::Capitalize => {
                let mut chars = text.chars();
                match chars.next() {
                    None => String::new(),
                    Some(first) => {
                        let mut s = first.to_uppercase().to_string();
                        s.extend(chars);
                        s
                    }
                }
            }
            Self::AsIs => text.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Bar chrome
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKind {
    Pipe,
    Chevron,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarSiteStyle {
    pub kind: BarKind,
    pub label_transform: TextTransform,
}

impl BarSiteStyle {
    pub fn transform_label(&self, text: &str) -> String {
        self.label_transform.apply(text)
    }
}

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: &'static str,
    // Chrome
    pub tab_active: Color,
    pub tab_inactive: Color,
    pub border: Color,
    pub row_highlight: Color,
    pub multi_select_bg: Color,
    pub section_header: Color,
    pub muted: Color,
    // Logo tab
    pub logo_fg: Color,
    pub logo_bg: Color,
    pub logo_config_bg: Color,
    // Semantic
    pub branch: Color,
    pub error: Color,
    pub warning: Color,
    pub info: Color,
    // Interactive
    pub action_highlight: Color,
    pub input_text: Color,
    // Status
    pub status_ok: Color,
    pub status_error: Color,
    // Surfaces
    pub base: Color,
    pub surface: Color,
    pub text: Color,
    pub subtext: Color,
    // Shimmer
    pub shimmer_base: Color,
    pub shimmer_highlight: Color,
    // Bar chrome
    pub bar_bg: Color,
    pub key_hint: Color,
    pub key_chip_bg: Color,
    pub key_chip_fg: Color,
    // Bar site styling
    pub tab_bar: BarSiteStyle,
    pub status_bar: BarSiteStyle,
}

impl Theme {
    pub fn catppuccin_mocha() -> Self {
        let p = &catppuccin::PALETTE.mocha.colors;
        Self {
            name: "catppuccin-mocha",
            // Chrome
            tab_active: p.sapphire.into(),
            tab_inactive: p.overlay0.into(),
            border: p.surface1.into(),
            row_highlight: p.surface0.into(),
            multi_select_bg: p.surface1.into(),
            section_header: p.yellow.into(),
            muted: p.overlay0.into(),
            // Logo tab
            logo_fg: p.crust.into(),
            logo_bg: p.sapphire.into(),
            logo_config_bg: p.text.into(),
            // Semantic
            branch: p.teal.into(),
            error: p.red.into(),
            warning: p.yellow.into(),
            info: p.blue.into(),
            // Interactive
            action_highlight: p.blue.into(),
            input_text: p.teal.into(),
            // Status
            status_ok: p.green.into(),
            status_error: p.red.into(),
            // Surfaces
            base: p.base.into(),
            surface: p.surface0.into(),
            text: p.text.into(),
            subtext: p.subtext0.into(),
            // Shimmer
            shimmer_base: p.peach.into(),
            shimmer_highlight: p.yellow.into(),
            // Bar chrome
            bar_bg: p.crust.into(),
            key_hint: p.peach.into(),
            key_chip_bg: p.surface1.into(),
            key_chip_fg: p.crust.into(),
            // Bar site styling
            tab_bar: BarSiteStyle { kind: BarKind::Chevron, label_transform: TextTransform::AsIs },
            status_bar: BarSiteStyle { kind: BarKind::Chevron, label_transform: TextTransform::Uppercase },
        }
    }

    pub fn classic() -> Self {
        Self {
            name: "classic",
            // Chrome
            tab_active: Color::Cyan,
            tab_inactive: Color::DarkGray,
            border: Color::DarkGray,
            row_highlight: Color::DarkGray,
            multi_select_bg: Color::Indexed(236),
            section_header: Color::Yellow,
            muted: Color::DarkGray,
            // Logo tab
            logo_fg: Color::Black,
            logo_bg: Color::Cyan,
            logo_config_bg: Color::White,
            // Semantic
            branch: Color::Cyan,
            error: Color::Red,
            warning: Color::Yellow,
            info: Color::DarkGray,
            // Interactive
            action_highlight: Color::Blue,
            input_text: Color::Cyan,
            // Status
            status_ok: Color::Green,
            status_error: Color::Indexed(203),
            // Surfaces
            base: Color::Reset,
            surface: Color::DarkGray,
            text: Color::White,
            subtext: Color::DarkGray,
            // Shimmer
            shimmer_base: Color::Rgb(140, 130, 40),
            shimmer_highlight: Color::Rgb(255, 240, 120),
            // Bar chrome
            bar_bg: Color::Black,
            key_hint: Color::Indexed(208),
            key_chip_bg: Color::DarkGray,
            key_chip_fg: Color::Black,
            // Bar site styling
            tab_bar: BarSiteStyle { kind: BarKind::Pipe, label_transform: TextTransform::AsIs },
            status_bar: BarSiteStyle { kind: BarKind::Chevron, label_transform: TextTransform::Uppercase },
        }
    }

    // -------------------------------------------------------------------
    // Style-producing methods
    // -------------------------------------------------------------------

    pub fn logo_style(&self, config_mode: bool) -> Style {
        let bg = if config_mode { self.logo_config_bg } else { self.logo_bg };
        Style::default().fg(self.logo_fg).bg(bg).add_modifier(Modifier::BOLD)
    }

    pub fn tab_style(&self, active: bool, dragging: bool) -> Style {
        if active && dragging {
            Style::default().fg(self.tab_active).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else if active {
            Style::default().fg(self.tab_active).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.tab_inactive)
        }
    }

    pub fn header_style(&self) -> Style {
        Style::default().fg(self.section_header).add_modifier(Modifier::BOLD)
    }

    /// Style for bordered block chrome (border lines and title text).
    pub fn block_style(&self) -> Style {
        Style::default().fg(self.border)
    }

    pub fn log_level_style(&self, level: &str) -> Style {
        let color = match level {
            "ERROR" => self.error,
            "WARN" => self.warning,
            "DEBUG" => self.branch,
            "INFO" => self.info,
            _ => self.muted,
        };
        Style::default().fg(color)
    }

    pub fn change_request_status_color(&self, status: &str) -> Color {
        let lower = status.to_ascii_lowercase();
        match lower.as_str() {
            "merged" => self.status_ok,
            "closed" => self.warning,
            _ => self.error,
        }
    }

    pub fn status_style(&self, ok: bool) -> Style {
        let color = if ok { self.status_ok } else { self.status_error };
        Style::default().fg(color)
    }
}

// ---------------------------------------------------------------------------
// Theme registry
// ---------------------------------------------------------------------------

/// A named theme constructor: `(name, constructor)`.
pub type ThemeEntry = (&'static str, fn() -> Theme);

/// Returns the list of all built-in themes as `(name, constructor)` pairs.
pub fn available_themes() -> &'static [ThemeEntry] {
    &[("classic", Theme::classic), ("catppuccin-mocha", Theme::catppuccin_mocha)]
}

/// Looks up a theme by name (case-insensitive). Falls back to `classic`.
pub fn theme_by_name(name: &str) -> Theme {
    available_themes().iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, ctor)| ctor()).unwrap_or_else(Theme::classic)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each transform maps its input to the expected label; the empty string survives capitalising.
    #[test]
    fn text_transform_applies_each_rule() {
        let cases = [
            (TextTransform::Uppercase, "hello", "HELLO"),
            (TextTransform::Capitalize, "hello world", "Hello world"),
            (TextTransform::Capitalize, "", ""),
            (TextTransform::AsIs, "Hello", "Hello"),
        ];
        for (transform, input, expected) in cases {
            assert_eq!(transform.apply(input), expected, "{transform:?} applied to {input:?}");
        }
    }

    // ---- Catppuccin Mocha ----

    #[test]
    fn catppuccin_mocha_uses_rgb_colours() {
        let t = Theme::catppuccin_mocha();
        // Catppuccin produces Rgb values, not named terminal colours
        assert!(matches!(t.tab_active, Color::Rgb(_, _, _)));
        assert!(matches!(t.base, Color::Rgb(_, _, _)));
        assert!(matches!(t.text, Color::Rgb(_, _, _)));
    }

    #[test]
    fn catppuccin_mocha_differs_from_classic() {
        let c = Theme::classic();
        let m = Theme::catppuccin_mocha();
        assert_ne!(c.name, m.name);
        assert_ne!(c.tab_active, m.tab_active);
        assert_ne!(c.base, m.base);
    }

    // ---- Theme registry ----

    #[test]
    fn available_themes_length_and_names() {
        let themes = available_themes();
        assert_eq!(themes.len(), 2);
        let names: Vec<&str> = themes.iter().map(|(name, _)| *name).collect();
        assert!(names.contains(&"classic"));
        assert!(names.contains(&"catppuccin-mocha"));
    }

    // A theme is found by name, case-insensitively, and an unknown name falls back to classic.
    #[test]
    fn theme_by_name_finds_or_falls_back() {
        let cases = [
            ("found", "catppuccin-mocha", "catppuccin-mocha"),
            ("case-insensitive", "Catppuccin-Mocha", "catppuccin-mocha"),
            ("fallback", "nonexistent", "classic"),
        ];
        for (case, name, expected) in cases {
            assert_eq!(theme_by_name(name).name, expected, "{case}: {name}");
        }
    }

    // ---- Style-producing methods (classic theme) ----

    // The logo is bold black on cyan, and on white in config mode.
    #[test]
    fn logo_style_by_mode() {
        let t = Theme::classic();
        for (case, config_mode, bg) in [("normal", false, Color::Cyan), ("config mode", true, Color::White)] {
            let s = t.logo_style(config_mode);
            assert_eq!(s.fg, Some(Color::Black), "{case}: fg");
            assert_eq!(s.bg, Some(bg), "{case}: bg");
            assert!(s.add_modifier.contains(Modifier::BOLD), "{case}: bold");
        }
    }

    // An active tab is bold cyan, an inactive one plain dark grey, and a dragged active tab is also underlined.
    #[test]
    fn tab_style_by_state() {
        let t = Theme::classic();
        let cases = [
            // (case, active, dragging, fg, bold, underlined if pinned)
            ("active", true, false, Color::Cyan, true, Some(false)),
            ("inactive", false, false, Color::DarkGray, false, None),
            ("active dragging", true, true, Color::Cyan, true, Some(true)),
        ];
        for (case, active, dragging, fg, bold, underlined) in cases {
            let s = t.tab_style(active, dragging);
            assert_eq!(s.fg, Some(fg), "{case}: fg");
            assert_eq!(s.add_modifier.contains(Modifier::BOLD), bold, "{case}: bold");
            if let Some(underlined) = underlined {
                assert_eq!(s.add_modifier.contains(Modifier::UNDERLINED), underlined, "{case}: underlined");
            }
        }
    }

    #[test]
    fn header_style_is_bold_section_header() {
        let t = Theme::classic();
        let s = t.header_style();
        assert_eq!(s.fg, Some(Color::Yellow));
        assert!(s.add_modifier.contains(Modifier::BOLD));
    }

    // Each log level has its colour; an unknown level is dimmed like INFO.
    #[test]
    fn log_level_style_by_level() {
        let t = Theme::classic();
        let cases =
            [("ERROR", Color::Red), ("WARN", Color::Yellow), ("DEBUG", Color::Cyan), ("INFO", Color::DarkGray), ("TRACE", Color::DarkGray)];
        for (level, colour) in cases {
            assert_eq!(t.log_level_style(level).fg, Some(colour), "{level}");
        }
    }

    // A change request's status colour ignores case.
    #[test]
    fn change_request_status_color_by_status() {
        let t = Theme::classic();
        let cases = [
            ("merged", Color::Green),
            ("MERGED", Color::Green),
            ("closed", Color::Yellow),
            ("Closed", Color::Yellow),
            ("open", Color::Red),
            ("Open", Color::Red),
        ];
        for (status, colour) in cases {
            assert_eq!(t.change_request_status_color(status), colour, "{status}");
        }
    }

    // A good status is green and an error the theme's error colour.
    #[test]
    fn status_style_by_outcome() {
        let t = Theme::classic();
        for (case, ok, colour) in [("ok", true, Color::Green), ("error", false, Color::Indexed(203))] {
            assert_eq!(t.status_style(ok).fg, Some(colour), "{case}");
        }
    }

    #[test]
    fn transform_label_uses_site_transform() {
        let t = Theme::classic();
        assert_eq!(t.status_bar.transform_label("hello"), "HELLO");
        assert_eq!(t.tab_bar.transform_label("Hello"), "Hello");
    }
}
