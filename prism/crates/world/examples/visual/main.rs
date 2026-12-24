//! Draw the visual fixtures on this machine's graphics adapter and compare
//! them with a reference set. See README.md beside this file.
//!
//! cargo run --release --locked -p prism-world --features performance \
//!     --example visual -- <new output directory> [--reference <directory>] [--only <group>]
#![allow(clippy::duplicate_mod)] // Each example also loads gpu.rs for itself.
#[allow(dead_code)] // The original examples keep their own entry points.
#[path = "../atlas/main.rs"]
mod atlas;
#[allow(dead_code)]
#[path = "../coupe.rs"]
mod coupe;
mod gpu;
mod image;
mod studies;
#[allow(dead_code)]
#[path = "../workspace/main.rs"]
mod workspace;
use gpu::{Check, Save};
use image::{Difference, Image, CELL, OFF};
use std::{collections::BTreeSet, fmt::Write, fs, path::Path, path::PathBuf};

/// The limits for one view. README.md gives the measurements behind them.
const MEAN: f64 = 1.;
const OFF_SHARE: f64 = 0.5;

const GROUPS: [&str; 10] = [
    "stock",
    "launch",
    "spray",
    "trackside",
    "wing",
    "arches",
    "shore",
    "workspace",
    "atlas",
    "studies",
];

fn capture(group: &str, device: &wgpu::Device, queue: &wgpu::Queue, save: Save<'_>) -> Check<()> {
    match group {
        "stock" => coupe::capture(device, queue, "", false, save),
        "workspace" => workspace::capture(device, queue, false, save),
        "atlas" => atlas::capture(device, queue, true, &mut std::io::sink(), save),
        "studies" => studies::capture(device, queue, save),
        mode => coupe::capture(device, queue, &format!("--{mode}"), false, save),
    }
}

struct Options {
    out: PathBuf,
    reference: PathBuf,
    groups: Vec<&'static str>,
}

fn options() -> Check<Options> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: visual <new output directory> [--reference <directory>] [--only <group>]";
    let out = args.next().ok_or(usage)?.into();
    let mut options = Options {
        out,
        reference: Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/visual/reference"),
        groups: GROUPS.to_vec(),
    };
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(usage)?;
        match flag.to_str() {
            Some("--reference") => options.reference = value.into(),
            Some("--only") => {
                options.groups.retain(|group| value == *group);
                if options.groups.is_empty() {
                    return Err(format!("--only takes one of {}", GROUPS.join(", ")).into());
                }
            }
            _ => return Err(usage.into()),
        }
    }
    Ok(options)
}

/// The views a reference set holds for these groups.
fn expected(reference: &Path, groups: &[&str]) -> Check<BTreeSet<String>> {
    let entries = fs::read_dir(reference)
        .map_err(|e| format!("no reference set at {}: {e}", reference.display()))?;
    let mut names = BTreeSet::new();
    for entry in entries {
        let file = entry?.file_name();
        if let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".png")) {
            if groups
                .iter()
                .any(|g| name.strip_prefix(g).is_some_and(|n| n.starts_with('-')))
            {
                names.insert(name.to_owned());
            }
        }
    }
    Ok(names)
}

fn within(difference: Difference) -> bool {
    difference.mean <= MEAN && difference.off <= OFF_SHARE
}

fn main() -> Check<()> {
    let Options {
        out,
        reference,
        groups,
    } = options()?;
    let mut missing = expected(&reference, &groups)?;
    let [images, reduced, comparison] =
        ["images", "reduced", "comparison"].map(|name| out.join(name));
    if images.exists() {
        return Err(format!(
            "{} already holds a run, name a new directory",
            out.display()
        )
        .into());
    }
    let adapter = gpu::adapter()?;
    let drawn_by = gpu::describe(&adapter.get_info());
    let compared_with = fs::read_to_string(reference.join("adapter.txt"))
        .unwrap_or_else(|_| "an unnamed adapter".into());
    let (device, queue) = gpu::device(&adapter)?;
    for dir in [&images, &reduced, &comparison] {
        fs::create_dir_all(dir)?;
    }
    fs::write(reduced.join("adapter.txt"), format!("{drawn_by}\n"))?;

    let (mut rows, mut views, mut failures) = (String::new(), 0, 0);
    for group in groups {
        capture(group, &device, &queue, &mut |view, size, pixels| {
            let name = format!("{group}-{view}");
            let file = format!("{name}.png");
            let image = Image::from_rgba(size, pixels);
            image.write(&images.join(&file))?;
            let cells = image.reduced();
            cells.write(&reduced.join(&file))?;
            let (difference, verdict) = if missing.remove(&name) {
                let wanted = Image::read(&reference.join(&file))?;
                match cells.difference(&wanted) {
                    Some(difference) => {
                        cells.beside(&wanted).write(&comparison.join(&file))?;
                        let verdict = if within(difference) { "ok" } else { "DIFFERS" };
                        (Some(difference), verdict)
                    }
                    None => (None, "WRONG SIZE"),
                }
            } else {
                (None, "NO REFERENCE")
            };
            views += 1;
            failures += usize::from(verdict != "ok");
            let [mean, off] = difference.map_or(["-".into(), "-".into()], |d| {
                [format!("{:.2}", d.mean), format!("{:.2}", d.off)]
            });
            println!("{name}: mean {mean}, off {off}%, {verdict}");
            writeln!(rows, "| {name} | {mean} | {off} | {verdict} |")?;
            Ok(())
        })?;
    }
    for name in &missing {
        println!("{name}: in the reference set but NOT DRAWN");
        writeln!(rows, "| {name} | - | - | NOT DRAWN |")?;
    }
    failures += missing.len();
    let summary = if failures == 0 {
        format!("All {views} views are within the limits.")
    } else {
        format!("{failures} checks failed over {views} views drawn.")
    };
    let (loaded, compiled) = prism_world::dxil_status();
    let dxil = if loaded + compiled > 0 {
        format!("- Precompiled DXIL: {loaded} passes loaded it, {compiled} compiled by wgpu\n")
    } else {
        String::new()
    };
    let report = format!(
        "# Prism visual fixtures\n\n\
         - Drawn by: {drawn_by}\n\
         {dxil}\
         - Reference: {}\n\
         - Limits per view: mean difference {MEAN} of 255, and {OFF_SHARE}% of \
         {CELL} × {CELL} pixel cells more than {OFF} of 255 off\n\n\
         {summary}\n\n\
         | View | Mean | Cells off, % | Result |\n| --- | ---: | ---: | --- |\n{rows}",
        compared_with.trim(),
    );
    let path = out.join("report.md");
    fs::write(&path, report)?;
    println!("{summary} Drawn by {drawn_by}. See {}", path.display());
    if failures == 0 {
        Ok(())
    } else {
        Err(summary.into())
    }
}
