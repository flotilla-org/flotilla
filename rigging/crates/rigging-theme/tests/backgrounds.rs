//! What is behind a window's parts, and that text over it can be read.
use rigging_theme::{Background, Fill, Linear, Moving, Part, READABLE, Resolved, Seen, Sidebar, Themes, contrast, linear, luminance, tint};

fn with(text: &str) -> Themes {
    let mut themes = Themes::default();
    themes.set_files(&[("mine.kdl", text)]);
    themes
}

fn resolve(text: &str, name: &str) -> Resolved {
    let themes = with(text);
    assert_eq!(themes.problems().map(|(_, problem)| problem.message).collect::<Vec<_>>(), Vec::<String>::new(), "{text}");
    themes.resolve(name, &[]).expect(name)
}

fn messages(text: &str) -> Vec<(usize, String)> {
    with(text).problems().map(|(_, problem)| (problem.line, problem.message)).collect()
}

fn color(theme: &Resolved, tags: &str) -> Linear {
    theme.colors.iter().find(|color| color.tags == tags).expect(tags).linear
}

fn is_through(fill: &Fill, wanted: (f32, f32)) -> bool {
    *fill == Fill::Through { tint: wanted.0, blur: wanted.1 }
}

#[test]
fn the_default_theme_has_a_wash_and_the_sidebar_on_it() {
    let themes = Themes::default();
    for (name, first) in [("Default (Dark)", 0x174a50ff), ("Default (Light)", 0xa9d6d6ff)] {
        let theme = themes.resolve(name, &[]).unwrap();
        assert_eq!(theme.sidebar, Sidebar::Background);
        let Some(Background::Wash(glows)) = &theme.background else { panic!("{name} has no wash") };
        assert_eq!((glows.len(), glows[0].color, glows[0].x, glows[0].y, glows[0].size), (3, linear(first), 0.0, 0.55, 0.55));
        let wanted = [Some((0.3, 0.0)), Some((0.3, 0.0)), Some((0.94, 2.0)), None, None, Some((0.5, 0.0))];
        for ((part, fill), wanted) in Part::ALL.iter().zip(&theme.parts).zip(wanted) {
            assert!(wanted.map_or(*fill == Fill::Solid, |wanted| is_through(fill, wanted)), "{name}: {part:?} is {fill:?}");
        }
    }
}

#[test]
fn a_theme_that_names_no_background_has_none() {
    let plain = "theme \"Plain\" { palette \"dark\" { panel \"#1c2128\"; text \"#e6edf3\"; accent \"#d98e5f\"; }; }";
    for theme in [
        resolve(plain, "Plain"),
        resolve("theme \"Shaped\" { shape corner=0; }", "Shaped (Light)"),
        resolve("", "Solarized (Dark)"),
        resolve("", "Solarized (Light)"),
        resolve("", "Far Manager"),
    ] {
        assert_eq!((theme.sidebar, &theme.background), (Sidebar::Flat, &None));
        assert!(theme.parts.iter().all(|fill| *fill == Fill::Solid));
    }
    // Based on one that does, it has it.
    let based = resolve("theme \"Mine\" based-on=\"Default\" { shape corner=0; part \"panel\" \"solid\"; }", "Mine (Light)");
    let default = resolve("", "Default (Light)");
    assert_eq!((based.sidebar, &based.background), (default.sidebar, &default.background));
    assert_eq!((&based.parts[Part::Panel as usize], &based.parts[Part::Sidebar as usize]), (&Fill::Solid, &default.parts[0]));
}

#[test]
fn one_file_says_any_setting_and_any_sidebar() {
    for (lines, sidebar) in [
        ("sidebar \"flat\"", Sidebar::Flat),
        ("sidebar \"background\"; part \"sidebar\" \"through\" tint=0.3", Sidebar::Background),
        ("sidebar \"cards\"; part \"sidebar\" \"through\" tint=0.94 blur=2", Sidebar::Cards),
        ("sidebar \"floating\"; part \"sidebar\" \"through\" tint=0.55 blur=2", Sidebar::Floating),
    ] {
        assert_eq!(resolve(&format!("theme \"Mine\" based-on=\"Default\" {{ {lines}; }}"), "Mine (Dark)").sidebar, sidebar);
    }
    let own = resolve(
        r##"theme "Mine" {
    background "picture" "dunes.jpg"
    part "card" "own" { background "moving" "eddy"; }
    part "message box" "own" { background "wash" { glow "#112233"; }; }
    palette "dark" { panel "#1c2128"; text "#e6edf3"; accent "#d98e5f"; background "moving" "copper"; part "card" "through"; }
    palette "light" { panel "#ffffff"; text "#1d1c1a"; accent "#a34c17"; }
}"##,
        "Mine (Light)",
    );
    assert_eq!(own.background, Some(Background::Picture("dunes.jpg".to_owned())));
    assert_eq!(own.parts[Part::Card as usize], Fill::Own(Background::Moving(Moving::Eddy)));
    let Fill::Own(Background::Wash(glows)) = &own.parts[Part::MessageBox as usize] else { panic!("no wash") };
    assert_eq!((glows[0].x, glows[0].y, glows[0].size), (0.5, 0.5, 0.5));
}

#[test]
fn a_side_goes_before_its_theme() {
    let text = r##"theme "Mine" {
    background "moving" "eddy"
    part "card" "solid"
    palette "dark" { panel "#1c2128"; text "#e6edf3"; accent "#d98e5f"; background "moving" "copper"; part "card" "through" tint=0.5; }
    palette "light" { panel "#ffffff"; text "#1d1c1a"; accent "#a34c17"; }
}"##;
    let (dark, light) = (resolve(text, "Mine (Dark)"), resolve(text, "Mine (Light)"));
    assert_eq!((dark.background, light.background), (Some(Background::Moving(Moving::Copper)), Some(Background::Moving(Moving::Eddy))));
    assert!(is_through(&dark.parts[Part::Card as usize], (0.5, 0.0)) && light.parts[Part::Card as usize] == Fill::Solid);
}

#[test]
fn a_line_about_a_background_that_cannot_be_read_is_reported() {
    let text = r##"theme "Mine" {
    sidebar "sideways"
    background "picture" "../secret.png"
    background "moving" "lava"
    background "wash" { glow "teal"; ray "#ffffff"; }
    background "film" "a.mov"
    part "door" "solid"
    part "card" "glassy"
    part "card" "own"
    part "card" "through" tint=3 shine=1
    background "wash" { glow "#112233" x=7; }
}"##;
    let found = messages(text);
    let wanted = [
        (2, "\"sideways\" is no sidebar: use one of flat, background, cards, floating."),
        (3, "A picture is the name of a file beside the theme's."),
        (4, "\"lava\" is no moving background: use one of garden, eddy, spool, vesper, copper."),
        (5, "\"glow\" needs a color, as \"#rrggbb\" or \"#rrggbbaa\"."),
        (5, "This version has no \"ray\" in a wash."),
        (5, "A wash needs a glow."),
        (6, "\"film\" is no background: use one of wash, picture, moving."),
        (7, "\"door\" is no part: use one of sidebar, tool strip, panel, card, message box, empty panel."),
        (8, "A part is solid, through or own, not \"glassy\"."),
        (9, "A \"card\" of its own needs a background."),
        (10, "\"tint\" is a number from 0 to 1."),
        (10, "This version has no \"shine\" in a part."),
        (11, "\"x\" is a number from 0 to 1."),
    ];
    assert_eq!(found, wanted.map(|(line, message)| (line, message.to_owned())));
    // The rest is used.
    assert!(matches!(with(text).resolve("Mine (Dark)", &[]).unwrap().background, Some(Background::Wash(_))));
}

/// The least contrast `text` has on `over` at `share` above each of `behind`.
fn worst(text: Linear, over: Linear, share: f32, behind: &[f32]) -> f32 {
    let seen = behind.iter().map(|light| light * (1.0 - share) + luminance(over) * share);
    seen.map(|light| contrast(luminance(text), light)).fold(f32::INFINITY, f32::min)
}

#[test]
fn text_is_readable_over_white_black_and_a_busy_picture_in_every_theme() {
    let busy: Vec<f32> = (0..4096u32)
        .map(|n| n.wrapping_mul(2654435769) | 0xff)
        .chain([0xff00ffff, 0x00ff00ff, 0xffff00ff, 0x0000ffff])
        .map(|rgba| luminance(linear(rgba)))
        .collect();
    let themes = Themes::default();
    for name in themes.names() {
        let theme = themes.resolve(&name.label, &[]).unwrap();
        let texts = [color(&theme, "text"), color(&theme, "weak text")];
        for over in ["ground background", "background"] {
            let over = color(&theme, over);
            for behind in [&[1.0][..], &[0.0], &busy] {
                let seen =
                    Seen { darkest: behind.iter().copied().fold(1.0, f32::min), brightest: behind.iter().copied().fold(0.0, f32::max) };
                let share = tint(0.0, over, &texts, seen);
                for text in texts {
                    // Solarized's own text is under it on its own panel, and is no worse here.
                    let solid = contrast(luminance(text), luminance(over));
                    let found = worst(text, over, share, behind);
                    assert!(found >= solid.min(READABLE) - 0.01, "{}: {found} at {share}, {solid} solid", name.label);
                }
                // No more than it takes: a little less, and one of them can't be.
                let less = texts
                    .iter()
                    .map(|text| worst(*text, over, share - 0.02, behind) - contrast(luminance(*text), luminance(over)).min(READABLE));
                assert!(share == 0.0 || less.fold(f32::INFINITY, f32::min) < 0.0, "{}: {share} is more than it takes", name.label);
            }
        }
    }
}

#[test]
fn the_default_themes_get_the_tints_they_ask_for() {
    let themes = Themes::default();
    for name in ["Default (Dark)", "Default (Light)"] {
        let theme = themes.resolve(name, &[]).unwrap();
        let ground = color(&theme, "ground background");
        let texts = [color(&theme, "text"), color(&theme, "weak text")];
        let behind = theme.background.as_ref().unwrap().seen(ground).unwrap();
        for (part, over) in [(Part::Sidebar, ground), (Part::ToolStrip, ground), (Part::Panel, color(&theme, "background"))] {
            let Fill::Through { tint: asked, .. } = theme.parts[part as usize] else { panic!("{part:?}") };
            assert_eq!(tint(asked, over, &texts, behind), asked, "{name}: {part:?}");
        }
    }
    assert_eq!(Background::Moving(Moving::Eddy).seen([0.0; 4]), None);
}

#[test]
fn a_saved_theme_keeps_its_background() {
    let text = r##"theme "Mine" based-on="Default" {
    sidebar "cards"
    part "card" "own" { background "picture" "a \"b\".png"; }
    part "sidebar" "through" tint=0.25 blur=1.5
    background "moving" "vesper"
}"##;
    for (text, name) in [(text, "Mine (Light)"), ("", "Default (Dark)"), ("", "Far Manager")] {
        let themes = with(text);
        let was = themes.resolve(name, &[]).unwrap();
        let now = resolve(&themes.write("New", name, &[], &was.shape).unwrap(), "New");
        assert_eq!((now.sidebar, now.background, now.parts), (was.sidebar, was.background, was.parts), "{name}");
    }
}
