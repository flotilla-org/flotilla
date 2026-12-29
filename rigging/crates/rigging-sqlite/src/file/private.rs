//! Files and directories only this account can open.

use std::{fs, io, path::Path};

#[cfg(unix)]
mod system {
    use std::{
        fs::{self, DirBuilder, File, OpenOptions, Permissions},
        io,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
        path::Path,
    };

    pub fn new_directory(path: &Path) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(path)
    }

    pub fn new_file(path: &Path) -> io::Result<File> {
        OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
    }

    pub fn directory(path: &Path) -> io::Result<()> {
        allow(path, 0o700)
    }

    pub fn file(path: &Path) -> io::Result<()> {
        allow(path, 0o600)
    }

    fn allow(path: &Path, mode: u32) -> io::Result<()> {
        if fs::metadata(path)?.permissions().mode() & 0o777 == mode {
            return Ok(());
        }
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    pub fn flush_directory(path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
    }
}

#[cfg(windows)]
mod system {
    use std::{
        fs::{self, File, OpenOptions},
        io,
        os::windows::ffi::OsStrExt,
        path::Path,
        ptr,
    };

    use rigging_process::current_user_sid;
    use windows_sys::Win32::{
        Foundation::{ERROR_SUCCESS, LocalFree},
        Security::{
            ACL,
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW},
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        },
    };

    pub fn new_directory(path: &Path) -> io::Result<()> {
        fs::create_dir(path)?;
        directory(path)
    }

    pub fn new_file(path: &Path) -> io::Result<File> {
        let created = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        file(path)?;
        Ok(created)
    }

    /// Files made in it are this account's alone too, SQLite's own among them.
    pub fn directory(path: &Path) -> io::Result<()> {
        allow(path, "OICI")
    }

    pub fn file(path: &Path) -> io::Result<()> {
        allow(path, "")
    }

    /// Lets this account do everything with `path`, and nobody else anything, whatever its directory
    /// would have it inherit.
    fn allow(path: &Path, inherited_by: &str) -> io::Result<()> {
        let wide = |text: &mut dyn Iterator<Item = u16>| text.chain(Some(0)).collect::<Vec<u16>>();
        let sddl = wide(&mut format!("D:P(A;{inherited_by};FA;;;{})", current_user_sid()?).encode_utf16());
        let path = wide(&mut path.as_os_str().encode_wide());
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated; the call allocates the descriptor, freed below.
        let parsed = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, ptr::null_mut())
        };
        if parsed == 0 {
            return Err(io::Error::last_os_error());
        }
        let (mut present, mut defaulted, mut list) = (0, 0, ptr::null_mut::<ACL>());
        // SAFETY: the descriptor is valid until it is freed, and `list` points into it.
        let set = unsafe {
            if GetSecurityDescriptorDacl(descriptor, &mut present, &mut list, &mut defaulted) == 0 {
                Err(io::Error::last_os_error())
            } else {
                let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
                match SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, what, ptr::null_mut(), ptr::null_mut(), list, ptr::null()) {
                    ERROR_SUCCESS => Ok(()),
                    code => Err(io::Error::from_raw_os_error(code as i32)),
                }
            }
        };
        // SAFETY: allocated by the call above.
        unsafe { LocalFree(descriptor) };
        set
    }

    /// Windows keeps no separate record of a directory's entries to flush.
    pub fn flush_directory(_path: &Path) -> io::Result<()> {
        Ok(())
    }
}

pub(super) use system::{directory, file, flush_directory, new_file as create_file};

/// Makes `path` private, and any directory above it that is not there as the system would.
pub(super) fn create_directory(path: &Path) -> io::Result<()> {
    if let Some(above) = path.parent().filter(|above| !above.as_os_str().is_empty()) {
        fs::create_dir_all(above)?;
    }
    match system::new_directory(path) {
        // Another process made it first.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => directory(path),
        made => made,
    }
}
