//! Colour rules through the Chart's public API: the spec's `colors` by
//! label, then a declared colour (a category's `color`, a colour source's
//! value), then a level, then the palette by index; series keeping their
//! colour as they come, go and return; and past six series, a second
//! channel.

use binnacle_chart::{
    ASSIGNED_LABELS, BUSY_LINE_WIDTH, BarSpec, Chart, ChartField, ChartSchema, ChartSpec,
    ColorChoice, Colors, FieldKind, FieldSupport, GroupingSupport, LINE_WIDTH, Paint, SchemaField,
    StateTimelineSpec, Surface, TimeSeriesSpec, Variant, YChannel,
};
use binnacle_core::{AggregateValue, Key};
use binnacle_format::facts::{CategoryFacts, Threshold};
use binnacle_format::palette::{Color, Level, Rgb};
use binnacle_format::{Role, Timestamp};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const STATE: Key = Key(0);
const STAGE: Key = Key(1);
const SECS: Key = Key(2);
const SHADE: Key = Key(3);

/// A job: its state, its stage, its seconds and its stage's colour.
type Job = (&'static str, &'static str, i64, &'static str);

fn job(state: &'static str, stage: &'static str) -> Job {
    (state, stage, 10, "")
}

fn source(jobs: &[Job]) -> GroupedMemory<Job> {
    GroupedMemory::new(
        MemorySource::<Job>::new(jobs.len(), 4)
            .bytes_column(STATE, |j: &Job| Some(j.0.as_bytes().into()))
            .text_column(STATE, |j: &Job| Some(j.0.into()))
            .bytes_column(STAGE, |j: &Job| Some(j.1.as_bytes().into()))
            .text_column(STAGE, |j: &Job| Some(j.1.into()))
            .i64_column(SECS, |j: &Job| Some(j.2))
            .bytes_column(SHADE, |j: &Job| Some(j.3.as_bytes().into()))
            .text_column(SHADE, |j: &Job| Some(j.3.into())),
    )
}

fn scenario(spec: impl Into<ChartSpec>, jobs: Vec<Job>) -> ChartScenario<Job> {
    let source = source(&jobs);
    let surface = Surface::new(80.0, 12.0).dots(1.0, 8.0);
    ChartScenario::new(jobs, source, Chart::new(spec), surface)
}

fn settled(s: &mut ChartScenario<Job>) -> ChartFrame {
    s.frame();
    s.frame();
    s.frame()
}

fn category(value: &str, level: Option<Level>, color: Option<Color>) -> CategoryFacts {
    CategoryFacts {
        value: value.into(),
        level,
        color,
    }
}

const BRAND: Color = Color {
    light: Rgb(0x11, 0x22, 0x33),
    dark: Rgb(0x44, 0x55, 0x66),
};

/// The stage field: `build` declares a colour and a level, `test` a level,
/// `deploy` nothing, in that order.
fn stages() -> ChartField {
    let mut field = ChartField::new("Stage");
    field.facts.categories = vec![
        category("build", Some(Level::Ok), Some(BRAND)),
        category("test", Some(Level::Warn), None),
        category("deploy", None, None),
    ];
    field
}

/// The paint of `stage`'s bar in band `done`, a declared one as its colour.
fn paint(f: &ChartFrame, stage: &str) -> Option<(Paint, Option<Color>)> {
    let bar = f.bar("done", stage)?;
    let color = match bar.paint {
        Paint::Declared(n) => Some(f.colors[n as usize]),
        _ => None,
    };
    Some((bar.paint, color))
}

fn declared(f: &ChartFrame, stage: &str) -> Option<Color> {
    paint(f, stage)?.1
}

fn all_stages() -> Vec<Job> {
    ["build", "test", "deploy", "lint", "audit"]
        .into_iter()
        .map(|stage| job("done", stage))
        .collect()
}

#[test]
fn a_declared_colour_comes_before_a_level_and_a_level_before_the_palette() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), all_stages());
    s.chart.set_field(STAGE, stages());
    let f = settled(&mut s);
    assert_eq!(declared(&f, "build"), Some(BRAND), "its category's colour");
    assert_eq!(paint(&f, "test").unwrap().0, Paint::Level(Level::Warn));
    // A category with a declared order keeps its place in it; the rest
    // take the next indexes past the declared ones.
    assert_eq!(paint(&f, "deploy").unwrap().0, Paint::Series(2));
    let mut rest = [paint(&f, "lint").unwrap().0, paint(&f, "audit").unwrap().0];
    rest.sort_by_key(|p| format!("{p:?}"));
    assert_eq!(rest, [Paint::Series(3), Paint::Series(4)]);
    // The legend shows the same paints.
    let legend: Vec<Paint> = f.legend.iter().map(|e| e.paint).collect();
    assert!(legend.contains(&Paint::Level(Level::Warn)), "{legend:?}");
}

#[test]
fn the_specs_colors_come_before_every_other_rule_by_label() {
    let colors = Colors::default()
        .with("build", ColorChoice::parse("critical").unwrap())
        .with("test", ColorChoice::pair("#ABCDEF", "#123456").unwrap())
        .with("deploy", ColorChoice::palette(4).unwrap())
        .with("lint", ColorChoice::parse("#00ff00").unwrap())
        .with("no such stage", ColorChoice::parse("ok").unwrap());
    let spec = ChartSpec::from(BarSpec::new(STATE).series(STAGE)).with_colors(colors);
    let mut s = scenario(spec, all_stages());
    s.chart.set_field(STAGE, stages());
    let f = settled(&mut s);
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Level(Level::Critical));
    let test = Color {
        light: Rgb(0xAB, 0xCD, 0xEF),
        dark: Rgb(0x12, 0x34, 0x56),
    };
    assert_eq!(declared(&f, "test"), Some(test));
    assert_eq!(paint(&f, "deploy").unwrap().0, Paint::Series(4));
    assert_eq!(declared(&f, "lint"), Some(Color::both(Rgb(0, 0xFF, 0))));
    // An unmatched label is kept and ignored; audit takes the palette.
    assert!(matches!(paint(&f, "audit").unwrap().0, Paint::Series(_)));
    assert_eq!(f.colors.len(), 2, "each declared colour once");
}

#[test]
fn a_colors_entry_that_does_not_read_is_an_error() {
    assert!(ColorChoice::parse("#12345").is_err());
    assert!(ColorChoice::parse("blue").is_err());
    assert!(ColorChoice::parse("#12345G").is_err());
    assert!(ColorChoice::pair("#123456", "dark").is_err());
    assert!(ColorChoice::palette(6).is_err());
    assert_eq!(ColorChoice::palette(5), Ok(ColorChoice::Palette(5)));
    assert_eq!(
        ColorChoice::parse("#a0B1c2"),
        Ok(ColorChoice::Color(Color::both(Rgb(0xA0, 0xB1, 0xC2))))
    );
    assert_eq!(
        ColorChoice::parse("neutral"),
        Ok(ColorChoice::Level(Level::Neutral))
    );
}

#[test]
fn a_thresholds_level_paints_a_palette_series_but_not_a_declared_one() {
    let spec = BarSpec::new(STATE)
        .series(STAGE)
        .y(vec![AggregateValue::of(SECS, "sum")]);
    let mut s = scenario(spec, vec![job("done", "build"), job("done", "deploy")]);
    s.chart.set_field(STAGE, stages());
    let mut secs = ChartField::new("Seconds");
    secs.facts.thresholds = vec![Threshold {
        value: 5.0,
        level: Level::Critical,
    }];
    s.chart.set_field(SECS, secs);
    let f = settled(&mut s);
    assert_eq!(declared(&f, "build"), Some(BRAND));
    assert_eq!(
        paint(&f, "deploy").unwrap().0,
        Paint::Level(Level::Critical)
    );
}

#[test]
fn a_series_keeps_its_colour_as_others_come_and_go_and_when_it_returns() {
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![job("done", "build"), job("done", "test")],
    );
    let f = settled(&mut s);
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Series(0));
    assert_eq!(paint(&f, "test").unwrap().0, Paint::Series(1));
    // Build goes and a new stage comes: test keeps its colour, and the
    // new one takes the next, not build's.
    s.replace(vec![job("done", "test"), job("done", "lint")]);
    let f = settled(&mut s);
    assert_eq!(paint(&f, "test").unwrap().0, Paint::Series(1));
    assert_eq!(paint(&f, "lint").unwrap().0, Paint::Series(2));
    // Build returns to its own.
    s.replace(vec![job("done", "build"), job("done", "lint")]);
    let f = settled(&mut s);
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Series(0));
    assert_eq!(paint(&f, "lint").unwrap().0, Paint::Series(2));
    let saved = s.chart.series_colors();
    assert_eq!(
        saved,
        [("build".into(), 0), ("test".into(), 1), ("lint".into(), 2)]
    );
}

#[test]
fn restored_series_colours_carry_over_to_a_chart_opened_again() {
    let saved: Vec<(String, u32)> = vec![("test".into(), 4), ("lint".into(), 1)];
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![
            job("done", "build"),
            job("done", "lint"),
            job("done", "test"),
        ],
    );
    s.chart.restore_series_colors(&saved);
    let f = settled(&mut s);
    assert_eq!(paint(&f, "test").unwrap().0, Paint::Series(4));
    assert_eq!(paint(&f, "lint").unwrap().0, Paint::Series(1));
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Series(5), "past them");
}

#[test]
fn past_six_series_colours_cycle_with_a_second_channel_in_bars_and_the_legend() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let jobs: Vec<Job> = names.iter().map(|&n| job("done", n)).collect();
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), jobs);
    s.surface = Surface::new(200.0, 12.0).dots(1.0, 8.0);
    let f = settled(&mut s);
    for (i, n) in names.iter().enumerate() {
        let bar = f.bar("done", n).unwrap();
        assert_eq!(bar.paint, Paint::Series(i as u32));
        let want = if i < 6 {
            Variant::Solid
        } else {
            Variant::Second
        };
        assert_eq!(bar.variant, want, "{n}");
    }
    let legend: Vec<(Paint, Variant)> = f.legend.iter().map(|e| (e.paint, e.variant)).collect();
    assert_eq!(legend.len(), 9);
    assert_eq!(legend[7], (Paint::Series(7), Variant::Second));
    assert_eq!(Paint::Series(12).variant(), Variant::Third);
    assert_eq!(Paint::Series(18).variant(), Variant::Solid);
    assert_eq!(Paint::Level(Level::Ok).variant(), Variant::Solid);
}

/// A reading: its minute, its load and its host.
type Reading = (i64, f64, String);

fn readings(hosts: usize) -> Vec<Reading> {
    (0..hosts)
        .flat_map(|h| (0..5i64).map(move |m| (m, (h as i64 * 10 + m) as f64, format!("h{h}"))))
        .collect()
}

fn lines(hosts: usize) -> ChartFrame {
    const TIME: Key = Key(0);
    const LOAD: Key = Key(1);
    const HOST: Key = Key(2);
    let rows = readings(hosts);
    let source = MemorySource::<Reading>::new(rows.len(), 3)
        .date_column(TIME, |r: &Reading| Some(r.0 * 60_000))
        .f64_column(LOAD, |r: &Reading| Some(r.1))
        .bytes_column(HOST, |r: &Reading| Some(r.2.as_bytes().to_vec().into()))
        .text_column(HOST, |r: &Reading| Some(r.2.clone().into()));
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let surface = Surface::new(120.0, 12.0).dots(2.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), Chart::new(spec), surface);
    s.frame();
    s.frame();
    s.frame()
}

#[test]
fn lines_past_six_are_dashed_and_strokes_widen_past_four() {
    let few = lines(4);
    assert_eq!(few.lines.len(), 4);
    assert!(
        few.lines
            .iter()
            .all(|l| l.width == LINE_WIDTH && l.dash.is_none())
    );
    let many = lines(9);
    assert_eq!(many.lines.len(), 9);
    assert!(many.lines.iter().all(|l| l.width == BUSY_LINE_WIDTH));
    let dashed: Vec<(Variant, Option<[f32; 2]>)> = (many.lines.iter())
        .map(|l| (l.variant, l.dash))
        .filter(|(v, _)| *v != Variant::Solid)
        .collect();
    assert_eq!(dashed, vec![(Variant::Second, Some([6.0, 3.0])); 3]);
    // Each dash is at least twice the stroke's width.
    let short = binnacle_chart::dash_of(Variant::Third, BUSY_LINE_WIDTH).unwrap();
    assert_eq!(short, [4.0, 2.0]);
    assert!(lines(5).lines.iter().all(|l| l.width == BUSY_LINE_WIDTH));
}

#[test]
fn a_colour_source_paints_each_series_the_colour_its_rows_carry() {
    let rows = vec![
        ("done", "build", 10, "#FF9900"),
        ("done", "test", 10, "#4285F4"),
        ("done", "lint", 10, "not a colour"),
    ];
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), rows);
    s.chart.set_color_source(STAGE, Some(SHADE));
    let f = settled(&mut s);
    assert_eq!(declared(&f, "build"), Color::parse("#FF9900"));
    assert_eq!(declared(&f, "test"), Color::parse("#4285F4"));
    assert!(matches!(paint(&f, "lint").unwrap().0, Paint::Series(_)));
    assert_eq!(f.bars.len(), 3, "a column a stage, labelled by its stage");
}

#[test]
fn a_schema_field_names_its_colour_source_by_a_color_role_field() {
    let rows = vec![
        ("done", "build", 10, "#FF9900"),
        ("done", "test", 10, "#4285F4"),
    ];
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), rows);
    let field = |key, name: &str, kind, roles: &[Role]| SchemaField {
        key,
        name: name.into(),
        field: ChartField::new(name),
        kind,
        roles: roles.to_vec(),
    };
    let mut stage = field(STAGE, "stage", FieldKind::Text, &[]);
    stage.field.facts.color = Some("shade".into());
    let schema = ChartSchema {
        fields: vec![
            field(STATE, "state", FieldKind::Text, &[]),
            stage,
            field(SECS, "secs", FieldKind::Number, &[]),
            field(SHADE, "shade", FieldKind::Text, &[Role::Color]),
        ],
        primary_key: vec![],
    };
    let mut support = GroupingSupport::default();
    let groups = FieldSupport {
        group: true,
        pivot: true,
        ..FieldSupport::default()
    };
    for key in [STATE, STAGE, SHADE] {
        support.fields.insert(key, groups.clone());
    }
    s.chart.set_schema(&schema, &support);
    let f = settled(&mut s);
    assert_eq!(declared(&f, "build"), Color::parse("#FF9900"));
    // A field named as the source but without the role is no source.
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![("done", "build", 10, "#FF9900")],
    );
    let mut unnamed = schema.clone();
    unnamed.fields[3].roles.clear();
    s.chart.set_schema(&unnamed, &support);
    let f = settled(&mut s);
    assert!(matches!(paint(&f, "build").unwrap().0, Paint::Series(_)));
    // Nor one the source cannot split columns by.
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![("done", "build", 10, "#FF9900")],
    );
    support.fields.remove(&SHADE);
    s.chart.set_schema(&schema, &support);
    let f = settled(&mut s);
    assert!(matches!(paint(&f, "build").unwrap().0, Paint::Series(_)));
    assert!(f.unavailable.is_empty(), "{:?}", f.unavailable);
}

/// An entity's row: its name, its state and its state's colour.
type Entity = (&'static str, &'static str, &'static str);

#[test]
fn a_timelines_states_take_their_colour_sources_colours_and_the_specs_colors() {
    const NAME: Key = Key(0);
    const PHASE: Key = Key(1);
    const HUE: Key = Key(2);
    let rows: Vec<Entity> = vec![
        ("alpha", "running", "#00FF00"),
        ("bravo", "failed", "#FF0000"),
        ("charlie", "idle", "#0000FF"),
    ];
    let source = MemorySource::<Entity>::new(rows.len(), 3)
        .bytes_column(NAME, |e: &Entity| Some(e.0.as_bytes().into()))
        .text_column(NAME, |e: &Entity| Some(e.0.into()))
        .bytes_column(PHASE, |e: &Entity| Some(e.1.as_bytes().into()))
        .text_column(PHASE, |e: &Entity| Some(e.1.into()))
        .bytes_column(HUE, |e: &Entity| Some(e.2.as_bytes().into()))
        .text_column(HUE, |e: &Entity| Some(e.2.into()));
    let colors = Colors::default().with("idle", ColorChoice::parse("warn").unwrap());
    let spec = ChartSpec::from(StateTimelineSpec::new(NAME, PHASE)).with_colors(colors);
    let mut chart = Chart::new(spec);
    chart.set_now(Timestamp::from_unix_millis(600_000));
    chart.set_color_source(PHASE, Some(HUE));
    let surface = Surface::new(60.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    s.frame();
    s.frame();
    // Seen first at 10:00 with no start of their own: a minute on, the
    // runs have length.
    s.chart.set_now(Timestamp::from_unix_millis(660_000));
    s.frame();
    let f = s.frame();
    let paints: Vec<Paint> = f.runs.iter().map(|r| r.paint).collect();
    let color = |p: Paint| match p {
        Paint::Declared(n) => Some(f.colors[n as usize]),
        _ => None,
    };
    assert_eq!(paints.len(), 3, "{paints:?}");
    assert_eq!(color(paints[0]), Color::parse("#00FF00"));
    assert_eq!(color(paints[1]), Color::parse("#FF0000"));
    assert_eq!(paints[2], Paint::Level(Level::Warn), "the spec's first");
}

/// A raw reading: its minute, its load, its host and its host's colour.
type Tinted = (i64, f64, &'static str, &'static str);

#[test]
fn a_raw_time_series_takes_its_series_colours_from_its_rows() {
    const TIME: Key = Key(0);
    const LOAD: Key = Key(1);
    const HOST: Key = Key(2);
    const HUE: Key = Key(3);
    let rows: Vec<Tinted> = (0..4i64)
        .flat_map(|m| [(m, 1.0, "web", "#123456"), (m, 2.0, "db", "#654321")])
        .collect();
    let source = MemorySource::<Tinted>::new(rows.len(), 4)
        .date_column(TIME, |r: &Tinted| Some(r.0 * 60_000))
        .f64_column(LOAD, |r: &Tinted| Some(r.1))
        .bytes_column(HOST, |r: &Tinted| Some(r.2.as_bytes().into()))
        .text_column(HOST, |r: &Tinted| Some(r.2.into()))
        .bytes_column(HUE, |r: &Tinted| Some(r.3.as_bytes().into()))
        .text_column(HUE, |r: &Tinted| Some(r.3.into()));
    let spec = TimeSeriesSpec::new(TIME)
        .y(vec![YChannel::field(LOAD)])
        .series(HOST);
    let mut chart = Chart::new(spec);
    chart.set_color_source(HOST, Some(HUE));
    assert_eq!(chart.raw_fields(), Some(&[TIME, LOAD, HOST, HUE][..]));
    let surface = Surface::new(120.0, 12.0).dots(2.0, 4.0);
    let mut s = ChartScenario::new(rows, GroupedMemory::new(source), chart, surface);
    s.frame();
    s.frame();
    let f = s.frame();
    assert_eq!(f.lines.len(), 2, "a line a host, not a colour");
    let mut colors: Vec<Color> = (f.lines.iter())
        .map(|l| match l.paint {
            Paint::Declared(n) => f.colors[n as usize],
            other => panic!("{other:?}"),
        })
        .collect();
    colors.sort_by_key(|c| c.light.hex());
    assert_eq!(
        colors,
        [
            Color::parse("#123456").unwrap(),
            Color::parse("#654321").unwrap()
        ]
    );
}

#[test]
fn restoring_colours_never_repaints_a_label_already_painted() {
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![job("done", "build"), job("done", "test")],
    );
    let f = settled(&mut s);
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Series(0));
    // A save that gave build another index, and one for a stage not seen.
    s.chart
        .restore_series_colors(&[("build".into(), 3), ("lint".into(), 5)]);
    s.replace(vec![job("done", "build"), job("done", "lint")]);
    let f = settled(&mut s);
    assert_eq!(paint(&f, "build").unwrap().0, Paint::Series(0), "kept");
    assert_eq!(paint(&f, "lint").unwrap().0, Paint::Series(5), "restored");
}

#[test]
fn past_the_labels_a_chart_keeps_a_label_takes_a_steady_index_it_does_not_keep() {
    let saved: Vec<(String, u32)> = (0..ASSIGNED_LABELS + 10)
        .map(|i| (format!("old{i}"), i as u32))
        .collect();
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        vec![job("done", "build"), job("done", "test")],
    );
    s.chart.restore_series_colors(&saved);
    assert_eq!(
        s.chart.series_colors().len(),
        ASSIGNED_LABELS,
        "the rest not kept"
    );
    let f = settled(&mut s);
    let index = |f: &ChartFrame, stage| match paint(f, stage).unwrap().0 {
        Paint::Series(i) => i,
        other => panic!("{other:?}"),
    };
    let (build, test) = (index(&f, "build"), index(&f, "test"));
    assert!(build < 18 && test < 18, "{build} {test}");
    assert_eq!(s.chart.series_colors().len(), ASSIGNED_LABELS);
    // The same each time it is painted.
    s.replace(vec![job("done", "test"), job("done", "build")]);
    let f = settled(&mut s);
    assert_eq!((index(&f, "build"), index(&f, "test")), (build, test));
}
