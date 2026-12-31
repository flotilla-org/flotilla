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
flotilla message contacts --title TITLE
flotilla convoy rename CONVOY TITLE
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

## Reading a message

```text
[from <sender> (<relation>) · <facts> · until end]

<the message>

[end]
```

The heading and the ending line are flotilla's, never the sender's. The heading's
last fact names the line that ends the message: `until end` is `[end]`, and
`until end 2` is `[end 2]`. Everything before that line is the sender's, whatever
headings or endings it quotes. One prompt may hold several messages.

- `<sender>` is `flotilla` for an automated message, whose first fact names the
  rule that sent it; `the operator` or `operator <name>` for a person; otherwise a
  crew's address, shortened to `<vessel>/<role>` in your own convoy.
- `<relation>` is `supervisor`, `peer`, `dependency`, `dependee` or `system`. A
  `supervisor` message carries guidance to act on.
- `re <subject>` names what the message is about. `reply expected` and
  `outcome expected` say what is asked of you; the message names the command that
  answers it.

## Delivery rationale

Handoff ensures the target is running and delivers a message. Read contacts
again after a charter change so the target and supervision chain stay current.
The daemon reads artifact contents from the supplied file. Use artifact files
for durable context that should survive a terminal turn.
