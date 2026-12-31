//! `flotilla allocations`: what each of a running daemon's operations allocates, as
//! `flotilla_tracing::allocations` counts it.

#[cfg(unix)]
use std::{collections::HashMap, path::Path};

#[cfg(unix)]
use color_eyre::eyre::{eyre, WrapErr as _};
use color_eyre::Result;
use comfy_table::{presets::UTF8_FULL_CONDENSED, CellAlignment, Table};
use flotilla_protocol::output::OutputFormat;
use flotilla_tracing::allocations::{Allocated, Report};
#[cfg(unix)]
use flotilla_tracing::pprof::Profile;

#[cfg(unix)]
use self::symbols::Symbols;
#[cfg(unix)]
use crate::cli::args::AllocationsSubCommand;
use crate::cli::args::{AllocationsArgs, Cli};

#[cfg(unix)]
pub mod stacks;
#[cfg(unix)]
mod symbols;

#[cfg(unix)]
pub async fn run_allocations_command(cli: &Cli, args: AllocationsArgs, format: OutputFormat) -> Result<()> {
    use super::daemon_http::{request, request_json, Method};

    super::connection::reset_sigpipe();
    if let Some(AllocationsSubCommand::Show { file, allocated, top }) = &args.command {
        return show(file, if *allocated { stacks::Which::Allocated } else { stacks::Which::Held }, *top, format);
    }
    let daemon = cli.daemon_endpoint().map_err(|error| eyre!(error))?;
    const RECORDING: &str = "/v1/allocations/recording";
    match args.command {
        Some(AllocationsSubCommand::Start { every }) => {
            let path = format!("{RECORDING}?every={every}");
            request(&daemon, Method::POST, &path, "a recording of its allocations").await.map_err(|error| eyre!(error))?;
            println!("Recording. End it with `flotilla allocations stop`.");
            return Ok(());
        }
        Some(AllocationsSubCommand::Stop { output, symbols }) => {
            let answer = request(&daemon, Method::DELETE, RECORDING, "its recording of allocations").await;
            let mut profile = Profile::from_file(&answer.map_err(|error| eyre!(error))?)?;
            let named = name_calls(&mut profile, symbols.as_deref());
            // Written even without names, which a viewer can still find: the daemon's copy is gone.
            std::fs::write(&output, profile.to_file()?).wrap_err_with(|| format!("write {}", output.display()))?;
            println!("{}", recorded(&profile, &output));
            return named;
        }
        Some(AllocationsSubCommand::Show { .. }) | None => {}
    }
    let answer = request_json(&daemon, Method::GET, "/v1/allocations", "its allocations").await.map_err(|error| eyre!(error))?;
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&answer)?),
        OutputFormat::Human => print!("{}", ranking(&serde_json::from_value(answer)?, args.top)),
    }
    Ok(())
}

#[cfg(not(unix))]
pub async fn run_allocations_command(_cli: &Cli, _args: AllocationsArgs, _format: OutputFormat) -> Result<()> {
    Err(color_eyre::eyre::eyre!("a daemon's allocations are read over its socket, which this platform has none of"))
}

/// Prints the stacks of the recording in `file`.
#[cfg(unix)]
fn show(file: &Path, which: stacks::Which, top: usize, format: OutputFormat) -> Result<()> {
    let recorded = std::fs::read(file).wrap_err_with(|| format!("read {}", file.display()))?;
    let profile = Profile::from_file(&recorded).wrap_err_with(|| format!("{} is no recording of allocations", file.display()))?;
    if !profile.mapping.iter().any(|mapping| mapping.has_functions) {
        return Err(eyre!("{} names no functions: `flotilla allocations stop` could not find the daemon's symbols", file.display()));
    }
    let stacks = stacks::stacks(&profile, which);
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&stacks)?),
        OutputFormat::Human => print!("{}", stacks::listing(&stacks, which, top)),
    }
    Ok(())
}

/// Names a profile's calls from `symbols`, which must be of the daemon's own build, or else from
/// the program it runs; calls into libraries from this machine's files, where they are the same
/// build.
#[cfg(unix)]
pub fn name_calls(profile: &mut Profile, symbols: Option<&Path>) -> Result<()> {
    let program = profile.mapping.first().ok_or_else(|| eyre!("the daemon could not say where its program is loaded"))?;
    let (file, build_id) = (profile.string(program.filename).to_owned(), profile.string(program.build_id).to_owned());
    let path = symbols.unwrap_or(Path::new(&file));
    let named = Symbols::read(path)?;
    if named.build_id != build_id || build_id.is_empty() {
        return Err(eyre!(
            "{} is build {}, and the daemon runs build {}: the profile was written without names; name the daemon's build with --symbols",
            path.display(),
            or_unknown(&named.build_id),
            or_unknown(&build_id),
        ));
    }
    let mut files: HashMap<String, Option<Symbols>> = HashMap::from([(file, Some(named))]);
    let strings = profile.string_table.clone();
    profile.name_calls(|mapping, address| {
        let file = &strings[mapping.filename as usize];
        let symbols = files.entry(file.clone()).or_insert_with(|| {
            let loaded = &strings[mapping.build_id as usize];
            Symbols::read(Path::new(file)).ok().filter(|here| !loaded.is_empty() && here.build_id == *loaded)
        });
        let offset = address - mapping.memory_start + mapping.file_offset;
        symbols.as_ref().map(|symbols| symbols.calls_at(offset)).unwrap_or_default()
    });
    Ok(())
}

#[cfg(unix)]
fn or_unknown(build_id: &str) -> &str {
    if build_id.is_empty() {
        "unknown"
    } else {
        build_id
    }
}

/// What a recording found, and what opens it.
#[cfg(unix)]
fn recorded(profile: &Profile, file: &Path) -> String {
    let (allocated, held) = profile.totals();
    format!(
        "{} allocated in {:.1} s, of which {} is still held, from {} stacks: {}\nOpen it with a pprof viewer, such as `go tool pprof -http=: {}` or https://www.speedscope.app.",
        bytes(allocated),
        profile.duration_nanos as f64 / 1e9,
        bytes(held),
        profile.sample.len(),
        file.display(),
        file.display(),
    )
}

/// The operations by bytes, most first, then what no operation is given: the rows add up to the
/// last one, the whole process. The most held is one run's, so it does not add up.
pub fn ranking(report: &Report, top: usize) -> String {
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(["Operation", "Runs", "Bytes each", "Allocations each", "Most held", "Bytes", "Allocations", "Share"]);
    for column in table.column_iter_mut().skip(1) {
        column.set_cell_alignment(CellAlignment::Right);
    }
    let mut row = |name: String, runs: Option<u64>, allocated: Allocated| {
        let each = |total: u64| runs.and_then(|runs| total.checked_div(runs));
        table.add_row([
            name,
            runs.map(count).unwrap_or_default(),
            each(allocated.bytes).map(bytes).unwrap_or_default(),
            each(allocated.allocations).map(count).unwrap_or_default(),
            allocated.most_held_bytes.map(bytes).unwrap_or_default(),
            bytes(allocated.bytes),
            count(allocated.allocations),
            format!("{:.1}%", 100.0 * allocated.bytes as f64 / report.total.bytes.max(1) as f64),
        ]);
    };
    let (shown, rest) = report.operations.split_at(top.min(report.operations.len()));
    for line in shown {
        row(line.operation.clone(), Some(line.runs), line.allocated);
    }
    if !rest.is_empty() {
        let sum = rest.iter().fold(Allocated::default(), |sum, line| Allocated {
            bytes: sum.bytes + line.allocated.bytes,
            allocations: sum.allocations + line.allocated.allocations,
            freed_bytes: sum.freed_bytes + line.allocated.freed_bytes,
            frees: sum.frees + line.allocated.frees,
            most_held_bytes: sum.most_held_bytes.max(line.allocated.most_held_bytes),
        });
        row(format!("({} more operations)", rest.len()), Some(rest.iter().map(|line| line.runs).sum()), sum);
    }
    row("(outside any span)".into(), None, report.outside);
    row("(in spans running now)".into(), None, report.running);
    row("Total since the daemon started".into(), None, report.total);
    format!("{table}\n")
}

/// `bytes` in the largest unit it fills, to three figures.
pub(super) fn bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    // 999.5 would round up to a fourth figure.
    while value >= 999.5 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = if value < 9.995 { 2 } else { usize::from(value < 99.95) };
    format!("{value:.decimals$} {}", UNITS[unit])
}

/// `count` with its thousands apart.
pub(super) fn count(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use flotilla_tracing::allocations::OperationCost;

    use super::*;

    fn allocated(bytes: u64, allocations: u64) -> Allocated {
        Allocated { bytes, allocations, freed_bytes: 0, frees: 0, most_held_bytes: Some(bytes / 10) }
    }

    // The rows a shortened ranking shows still account for the whole process, and an operation
    // that has not finished a first run is no division by zero.
    #[test]
    fn a_shortened_ranking_still_adds_up() {
        let operations = [("views.load", 3, 2_160_000_000, 15_000_000), ("periodic sweep", 0, 40_000, 10), ("small", 7, 7_000, 7)]
            .map(|(operation, runs, bytes, allocations)| OperationCost {
                operation: operation.into(),
                runs,
                allocated: allocated(bytes, allocations),
            })
            .to_vec();
        let report = Report {
            operations,
            outside: Allocated { most_held_bytes: None, ..allocated(900_000, 40) },
            running: allocated(53_000, 1),
            total: Allocated { most_held_bytes: None, ..allocated(2_161_000_000, 15_000_058) },
        };
        let printed = ranking(&report, 1);
        let rows = printed
            .lines()
            .filter(|line| line.contains('┆'))
            .map(|line| line.trim_matches('│').split('┆').map(str::trim).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                vec!["Operation", "Runs", "Bytes each", "Allocations each", "Most held", "Bytes", "Allocations", "Share"],
                vec!["views.load", "3", "720 MB", "5,000,000", "216 MB", "2.16 GB", "15,000,000", "100.0%"],
                vec!["(2 more operations)", "7", "6.71 kB", "2", "4.00 kB", "47.0 kB", "17", "0.0%"],
                vec!["(outside any span)", "", "", "", "", "900 kB", "40", "0.0%"],
                vec!["(in spans running now)", "", "", "", "5.30 kB", "53.0 kB", "1", "0.0%"],
                vec!["Total since the daemon started", "", "", "", "", "2.16 GB", "15,000,058", "100.0%"],
            ]
        );
        assert!(ranking(&report, 10).lines().any(|line| line.contains("periodic sweep") && line.contains("40.0 kB")));
    }

    #[test]
    fn figures_keep_three_digits() {
        assert_eq!([0, 999, 1000, 999_499, 999_500, 12_345_678].map(bytes), ["0 B", "999 B", "1.00 kB", "999 kB", "1.00 MB", "12.3 MB"]);
        assert_eq!([0, 999, 1000, 1_234_567].map(count), ["0", "999", "1,000", "1,234,567"]);
    }
}
