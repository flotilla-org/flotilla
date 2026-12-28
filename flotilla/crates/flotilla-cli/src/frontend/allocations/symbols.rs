//! A build's symbols: the functions, files and lines at a program's addresses.

use std::path::Path;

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
        let bytes = std::fs::read(program).wrap_err_with(|| format!("read {}", program.display()))?;
        let file = object::File::parse(bytes.as_slice()).wrap_err_with(|| format!("{} is not a program", program.display()))?;
        let id = file.build_id()?.map(<[u8]>::to_vec).or(file.mach_uuid()?.map(|id| id.to_vec())).unwrap_or_default();
        let build_id = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let part = |segment: object::Segment<'_, '_>| {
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
        let mut calls = Vec::new();
        if let Ok(mut frames) = self.loader.find_frames(address) {
            while let Ok(Some(frame)) = frames.next() {
                let name = frame.function.as_ref().and_then(|name| name.raw_name().ok().map(|name| plain(&name)));
                let Some(function) = name else { continue };
                let (file, line) = frame.location.map_or(("", 0), |at| (at.file.unwrap_or_default(), at.line.unwrap_or_default()));
                calls.push(Call { function, file: file.to_owned(), line });
            }
        }
        if calls.is_empty() {
            calls.extend(self.loader.find_symbol(address).map(|name| Call { function: plain(name), ..Call::default() }));
        }
        calls
    }
}

/// A Rust symbol as it is written in source, without the hash that tells two builds of it apart.
fn plain(symbol: &str) -> String {
    format!("{:#}", rustc_demangle::demangle(symbol))
}
