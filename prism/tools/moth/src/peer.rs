//! A private, single-client animation study. One stream per occurrence.
//! The host can retry on a new connection using the last committed state.
use crate::{Author, Motion, Music};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

const HEADER: usize = 28;
const STATE: usize = 24;
const REQUEST: usize = HEADER + STATE + 20;
const REPLY: usize = HEADER + STATE;

#[derive(Clone, Copy)]
pub struct Step {
    pub occurrence: u64,
    pub epoch: u64,
    pub us: u64,
    pub previous: Motion,
    pub seconds: f32,
    pub music: Music,
}

fn write_floats(dst: &mut [u8], values: &[f32]) {
    for (bytes, value) in dst.as_chunks_mut::<4>().0.iter_mut().zip(values) {
        bytes.copy_from_slice(&value.to_le_bytes());
    }
}
fn floats<const N: usize>(src: &[u8]) -> [f32; N] {
    std::array::from_fn(|i| f32::from_le_bytes(src[i * 4..i * 4 + 4].try_into().unwrap()))
}
fn store(out: &mut [u8], m: Motion) {
    write_floats(
        out,
        &[m.time, m.phase, m.speed, m.bands.x, m.bands.y, m.bands.z],
    );
}
fn load(src: &[u8]) -> io::Result<Motion> {
    let [time, phase, speed, x, y, z] = floats(src);
    let pose = Motion {
        time,
        phase,
        speed,
        bands: glam::vec3(x, y, z),
    };
    pose.valid()
        .then_some(pose)
        .ok_or(io::ErrorKind::InvalidData.into())
}

/// Blocking. Call on a worker, never from an extraction or render callback.
pub fn request(stream: &mut UnixStream, step: Step) -> io::Result<Motion> {
    let mut input = [0; REQUEST];
    input[..4].copy_from_slice(b"MOT1");
    for (bytes, v) in input[4..HEADER].as_chunks_mut::<8>().0.iter_mut().zip([
        step.occurrence,
        step.epoch,
        step.us,
    ]) {
        bytes.copy_from_slice(&v.to_le_bytes());
    }
    store(&mut input[HEADER..REPLY], step.previous);
    let m = step.music;
    write_floats(
        &mut input[REPLY..],
        &[step.seconds, m.rate, m.pulse, m.phrase, m.entry],
    );
    stream.write_all(&input)?;
    let mut response = [0; REPLY];
    stream.read_exact(&mut response)?;
    if response[..HEADER] != input[..HEADER] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    load(&response[HEADER..])
}

pub fn serve(mut stream: UnixStream) -> io::Result<()> {
    let mut author = Author::default();
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    loop {
        let mut buf = [0; REQUEST];
        if stream.read(&mut buf[..1])? == 0 {
            return Ok(());
        }
        stream.read_exact(&mut buf[1..])?;
        if &buf[..4] != b"MOT1" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let [seconds, rate, pulse, phrase, entry] = floats(&buf[REPLY..]);
        if !seconds.is_finite() || !author.restore(load(&buf[HEADER..REPLY])?) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let next = author.advance(
            seconds,
            Music {
                rate,
                pulse,
                phrase,
                entry,
            },
        );
        store(&mut buf[HEADER..REPLY], next);
        stream.write_all(&buf[..REPLY])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn step() -> Step {
        Step {
            occurrence: 2,
            epoch: 7,
            us: 42000,
            previous: Author::default().advance(0., Music::default()),
            seconds: 0.01,
            music: Music::default(),
        }
    }
    #[test]
    fn replace_at_every_beat() {
        let mut local = Author::default();
        let mut input = step();
        for i in 0..6 {
            let (mut host, peer) = UnixStream::pair().unwrap();
            let join = std::thread::spawn(move || serve(peer));
            if i == 3 {
                input.epoch += 1;
                local.reset();
                input.previous = local.advance(0., Music::default());
            }
            for j in 0..50 {
                input.us += 10000;
                input.music = Music {
                    rate: 2.,
                    pulse: 1. - j as f32 / 50.,
                    phrase: i as f32 / 6.,
                    entry: 0.,
                };
                let reply = request(&mut host, input).unwrap();
                assert_eq!(reply, local.advance(input.seconds, input.music));
                input.previous = reply;
            }
            drop(host);
            join.join().unwrap().unwrap();
        }
    }

    #[test]
    fn reject_unrelated_and_invalid_replies() {
        for offset in [0, 4, 12, 20, HEADER] {
            let (mut host, mut peer) = UnixStream::pair().unwrap();
            let join = std::thread::spawn(move || {
                let mut input = [0; REQUEST];
                peer.read_exact(&mut input).unwrap();
                if offset == HEADER {
                    input[HEADER..HEADER + 4].copy_from_slice(&f32::NAN.to_le_bytes());
                } else {
                    input[offset] ^= 1;
                }
                peer.write_all(&input[..REPLY]).unwrap();
            });
            assert_eq!(
                request(&mut host, step()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            join.join().unwrap();
        }
    }
}
