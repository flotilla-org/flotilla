//! Packed programs: a Linux program compressed behind a small static one, the unpacker, as a single
//! executable file. The first time that file is run, the unpacker replaces it with the program and
//! runs that, with the same arguments, environment and process. From then on the file is the
//! program. The machine it is copied to needs no tool to unpack it.
//!
//! [`pack`] makes one, once per build, and [`Packed`] says what one holds. What the unpacker needs of
//! the machine, and what it does where that is missing, is in this crate's `README.md`.
use std::{fmt::Write, io};

use lzma_rust2::{LzmaOptions, LzmaWriter, filter::bcj::BcjWriter};
use sha2::{Digest, Sha256};

mod format;

pub use format::TRAILER;
use format::{ARM64, NO_FILTER, Trailer, X86, crc32};

/// What a packed file turns into when it is run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packed {
    length: u64,
    sha256: String,
}

impl Packed {
    /// What the file that ends with `end`, its last [`TRAILER`] bytes or more, turns into. None if it
    /// is no packed file, or one that was cut off.
    pub fn of_end(end: &[u8]) -> Option<Self> {
        let trailer = Trailer::parse(end.last_chunk::<TRAILER>()?)?;
        let sha256 = trailer.sha256.iter().fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").expect("a string takes it");
            hex
        });
        Some(Self { length: trailer.length, sha256 })
    }

    /// The program's length.
    pub fn length(&self) -> u64 {
        self.length
    }

    /// The program's SHA-256, in lowercase hexadecimal: the file's own once it has run.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

/// `program` behind `unpacker`, the static `rigging-unpacker` built for the same processor. The same
/// two give the same bytes every time.
pub fn pack(unpacker: &[u8], program: &[u8]) -> io::Result<Vec<u8>> {
    let refuse = |message: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    let (Some(machine), Some(for_machine)) = (machine(program), machine(unpacker)) else {
        return refuse("only 64-bit little-endian ELF programs can be packed");
    };
    if machine != for_machine {
        return refuse("the unpacker is for another processor than the program");
    }
    // What LZMA is told of the program: the whole of it may be referred back to.
    let mut options = LzmaOptions::with_preset(9);
    options.nice_len = LzmaOptions::NICE_LEN_MAX;
    options.dict_size = u32::try_from(program.len()).ok().and_then(u32::checked_next_power_of_two).unwrap_or(1 << 31).max(1 << 16);
    let failed = |error: lzma_rust2::Error| io::Error::other(format!("compress: {error:?}"));
    let lzma = LzmaWriter::new_no_header(unpacker.to_vec(), &options, false).map_err(failed)?;
    let properties = lzma.props();
    let (filter, lzma) = match machine {
        EM_X86_64 => (X86, filtered(BcjWriter::new_x86(lzma, 0), program)),
        EM_AARCH64 => (ARM64, filtered(BcjWriter::new_arm64(lzma, 0), program)),
        _ => (NO_FILTER, written(lzma, program)),
    };
    let mut packed = lzma.and_then(LzmaWriter::finish).map_err(failed)?;
    let trailer = Trailer {
        compressed: (packed.len() - unpacker.len()) as u64,
        length: program.len() as u64,
        sha256: Sha256::digest(program).into(),
        crc32: crc32(0, program),
        dictionary: options.dict_size,
        properties,
        filter,
    };
    packed.extend(trailer.bytes());
    Ok(packed)
}

type Lzma = LzmaWriter<Vec<u8>>;

fn written(mut lzma: Lzma, program: &[u8]) -> lzma_rust2::Result<Lzma> {
    lzma_rust2::Write::write_all(&mut lzma, program)?;
    Ok(lzma)
}

fn filtered(mut filter: BcjWriter<Lzma>, program: &[u8]) -> lzma_rust2::Result<Lzma> {
    lzma_rust2::Write::write_all(&mut filter, program)?;
    filter.finish()
}

const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// The processor a 64-bit little-endian ELF file is for.
fn machine(elf: &[u8]) -> Option<u16> {
    let header = elf.get(..64)?;
    header.starts_with(b"\x7fELF\x02\x01").then(|| u16::from_le_bytes([header[18], header[19]]))
}
