//! `flotilla allocations`: what each of a running daemon's operations allocates, as
//! `flotilla_tracing::allocations` counts it.

use color_eyre::Result;
use comfy_table::{presets::UTF8_FULL_CONDENSED, CellAlignment, Table};
use flotilla_protocol::output::OutputFormat;
use flotilla_tracing::allocations::{Allocated, Report};

use crate::cli::args::{AllocationsArgs, Cli};

#[cfg(unix)]
pub async fn run_allocations_command(cli: &Cli, args: AllocationsArgs, format: OutputFormat) -> Result<()> {
    use color_eyre::eyre::eyre;

    use super::daemon_http::{request_json, Method};

    super::connection::reset_sigpipe();
    let daemon = cli.daemon_endpoint().map_err(|error| eyre!(error))?;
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

/// The operations by bytes, most first, then what no operation is given: the rows add up to the
/// last one, the whole process.
pub fn ranking(report: &Report, top: usize) -> String {
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(["Operation", "Runs", "Bytes each", "Allocations each", "Bytes", "Allocations", "Share"]);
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
        });
        row(format!("({} more operations)", rest.len()), Some(rest.iter().map(|line| line.runs).sum()), sum);
    }
    row("(outside any span)".into(), None, report.outside);
    row("(in spans running now)".into(), None, report.running);
    row("Total since the daemon started".into(), None, report.total);
    format!("{table}\n")
}

/// `bytes` in the largest unit it fills, to three figures.
fn bytes(bytes: u64) -> String {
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
fn count(count: u64) -> String {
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
        Allocated { bytes, allocations, freed_bytes: 0, frees: 0 }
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
            outside: allocated(900_000, 40),
            running: allocated(53_000, 1),
            total: allocated(2_161_000_000, 15_000_058),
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
                vec!["Operation", "Runs", "Bytes each", "Allocations each", "Bytes", "Allocations", "Share"],
                vec!["views.load", "3", "720 MB", "5,000,000", "2.16 GB", "15,000,000", "100.0%"],
                vec!["(2 more operations)", "7", "6.71 kB", "2", "47.0 kB", "17", "0.0%"],
                vec!["(outside any span)", "", "", "", "900 kB", "40", "0.0%"],
                vec!["(in spans running now)", "", "", "", "53.0 kB", "1", "0.0%"],
                vec!["Total since the daemon started", "", "", "", "2.16 GB", "15,000,058", "100.0%"],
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
