//! Recording which code allocates, and the file it comes back in: a gzipped `profile.proto`, the
//! format of pprof and the viewers that read its files.
//!
//! The daemon names no functions. It gives the addresses, where its program is loaded and the
//! program's build id; whoever has that build's symbols adds the names ([`Profile::name_calls`]).

use std::{
    collections::HashMap,
    io::{self, Read, Write},
    sync::{Mutex, PoisonError},
};

use prost::Message;
use rigging_alloc::sampling::{self, Recorded};

/// Mean bytes between a thread's samples, unless asked otherwise.
pub const EVERY: u64 = 512 * 1024;

/// When the recording being made started, in nanoseconds since 1970.
static STARTED: Mutex<Option<i64>> = Mutex::new(None);

/// Starts recording a stack about every `every` bytes a thread allocates; false if a recording is
/// already being made.
pub fn start(every: u64, now_nanos: i64) -> bool {
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    let starts = sampling::start(every);
    if starts {
        *started = Some(now_nanos);
    }
    starts
}

/// Ends the recording: what was allocated since it started, and what of that is still held.
pub fn stop(now_nanos: i64) -> Option<Profile> {
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    let recorded = sampling::stop()?;
    let started = started.take().unwrap_or(now_nanos);
    Some(Profile::of(&recorded, &images::loaded(), started, now_nanos.saturating_sub(started)))
}

/// A part of a file that is loaded as code.
#[derive(Clone, Debug)]
pub struct Image {
    pub start: u64,
    pub end: u64,
    pub file_offset: u64,
    pub file: String,
    /// In hexadecimal; empty where it is not known.
    pub build_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct Profile {
    #[prost(message, repeated, tag = "1")]
    pub sample_type: Vec<ValueType>,
    #[prost(message, repeated, tag = "2")]
    pub sample: Vec<Sample>,
    #[prost(message, repeated, tag = "3")]
    pub mapping: Vec<Mapping>,
    #[prost(message, repeated, tag = "4")]
    pub location: Vec<Location>,
    #[prost(message, repeated, tag = "5")]
    pub function: Vec<Function>,
    #[prost(string, repeated, tag = "6")]
    pub string_table: Vec<String>,
    #[prost(int64, tag = "9")]
    pub time_nanos: i64,
    #[prost(int64, tag = "10")]
    pub duration_nanos: i64,
    #[prost(message, optional, tag = "11")]
    pub period_type: Option<ValueType>,
    #[prost(int64, tag = "12")]
    pub period: i64,
    #[prost(int64, repeated, tag = "13")]
    pub comment: Vec<i64>,
    #[prost(int64, tag = "14")]
    pub default_sample_type: i64,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct ValueType {
    #[prost(int64, tag = "1")]
    pub r#type: i64,
    #[prost(int64, tag = "2")]
    pub unit: i64,
}

#[derive(Clone, PartialEq, Message)]
pub struct Sample {
    /// Innermost first.
    #[prost(uint64, repeated, tag = "1")]
    pub location_id: Vec<u64>,
    /// One for each of [`Profile::sample_type`].
    #[prost(int64, repeated, tag = "2")]
    pub value: Vec<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Mapping {
    #[prost(uint64, tag = "1")]
    pub id: u64,
    #[prost(uint64, tag = "2")]
    pub memory_start: u64,
    #[prost(uint64, tag = "3")]
    pub memory_limit: u64,
    #[prost(uint64, tag = "4")]
    pub file_offset: u64,
    #[prost(int64, tag = "5")]
    pub filename: i64,
    #[prost(int64, tag = "6")]
    pub build_id: i64,
    #[prost(bool, tag = "7")]
    pub has_functions: bool,
    #[prost(bool, tag = "8")]
    pub has_filenames: bool,
    #[prost(bool, tag = "9")]
    pub has_line_numbers: bool,
    #[prost(bool, tag = "10")]
    pub has_inline_frames: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct Location {
    #[prost(uint64, tag = "1")]
    pub id: u64,
    #[prost(uint64, tag = "2")]
    pub mapping_id: u64,
    #[prost(uint64, tag = "3")]
    pub address: u64,
    /// The function at the address, after those inlined into it.
    #[prost(message, repeated, tag = "4")]
    pub line: Vec<Line>,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct Line {
    #[prost(uint64, tag = "1")]
    pub function_id: u64,
    #[prost(int64, tag = "2")]
    pub line: i64,
}

#[derive(Clone, PartialEq, Message)]
pub struct Function {
    #[prost(uint64, tag = "1")]
    pub id: u64,
    #[prost(int64, tag = "2")]
    pub name: i64,
    #[prost(int64, tag = "3")]
    pub system_name: i64,
    #[prost(int64, tag = "4")]
    pub filename: i64,
}

/// One call, as a build's symbols name it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Call {
    pub function: String,
    pub file: String,
    pub line: u32,
}

/// The strings of a profile, each kept once. The first is empty, as the format has it.
struct Strings {
    table: Vec<String>,
    at: HashMap<String, i64>,
}

impl Strings {
    fn over(table: Vec<String>) -> Self {
        let mut strings = Self { table: Vec::new(), at: HashMap::new() };
        std::iter::once(String::new()).chain(table.into_iter().skip(1)).for_each(|string| {
            strings.add(&string);
        });
        strings
    }

    fn add(&mut self, string: &str) -> i64 {
        if let Some(at) = self.at.get(string) {
            return *at;
        }
        let at = self.table.len() as i64;
        self.table.push(string.to_owned());
        self.at.insert(string.to_owned(), at);
        at
    }
}

impl Profile {
    /// `recorded`, by address. `images` starts with the program's own.
    pub fn of(recorded: &Recorded, images: &[Image], time_nanos: i64, duration_nanos: i64) -> Self {
        let mut strings = Strings::over(Vec::new());
        let mut value_type = |name: &str, unit: &str| ValueType { r#type: strings.add(name), unit: strings.add(unit) };
        let sample_type = vec![
            value_type("alloc_objects", "count"),
            value_type("alloc_space", "bytes"),
            value_type("inuse_objects", "count"),
            value_type("inuse_space", "bytes"),
        ];
        let period_type = Some(value_type("space", "bytes"));
        let default_sample_type = strings.add("alloc_space");
        let mapping = images.iter().zip(1..).map(|(image, id)| Mapping {
            id,
            memory_start: image.start,
            memory_limit: image.end,
            file_offset: image.file_offset,
            filename: strings.add(&image.file),
            build_id: strings.add(&image.build_id),
            ..Mapping::default()
        });
        let mapping: Vec<_> = mapping.collect();
        let mut location = Vec::new();
        let mut at = HashMap::new();
        let mut function = Vec::new();
        let mut sample = Vec::new();
        for stack in &recorded.stacks {
            let mut location_id: Vec<u64> = Vec::with_capacity(stack.calls.len());
            for call in &stack.calls {
                let address = *call as u64;
                location_id.push(*at.entry(address).or_insert_with(|| {
                    let id = location.len() as u64 + 1;
                    let mapping = mapping.iter().find(|mapping| (mapping.memory_start..mapping.memory_limit).contains(&address));
                    location.push(Location { id, mapping_id: mapping.map_or(0, |mapping| mapping.id), address, line: Vec::new() });
                    id
                }));
            }
            if location_id.is_empty() {
                let name = strings.add("(stack not kept)");
                function.push(Function { id: function.len() as u64 + 1, name, system_name: name, filename: 0 });
                let id = location.len() as u64 + 1;
                location.push(Location { id, line: vec![Line { function_id: function.len() as u64, line: 0 }], ..Location::default() });
                location_id.push(id);
            }
            let (allocated, held) = (stack.allocated, stack.held);
            let value = [allocated.blocks, allocated.bytes, held.blocks, held.bytes].map(|value| value as i64).to_vec();
            sample.push(Sample { location_id, value });
        }
        let mut comment = Vec::new();
        if recorded.not_followed > 0 {
            let missed = format!("{} samples were counted as allocated and not followed: some of that may be held", recorded.not_followed);
            comment.push(strings.add(&missed));
        }
        Self {
            sample_type,
            sample,
            mapping,
            location,
            function,
            string_table: strings.table,
            time_nanos,
            duration_nanos,
            period_type,
            period: recorded.every as i64,
            comment,
            default_sample_type,
        }
    }

    pub fn string(&self, at: i64) -> &str {
        usize::try_from(at).ok().and_then(|at| self.string_table.get(at)).map_or("", String::as_str)
    }

    /// What was allocated while recording, and what of it is still held: the sums of its samples.
    pub fn totals(&self) -> (u64, u64) {
        let sum = |at: usize| self.sample.iter().filter_map(|sample| sample.value.get(at)).sum::<i64>() as u64;
        (sum(1), sum(3))
    }

    /// Names each address by `calls_at`: the calls it is in, innermost first, several where some
    /// were inlined, none where they are not known. The allocator's own calls, at the inner end
    /// of every stack, are left out.
    pub fn name_calls(&mut self, mut calls_at: impl FnMut(&Mapping, u64) -> Vec<Call>) {
        let mut strings = Strings::over(std::mem::take(&mut self.string_table));
        let mut functions: HashMap<(i64, i64), u64> = HashMap::new();
        let mut allocator = Vec::new();
        for location in &mut self.location {
            let Some(mapping) = self.mapping.iter_mut().find(|mapping| mapping.id == location.mapping_id) else { continue };
            let calls = calls_at(mapping, location.address);
            if calls.is_empty() {
                continue;
            }
            if calls.iter().all(|call| is_allocator(&call.function)) {
                allocator.push(location.id);
            }
            mapping.has_functions = true;
            mapping.has_inline_frames |= calls.len() > 1;
            for call in calls {
                mapping.has_filenames |= !call.file.is_empty();
                mapping.has_line_numbers |= call.line > 0;
                let (name, filename) = (strings.add(&call.function), strings.add(&call.file));
                let function_id = *functions.entry((name, filename)).or_insert_with(|| {
                    let id = self.function.len() as u64 + 1;
                    self.function.push(Function { id, name, system_name: name, filename });
                    id
                });
                location.line.push(Line { function_id, line: i64::from(call.line) });
            }
        }
        for sample in &mut self.sample {
            let inner = sample.location_id.iter().take_while(|id| allocator.contains(id)).count();
            sample.location_id.drain(..inner);
        }
        self.string_table = strings.table;
    }

    pub fn to_file(&self) -> io::Result<Vec<u8>> {
        let mut file = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        file.write_all(&self.encode_to_vec())?;
        file.finish()
    }

    pub fn from_file(file: &[u8]) -> io::Result<Self> {
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(file).read_to_end(&mut bytes)?;
        Self::decode(bytes.as_slice()).map_err(io::Error::other)
    }
}

fn is_allocator(function: &str) -> bool {
    // Anywhere in the name: unoptimized, the standard library's calls are generic over its types.
    function.contains("rigging_alloc::") || ["__rust_alloc", "__rust_realloc", "__rustc::"].iter().any(|own| function.starts_with(own))
}

/// The program's code as it is loaded, first, then the libraries'.
mod images {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use std::fs::File;
    #[cfg(target_os = "linux")]
    use std::path::Path;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use object::{Object as _, ReadCache};

    use super::Image;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Read from the file's headers and notes: the rest of it is not brought into memory.
    #[cfg(target_os = "linux")]
    fn build_id(file: &Path) -> Option<String> {
        let read = ReadCache::new(File::open(file).ok()?);
        let file = object::File::parse(&read).ok()?;
        Some(hex(file.build_id().ok()??))
    }

    /// The program's file is the one it was started from, though another may have its name by now.
    #[cfg(target_os = "linux")]
    pub(super) fn loaded() -> Vec<Image> {
        let program = std::fs::read_link("/proc/self/exe").map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
        let mut images: Vec<_> = maps.lines().filter_map(mapped).collect();
        images.sort_by_key(|image| image.file != program);
        for image in &mut images {
            let file = if image.file == program { "/proc/self/exe" } else { &image.file };
            image.build_id = build_id(Path::new(file)).unwrap_or_default();
        }
        images
    }

    /// `start-end perms offset device inode file`, when it is a file's code.
    #[cfg(target_os = "linux")]
    fn mapped(line: &str) -> Option<Image> {
        let mut fields = line.splitn(6, ' ');
        let (start, end) = fields.next()?.split_once('-')?;
        let number = |digits| u64::from_str_radix(digits, 16).ok();
        fields.next().filter(|permissions| permissions.contains('x'))?;
        let file_offset = number(fields.next()?)?;
        let file = fields.nth(2)?.trim_start();
        file.starts_with('/').then(|| {
            Some(Image { start: number(start)?, end: number(end)?, file_offset, file: file.to_owned(), build_id: String::new() })
        })?
    }

    /// The program alone: the system's libraries are in no file.
    #[cfg(target_os = "macos")]
    #[expect(deprecated, reason = "libc's one call, not a dependency on mach2 for it")]
    pub(super) fn loaded() -> Vec<Image> {
        use object::ObjectSegment as _;
        let read = || {
            let path = std::env::current_exe().ok()?;
            let read = ReadCache::new(File::open(&path).ok()?);
            let program = object::File::parse(&read).ok()?;
            let text = program.segments().find(|segment| segment.name().ok().flatten() == Some("__TEXT"))?;
            // SAFETY: image 0 is the program, loaded for as long as it runs.
            let start = text.address().wrapping_add(unsafe { libc::_dyld_get_image_vmaddr_slide(0) } as u64);
            let build_id = program.mach_uuid().ok().flatten().map(|id| hex(&id)).unwrap_or_default();
            let file = path.to_string_lossy().into_owned();
            Some(Image { start, end: start + text.size(), file_offset: text.file_range().0, file, build_id })
        };
        read().into_iter().collect()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn loaded() -> Vec<Image> {
        Vec::new()
    }
}
