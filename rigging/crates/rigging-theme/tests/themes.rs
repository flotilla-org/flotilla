//! What a client gets from theme files, through the public interface alone.
use rigging_theme::{Linear, Resolved, Shape, Tabs, Themes, linear, luminance, rgba};

const MINE: &str = r##"
theme "Mine" {
    palette "dark" { panel "#1c2128"; text "#e6edf3"; accent "#d98e5f"; }
    palette "light" { panel "#ffffff"; text "#1d1c1a"; accent "#a34c17"; color "tab border" "#00ff00"; ground "#eeeeee"; }
    shape corner=0.3 gap=0.2
}
theme "Mine, square" based-on="Mine" {
    shape corner=0
    tabs "line"
}
"##;

fn with(text: &str) -> Themes {
    let mut themes = Themes::default();
    themes.set_files(&[("mine.kdl", text)]);
    themes
}

/// The color for exactly these tags.
fn color(theme: &Resolved, tags: &str) -> Option<Linear> {
    theme.colors.iter().find(|color| color.tags == tags).map(|color| color.linear)
}

fn problems(themes: &Themes) -> Vec<(usize, String)> {
    themes.problems().map(|(_, problem)| (problem.line, problem.message)).collect()
}

#[test]
fn the_built_in_themes_read_without_a_fault() {
    let themes = Themes::default();
    assert_eq!(problems(&themes), []);
    let names: Vec<_> = themes.names().map(|name| (name.label, name.code, name.built_in)).collect();
    let expected = [
        ("Default (Dark)", "default_dark"),
        ("Default (Light)", "default_light"),
        ("Solarized (Dark)", "solarized_dark"),
        ("Solarized (Light)", "solarized_light"),
        ("Far Manager", "far_manager"),
    ];
    assert_eq!(names, expected.map(|(label, code)| (label.to_owned(), code.to_owned(), true)));
    let shape = Shape {
        ground: true,
        corner: 0.7,
        gap: 0.75,
        border: 0.0,
        rounding: 1.0,
        row_padding: 0.3,
        section_padding: 0.5,
        controls: 0.5,
        strip_wide: false,
        tabs: Tabs::Pill,
    };
    for (label, code) in expected {
        let theme = themes.resolve(label, &[]).expect(label);
        assert_eq!(theme.shape, shape, "{label}");
        assert_eq!(themes.resolve(code, &[]).as_ref(), Some(&theme), "{code}");
    }
}

#[test]
fn a_theme_that_lists_its_colors_has_those_and_the_ground() {
    let themes = Themes::default();
    let theme = themes.resolve("Default (Dark)", &[]).unwrap();
    assert_eq!(color(&theme, "background"), Some(linear(0x1f1f1fff)));
    assert_eq!(color(&theme, "tab recessed"), Some(linear(0x191919ff)));
    let ground = color(&theme, "ground background").unwrap();
    assert!(luminance(ground) < luminance(linear(0x1f1f1fff)));
    assert_eq!(color(&theme, "ground menu_bar background"), Some(ground));
}

#[test]
fn three_colors_are_enough_for_a_side() {
    let themes = with(MINE);
    assert_eq!(problems(&themes), []);
    let theme = themes.resolve("Mine (Dark)", &[]).unwrap();
    assert_eq!(color(&theme, "background"), Some(linear(0x1c2128ff)));
    assert_eq!(color(&theme, "focus border"), Some(linear(0xd98e5fff)));
    // Every kind of thing the default colors has a color, some its own.
    let default = themes.resolve("Default (Dark)", &[]).unwrap();
    for wanted in &default.colors {
        assert!(theme.colors.iter().any(|color| color.tags == wanted.tags), "{:?}", wanted.tags);
    }
    let weak = color(&theme, "weak text").unwrap();
    let contrast = (luminance(weak) + 0.05) / (luminance(linear(0x1c2128ff)) + 0.05);
    assert!(contrast >= 4.5, "weak text reads on a panel: {contrast}");
}

#[test]
fn a_color_a_theme_gives_is_kept() {
    let theme = with(MINE).resolve("mine_light", &[]).unwrap();
    assert_eq!(theme.colors.iter().filter(|color| color.tags == "tab border").count(), 1);
    assert_eq!(color(&theme, "tab border"), Some(linear(0x00ff00ff)));
    assert_eq!(color(&theme, "ground background"), Some(linear(0xeeeeeeff)));
    assert_eq!(color(&theme, "ground menu_bar background"), Some(linear(0xeeeeeeff)));
}

#[test]
fn a_persons_own_color_comes_first() {
    let themes = Themes::default();
    let theme = themes.resolve("Default (Dark)", &[("background", 0x000000ff), ("tab recessed", 0x123456ff)]).unwrap();
    assert_eq!(color(&theme, "background"), Some(linear(0x000000ff)));
    assert_eq!(color(&theme, "tab recessed"), Some(linear(0x123456ff)));
    // The ground follows it.
    assert!(luminance(color(&theme, "ground background").unwrap()) > 0.0);
}

#[test]
fn what_follows_from_a_color_a_person_changes_follows_theirs() {
    let themes = with(MINE);
    let red = 0xff0000ff;
    for name in ["Default (Dark)", "Mine (Dark)"] {
        let (was, now) = (themes.resolve(name, &[]).unwrap(), themes.resolve(name, &[("focus border", red)]).unwrap());
        for tags in ["focus border", "tab border", "cursor"] {
            assert_eq!(color(&now, tags), Some(linear(red)), "{name}: {tags}");
        }
        for tags in ["background", "text", "weak text", "code_string", "good text"] {
            assert_eq!(color(&now, tags), color(&was, tags), "{name}: {tags}");
        }
    }
    // One of theirs, and one a theme gives with a start of its own, stay.
    let both = themes.resolve("Default (Dark)", &[("focus border", red), ("tab border", 0x0000ffff)]).unwrap();
    assert_eq!(color(&both, "tab border"), Some(linear(0x0000ffff)));
    let given = themes.resolve("Mine (Light)", &[("focus border", red)]).unwrap();
    assert_eq!(color(&given, "tab border"), Some(linear(0x00ff00ff)));
}

#[test]
fn a_color_is_written_as_it_was_read() {
    for value in (0..=0xff).map(|byte| byte << 24 | (0xff - byte) << 16 | byte << 8 | byte) {
        assert_eq!(rgba(linear(value)), value);
    }
}

#[test]
fn a_theme_saved_with_a_persons_changes_draws_as_it_did() {
    let themes = with(MINE);
    let own = [("focus border", 0xff0000ff), ("good text", 0x00aa00ff)];
    for name in ["Default (Dark)", "Solarized (Light)", "Far Manager", "Mine (Dark)", "Mine (Light)"] {
        let was = themes.resolve(name, &own).unwrap();
        let shape = Shape { strip_wide: true, gap: 0.1, tabs: Tabs::Line, ..was.shape };
        let text = themes.write("A \"new\" one", name, &own, &shape).unwrap();
        let saved = with(&text);
        assert_eq!(problems(&saved), [], "{text}");
        let now = saved.resolve("A \"new\" one", &[]).unwrap();
        assert_eq!(now.shape, shape);
        for wanted in &was.colors {
            let (was, now) = (color(&was, &wanted.tags).unwrap(), color(&now, &wanted.tags).expect(&wanted.tags));
            let near = was.iter().zip(now).all(|(a, b)| (a - b).abs() < 0.005);
            assert!(near, "{name}, {}: {was:?} {now:?}", wanted.tags);
        }
    }
    assert!(themes.write("New", "Nothing", &[], &themes.resolve("Mine (Dark)", &[]).unwrap().shape).is_none());
    assert!(themes.is_free("New") && !themes.is_free("mine") && !themes.is_free("default") && !themes.is_free(" "));
    // A file is another theme's whatever it is called, or can't be read yet.
    let mut themes = Themes::default();
    themes.set_files(&[("Pink.kdl", "theme \"Rose\" based-on=\"Default\""), ("half_done.kdl", "theme \"")]);
    assert!(themes.is_free("Blue") && !themes.is_free("rose") && !themes.is_free("Pink") && !themes.is_free("Half done"));
}

#[test]
fn a_changed_copy_says_only_what_differs() {
    let themes = with(MINE);
    let (mine, square) = (themes.resolve("Mine (Light)", &[]).unwrap(), themes.resolve("Mine, square (Light)", &[]).unwrap());
    assert_eq!(square.colors, mine.colors);
    // What neither says is the default's.
    assert_eq!(mine.shape, Shape { corner: 0.3, gap: 0.2, ..themes.resolve("Default (Dark)", &[]).unwrap().shape });
    assert_eq!(square.shape, Shape { corner: 0.0, tabs: Tabs::Line, ..mine.shape });
}

#[test]
fn a_line_that_cannot_be_read_is_reported_and_the_rest_used() {
    let themes = with(
        r##"theme "Mine" {
    palette "dark" { panel "#1c2128"; text "#e6edf3"; accent "orange"; }
    palette "light" { panel "#ffffff"; text "#1d1c1a"; accent "#a34c17"; }
    shape corner=9 gap=0.2 wobble=1 ground="yes" strip-wide=2
    tabs "fancy"
    fireworks "always"
}
theme "Lost" based-on="Nothing"
"##,
    );
    assert_eq!(
        problems(&themes),
        [
            (2, "\"accent\" needs a color, as \"#rrggbb\" or \"#rrggbbaa\".".to_owned()),
            (2, "A palette needs a panel, a text and an accent color.".to_owned()),
            (4, "\"corner\" is a number from 0 to 2.".to_owned()),
            (4, "This version has no \"wobble\" in a shape.".to_owned()),
            (4, "\"ground\" is true or false.".to_owned()),
            (4, "\"strip-wide\" is true or false.".to_owned()),
            (5, "\"fancy\" is no way to draw tabs: use one of body, line, segmented, pill.".to_owned()),
            (6, "This version has no \"fireworks\" in a theme.".to_owned()),
            (8, "\"Lost\" is based on \"Nothing\", which is no theme.".to_owned()),
        ]
    );
    // One side is left, so the theme goes by its name.
    let mine = themes.resolve("Mine", &[]).unwrap();
    assert_eq!((mine.shape.gap, mine.shape.corner, mine.shape.tabs), (0.2, 0.7, Tabs::Pill));
    assert!(themes.resolve("Lost (Dark)", &[]).is_some());
}

#[test]
fn themes_based_on_each_other_end() {
    let themes = with("theme \"A\" based-on=\"B\"\ntheme \"B\" based-on=\"A\" { tabs \"line\"; }\n");
    assert_eq!(problems(&themes).len(), 2);
    assert_eq!(themes.resolve("A (Dark)", &[]).unwrap().shape.tabs, Tabs::Line);
}

#[test]
fn text_that_is_no_theme_file_is_one_problem() {
    let themes = with("theme \"Mine\" {\n    shape corner=\n}\n");
    assert_eq!(problems(&themes).len(), 1);
    assert_eq!(themes.names().count(), 5);
}

#[test]
fn files_are_read_again_only_when_they_change() {
    let mut themes = with(MINE);
    let before = themes.generation();
    assert!(!themes.set_files(&[("mine.kdl", MINE)]));
    assert_eq!(themes.generation(), before);
    assert!(themes.set_files(&[("mine.kdl", "theme \"Other\" { shape gap=0; }")]));
    assert!(themes.generation() != before && themes.named("Mine (Dark)").is_none());
    assert!(!themes.named("Other (Dark)").unwrap().built_in);
    assert!(themes.set_files(&[]));
    assert_eq!(themes.names().count(), 5);
}

#[test]
fn a_name_that_is_taken_is_reported() {
    let mut themes = Themes::default();
    themes.set_files(&[("a.kdl", "theme \"Default\" { tabs \"line\"; }"), ("b.kdl", MINE), ("c.kdl", "\ntheme \"mine\"")]);
    let found: Vec<_> = themes.problems().map(|(file, problem)| (file.to_owned(), problem.line, problem.message)).collect();
    let taken = |file: &str, line, name| (file.to_owned(), line, format!("There is already a theme \"{name}\"."));
    assert_eq!(found, [taken("a.kdl", 1, "Default"), taken("c.kdl", 2, "mine")]);
    assert_eq!(themes.names().count(), 9);
    assert_eq!(themes.resolve("Default (Dark)", &[]).unwrap().shape.tabs, Tabs::Pill);
}

#[test]
fn a_name_no_theme_has_gives_the_default_on_its_side() {
    let themes = Themes::default();
    assert!(themes.resolve("VS (Light)", &[]).is_none());
    for (name, instead) in
        [("VS (Light)", "Default (Light)"), ("vs_light", "Default (Light)"), ("Grove", "Default (Dark)"), ("", "Default (Dark)")]
    {
        assert_eq!(themes.instead_of(name).label, instead, "{name}");
    }
}
