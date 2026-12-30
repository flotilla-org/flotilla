# Child crews

## Start one

A crew can start a convoy in its own project. It runs in its own vessel and
checkout, on any host that can take it, and delivers its own pull request. Use
one for work that stands alone as an issue or needs another host; give small
work to your own sub-agents, which share your checkout and cost no vessel.

```sh
flotilla convoy preview --project PROJECT --issue NUMBER --name NAME
flotilla convoy start --project PROJECT --issue NUMBER --name NAME --instruction INSTRUCTION --no-attach
```

The child reads the issue's body and your instruction, and nothing else of your
context. Flotilla records you as the crew that started it.

Its question reaches you as a message naming the `convoy_resume` tool and the
command that does the same: either one answers the child, as its next turn. Its
report arrives when it ends. Carry on, or yield at the turn boundary: do not
poll. You can also look at it, send it more, or stop it:

```sh
flotilla convoy explain CONVOY@PROJECT
flotilla convoy resume CONVOY@PROJECT --prompt ANSWER
flotilla convoy abandon CONVOY@PROJECT --reason REASON
```

## Ask the crew that started you

Stall. The question goes to your starter, and its answer comes back as your next
turn:

```sh
flotilla crew stall --reason decision --message QUESTION
```

A handoff and a message are both refused here: a handoff reaches only your own
convoy, and a message only your own convoy, those you started and those you
supervise. Your starter hears your report when your convoy ends, so it needs no
message either.
