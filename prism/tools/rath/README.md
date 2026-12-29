# Miscount

Two reckoners stand on a herd packed across a bottomless shaft. The herd will
not stay where it is counted. Charge a count at your spear, fire it, and the
ground bolts where it lands. Drop your rival before they drop you. First to
three rounds.

Play and replay have stereo sound effects. Set `MISCOUNT_SILENT=1` to stay
silent. The game also runs silently if SDL cannot open an output device.
[NOTES.md](NOTES.md) says what was learnt and what is weak. [art/README.md](art/README.md)
says how the models and fire were made.

## Play

On a Metal Mac with Rust and SDL2 installed, from the Flotilla root:

```sh
export CARGO_TARGET_DIR="$PWD/target/rath"
cargo run --release --locked --manifest-path prism/tools/rath/Cargo.toml -- play
```

Nothing moves until you press something. The rival is `gentle` and prompts tell
you what to do. Add `even` or `sharp` after `play` for a harder one without them.

| Action | Keyboard | Controller (SDL names) |
| --- | --- | --- |
| Move, relative to your rival | WASD or arrows | Left stick |
| Charge | Hold J, let go to fire | X or right shoulder |
| Whistle | K, hold to pile up a wall | Y or left shoulder |
| Throw spear | L, with left or right to lead | B or right trigger |
| Dodge | Space | A |
| Pause, restart, wide view, quit | P, R, C, Escape | Start pauses |
| Turn camera shake off or on | M | |

The prompts on screen name whichever you used last. On a Nintendo pad SDL goes
by the printed letters.

* **Charging** gathers fire at your spear through 3, 7, 9, 11 and 13. You walk
  slowly and the aim follows your rival. Let go and the shot flies to the ring on
  the ground, which gives way when it lands. A tap fires a small one. Dodge to
  call it off.
* **Whistling** as a shot is about to land on you sends it back. The ring turns
  white when a whistle will work. Held, a whistle piles pigs into a wall that
  stops a spear.
* **A spear** ends the round if it hits. Walkers step out of its way, so throw
  at somebody slow. A miss leaves you without one for over two seconds.
* **Falling** isn't the end. Whistle as the closing ring meets the still one,
  level with the ledge, and the herd carries you back. Too early and you can try
  again a little lower. The ring gets stricter each time in a round.
* A button shakes and turns red if you press it before it's ready.

## Replay

Quitting saves the match since the last restart to `last-match.txt` beside
the binary, and prints the path.

```sh
game="$CARGO_TARGET_DIR/release/miscount"
"$game" replay prism/tools/rath/takes/close.txt        # a 3 to 2 match, in a window
"$game" replay prism/tools/rath/takes/close.txt wide   # the same match from the bank
"$game" trace  prism/tools/rath/takes/close.txt
"$game" sound  prism/tools/rath/takes/close.txt "$CARGO_TARGET_DIR/match.wav" wide
"$game" still  prism/tools/rath/takes/close.txt 2175 "$CARGO_TARGET_DIR/fall.png" near
"$game" film   prism/tools/rath/takes/close.txt 60 "$CARGO_TARGET_DIR/match.mp4" wide
"$game" bench  prism/tools/rath/takes/close.txt 600 3000
"$game" tournament 10                                  # opponents play each other
"$game" tournament 10 levels                           # a beginner and the three levels
"$game" rematch last-match.txt 5                       # your presses, fresh rivals
```

`takes/close.txt` was played by two local opponents, not by a person. A tape
is a seed and one line per change of input: ticks (1/120 s), then stick X, stick
Z and keys (`c` count, `w` whistle, `t` cast, `d` dodge) for each duellist.
A change to the rules needs a new tape: `"$game" spar 2 prism/tools/rath/takes/close.txt`.
The sound command writes a stereo 48 kHz WAV
without opening a window or audio device. Film needs FFmpeg and keeps its
silent video output. Use the same tape and view for both, then combine with
`ffmpeg -i match.mp4 -i match.wav -c:v copy -c:a aac -b:a 224k duel.mp4`.
Everything but `play` and `replay` works without SDL,
using `--no-default-features`.

## The source, and what we made up

From *Cath Maige Mucrama* §§34–37
([translation](https://maryjones.us/ctexts/mucrama.html)) and the Metrical
Dindshenchas poem [Mag Mucrime](https://celt.ucc.ie/published/T106500C/text069.html):
magic pigs come out of the cave of Crúachan. Where they are counted they will
not stay. The counts disagree: three, seven, nine, eleven, thirteen. When
cast at they disappear. Medb and Ailill go to count them, one pig leaps her
chariot and is called an extra one, and she is left holding its skin.

The shaft, the floor of pigs, the duel, the whistle, the ledge and the rescue
are inventions. So are the duellists, who are not Medb and Ailill.
