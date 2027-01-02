//! `rigging-pack UNPACKER PROGRAM PACKED`: writes PROGRAM, packed behind UNPACKER, to PACKED.
use std::{error::Error, fs};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [unpacker, program, packed] = &arguments[..] else { return Err("usage: rigging-pack UNPACKER PROGRAM PACKED".into()) };
    fs::write(packed, rigging_packed::pack(&fs::read(unpacker)?, &fs::read(program)?)?)?;
    #[cfg(unix)]
    fs::set_permissions(packed, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(())
}
