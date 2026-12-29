# Making Miscount

The first pass asked whether counting is a good enough central act to build a
game on. The second gave it bodies, fire and a place. A third pass gave it sound.

## What is where

* [`herd.rs`](src/herd.rs) moves 2,400 pigs on the CPU. They decide who has
  ground to stand on, so the result has to replay exactly without a GPU
  readback. A cell grid keeps neighbour search local.
* [`duel.rs`](src/duel.rs) holds the rules, shots included. `Duel::step` takes two inputs and
  is called once per tick whatever is watching. Both duellists act from the
  same instant.
* [`rival.rs`](src/rival.rs) presses the same buttons as a person and sees
  you 20 to 42 ticks late, by level. It also plays itself, to look for
  a habit that always wins.
* [`scene.rs`](src/scene.rs) and [`marks.rs`](src/marks.rs) read a `Duel` and
  draw it. Cameras are pure functions of it. [`live.rs`](src/live.rs) owns the
  window, pads and clock. [`tape.rs`](src/tape.rs) owns replays.

* [`body.rs`](src/body.rs) poses the duellists, [`show.rs`](src/show.rs) starts
  the fire, sparks and lights, and [`assets.rs`](src/assets.rs) unpacks the art.
  They read a `Duel` and never change it, so old tapes still replay.

A second camera or a spectator plugs in at `scene::camera`.
[`sound.rs`](src/sound.rs) listens to `Duel::cues` after each tick. Each camera
sets stereo position and distance at the start of a sound. A held
charge hums higher and louder, and rings as it reaches each number. One bright
click always means whistle now, level with the ledge or under a shot. A catch
sweeps up and a miss bends down. Two delays return echoes from the shaft.
[`voice.rs`](src/sound/voice.rs) synthesises the sounds, including the pigs,
from oscillators, noise and filters. Replay and export both make 400 stereo
frames per tick. In live play a stalled window advances the mixer through
old blocks but skips queuing them to keep current actions responsive.

## What the first person to play changed

The first person to play lost all ten rounds and couldn't tell what was going
on. The tape shows why:

* A count was an invisible timer. It needed half a second held. They pressed it 70
  times and never held it longer than a quarter of a second, so nothing
  happened. It is now a charged shot: fire grows at the spear, letting go sends
  it across, and a tap fires too.
* The aim had to be steered after the rival with the stick, and nothing said so.
  It now follows by itself.
* Every rival dodged every spear it could. How often it does now depends on the
  level.
* One early whistle used up the only save in a fall. It now costs a moment.
* The charge button wasn't on screen, and help showed for 1.25 seconds.

Opponents playing each other had found none of this. A simulated beginner now
stands in for a first match, and `rematch` plays a person's tape against fresh
rivals. Those old presses, blind, won 14 of 38 rounds against `gentle`. The
simulated beginner won 16 of 24. Neither says whether it is fun.

## What self-play changed

These numbers are from the first rules, before the charged shot.

These come from opponents playing opponents. They can find a broken rule. They
can't say whether it's fun.

* Throwing won 75% of rounds at first. A miss now costs more, which opens a
  safe spell to count in, and the opponent reads the windup. The pure thrower
  now averages 32%.
* Nearly every fall was saved (58 of 64), so rounds dragged past 30 seconds.
  The catch now tightens with each save.
* In the last run with habits, 10 rounds a pairing, no habit averaged above
  67%. A pure counter beat a pure thrower, lost to a whistler, and a bluffer
  held level with the whistler. Ten rounds is a coarse measure.
* Rounds between two even opponents averaged 15.8 s, the longest 26.7 s. The
  near side won 10 of 20.
* `even` and `sharp` split 14 rounds, so `sharp` is not yet clearly harder.

## What real frames changed

Black pigs over a black shaft hid the holes, which are the whole game. Light
now comes up the shaft, so brightness means danger. On the way down the
camera used to lose you behind the herd in the moment you had to time a
whistle, so the drawn herd parts along that line. The simulated herd doesn't.

The second pass had its own:

* A blast filled the screen of whoever was inside it, just when they had to
  time a whistle. Fire now thins near the lens.
* Pigs beside a falling camera showed their insides, which looked like white
  cows. They now shrink out of its way.
* The loser of a round unwound from the fall while standing on the new floor.
  A test found it. Poses now start afresh each round.
* The fireball was a white blob until the simulated frames were broken up with
  noise and cooled towards red.

## Counts and costs

Apple M4, 16 GB, Metal. 2,400 pigs simulated, at most 2,400 of them drawn, in
three levels of detail. Only scenery: 360 pigs on the ledge, 26,000 blades of
grass, 9 standing stones, 27 kerbs, 6 fire baskets. Up to 24,000 particles and
14 lamps. The art adds 8.6 MB to the repository and the binary is 17 MB.

* A simulation tick took 0.26 to 0.31 ms while settling an undisturbed herd,
  measured in the first pass.
* Offscreen at 1920 × 1080, including GPU completion and excluding simulation
  and readback, 60 draws each from the sample match:

| Tick | One view, median / p95 | Near and wide, median / p95 | One view before the art |
| --- | --- | --- | --- |
| 600 | 9.53 / 10.67 ms | 17.11 / 18.33 ms | 4.15 ms |
| 1200 | 7.32 / 8.09 ms | 15.77 / 16.91 ms | 3.90 ms |
| 3000 | 8.35 / 9.31 ms | 14.93 / 15.44 ms | 4.37 ms |
| 5660, inside a blast | 13.75 / 15.04 ms | 21.96 / 22.66 ms | |

These ticks are from the sample match before the charged shot. In the present
one, with other programs using the GPU, one view took 10.06 ms at 200 and
13.2 to 15.5 ms with shots in the air (1222, 1262, 1350). Two took up to 25.5 ms.

* One windowed replay presented 7,865 frames in 7,941 ticks (66 s), about 119
  a second, with one gap above 25 ms. These are application intervals.

One view stays inside a 60 Hz frame at its worst. Two views don't. Near pigs
cost most: drawing them all with the smallest mesh took 5660 from 18.7 to
10.9 ms. The second view repeats the shadow pass and the upload, so sharing one
prepared snapshot is the next saving to make.

## Weakest first

1. One person has played one session, before the charged shot. Whether the new
   rules are clear or fun is untested.
2. Check the ledge cue and whistle timing with a person on speakers and headphones.
3. Only 3 of 20 even rounds ended with a cast under the first rules. It hasn't
   been counted since.
4. Ground never wore thin enough to drop anyone in those 20 rounds, so the
   cost of whistling is mostly for show.
5. The winner raises a spear and the loser is gone. Neither is much of a
   performance, and pigs don't visibly carry anyone they save.
6. All the pigs are one model at several sizes, and their legs only swing from the hip.
7. Lit stones glow in patches along the cracks, not as clean carvings.
8. The spear reads as a staff when carried low, and the wide view is brighter at
   the bottom of the pit than the top.
9. With shots, blasts and whistles together the middle of the screen gets busy.

## Salute study · 29 December 2026

Control beb218884 and candidate c78578dc7. Use the release Metal binary, the same close.txt inputs and the same tick range for both. The revised camera deliberately moves the spear off the opponent's silhouette. The whistle rides low. Watch the ears, markings and gait as the audience reacts, then the second wave through the winning side after the decisive hit. Keep the stamp on the simulation clock. A solid green disc obscured the ground and was discarded.

    bash compile.sh
    cargo build --release --offline --locked
    awk '/^[0-9]/ {if (n >= 1250) exit; if (n+$1>1250) $1=1250-n; n+=$1} {print}' takes/close.txt > /tmp/rath-short.txt
    SDL_AUDIODRIVER=dummy miscount replay /tmp/rath-short.txt near
    miscount bench takes/close.txt 600 890 2175 4384

On Apple M4, two release runs per version in candidate/control/control/candidate order. Single-lens 1080p median at tick 890 went from 15.72–16.03 to 12.10–12.70 ms. Worst sampled candidate p95 was 14.31 ms for one lens and 26.51 ms for two. The new framing changes visible work. Do not attribute that gain to culling alone. A separate nine-image comparison against culling disabled was identical.

The window replay used a dummy audio sink. Over 1,250 ticks the control requested 1,033 and 1,029 presentations with two callback gaps over 25 ms each. Candidate requested 1,034 and 1,037 with two and one gaps. These are application observations. Physical display intervals and human controller response remain unmeasured. Stereo was judged from the separate deterministic recording. Two full-resolution observers still miss 60 Hz.
