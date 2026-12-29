//! A tape holds a seed and what both duellists pressed. Nothing else.
use crate::duel::{Duel, Input};
use std::io::{self, Write};

#[derive(Default, Clone)]
pub struct Tape {
    pub seed: u32,
    pub keys: Vec<[Input; 2]>,
}

fn parse(fields: &[&str]) -> Option<Input> {
    let [x, z, keys] = fields else { return None };
    let axis = |v: &str| v.parse::<i8>().ok().filter(|v| (-100..=100).contains(v));
    keys.chars().all(|c| "-cwtd".contains(c)).then_some(())?;
    Some(Input {
        x: axis(x)?,
        z: axis(z)?,
        count: keys.contains('c'),
        whistle: keys.contains('w'),
        cast: keys.contains('t'),
        dodge: keys.contains('d'),
    })
}
impl Tape {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut tape = Self::default();
        for (n, line) in text.lines().enumerate() {
            let f: Vec<_> = line.split('#').next().unwrap().split_whitespace().collect();
            let bad = || format!("line {}: {line:?}", n + 1);
            match f.as_slice() {
                [] => {}
                ["seed", s] => tape.seed = s.parse().map_err(|_| bad())?,
                [ticks, rest @ ..] if rest.len() == 6 => {
                    let n: usize = ticks.parse().map_err(|_| bad())?;
                    if n == 0 || tape.keys.len() + n > 120 * 3600 {
                        return Err(bad());
                    }
                    let a = parse(&rest[..3]).ok_or_else(bad)?;
                    let b = parse(&rest[3..]).ok_or_else(bad)?;
                    tape.keys.extend(std::iter::repeat_n([a, b], n));
                }
                _ => return Err(bad()),
            }
        }
        Ok(tape)
    }
    pub fn read(path: &str) -> io::Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{path} {e}")))
    }
    pub fn text(&self) -> String {
        let mut out = format!(
            "seed {}\n# ticks | x z keys, near duellist | x z keys, far duellist\n",
            self.seed
        );
        for run in self.keys.chunk_by(|a, b| a == b) {
            out += &run.len().to_string();
            for k in run[0] {
                let mut keys = String::new();
                for (on, c) in [
                    (k.count, 'c'),
                    (k.whistle, 'w'),
                    (k.cast, 't'),
                    (k.dodge, 'd'),
                ] {
                    if on {
                        keys.push(c);
                    }
                }
                if keys.is_empty() {
                    keys.push('-');
                }
                out += &format!("  {} {} {keys}", k.x, k.z);
            }
            out.push('\n');
        }
        out
    }
    pub fn save(&self, path: &std::path::Path) -> io::Result<()> {
        std::fs::File::create(path)?.write_all(self.text().as_bytes())
    }
}

pub struct Replay {
    pub duel: Duel,
    pub tape: Tape,
}
impl Replay {
    pub fn new(tape: Tape) -> Self {
        Self {
            duel: Duel::new(tape.seed),
            tape,
        }
    }
    pub fn seek(&mut self, tick: u32) -> &Duel {
        self.play(tick, |_| ())
    }
    /// Seek, showing every tick on the way.
    pub fn play(&mut self, tick: u32, mut see: impl FnMut(&Duel)) -> &Duel {
        if tick < self.duel.tick {
            self.duel = Duel::new(self.tape.seed);
        }
        while self.duel.tick < tick {
            let keys = self.tape.keys.get(self.duel.tick as usize);
            self.duel.step(keys.copied().unwrap_or_default());
            see(&self.duel);
        }
        &self.duel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rival::{Rival, LEVELS};

    #[test]
    fn a_tape_brings_back_the_same_match() {
        let mut live = Duel::new(21);
        let mut who = [0, 1].map(|i| Rival::new(i, 5 + i as u32, LEVELS[1]));
        let mut tape = Tape {
            seed: 21,
            ..Default::default()
        };
        let mut middle = None;
        for t in 0..2400 {
            let keys = [who[0].play(&live), who[1].play(&live)];
            tape.keys.push(keys);
            live.step(keys);
            if t == 1099 {
                middle = Some(live.clone());
            }
        }
        let mut again = Replay::new(Tape::parse(&tape.text()).unwrap());
        assert!(*again.seek(2400) == live);
        assert!(*again.seek(1100) == middle.unwrap());
    }

    #[test]
    fn bad_lines_are_refused() {
        for t in [
            "seed x",
            "0 0 0 - 0 0 -",
            "5 0 0 q 0 0 -",
            "5 0 0 -",
            "5 101 0 - 0 0 -",
        ] {
            assert!(Tape::parse(t).is_err(), "{t}");
        }
    }

    /// The sample match goes to the last round. Take away the near duellist's
    /// whistles and the same rival wins without dropping one.
    #[test]
    fn a_player_can_change_the_outcome() {
        let tape = Tape::parse(include_str!("../takes/close.txt")).unwrap();
        let end = tape.keys.len() as u32;
        let score = |tape: Tape| {
            let mut r = Replay::new(tape);
            let d = r.seek(end);
            [d.who[0].wins, d.who[1].wins]
        };
        let mut mute = tape.clone();
        for k in &mut mute.keys {
            k[0].whistle = false;
        }
        assert_eq!(score(tape), [2, 3]);
        assert_ne!(score(mute), [2, 3]);
    }
}
