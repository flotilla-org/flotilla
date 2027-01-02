//! How a packed file is laid out: the unpacker, the program compressed as raw LZMA, and a
//! [`Trailer`]. The unpacker is compiled with this file too, so it uses `core` alone.

/// How many bytes the trailer has, at the very end of the file. A file cut off anywhere has none.
pub const TRAILER: usize = 80;
/// The last bytes of a packed file. The digit is the format's version.
const MAGIC: [u8; 16] = *b"\0rigging-packed1";

/// The branch filter the program went through before it was compressed.
pub const NO_FILTER: u8 = 0;
pub const X86: u8 = 1;
pub const ARM64: u8 = 2;

pub struct Trailer {
    /// The compressed program's length. It lies right before the trailer.
    pub compressed: u64,
    /// The program's own length, SHA-256 and CRC-32.
    pub length: u64,
    pub sha256: [u8; 32],
    pub crc32: u32,
    /// LZMA's dictionary size and properties.
    pub dictionary: u32,
    pub properties: u8,
    pub filter: u8,
}

impl Trailer {
    /// The trailer in the last [`TRAILER`] bytes of a file, if it is a packed one.
    pub fn parse(end: &[u8]) -> Option<Self> {
        if end.len() != TRAILER || end[64..] != MAGIC {
            return None;
        }
        Some(Self {
            compressed: u64::from_le_bytes(end[..8].try_into().ok()?),
            length: u64::from_le_bytes(end[8..16].try_into().ok()?),
            sha256: end[16..48].try_into().ok()?,
            crc32: u32::from_le_bytes(end[48..52].try_into().ok()?),
            dictionary: u32::from_le_bytes(end[52..56].try_into().ok()?),
            properties: end[56],
            filter: end[57],
        })
    }

    #[allow(dead_code)] // The unpacker only reads.
    pub fn bytes(&self) -> [u8; TRAILER] {
        let mut end = [0; TRAILER];
        end[..8].copy_from_slice(&self.compressed.to_le_bytes());
        end[8..16].copy_from_slice(&self.length.to_le_bytes());
        end[16..48].copy_from_slice(&self.sha256);
        end[48..52].copy_from_slice(&self.crc32.to_le_bytes());
        end[52..56].copy_from_slice(&self.dictionary.to_le_bytes());
        end[56] = self.properties;
        end[57] = self.filter;
        end[64..].copy_from_slice(&MAGIC);
        end
    }
}

const CRC32: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let (mut value, mut bit) = (byte as u32, 0);
        while bit < 8 {
            value = if value & 1 == 1 { value >> 1 ^ 0xedb8_8320 } else { value >> 1 };
            bit += 1;
        }
        table[byte] = value;
        byte += 1;
    }
    table
};

/// The CRC-32 (zlib's) of what `crc` covers followed by `bytes`. Zero covers nothing.
pub fn crc32(crc: u32, bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!crc, |crc, byte| crc >> 8 ^ CRC32[((crc ^ u32::from(*byte)) & 0xff) as usize])
}
