# rigging-question

Something a person answers: a setting, or an option of what they are about to
start. A program says what it asks as `Group`s of `Question`s; whoever draws
them needs to know nothing else about it, and sends an answer back as text.

A `Question` has a name, a label, help, its `Kind`, its value, its choices,
where the value comes from, and what undoing it returns to.

| Kind | Its value |
|---|---|
| `Switch` | `true` or `false` |
| `Amount` | a number, offered between a least and a most |
| `One` | the value of one of the choices |
| `Text` | text |
| `Color` | `#rrggbbaa` |
| `Shown` | text to read, answered elsewhere |
| `Action` | what its button says |

It holds groups of questions and nothing about a page: no sizes, columns or
places.
