//! A build's symbols: the functions, files and lines at a program's addresses.

use std::{fs::File, path::Path};

use color_eyre::{
    eyre::{eyre, WrapErr as _},
    Result,
};
use flotilla_tracing::pprof::Call;
use object::{Object as _, ObjectSegment as _};

pub struct Symbols {
    loader: addr2line::Loader,
    /// Of each loaded part of the file: where it is in the file, how long, and its address.
    parts: Vec<(u64, u64, u64)>,
    pub build_id: String,
}

impl Symbols {
    pub fn read(program: &Path) -> Result<Self> {
        // Its headers and notes: the loader below maps the rest.
        let read = object::ReadCache::new(File::open(program).wrap_err_with(|| format!("read {}", program.display()))?);
        let file = object::File::parse(&read).wrap_err_with(|| format!("{} is not a program", program.display()))?;
        let id = file.build_id()?.map(<[u8]>::to_vec).or(file.mach_uuid()?.map(|id| id.to_vec())).unwrap_or_default();
        let build_id = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let part = |segment: object::Segment<'_, '_, _>| {
            let (at, length) = segment.file_range();
            (at, length, segment.address())
        };
        let parts = file.segments().map(part).collect();
        let loader = addr2line::Loader::new(program).map_err(|error| eyre!("symbols of {}: {error}", program.display()))?;
        Ok(Self { loader, parts, build_id })
    }

    /// The calls the code `offset` into the file is in, innermost first: more than one where some
    /// were inlined. Without line tables, the function alone; none where the file names nothing.
    pub fn calls_at(&self, offset: u64) -> Vec<Call> {
        let part = self.parts.iter().find(|(at, length, _)| (*at..at + length).contains(&offset));
        let Some(address) = part.map(|(at, _, address)| address + (offset - at)) else { return Vec::new() };
        // The symbol table has the whole name of the function the code was compiled into; line
        // tables have the inlined ones' last names alone.
        let whole = self.loader.find_symbol(address).map(plain);
        let mut calls: Vec<Call> = Vec::new();
        if let Ok(mut frames) = self.loader.find_frames(address) {
            while let Ok(Some(frame)) = frames.next() {
                let name = frame.function.as_ref().and_then(|name| name.raw_name().ok().map(|name| plain(&name)));
                let Some(name) = name else { continue };
                let (file, line) = frame.location.map_or(("", 0), |at| (at.file.unwrap_or_default(), at.line.unwrap_or_default()));
                calls.push(Call { function: in_module(name, file), file: file.to_owned(), line });
            }
        }
        match (calls.last_mut(), whole) {
            (Some(outermost), Some(whole)) => outermost.function = whole,
            (None, Some(whole)) => calls.push(Call { function: whole, ..Call::default() }),
            (_, None) => {}
        }
        calls
    }
}

/// `function` after the module its source file is, unless it has its own.
fn in_module(function: String, file: &str) -> String {
    let own = function.split('<').next().is_none_or(|name| name.is_empty() || name.contains("::"));
    let Some((package, module)) = file.rsplit_once("/src/").filter(|_| !own) else { return function };
    // A dependency's directory ends in its version.
    let package = package.rsplit('/').next().unwrap_or(package).split('-');
    let package = package.take_while(|part| !part.starts_with(|c: char| c.is_ascii_digit())).collect::<Vec<_>>().join("_");
    let module = module.trim_end_matches(".rs").replace('/', "::");
    let module = module.trim_end_matches("mod").trim_end_matches("::");
    match module {
        "" | "lib" | "main" => format!("{package}::{function}"),
        module => format!("{package}::{module}::{function}"),
    }
}

/// A Rust symbol as it is written in source, without the hash that tells two builds of it apart.
fn plain(symbol: &str) -> String {
    format!("{:#}", rustc_demangle::demangle(symbol))
}

#[cfg(test)]
mod tests {
    use super::in_module;

    #[test]
    fn a_bare_name_is_given_its_files_module() {
        for (name, file, whole) in [
            ("load", "./flotilla/crates/flotilla-engine-store/src/views.rs", "flotilla_engine_store::views::load"),
            ("{closure#0}", "a/flotilla-daemon/src/server/http/mod.rs", "flotilla_daemon::server::http::{closure#0}"),
            ("alloc", "./rigging/crates/rigging-alloc/src/lib.rs", "rigging_alloc::alloc"),
            ("with<a::B>", "/rustc/0a/library/std/src/thread/local.rs", "std::thread::local::with<a::B>"),
            ("new", "./third-party/hyper-util-0.1.20.crate/src/rt/tokio.rs", "hyper_util::rt::tokio::new"),
            ("views::load", "x/flotilla-engine-store/src/views.rs", "views::load"),
            ("<A as B>::c", "x/y/src/z.rs", "<A as B>::c"),
            ("sqlite3Malloc", "sqlite3/sqlite3.c", "sqlite3Malloc"),
        ] {
            assert_eq!(in_module(name.into(), file), whole);
        }
    }
}
