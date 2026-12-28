//! One request addresses a short, deterministic run of panel joint positions.
use super::{signal, Sample};
use std::io::{self, Read, Write};

pub(super) const COUNT: usize = 12;
pub(super) const HEADER: usize = 20;
pub(super) const RESPONSE: usize = HEADER + COUNT * 21 * 4;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) struct Key {
    pub epoch: u64,
    pub tick: u64,
}

impl Key {
    pub fn at(epoch: u64, tick: u64) -> Self {
        Self {
            epoch,
            tick: tick - tick % COUNT as u64,
        }
    }

    fn encode(self) -> [u8; HEADER] {
        let mut b = [0; HEADER];
        b[..4].copy_from_slice(b"HP01");
        b[4..12].copy_from_slice(&self.epoch.to_le_bytes());
        b[12..].copy_from_slice(&self.tick.to_le_bytes());
        b
    }

    fn decode(bytes: &[u8; HEADER]) -> io::Result<Self> {
        let key = Self {
            epoch: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            tick: u64::from_le_bytes(bytes[12..].try_into().unwrap()),
        };
        if key.encode() != *bytes || key != Self::at(key.epoch, key.tick) {
            return Err(io::Error::other("invalid pose header or unaligned tick"));
        }
        Ok(key)
    }
}

pub(super) struct Block {
    pub key: Key,
    pub joints: [Sample; COUNT],
}

const EMPTY: Sample = Sample {
    faders: [0.; 6],
    pads: [0.; 15],
};

pub(super) fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut header = [0u8; HEADER];
    let mut bytes = [0u8; RESPONSE];
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let first = Key::decode(&header)?.tick;
        bytes[..HEADER].copy_from_slice(&header);
        let mut out = bytes[HEADER..].as_chunks_mut::<4>().0.iter_mut();
        for i in 0..COUNT {
            let joint = signal(first.saturating_add(i as u64));
            for value in joint.faders.into_iter().chain(joint.pads) {
                out.next().unwrap().copy_from_slice(&value.to_le_bytes());
            }
        }
        output.write_all(&bytes)?;
        output.flush()?;
    }
    Ok(())
}

pub(super) fn exchange(
    key: Key,
    mut request: impl Write,
    mut reply: impl Read,
) -> io::Result<Block> {
    let header = key.encode();
    request.write_all(&header)?;
    request.flush()?;
    let mut bytes = [0; RESPONSE];
    reply.read_exact(&mut bytes)?;
    if bytes[..HEADER] != header {
        return Err(io::Error::other("wrong pose epoch or tick"));
    }
    let mut values = bytes[HEADER..].as_chunks::<4>().0.iter();
    let mut joints = [EMPTY; COUNT];
    for pose in &mut joints {
        for dst in pose.faders.iter_mut().chain(&mut pose.pads) {
            *dst = f32::from_le_bytes(*values.next().unwrap());
            if !(0.0..=1.0).contains(dst) {
                return Err(io::Error::other("invalid joint position"));
            }
        }
    }
    Ok(Block { key, joints })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_stale_truncated_and_nonfinite_positions() {
        let key = Key::at(1, 114);
        let mut packet = Vec::new();
        serve(key.encode().as_slice(), &mut packet).unwrap();
        fn read(k: Key, bytes: &[u8]) -> io::Result<Block> {
            exchange(k, io::sink(), bytes)
        }
        assert!(read(Key::at(2, 114), packet.as_slice()).is_err());
        assert!(read(key, &packet[..RESPONSE - 1]).is_err());
        assert!(read(key, &packet).unwrap().joints[6] == signal(114));
        packet[HEADER..HEADER + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(read(key, &packet).is_err());
    }
}
