//! The VHDX files a Hyper-V VM's drives are ([MS-VHDX] v1): an ext4 image
//! made a dynamic VHDX, and the empty differencing child each VM writes to
//! over it. Both are written here, not through `virtdisk.dll`, so making a
//! drive needs no Windows call and no elevation, and reads back the same on
//! any host.
//!
//! The layout: the file identifier, two headers and two region tables in the
//! first MiB, an empty log in the second, the metadata region in the third,
//! then the block allocation table (BAT) and the payload blocks, each
//! MiB-aligned.
//!
//! [MS-VHDX]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-vhdx/
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};
use uuid::Uuid;

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
/// The payload block size, Hyper-V's own for a differencing disk.
const BLOCK: u64 = 2 * MIB;
const LOGICAL_SECTOR: u32 = 512;
const PHYSICAL_SECTOR: u32 = 4096;
/// Payload blocks per sector bitmap block: 2^23 sectors' worth.
const CHUNK_RATIO: u64 = (1 << 23) * LOGICAL_SECTOR as u64 / BLOCK;

const HEADERS: [u64; 2] = [64 * KIB, 128 * KIB];
const REGION_TABLES: [u64; 2] = [192 * KIB, 256 * KIB];
const LOG_OFFSET: u64 = MIB;
const LOG_LENGTH: u64 = MIB;
const METADATA_OFFSET: u64 = 2 * MIB;
const METADATA_LENGTH: u64 = MIB;
const BAT_OFFSET: u64 = 3 * MIB;

const BAT_REGION: Uuid = Uuid::from_u128(0x2DC27766_F623_4200_9D64_115E9BFD4A08);
const METADATA_REGION: Uuid = Uuid::from_u128(0x8B7CA206_4790_4B9A_B8FE_575F050F886E);
const FILE_PARAMETERS: Uuid = Uuid::from_u128(0xCAA16737_FA36_4D43_B3B6_33F0AA44E76B);
const VIRTUAL_DISK_SIZE: Uuid = Uuid::from_u128(0x2FA54224_CD1B_4876_B211_5DBED83BF4B8);
const VIRTUAL_DISK_ID: Uuid = Uuid::from_u128(0xBECA12AB_B2E6_4523_93EF_C309E000C746);
const LOGICAL_SECTOR_SIZE: Uuid = Uuid::from_u128(0x8141BF1D_A96F_4709_BA47_F233A8FAAB5F);
const PHYSICAL_SECTOR_SIZE: Uuid = Uuid::from_u128(0xCDA348C7_445D_4471_9CC9_E9885251C556);
const PARENT_LOCATOR: Uuid = Uuid::from_u128(0xA8D35F2D_B30B_454D_ABF7_D3D84834AB0C);
/// The locator type naming a VHDX parent.
const VHDX_PARENT: Uuid = Uuid::from_u128(0xB04AEFB7_D19E_4A81_B789_25B8E9445913);

const PAYLOAD_ZERO: u64 = 2;
const PAYLOAD_FULLY_PRESENT: u64 = 6;
/// Metadata entry flags.
const IS_VIRTUAL_DISK: u32 = 2;
const IS_REQUIRED: u32 = 4;
const HAS_PARENT: u32 = 2;

fn invalid(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.into())
}

/// A GUID as Windows writes it: braced, upper-case.
fn guid_text(guid: Uuid) -> String {
    format!("{:X}", guid.braced())
}
/// `block` with its checksum at `at` set over the whole of it.
fn checksummed(mut block: Vec<u8>, at: usize) -> Vec<u8> {
    let crc = crc32c::crc32c(&block);
    block[at..at + 4].copy_from_slice(&crc.to_le_bytes());
    block
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

/// What a child needs of its parent.
struct Parent {
    data_write: Uuid,
    size: u64,
}

/// What one file holds besides its blocks.
struct Layout {
    size: u64,
    parent: Option<(Parent, String)>,
}
impl Layout {
    fn blocks(&self) -> u64 {
        self.size.div_ceil(BLOCK)
    }
    /// BAT entries: one per payload block and one sector bitmap entry per
    /// chunk, interleaved; a non-differencing disk needs none after its last block.
    fn entries(&self) -> u64 {
        let blocks = self.blocks();
        match (&self.parent, blocks) {
            (Some(_), _) => blocks.div_ceil(CHUNK_RATIO) * (CHUNK_RATIO + 1),
            (None, 0) => 0,
            (None, _) => blocks + (blocks - 1) / CHUNK_RATIO,
        }
    }
    fn bat_length(&self) -> u64 {
        (self.entries() * 8).div_ceil(MIB).max(1) * MIB
    }
    /// Where payload blocks start.
    fn payload(&self) -> u64 {
        BAT_OFFSET + self.bat_length()
    }

    fn header(&self, sequence: u64, file_write: Uuid, data_write: Uuid) -> Vec<u8> {
        let mut header = vec![0u8; 4 * KIB as usize];
        header[0..4].copy_from_slice(b"head");
        header[8..16].copy_from_slice(&sequence.to_le_bytes());
        header[16..32].copy_from_slice(&file_write.to_bytes_le());
        header[32..48].copy_from_slice(&data_write.to_bytes_le());
        // LogGuid (48..64) zero: the log is empty. LogVersion 0, Version 1.
        header[66..68].copy_from_slice(&1u16.to_le_bytes());
        header[68..72].copy_from_slice(&(LOG_LENGTH as u32).to_le_bytes());
        header[72..80].copy_from_slice(&LOG_OFFSET.to_le_bytes());
        checksummed(header, 4)
    }
    fn region_table(&self) -> Vec<u8> {
        let mut table = vec![0u8; 64 * KIB as usize];
        table[0..4].copy_from_slice(b"regi");
        table[8..12].copy_from_slice(&2u32.to_le_bytes());
        let regions = [(BAT_REGION, BAT_OFFSET, self.bat_length()), (METADATA_REGION, METADATA_OFFSET, METADATA_LENGTH)];
        for (n, (id, offset, length)) in regions.into_iter().enumerate() {
            let at = 16 + 32 * n;
            table[at..at + 16].copy_from_slice(&id.to_bytes_le());
            table[at + 16..at + 24].copy_from_slice(&offset.to_le_bytes());
            table[at + 24..at + 28].copy_from_slice(&(length as u32).to_le_bytes());
            // Required: a reader that does not know the region must refuse the file.
            table[at + 28..at + 32].copy_from_slice(&1u32.to_le_bytes());
        }
        checksummed(table, 4)
    }
    fn metadata(&self, disk_id: Uuid) -> Vec<u8> {
        let flags = if self.parent.is_some() { HAS_PARENT } else { 0 };
        let mut items: Vec<(Uuid, u32, Vec<u8>)> = vec![
            (FILE_PARAMETERS, IS_REQUIRED, [(BLOCK as u32).to_le_bytes(), flags.to_le_bytes()].concat()),
            (VIRTUAL_DISK_SIZE, IS_VIRTUAL_DISK | IS_REQUIRED, self.size.to_le_bytes().to_vec()),
            (VIRTUAL_DISK_ID, IS_VIRTUAL_DISK | IS_REQUIRED, disk_id.to_bytes_le().to_vec()),
            (LOGICAL_SECTOR_SIZE, IS_VIRTUAL_DISK | IS_REQUIRED, LOGICAL_SECTOR.to_le_bytes().to_vec()),
            (PHYSICAL_SECTOR_SIZE, IS_VIRTUAL_DISK | IS_REQUIRED, PHYSICAL_SECTOR.to_le_bytes().to_vec()),
        ];
        if let Some((parent, path)) = &self.parent {
            items.push((
                PARENT_LOCATOR,
                IS_REQUIRED,
                locator(&[("parent_linkage", &guid_text(parent.data_write)), ("absolute_win32_path", path)]),
            ));
        }
        let mut region = vec![0u8; METADATA_LENGTH as usize];
        region[0..8].copy_from_slice(b"metadata");
        region[10..12].copy_from_slice(&(items.len() as u16).to_le_bytes());
        // Items follow the 64 KiB table.
        let mut offset = 64 * KIB as usize;
        for (n, (id, flags, data)) in items.iter().enumerate() {
            let at = 32 + 32 * n;
            region[at..at + 16].copy_from_slice(&id.to_bytes_le());
            region[at + 16..at + 20].copy_from_slice(&(offset as u32).to_le_bytes());
            region[at + 20..at + 24].copy_from_slice(&(data.len() as u32).to_le_bytes());
            region[at + 24..at + 28].copy_from_slice(&flags.to_le_bytes());
            region[offset..offset + data.len()].copy_from_slice(data);
            offset += data.len().next_multiple_of(8);
        }
        region
    }

    /// The file's structures, then `blocks` writing the BAT entries' payloads
    /// from the payload offset on, then the BAT they return.
    fn write(&self, out: &Path, blocks: impl FnOnce(&mut File, u64) -> io::Result<Vec<u64>>) -> io::Result<()> {
        let mut file = File::create(out)?;
        let mut identifier = b"vhdxfile".to_vec();
        identifier.extend("drydock".encode_utf16().flat_map(u16::to_le_bytes));
        file.write_all(&identifier)?;
        let (file_write, data_write) = (Uuid::new_v4(), Uuid::new_v4());
        for (sequence, at) in HEADERS.into_iter().enumerate() {
            file.seek(SeekFrom::Start(at))?;
            file.write_all(&self.header(sequence as u64, file_write, data_write))?;
        }
        for at in REGION_TABLES {
            file.seek(SeekFrom::Start(at))?;
            file.write_all(&self.region_table())?;
        }
        file.seek(SeekFrom::Start(METADATA_OFFSET))?;
        file.write_all(&self.metadata(Uuid::new_v4()))?;
        let bat = blocks(&mut file, self.payload())?;
        file.seek(SeekFrom::Start(BAT_OFFSET))?;
        let bytes: Vec<u8> = bat.iter().flat_map(|e| e.to_le_bytes()).collect();
        file.write_all(&bytes)?;
        // The file covers its BAT region and its last block, sparse where nothing was written.
        let end = file.seek(SeekFrom::End(0))?.max(self.payload());
        file.set_len(end)?;
        file.sync_all()
    }
}

/// A parent locator: its type, then key and value offsets into the UTF-16 text after them.
fn locator(pairs: &[(&str, &str)]) -> Vec<u8> {
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let mut head = VHDX_PARENT.to_bytes_le().to_vec();
    head.extend(0u16.to_le_bytes());
    head.extend((pairs.len() as u16).to_le_bytes());
    let mut text = Vec::new();
    let mut entries = Vec::new();
    let start = 20 + 12 * pairs.len();
    for (key, value) in pairs {
        let (key, value) = (utf16(key), utf16(value));
        let key_at = start + text.len();
        text.extend(&key);
        let value_at = start + text.len();
        text.extend(&value);
        entries.extend((key_at as u32).to_le_bytes());
        entries.extend((value_at as u32).to_le_bytes());
        entries.extend((key.len() as u16).to_le_bytes());
        entries.extend((value.len() as u16).to_le_bytes());
    }
    [head, entries, text].concat()
}

/// The raw disk image at `raw` as a dynamic VHDX at `out`, its size the
/// image's (a whole number of 512-byte sectors). A block of zeros is stored
/// as the zero state, taking no space.
pub fn from_raw(raw: &Path, out: &Path) -> io::Result<()> {
    let mut input = File::open(raw)?;
    let size = input.metadata()?.len();
    if !size.is_multiple_of(u64::from(LOGICAL_SECTOR)) {
        return Err(invalid(format!("{} is {size} bytes, not whole 512-byte sectors", raw.display())));
    }
    let layout = Layout { size, parent: None };
    layout.write(out, |file, mut at| {
        let mut bat = vec![0u64; layout.entries() as usize];
        let (mut block, zeros) = (vec![0u8; BLOCK as usize], vec![0u8; BLOCK as usize]);
        for n in 0..layout.blocks() {
            block.fill(0);
            let length = (size - n * BLOCK).min(BLOCK) as usize;
            input.read_exact(&mut block[..length])?;
            let entry = &mut bat[(n + n / CHUNK_RATIO) as usize];
            if block == zeros {
                *entry = PAYLOAD_ZERO;
                continue;
            }
            file.seek(SeekFrom::Start(at))?;
            file.write_all(&block)?;
            *entry = PAYLOAD_FULLY_PRESENT | ((at / MIB) << 20);
            at += BLOCK;
        }
        Ok(bat)
    })
}

/// An empty dynamic VHDX of `size` bytes (whole 512-byte sectors) at `out`:
/// every block in the zero state, so it reads as zeros and takes no space
/// until written. The Hyper-V builder makes a filesystem on one.
pub fn empty(out: &Path, size: u64) -> io::Result<()> {
    if !size.is_multiple_of(u64::from(LOGICAL_SECTOR)) {
        return Err(invalid(format!("{size} bytes is not whole 512-byte sectors")));
    }
    let layout = Layout { size, parent: None };
    layout.write(out, |_, _| {
        let mut bat = vec![0u64; layout.entries() as usize];
        for n in 0..layout.blocks() {
            bat[(n + n / CHUNK_RATIO) as usize] = PAYLOAD_ZERO;
        }
        Ok(bat)
    })
}

/// Whether the VHDX at `path` can be a parent: one drydock or Hyper-V wrote,
/// of 512-byte sectors, with no log left to replay.
pub fn parent_ready(path: &Path) -> io::Result<()> {
    read_parent(path).map(drop)
}

/// An empty differencing VHDX at `out` over the VHDX at `parent`, which it
/// names by its absolute path and current data identity: every block reads
/// from the parent until the VM writes it. The parent must not be written
/// after, or it no longer matches.
pub fn differencing(parent: &Path, out: &Path) -> io::Result<()> {
    let path = std::path::absolute(parent)?;
    let path = path.to_str().ok_or_else(|| invalid(format!("{} is not UTF-8", path.display())))?.to_owned();
    let named = read_parent(parent)?;
    let layout = Layout { size: named.size, parent: Some((named, path)) };
    layout.write(out, |_, _| Ok(vec![0u64; layout.entries() as usize]))
}

/// The current header's data identity and the virtual size of a VHDX.
fn read_parent(path: &Path) -> io::Result<Parent> {
    let mut file = File::open(path)?;
    let mut head = vec![0u8; MIB as usize];
    file.read_exact(&mut head)?;
    if &head[0..8] != b"vhdxfile" {
        return Err(invalid(format!("{} is not a VHDX file", path.display())));
    }
    let valid = |at: u64| {
        let header = &head[at as usize..(at + 4 * KIB) as usize];
        let mut zeroed = header.to_vec();
        zeroed[4..8].fill(0);
        (&header[0..4] == b"head" && crc32c::crc32c(&zeroed) == u32_at(header, 4)).then(|| (u64_at(header, 8), header))
    };
    let (_, header) = HEADERS
        .into_iter()
        .filter_map(valid)
        .max_by_key(|(sequence, _)| *sequence)
        .ok_or_else(|| invalid(format!("{} has no valid header", path.display())))?;
    let data_write = Uuid::from_bytes_le(header[32..48].try_into().expect("16 bytes"));
    if header[48..64].iter().any(|b| *b != 0) {
        return Err(invalid(format!("{} has a log to replay; open it in Hyper-V once, or make it again", path.display())));
    }
    let table = &head[REGION_TABLES[0] as usize..];
    let metadata = (0..u32_at(table, 8).min(2047) as usize)
        .map(|n| &table[16 + 32 * n..48 + 32 * n])
        .find(|entry| entry[0..16] == METADATA_REGION.to_bytes_le())
        .map(|entry| (u64_at(entry, 16), u32_at(entry, 24) as usize))
        .ok_or_else(|| invalid(format!("{} has no metadata region", path.display())))?;
    let mut region = vec![0u8; metadata.1];
    file.seek(SeekFrom::Start(metadata.0))?;
    file.read_exact(&mut region)?;
    let item = |id: Uuid| {
        (0..usize::from(u16::from_le_bytes([region[10], region[11]])))
            .map(|n| &region[32 + 32 * n..64 + 32 * n])
            .find(|entry| entry[0..16] == id.to_bytes_le())
            .map(|entry| &region[u32_at(entry, 16) as usize..][..u32_at(entry, 20) as usize])
    };
    let size = item(VIRTUAL_DISK_SIZE).filter(|i| i.len() == 8).map(|i| u64_at(i, 0));
    let sector = item(LOGICAL_SECTOR_SIZE).filter(|i| i.len() == 4).map(|i| u32_at(i, 0));
    match (size, sector) {
        (Some(size), Some(LOGICAL_SECTOR)) => Ok(Parent { data_write, size }),
        _ => Err(invalid(format!("{} is not a VHDX of 512-byte sectors drydock can make a child of", path.display()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;
    use vhdx_reader::{Backing, VhdxReader};

    /// Whether `reader`'s disk is the file at `raw`, compared a block at a time.
    fn reads_as(mut reader: VhdxReader, raw: &Path) -> bool {
        let mut raw = File::open(raw).unwrap();
        let size = raw.metadata().unwrap().len();
        let (mut want, mut got) = (vec![0u8; BLOCK as usize], vec![0u8; BLOCK as usize]);
        let mut at = 0;
        while at < size {
            let length = (size - at).min(BLOCK) as usize;
            raw.read_exact(&mut want[..length]).unwrap();
            reader.read_exact(&mut got[..length]).unwrap();
            if want[..length] != got[..length] {
                return false;
            }
            at += length as u64;
        }
        reader.read(&mut got).unwrap() == 0
    }

    // An image becomes a VHDX whose disk an independent reader (vhdx-core)
    // reads back byte for byte, its checksums valid; and an empty child of
    // it reads as the parent does, through the parent its locator names by
    // the parent's data identity. Images are drawn as blocks of zeros or
    // data, partial last blocks included, and some reach past the first
    // 4 GiB chunk, where the BAT interleaves a sector bitmap entry.
    #[hegel::test(test_cases = 20)]
    fn images_read_back_through_vhdx_and_their_children(tc: hegel::TestCase) {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("image.raw");
        let past_chunk = tc.draw(gs::integers::<u8>().min_value(0).max_value(4)) == 0;
        let tail_sectors = tc.draw(gs::integers::<u64>().min_value(1).max_value(BLOCK / 512));
        let skipped = if past_chunk { CHUNK_RATIO } else { 0 };
        let drawn = tc.draw(gs::integers::<u64>().min_value(0).max_value(4));
        let size = (skipped + drawn) * BLOCK + tail_sectors * 512;
        let mut file = File::create(&raw).unwrap();
        file.set_len(size).unwrap();
        // Data in some of the drawn blocks after the skipped ones, and maybe in the first.
        for n in 0..=drawn {
            if tc.draw(gs::booleans()) {
                let at = if n == 0 { 0 } else { (skipped + n) * BLOCK - 512 * tc.draw(gs::integers::<u64>().min_value(1).max_value(3)) };
                let at = at.min(size - 512);
                file.seek(SeekFrom::Start(at)).unwrap();
                file.write_all(&[tc.draw(gs::integers::<u8>().min_value(1)); 512]).unwrap();
            }
        }
        drop(file);
        let base = dir.path().join("base.vhdx");
        from_raw(&raw, &base).unwrap();
        let reader = VhdxReader::open(&base).unwrap();
        assert_eq!(reader.virtual_disk_size(), size);
        assert!(reads_as(reader, &raw), "the base reads back as the image");

        let child = dir.path().join("child.vhdx");
        differencing(&base, &child).unwrap();
        let bytes = std::fs::read(&child).unwrap();
        let reader =
            VhdxReader::from_backing_with_parent(Backing::File(File::open(&child).unwrap()), VhdxReader::open(&base).unwrap()).unwrap();
        assert_eq!(reader.virtual_disk_size(), size);
        assert!(reads_as(reader, &raw), "the child reads as its parent");
        let named = |key: &str| {
            let utf16: Vec<u8> = key.encode_utf16().flat_map(u16::to_le_bytes).collect();
            bytes.windows(utf16.len()).any(|w| w == utf16)
        };
        let parent = read_parent(&base).unwrap();
        assert!(named(&guid_text(parent.data_write)), "the child's locator names the parent's data identity");
        assert!(named(std::path::absolute(&base).unwrap().to_str().unwrap()), "the child's locator names the parent's path");
    }

    // An empty disk reads back, through the independent reader, as zeros of
    // its size, its last block partial; and it can be a parent.
    #[test]
    fn empty_disks_read_as_zeros() {
        let dir = tempfile::tempdir().unwrap();
        let size = 3 * BLOCK + 7 * 512;
        let (disk, zeros) = (dir.path().join("empty.vhdx"), dir.path().join("zeros.raw"));
        empty(&disk, size).unwrap();
        File::create(&zeros).unwrap().set_len(size).unwrap();
        let reader = VhdxReader::open(&disk).unwrap();
        assert_eq!(reader.virtual_disk_size(), size);
        assert!(reads_as(reader, &zeros));
        parent_ready(&disk).unwrap();
        assert!(empty(&disk, size + 1).is_err(), "a size of part of a sector is refused");
    }
}
