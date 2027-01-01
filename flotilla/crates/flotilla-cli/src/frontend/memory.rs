//! `flotilla memory`: what each part of a running daemon holds in memory.

use color_eyre::Result;
use comfy_table::{presets::UTF8_FULL_CONDENSED, CellAlignment, Table};
use flotilla_protocol::output::OutputFormat;
use flotilla_tracing::held::Report;

use super::allocations::{bytes, count};
use crate::cli::args::Cli;

#[cfg(unix)]
pub async fn run_memory_command(cli: &Cli, format: OutputFormat) -> Result<()> {
    use color_eyre::eyre::eyre;

    use super::daemon_http::{request_json, Method};

    super::connection::reset_sigpipe();
    let daemon = cli.daemon_endpoint().map_err(|error| eyre!(error))?;
    let answer = request_json(&daemon, Method::GET, "/v1/memory", "what its parts hold in memory").await.map_err(|error| eyre!(error))?;
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&answer)?),
        OutputFormat::Human => print!("{}", listing(&serde_json::from_value(answer)?)),
    }
    Ok(())
}

#[cfg(not(unix))]
pub async fn run_memory_command(_cli: &Cli, _format: OutputFormat) -> Result<()> {
    Err(color_eyre::eyre::eyre!("a daemon's memory is read over its socket, which this platform has none of"))
}

/// The parts, largest first, `unclaimed` among them: the rows add up to the last one, what the
/// process holds. Below them is what the allocator has for it.
pub fn listing(report: &Report) -> String {
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(["Part", "Bytes", "Items", "Share"]);
    for column in table.column_iter_mut().skip(1) {
        column.set_cell_alignment(CellAlignment::Right);
    }
    let signed = |held: i64| format!("{}{}", if held < 0 { "-" } else { "" }, bytes(held.unsigned_abs()));
    let mut rows: Vec<(&str, i64, Option<i64>)> =
        report.parts.iter().map(|part| (part.part.as_str(), part.bytes, Some(part.items))).collect();
    if let Some(unclaimed) = report.unclaimed {
        let at = rows.partition_point(|(_, held, _)| *held >= unclaimed);
        rows.insert(at, ("unclaimed", unclaimed, None));
    }
    rows.extend(report.total.map(|total| ("Held by the process", total, None)));
    for (part, held, items) in rows {
        let share = report.total.map(|total| format!("{:.1}%", 100.0 * held as f64 / total.max(1) as f64));
        let items = items.map(|items| count(items.max(0).unsigned_abs()));
        table.add_row([part.to_owned(), signed(held), items.unwrap_or_default(), share.unwrap_or_default()]);
    }
    let heap = report.heap.map(|heap| {
        let (in_use, free) = (bytes(heap.in_use_bytes), bytes(heap.free_bytes));
        format!("The allocator has {in_use} in use and {free} free.\n")
    });
    format!("{table}\n{}", heap.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use flotilla_tracing::held::{Heap, Part};

    use super::*;

    // Behaviour: the largest part comes first, and claims above the total show as a negative
    // `unclaimed`.
    #[test]
    fn the_list_is_largest_first_and_adds_up() {
        let part = |part: &str, bytes, items| Part { part: part.into(), bytes, items };
        let rows = |report: &Report| -> Vec<Vec<String>> {
            let listing = listing(report);
            let rows = listing.lines().filter(|line| line.contains('┆')).skip(1);
            rows.map(|line| line.trim_matches('│').split('┆').map(|cell| cell.trim().to_owned()).collect()).collect()
        };
        let parts = vec![part("convoy records", 7_000_000, 1_246), part("record trees", 1_000_000, 0)];
        assert_eq!(
            rows(&Report { parts: parts.clone(), total: Some(10_000_000), unclaimed: Some(2_000_000), heap: None }),
            [
                ["convoy records", "7.00 MB", "1,246", "70.0%"],
                ["unclaimed", "2.00 MB", "", "20.0%"],
                ["record trees", "1.00 MB", "0", "10.0%"],
                ["Held by the process", "10.0 MB", "", "100.0%"],
            ]
        );
        assert_eq!(
            rows(&Report { parts, total: Some(7_500_000), unclaimed: Some(-500_000), heap: None })[2],
            ["unclaimed", "-500 kB", "", "-6.7%"]
        );
    }

    // Behaviour: what the allocator has is under the list, and nothing is where it does not say.
    #[test]
    fn the_allocators_figures_follow_the_list() {
        let report = |heap| Report { parts: Vec::new(), total: None, unclaimed: None, heap };
        let heap = Heap { in_use_bytes: 120_000_000, free_bytes: 45_000_000 };
        assert!(listing(&report(Some(heap))).ends_with("\nThe allocator has 120 MB in use and 45.0 MB free.\n"));
        assert!(!listing(&report(None)).contains("allocator"));
    }
}
