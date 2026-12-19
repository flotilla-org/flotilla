//! The virtual disks a Hyper-V VM's drives are: an empty dynamic VHDX, which
//! a builder VM makes a filesystem on, and the empty differencing child each
//! VM writes to over a base or template, both made by `virtdisk.dll`; and the
//! fixed VHD a builder reads an image's tar from, which is the tar itself
//! with the format's footer after it.
//!
//! References: `CreateVirtualDisk` in
//! <https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-createvirtualdisk>,
//! and the VHD footer in the Virtual Hard Disk Image Format Specification.
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE},
    Storage::Vhd::{
        CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS, CREATE_VIRTUAL_DISK_PARAMETERS_0,
        CREATE_VIRTUAL_DISK_PARAMETERS_0_1, CREATE_VIRTUAL_DISK_VERSION_2, CreateVirtualDisk, VIRTUAL_DISK_ACCESS_NONE,
        VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    },
};

const SECTOR: u64 = 512;
/// A dynamic disk's payload block: Hyper-V's own for a differencing disk.
/// virtdisk's default for a dynamic one, 32 MiB, would allocate a whole
/// block for each scattered piece of ext4 metadata the builder writes.
const BLOCK: u32 = 2 << 20;

/// An empty dynamic VHDX of `size` bytes (whole 512-byte sectors) at `out`:
/// it reads as zeros and takes no space until written.
pub fn empty(out: &Path, size: u64) -> io::Result<()> {
    create(
        out,
        CREATE_VIRTUAL_DISK_PARAMETERS_0_1 {
            MaximumSize: size,
            BlockSizeInBytes: BLOCK,
            SectorSizeInBytes: SECTOR as u32,
            ..Default::default()
        },
    )
}

/// An empty differencing VHDX at `out` over the VHDX at `parent`, which it
/// names by its absolute path: every block reads from the parent until the
/// VM writes it. The parent must not be written after, or it no longer matches.
pub fn differencing(parent: &Path, out: &Path) -> io::Result<()> {
    let parent = wide(&std::path::absolute(parent)?);
    create(out, CREATE_VIRTUAL_DISK_PARAMETERS_0_1 { ParentPath: parent.as_ptr(), ..Default::default() })
}

fn create(out: &Path, version2: CREATE_VIRTUAL_DISK_PARAMETERS_0_1) -> io::Result<()> {
    let path = wide(out);
    let kind = VIRTUAL_STORAGE_TYPE { DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT };
    let parameters = CREATE_VIRTUAL_DISK_PARAMETERS {
        Version: CREATE_VIRTUAL_DISK_VERSION_2,
        Anonymous: CREATE_VIRTUAL_DISK_PARAMETERS_0 { Version2: version2 },
    };
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: NUL-terminated paths (the parent's in `version2`) that outlive
    // the call; no security descriptor (the directory's is inherited) and no
    // overlapped: the call returns once the file is made.
    let error = unsafe {
        CreateVirtualDisk(
            &kind,
            path.as_ptr(),
            VIRTUAL_DISK_ACCESS_NONE,
            std::ptr::null_mut(),
            CREATE_VIRTUAL_DISK_FLAG_NONE,
            0,
            &parameters,
            std::ptr::null(),
            &mut handle,
        )
    };
    if error != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: the handle CreateVirtualDisk opened, closed once.
    unsafe { CloseHandle(handle) };
    Ok(())
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The raw image at `raw` (whole 512-byte sectors) made the fixed VHD
/// `out`: the footer appended in place, then the file renamed, so the image
/// is never copied.
pub fn fixed(raw: &Path, out: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(raw)?;
    let size = file.metadata()?.len();
    if !size.is_multiple_of(SECTOR) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is {size} bytes, not whole 512-byte sectors", raw.display())));
    }
    file.write_all(&footer(size, uuid::Uuid::new_v4(), SystemTime::now()))?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(raw, out)
}

/// A fixed disk's footer: big-endian fields, the checksum the ones'
/// complement of the byte sum of the rest.
fn footer(size: u64, id: uuid::Uuid, now: SystemTime) -> [u8; SECTOR as usize] {
    // 2000-01-01T00:00:00Z, the format's epoch.
    let epoch = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
    let stamp = now.duration_since(epoch).map_or(0, |d| d.as_secs() as u32);
    let mut footer = [0u8; SECTOR as usize];
    footer[0..8].copy_from_slice(b"conectix");
    footer[8..12].copy_from_slice(&2u32.to_be_bytes());
    footer[12..16].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    // The data offset: none, for a fixed disk.
    footer[16..24].copy_from_slice(&u64::MAX.to_be_bytes());
    footer[24..28].copy_from_slice(&stamp.to_be_bytes());
    footer[28..32].copy_from_slice(b"dryd");
    footer[32..36].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    footer[36..40].copy_from_slice(b"Wi2k");
    footer[40..48].copy_from_slice(&size.to_be_bytes());
    footer[48..56].copy_from_slice(&size.to_be_bytes());
    footer[56..60].copy_from_slice(&geometry(size / SECTOR).to_be_bytes());
    // Disk type 2: fixed.
    footer[60..64].copy_from_slice(&2u32.to_be_bytes());
    footer[68..84].copy_from_slice(id.as_bytes());
    let sum = footer.iter().fold(0u32, |sum, b| sum.wrapping_add(u32::from(*b)));
    footer[64..68].copy_from_slice(&(!sum).to_be_bytes());
    footer
}

/// The CHS geometry the specification computes from a sector count, as
/// cylinders (16 bits), heads and sectors per track (8 bits each).
fn geometry(sectors: u64) -> u32 {
    let sectors = sectors.min(65535 * 16 * 255);
    let (per_track, heads, cylinders_times_heads) = if sectors >= 65535 * 16 * 63 {
        (255, 16, sectors / 255)
    } else {
        let mut per_track = 17;
        let mut cylinders_times_heads = sectors / per_track;
        let mut heads = cylinders_times_heads.div_ceil(1024).max(4);
        if cylinders_times_heads >= heads * 1024 || heads > 16 {
            (per_track, heads) = (31, 16);
            cylinders_times_heads = sectors / per_track;
        }
        if cylinders_times_heads >= heads * 1024 {
            (per_track, heads) = (63, 16);
            cylinders_times_heads = sectors / per_track;
        }
        (per_track, heads, cylinders_times_heads)
    };
    let cylinders = cylinders_times_heads / heads;
    ((cylinders as u32) << 16) | ((heads as u32) << 8) | per_track as u32
}
