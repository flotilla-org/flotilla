//! The default chart palette, as the styling research lists it.

use binnacle_format::palette::{self, Ansi16, Level, SERIES};

#[test]
fn the_series_colours_are_the_researched_table_and_cycle_by_six() {
    let table: Vec<(String, String, Ansi16)> = (SERIES.iter())
        .map(|s| (s.light.hex(), s.dark.hex(), s.ansi))
        .collect();
    let want = [
        ("#0072B2", "#3D8FD1", Ansi16::Blue),
        ("#E69F00", "#E69F00", Ansi16::Yellow),
        ("#009E73", "#1AAF84", Ansi16::Green),
        ("#CC79A7", "#D98CB8", Ansi16::Magenta),
        ("#D55E00", "#E8743B", Ansi16::Red),
        ("#56B4E9", "#8CCBF2", Ansi16::Cyan),
    ];
    let want: Vec<(String, String, Ansi16)> = (want.iter())
        .map(|&(l, d, a)| (l.to_owned(), d.to_owned(), a))
        .collect();
    assert_eq!(table, want);
    assert_eq!(palette::series(6), SERIES[0]);
    assert_eq!(palette::series(11), SERIES[5]);
}

#[test]
fn every_series_colour_has_its_own_ansi_colour() {
    let mut ansi: Vec<Ansi16> = SERIES.iter().map(|s| s.ansi).collect();
    ansi.sort_by_key(|a| *a as u8);
    ansi.dedup();
    assert_eq!(ansi.len(), SERIES.len());
}

#[test]
fn the_level_colours_are_the_researched_table() {
    let table: Vec<(String, String, Ansi16)> = (Level::ALL.iter())
        .map(|l| l.swatch())
        .map(|s| (s.light.hex(), s.dark.hex(), s.ansi))
        .collect();
    let want = [
        ("#00876C", "#2DBE8C", Ansi16::Green),
        ("#E8A317", "#F2C14E", Ansi16::Yellow),
        ("#D93A2B", "#FF6B5B", Ansi16::Red),
        ("#98A2B3", "#7F8796", Ansi16::DarkGray),
    ];
    let want: Vec<(String, String, Ansi16)> = (want.iter())
        .map(|&(l, d, a)| (l.to_owned(), d.to_owned(), a))
        .collect();
    assert_eq!(table, want);
}
