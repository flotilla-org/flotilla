//! What a frame's setting and theme reads cost the Rust heap (AGENTS.md,
//! "Allocation"): nothing, whether values are saved, defaulted or changing.
//! Only the first sight of a value that can't be read allocates, to say so.
use std::ptr;

use rigging_alloc::allocations;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}

/// Reads five settings as a frame does, with `gap` saved on this device;
/// returns the gap, and whether there was anything to tell the user.
fn frame(h: *mut WheelhouseSettings, gap: &str) -> (f32, bool) {
    let mut last = (0.0, false);
    for (name, want) in [
        ("animations", WHEELHOUSE_SETTING_SWITCH),
        ("font_size", WHEELHOUSE_SETTING_COUNT),
        ("tab_style", WHEELHOUSE_SETTING_TEXT),
        ("background", WHEELHOUSE_SETTING_TEXT),
        ("panel_gap", WHEELHOUSE_SETTING_AMOUNT),
    ] {
        let mut saved = [text(""); WHEELHOUSE_SETTING_LEVELS];
        if name == "background" {
            saved[WHEELHOUSE_SETTING_DEVICE as usize] = text(if gap == "1" { "eddy" } else { "copper" });
        }
        if name == "panel_gap" {
            saved[WHEELHOUSE_SETTING_DEVICE as usize] = text(gap);
        }
        let query = WheelhouseSettingQuery {
            name: text(name),
            kind: text("text"),
            saved,
            levels: (1 << WHEELHOUSE_SETTING_LEVELS) - 1,
            own: 0,
            declared: ptr::null(),
        };
        let mut value = WheelhouseSettingValue { on: 0, count: 0, amount: 0.0, text: text(""), message: text("") };
        assert_eq!(unsafe { wheelhouse_setting_read(h, &query, want, &mut value) }, 1);
        last = (value.amount, value.message.len != 0);
    }
    last
}

#[test]
fn reading_settings_allocates_only_to_report_an_unreadable_value() {
    let h = wheelhouse_settings_new();
    unsafe { wheelhouse_you_load(h, &text("tab_style \"line\"\nfont_size 13\n")) };
    frame(h, "0.5");
    let idle = allocations(|| (0..1000).for_each(|_| assert_eq!(frame(h, "0.5"), (0.5, false))));
    let busy = allocations(|| (0..1000).for_each(|n| assert_eq!(frame(h, ["0.25", "1"][n % 2]), ([0.25, 1.0][n % 2], false))));
    let first = allocations(|| assert_eq!(frame(h, "wide"), (0.75, true)));
    let after = allocations(|| (0..1000).for_each(|_| assert_eq!(frame(h, "wide"), (0.75, false))));
    eprintln!("setting reads: {idle} allocations over 1000 idle frames, {busy} over 1000 changing ones, {first} to report, {after} after");
    assert_eq!((idle, busy, after), (0, 0, 0));
    assert!(first > 0);
    unsafe { wheelhouse_settings_free(h) };
}

/// Asks for what is behind the window and its parts, and how much they show.
unsafe fn behind(h: *mut WheelhouseSettings) {
    let none = || WheelhouseThemeBackground { kind: 0, name: text(""), glow_count: 0, darkest: 0.0, brightest: 0.0 };
    let (mut background, mut part) = (none(), WheelhouseThemePart { fill: 0, tint: 0.0, blur: 0.0, own: none() });
    let mut glow = WheelhouseThemeGlow { color: [0.0; 4], x: 0.0, y: 0.0, size: 0.0 };
    assert_eq!(wheelhouse_theme_background(h, &mut background), 1);
    assert_eq!((background.kind, background.glow_count), (WHEELHOUSE_BACKGROUND_WASH, 3));
    for index in 0..background.glow_count {
        assert_eq!(wheelhouse_theme_glow(h, WHEELHOUSE_PART_WINDOW, index, &mut glow), 1);
    }
    for of in 0..WHEELHOUSE_PARTS as u32 {
        assert_eq!(wheelhouse_theme_part(h, of, &mut part), 1);
        let (over, texts) = ([0.01, 0.01, 0.01, 1.0], [[0.8, 0.8, 0.8, 1.0], [0.4, 0.4, 0.4, 1.0]]);
        let share = wheelhouse_part_tint(part.tint, &over, texts.as_ptr(), texts.len(), background.darkest, background.brightest);
        assert!(share >= part.tint);
    }
}

/// Asks for the window's theme and all its colors, as a frame does.
fn theme(h: *mut WheelhouseSettings, name: &str, colors: &[WheelhouseThemeColor]) -> u64 {
    let mut out = WheelhouseTheme { key: 0, glass: text(""), color_count: 0, sidebar: 0 };
    let mut drawn = WheelhouseDrawnColor { tags: text(""), linear: [0.0; 4] };
    unsafe {
        wheelhouse_theme_follow(h, text(name));
        assert_eq!(wheelhouse_theme(h, text(name), colors.as_ptr(), colors.len(), 1, &mut out), 1);
        (0..out.color_count).for_each(|index| assert_eq!(wheelhouse_theme_drawn(h, index, &mut drawn), 1));
        behind(h);
    }
    out.key
}

#[test]
fn drawing_in_a_theme_allocates_only_when_it_changes() {
    let h = wheelhouse_settings_new();
    let colors =
        [WheelhouseThemeColor { tags: text("accent"), value: 0xd98e5fff }, WheelhouseThemeColor { tags: text("text"), value: 0xecebe8ff }];
    for name in ["Default (Dark)", "Gone (Light)"] {
        let mut key = 0;
        let first = allocations(|| key = theme(h, name, &colors));
        let idle = allocations(|| (0..1000).for_each(|_| assert_eq!(theme(h, name, &colors), key)));
        eprintln!("{name}: {first} allocations to make, {idle} over 1000 idle frames");
        assert_eq!(idle, 0);
        assert!(first > 0);
        assert_ne!(theme(h, name, &colors[..1]), key);
    }
    unsafe { wheelhouse_settings_free(h) };
}
