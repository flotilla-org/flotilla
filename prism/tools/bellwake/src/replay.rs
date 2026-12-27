//! A tape contains only the controls that go into Game::step.
use crate::game::{Game, Input, HZ};
use std::io;

pub fn read(path: &str) -> io::Result<Vec<Input>> {
    let mut tape = vec![];
    for (n, line) in std::fs::read_to_string(path)?.lines().enumerate() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let bad = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad controls at {path}:{}", n + 1),
            )
        };
        let fields: Vec<_> = line.split_whitespace().collect();
        let [duration, gas, steer, keys] = fields.as_slice() else {
            return Err(bad());
        };
        let ticks: usize = duration.parse().map_err(|_| bad())?;
        let axis = |v: &str| {
            v.parse::<i8>()
                .ok()
                .filter(|v| (-100..=100).contains(v))
                .ok_or_else(bad)
        };
        if ticks == 0
            || ticks > HZ as usize * 3600 - tape.len()
            || !matches!(*keys, "-" | "j" | "b" | "jb" | "bj")
        {
            return Err(bad());
        }
        let input = Input {
            power: axis(gas)?,
            rudder: axis(steer)?,
            jump: keys.contains('j'),
            ring: keys.contains('b'),
        };
        tape.extend(std::iter::repeat_n(input, ticks));
    }
    Ok(tape)
}

#[cfg(feature = "live")]
pub fn save(path: &str, tape: &[Input]) -> io::Result<()> {
    use std::io::Write;
    let mut file = io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(file, "# ticks  power  rudder  -/jump/bell")?;
    for group in tape.chunk_by(|a, b| a == b) {
        let k = group[0];
        let keys = match (k.jump, k.ring) {
            (true, true) => "jb",
            (true, false) => "j",
            (false, true) => "b",
            _ => "-",
        };
        writeln!(file, "{} {} {} {keys}", group.len(), k.power, k.rudder)?;
    }
    file.flush()
}

#[derive(Default)]
pub struct Replay {
    pub game: Game,
    pub tape: Vec<Input>,
}
impl Replay {
    pub fn seek(&mut self, tick: u32) -> &Game {
        if tick < self.game.tick {
            self.game = Game::default()
        }
        while self.game.tick < tick {
            self.game.step(
                self.tape
                    .get(self.game.tick as usize)
                    .copied()
                    .unwrap_or_default(),
            );
        }
        &self.game
    }
}
