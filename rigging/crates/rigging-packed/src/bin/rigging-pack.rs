//! `rigging-pack UNPACKER PROGRAM PACKED`: writes PROGRAM, packed behind UNPACKER, to PACKED.
//! `rigging-pack --sha256 PACKED`: prints the SHA-256 of the program PACKED turns into.
use std::{
    error::Error,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
};

use rigging_packed::{Packed, TRAILER, pack};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match &arguments[..] {
        [flag, packed] if flag == "--sha256" => {
            let mut file = File::open(packed)?;
            let mut end = vec![];
            file.seek(SeekFrom::End(-(TRAILER as i64)))?;
            file.read_to_end(&mut end)?;
            println!("{}", Packed::of_end(&end).ok_or("not a packed program")?.sha256());
        }
        [unpacker, program, packed] => {
            fs::write(packed, pack(&fs::read(unpacker)?, &fs::read(program)?)?)?;
            #[cfg(unix)]
            fs::set_permissions(packed, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        }
        _ => return Err("usage: rigging-pack UNPACKER PROGRAM PACKED | rigging-pack --sha256 PACKED".into()),
    }
    Ok(())
}
