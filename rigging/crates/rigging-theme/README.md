# rigging-theme

How an interface looks, as KDL files, and the finished colors and measures a
client draws from. It draws nothing, and has no I/O: the native app and a web
page give it the same files and get the same answer.

```kdl
theme "Garden" {
    palette "dark"  { panel "#1c1b19"; text "#ecebe8"; accent "#d98e5f"; }
    palette "light" { panel "#fbfaf8"; text "#1d1c1a"; accent "#a34c17"; }
    shape corner=0.7 gap=0.6 border=1
    tabs "pill"
}

theme "Garden, tighter" based-on="Garden" {
    shape gap=0.2
}
```

- A **palette** is one side of a theme. `panel`, what you read on, `text` and
  `accent` are enough; every other color follows from them. `ground`, what
  panels lie on, is worked out from `panel` unless it is given.
- `color "tab border" "#a34c17"` gives any other color, by the tags of what it
  is for. A palette may be a list of these alone, with one for `background`:
  then nothing follows, and it is drawn in just those.
- **`shape`** has `ground` (panels lie on a color of their own), the lengths
  `corner`, `gap`, `row-padding` and `section-padding` in ems of the text,
  `border` in pixels, and `rounding`, from 0 to 1, for small things. `controls`,
  from 0 to 1, is how strongly small controls show while the pointer is
  elsewhere, and `strip-wide` is whether the strip of icons beside the work
  starts wide, with each one's name.
- **`tabs`** is `body`, `line`, `segmented` or `pill`.
- **`glass`** is how floating surfaces are drawn, as the client's own setting
  says it.
- **`based-on`** takes what a theme leaves out from another. What none of them
  says is the default theme's, `themes/default.kdl`.

The last item on a line before a `}` needs its `;`.

A theme with two sides goes by `Garden (Dark)` and `Garden (Light)`, and one
with a single side by its own name. Each has a code name too, `garden_dark`.

A line that can't be read, or that this version doesn't know, is reported with
its number, and the rest is used. A name no theme has gives the default, on the
side the name says.

A person's own colors go over any theme's. One for `background`, `text` or
`focus border` (the accent) is a start too: what would follow from it follows
theirs, unless they or a theme with a start gave that a color. `Themes::write`
makes a file of a side with their colors and a shape.
