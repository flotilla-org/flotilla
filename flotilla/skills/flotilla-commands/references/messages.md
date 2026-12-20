# Messages

Resolve the recipient through the current contacts and charter before sending an
authorized message. Use the exact address returned, or a local role when it is
unambiguous. Prefix a role with `@` if its name is also a crew command.

```sh
flotilla message contacts
flotilla crew RECIPIENT handoff --message BRIEF
flotilla crew @list handoff --message BRIEF
```

A convoy is often called by its title rather than its name. Resolve a title to
addresses with `--title`; it looks first at convoys you started, then your own
convoy, your project, and the fleet, and stops at the nearest that has a match.
When several match, it lists each with its address: pick one and send to that
address, never the title.

```sh
flotilla message contacts --title "Review the parser"
flotilla convoy rename CONVOY "Review the parser"
```

Store substantial context as a brief artifact, then put its reference in the
handoff message. Pass an absolute file path:

```sh
flotilla artifact put --kind brief --about SUBJECT /tmp/handoff.md
```

Use `--carry ADDRESS@REVISION` on handoff when typed references are needed,
for example `--carry project:flotilla/convoy:demo@rv-1`; take the address and
revision from the record you carry rather than inventing them. Read the
command's help for the current argument shape:

```sh
flotilla crew RECIPIENT handoff --help
```

## Delivery rationale

Handoff ensures the target is running and delivers a message. Read contacts
again after a charter change so the target and supervision chain stay current.
The daemon reads artifact contents from the supplied file. Use artifact files
for durable context that should survive a terminal turn.
