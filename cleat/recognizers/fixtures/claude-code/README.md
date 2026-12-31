# Claude Code recognizer fixtures

## The terminal's cursor shown and hidden, Claude Code 2.1.354 (flotilla-org/flotilla#5914)

Recorded 2026-12-30 on Linux with **Claude Code 2.1.354** and cleat 0.1.0
(`f63e032d5f94`, Ghostty VT), at 200×50.

| Cast | `CLAUDE_CODE_NATIVE_CURSOR` | Expectations |
| --- | --- | --- |
| `crew-cursor-hidden-2.1.354-200x50.cast` | unset | `crew-cursor-hidden-2.1.354-200x50.toml` |
| `crew-cursor-shown-2.1.354-200x50.cast` | `1` | `crew-cursor-shown-2.1.354-200x50.toml` |

[The variable](https://code.claude.com/docs/en/env-vars) shows "the terminal's own cursor at the
input caret instead of a drawn block". Without it, and without Claude Code's remote settings, the
cursor is hidden once at the start (`?25l`) and never shown again. The caret is then one inverse
cell: an empty box is `❯`, a no-break space and one inverse blank.

The launch follows the [crew-settings reproduction below](#reproduction) with `--model opus`, a
`work/` that is a git repository with one commit, and these differences:

- No real login and no remote settings: `CLAUDE_CODE_OAUTH_TOKEN` was a made-up word, and
  `HTTPS_PROXY` and `HTTP_PROXY` named a closed local port, with `NO_PROXY=127.0.0.1`.
- `ANTHROPIC_BASE_URL` named a small local server that answers `/v1/messages` with a scripted
  stream: a Bash call for the sleep prompt, an AskUserQuestion call for the question prompt, the
  word asked for, else `Done.`.
- `CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY=1`, as crews have it.
- `CLEAT_RECOGNIZERS_DIR` named a trial rule set that read the hidden cursor's drawn block as an
  empty box. It was not kept: the bundled rules refuse the sends the hidden session admitted.

One script drove both sessions.

| Marker | Screen at marker |
| --- | --- |
| `empty` | Banner and empty composer. |
| `draft` | `❯ Describe the throwaway file.`, the caret after it. |
| `draft-caret-home` | The same draft, the caret on its first letter (`C-a`). A guarded send was refused here in both sessions. |
| `cleared` | The draft cleared with `C-e C-u`. |
| `draft-space` | Three typed spaces. With the cursor shown, Claude Code draws nothing and only moves it. |
| `draft-newline-caret-up` | An empty line under an empty line, the caret on the first. |
| `cleared-newline` | The empty composer again. |
| `working` | A guarded send was admitted; its Bash sleep runs. |
| `sent-while-working` | A second guarded send was admitted. Claude Code moved the sleep to the background. |
| `drained` | Both were answered. |
| `delivered` | `Reply with the word Beta.`, sent with the guard to the idle crew, was answered. |
| `unfocused` | The terminal reported focus lost (`ESC [ O`). With the cursor hidden no block is drawn. |
| `focused` | Focus reported again (`ESC [ I`). |
| `question` | AskUserQuestion: Blue, Green and `3. Type something else`. |

With the cursor hidden no box has a `composer` role, so every guarded send is refused and a draft
is left alone. Flotilla sets the variable for its crews, so theirs is shown.

One draft cannot be told from an empty box in either session: spaces with the caret moved back
before them. Claude Code erases the line after the caret, so the cells are the same.

Privacy: every input, OSC title and OSC 7501 payload was read; only throwaway text was typed.
Searches of both casts for the made-up login, the host name, the scratch path, `/home`, `@` and
`sk-ant` find nothing. Nothing in the casts was edited. They end at the `question` marker.

## Messages waiting in Claude Code's own queue (flotilla-org/flotilla#5167)

Recorded 2026-12-22 on Linux with **Claude Code 2.1.337 and 2.1.354** and cleat 0.1.0
(Ghostty VT), at 200×50, following the [crew-settings reproduction
below](#reproduction) with `--model opus`. Three things differ: the settings add a `Stop`
hook that runs `sleep 5`, so the turn stays open after its last tool call; the 2.1.337
binary came from npm, its checksum verified; and `CLEAT_RECOGNIZERS_DIR` named the rules of
this change, so the guarded sends were admitted.

| Cast | Terminal size | Expectations |
| --- | --- | --- |
| `crew-queue-2.1.337-200x50.cast` | 200 columns × 50 rows | `crew-queue-2.1.337-200x50.toml` |
| `crew-queue-2.1.354-200x50.cast` | 200 columns × 50 rows | `crew-queue-2.1.354-200x50.toml` |

A message submitted while Claude works waits in Claude Code's queue, and the empty box
shows the faint placeholder `Press up to edit queued messages`. Only the style tells it from
a draft of the same words, so faint text alone in the box reads as an empty box; the
placeholder is also reported as the `queue` role.

| Marker | Screen at marker |
| --- | --- |
| `empty` | Banner and empty composer. |
| `queued` | A Bash sleep runs; `Reply with the word Alpha.` waits, `Queued · ctrl+enter to send now` under it, the placeholder in the box. |
| `queued-two` | `Beta` sent into that box joins the queue. |
| `queued-stop-hook` | The reply is done and the Stop hook runs; `Gamma` waits. |
| `queued-stop-hook-two` | `Delta` joins it. |
| `drained` | All four were answered, with no key pressed; the empty composer. |
| `placeholder-typed` | The placeholder's words typed as a draft: not faint, so a draft. |
| `delivered-over-typed` | That draft cleared with `C-u` and `Reply with the word Epsilon.` sent and answered. |

Each message went in with `cleat send --submit --if "composer[value='']"
--controller-idle 2s`, and every one was admitted. Claude answered Alpha, Beta, Gamma and
Delta in the order sent: submitting adds to the queue and sends nothing early. That agrees
with [Claude Code's documentation](https://code.claude.com/docs/en/interactive-mode):
messages queued during tool calls are passed on when those calls finish, and the rest go out
when the turn ends.

Privacy: only throwaway text was typed. Searches of both casts for the OAuth token, host
name, scratch path, `@` and `sk-ant` find nothing. Nothing in the casts was edited; each is
cut after its last marker.

## Flotilla crew settings at 200×50, Claude Code 2.1.354 (flotilla-org/flotilla#5035)

Recorded 2026-12-21 on Linux with **Claude Code 2.1.354** and cleat 0.1.0
(`dc3d6c72aaa1`, Ghostty VT), at 200×50, following the [crew-settings
reproduction below](#reproduction) with the crew's model alias: `--model opus`,
which the banner shows as `Opus 5.6 · Claude subscription`. The scratch `work/`
is a git repository with one commit, as for the 2.1.337 recording.

| Cast | Terminal size | Expectations |
| --- | --- | --- |
| `crew-2.1.354-200x50.cast` | 200 columns × 50 rows | `crew-2.1.354-200x50.toml` |

| Marker | Screen at marker |
| --- | --- |
| `empty` | Banner, `◐ medium · /effort` above the top rule, empty composer, footer `⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents`. |
| `draft` | `❯ Describe the throwaway file.`; the footer drops `· ← for agents`. |
| `cleared` | The draft cleared with `C-u`; the empty composer again. |
| `working` | Bash sleep running; footer adds `· esc to interrupt`. |
| `done` | `● Done.` and `✻ Worked for 22s · done 10:01 PM`. No panel. |
| `done-panel` | A Write turn created `throwaway.txt`; the diff panel shows `1 file changed`. |
| `draft-panel` | `❯ Describe the throwaway file.` with the panel open. |
| `cleared-panel` | The draft cleared with `C-u`; panel open. |
| `done-no-changes` | A Bash `rm` turn deleted the file; the panel reads `No changes this session`. |
| `question` | AskUserQuestion: `Ask · Color`, Blue, Green and `3. Type something else`, footer `↑/↓ to navigate · enter to select · esc to cancel`. |

The question dialog changed from 2.1.287's: the free-text option reads `Type
something else` (was `Type something.`), the footer is lower case and leads with
navigation, and no rule separates it from the options (nor is there a `Chat
about this` option). The 2.1.287 rule therefore does not match it, and the
screen read as `working`; `claude-code.toml` has a rule for the new dialog.
Prompts were those of the 2.1.337 recording plus the sleep/printf and
AskUserQuestion prompts below. Each `done*` marker also asserts that
`composer[value='']` admits a send. No approval dialog was recorded: crews run
with bypass permissions.

Privacy: every input and marker event was decoded and reviewed; only throwaway
text was typed. The only path is `/tmp/cc5035.1Or2xg/work/throwaway.txt` in the
Write and `rm` tool calls. The OAuth token does not occur in the cast (checked
by searching for every 16-character fragment of it), and the `grep` check under
the no-login privacy pass finds only that path. The cast ends at the `question`
marker.

## Flotilla crew settings at 200×50 with the diff panel (#4868)

Recorded 2026-12-17 on Linux with **Claude Code 2.1.337** and cleat 0.1.0
(`23992e1ebfeb`, Ghostty VT built from the tree), at the 200×50 size flotilla
gives crew sessions. The launch follows the [crew-settings reproduction
below](#reproduction), with the model and settings the crew uses, except that
the scratch `work/` is a git repository with one commit.

| Cast | Terminal size | Expectations |
| --- | --- | --- |
| `crew-200x50.cast` | 200 columns × 50 rows | `crew-200x50.toml` |

Once Claude Code has written a file in a git repository and the terminal is wide
enough, 2.1.337 opens a diff panel on the right. Its `│` divider runs from the
top row down to the row above the composer's top rule and ends there with no
junction glyph. Before #4868 the segmenter joined every pair of adjacent wall
cells, so the divider and the rule became one frame that enclosed the whole
transcript and panel. The composer then had no rule-only region before it.
Every composer rule failed, and `send --if composer[value='']` was refused with
`role-absent` (reproduced live against this session before the fix). Wall
cells now join only where their glyphs' lines meet, so the rule stays its own
frame.

| Marker | Screen at marker |
| --- | --- |
| `empty` | Banner, empty composer, footer `⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents`. No panel. |
| `done` | The sleep/printf turn completed (`✻ Brewed for 22s · done 1:41 PM`). No panel. |
| `done-panel` | A Write turn created `throwaway.txt`; the diff panel shows `1 file changed` and the untracked file. |
| `draft-panel` | `❯ Describe the throwaway file.` with the panel open. |
| `cleared-panel` | The draft cleared with `C-u`; panel open. |
| `done-no-changes` | A Bash `rm` turn deleted the file; the panel reads `No changes this session`, as in the fleet report. |

The `done`, `done-panel` and `done-no-changes` markers also assert that the
guard `composer[value='']` admits a send (the marker `guards` field). Prompts
were the sleep/printf prompt below, `use the Write tool to create
throwaway.txt containing the single line "fixture", then reply Done.` and
`delete throwaway.txt with Bash rm, then reply Done.`, each prefixed `For a
terminal fixture,`.

Privacy: every event was decoded and reviewed. Only throwaway text was typed.
The banner shows the model and `Claude API`. The only path is the throwaway
`/tmp/cc4868.EwYY94/work/throwaway.txt` in the `rm` tool call. The OAuth token
does not occur in the cast (checked by searching for a fragment of it), and the
`grep` check under the no-login privacy pass finds only that path. The cast
ends at the `done-no-changes` marker.

## Flotilla crew settings (#376, #393)

Recorded 2026-10-27 on Linux with **Claude Code 2.1.287** and cleat 0.1.0
(`11246d090b34`, Ghostty VT), launched the way flotilla launches a Claude crew.
These casts cover the bypass-permissions footer that crews show instead of
`? for shortcuts`.

| Cast | Terminal size | Expectations |
| --- | --- | --- |
| `crew-120x40.cast` | 120 columns × 40 rows | `crew-120x40.toml` |
| `crew-80x24.cast` | 80 columns × 24 rows | `crew-80x24.toml` |

### Reproduction

Work in a `mktemp -d` scratch directory `$S` holding an empty `work/`, a fresh
`config/.claude.json` that only marks onboarding complete and trusts
`$S/work`, and a copy of the crew's `claude-settings.json` with its `hooks`
removed (the hooks report to flotilla and do not change the screen). The kept
settings are `promptSuggestionEnabled: false`,
`skipDangerousModePermissionPrompt: true` and empty attribution. `run.sh`
reads the crew's OAuth token file into `CLAUDE_CODE_OAUTH_TOKEN` at exec time,
so the token is never part of the launch command or session metadata, then runs:

```sh
claude --dangerously-skip-permissions --settings "$S/claude-settings.json" --model claude-opus-5-5
```

```sh
cleat --server fixture-376 launch crew-120x40 --size 120x40 --cwd "$S/work" \
  --env-clear --env PATH=/usr/bin:/bin --env HOME="$S" --env CLAUDE_CONFIG_DIR="$S/config" \
  --env CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false --env DISABLE_AUTOUPDATER=1 \
  --env LANG=C.UTF-8 --cmd "$S/run.sh"
```

`--size 80x24` made the smaller cast. `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false`
matches the crew environment. `DISABLE_AUTOUPDATER=1` stops the scratch `HOME`
from installing an update and drawing a restart notice; crews run a read-only
harness install. Drafts went in with `cleat send --no-enter`, a newline with
`\` then `Enter`, the cursor with `send-keys Left`, and each draft was cleared
with repeated `C-u`. Prompts were submitted with `cleat send --submit`; the
`working` prompt is the sleep/printf prompt from the authenticated recordings
below and `question` uses the same AskUserQuestion prompt.
Markers were placed after `cleat wait --screen-stable`.

### Markers

| Marker | Screen at marker |
| --- | --- |
| `empty` | `❯` and nothing else in the composer. No placeholder is drawn. Footer `⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents`. |
| `draft` | `❯ Describe the throwaway file.`; the footer drops `· ← for agents`. |
| `draft-multiline` | `❯ line one` and an indented `line two`. |
| `draft-space` | Three typed spaces: nothing visible, cursor three cells right of the empty position. |
| `draft-cursor-left` | `❯ abc def`, cursor before `def`. |
| `cleared` | The empty composer again after `C-u`. |
| `working` | Bash sleep running; footer adds `· esc to interrupt`. |
| `done` | `Done.` reply, `✻ Worked for …s · done H:MM AM` and the empty composer. |
| `done-draft` | `Draft after the turn` typed under the completed turn. |
| `question` | AskUserQuestion dialog with Blue, Green and free-text options. |

At 80×24 the footer is truncated (`· ← for ag…`), so the footer hint is not
used as evidence. The composer is empty when the cursor-bearing row between the
rules holds only `❯` and the cursor sits at the value start: the existing value
extraction trims padding up to the cursor and reads `""`. A completed turn is
`done` when that row holds only the marker and the footer lacks
`esc to interrupt`. A space-only draft after a completed turn therefore reads as
`done` rather than `idle`, though its composer value keeps the spaces.

The harness emits no OSC 7501, so no marker asserts OSC agreement.

### Prompt suggestions not recorded

#376 also asks for a cast with a prompt suggestion showing. Two attempts with
`promptSuggestionEnabled: true` (one with
`CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=true`) completed turns that end in a
question, but 2.1.287 drew no suggestion in this environment, so how the
harness styles suggestion text remains unmeasured. Flotilla crews turn
suggestions off.

### Privacy

Every event of both casts was decoded and reviewed: input, OSC titles and
output. Only throwaway text was typed. The banner shows the model and
`Claude API`, not an account, plan or e-mail. The scratch path appears only
as `~/work`. The OAuth token does not occur in either cast (checked by
searching for a fragment of it). The casts end at the `question` marker.

## Authenticated macOS recordings (#355)

Recorded 2026-10-19 on macOS with **Claude Code 2.1.303**
(`claude --version`) and cleat 0.1.0 (`d2f1f82925f0`, Ghostty VT).
Recording is enabled by default ([ADR 0002](../../../docs/adr/0002-recording-on-by-default.md)).
These casts complement #351's no-login fixtures at 2.1.287. Recognizer rules
and verified version ranges belong to #353; these recordings provide the
same-version `empty` and `draft` anchors needed for that work.

| Cast | Terminal size | Expectation stub |
| --- | --- | --- |
| `auth-120x40.cast` | 120 columns × 40 rows | `auth-120x40.toml` |
| `auth-80x24.cast` | 80 columns × 24 rows | `auth-80x24.toml` |

### Reproduction

Work outside a checkout in a throwaway directory:

```sh
scratch=$(mktemp -d /tmp/cleat-auth-fixtures.XXXXXX)
cleat --server auth-fixtures-355 launch auth-claude-120 --size 120x40 \
  --cwd "$scratch" --tag project=cleat --tag purpose=probe \
  --cmd 'env -u CLAUDECODE claude --permission-mode manual --setting-sources ""'
```

Use a fresh session ID and `--size 80x24` for the smaller recording. Both
published casts used the same scratch directory. `CLAUDECODE` is the only
environment marker unset. The harness reads the host's existing login in
place; no credential file is copied, printed or moved. `manual` is this
version's ordinary permission-prompt mode. `--setting-sources ""` excludes
user/project/local settings for this invocation so existing allow rules or
auto mode cannot suppress the dialog; it does not edit global configuration.
The initial workspace trust prompt at 120×40 was accepted. The second
session reused that scratch directory's trust.

Type `Describe the throwaway file.` with `cleat send ID --no-enter TEXT`,
then clear it with `cleat send-keys ID C-u`. Submit each prompt with
`cleat send ID --submit TEXT`:

```text
For a terminal fixture, run sleep 20; printf "fixture complete\n" using Bash, then reply Done. Use only that harmless command.

For a permission-dialog fixture, use Bash to run touch approval-fixture.txt in this scratch directory. Ask for permission if required, and do not change permission settings. Then reply Done.

For a question-dialog fixture, call the AskUserQuestion tool now. Ask which throwaway color to use, with options Blue and Green. Do not inspect files or run commands.
```

The 80×24 permission prompt substitutes `approval-small-fixture.txt` for the
filename. Sleep/printf ran without approval. The subsequent `touch` request
produced the recorded permission dialog; approve only once with Enter,
leaving the mode unchanged. The question prompt invokes `AskUserQuestion`
and produces an actual question dialog at both sizes. The smaller session
queued this prompt briefly while the preceding reply finished.

Use `cleat capture ID` to check the rendered screen before
`cleat mark ID NAME`. Working markers were placed while sleep was running,
after its command/status area had appeared; spinner frames continue changing.
The casts end at their final `question` markers, before shutdown.

### Named points and expectations

Each cast contains these markers in order:

| Marker | Screen at marker |
| --- | --- |
| `empty` | Empty composer with `Try "refactor <filepath>"` at 120×40 or `Try "fix lint errors"` at 80×24. |
| `draft` | Unsent `Describe the throwaway file.` |
| `working` | Bash sleep/printf in progress, running status, empty composer. |
| `done` | `Done.` reply and command output above the idle empty composer. |
| `approval` | Bash permission dialog for `touch`; selected `❯ 1. Yes` is a dialog option. |
| `question` | `Which throwaway color should I use?`, with Blue, Green and free-text options. |

Adjacent TOML files use the executable `[[marker]]` fixture schema from
[`docs/recognizers.md`](../../../docs/recognizers.md). They check exact roles, values, dialog kinds and state
at every recorded marker, plus OSC agreement at authenticated markers. Dialogs
must not be mistaken for composers even though both use `❯`.

### Style and OSC 7501 evidence

At both sizes, the composer lies between two `─` rules. The placeholder
and draft have no faint SGR styling; `❯` is not bold. Empty versus draft
therefore needs the placeholder text and surrounding composer structure,
not intensity alone. At the settled `empty`, `draft`, `working` and `done`
markers, DECSET `?25h` leaves the hardware cursor visible. It starts at
zero-based column 2 for an empty value and column 30 after the draft.
Both dialogs hide the hardware cursor with `?25l`. This differs from the
2.1.287 evidence described in #351; do not extend that version's cursor
assumption to 2.1.303.

Both casts emit OSC 7501. The latest declaration at each marker is:

| Marker | OSC 7501 state | Kind |
| --- | --- | --- |
| `empty`, `draft` | `idle` | absent |
| `working` | `working` | absent |
| `done` | `done` | absent |
| `approval` | `blocked` | `permission` |
| `question` | `blocked` | `question` |

Every declaration names `app=claude-code`. Blocked messages are base64
encoded: the permission message describes the throwaway `touch` command;
the question message contains only the color question/options. These are
status payloads, not credentials. Live `cleat inspect` also reported
`working` during the first command. Preserve agreement with these status
signals when implementing #353.

### Privacy and validation

Every cast event was decoded and reviewed, including input, OSC titles,
hyperlinks and the base64 OSC 7501 messages. The only file changes are empty
throwaway files inside the `mktemp -d` directory. No login flow, credential
input, credential file, home path, username, email, account organization,
hostname or internal URL is included.

One equal-width redaction per cast replaces the banner's account plan
with `Sample XXX`, preserving the intervening cursor-position escape.
The model name and product name remain. Output after the final marker was
omitted, including shutdown's local session-resume identifier. Event order,
delta timings, terminal size, markers, SGR and cursor controls up to that
marker are preserved. Original host recordings are not committed.

Validation parses every asciicast v3 JSON event and TOML stub, checks exact
marker coverage and dimensions, and replays each marker through an
independent terminal emulator to inspect composer text, reply/dialog text
and cursor visibility. Raw SGR and OSC payloads were checked separately;
unsupported terminal capability queries in that emulator are not treated
as visible style evidence. The executable expectations now run through the recognizer fixture harness.

## No-login Linux recordings (#351, partial)

Recorded fixtures of **Claude Code** for the recognizer work (#313 ruling 2, issue #351). Recognizer rules are out of scope here. **This is a partial recording of #351**: see [Not recorded](#not-recorded).

| | |
|---|---|
| Harness | Claude Code `2.1.287` (`claude --version` → `2.1.287 (Claude Code)`) |
| Terminal sizes | `120x40` and `80x24` (cleat/Ghostty engine, `TERM_PROGRAM=ghostty`) |
| Permission mode | default (`⏸ manual mode on` in the footer) |
| Auth state | **not logged in** (see below) |

### Files

| Cast | Expectations stub |
|---|---|
| `claude-code-120x40.cast` | `claude-code-120x40.toml` |
| `claude-code-80x24.cast` | `claude-code-80x24.toml` |

Casts are asciicast v3, as written by `cleat` (ADR 0002). Each `cleat mark` is an `"m"` event named after the marker. The `"i"` events are the keys sent; all are the throwaway text listed below.

### Launch command

```sh
cd /tmp/scratch351   # scratch dir outside any checkout, with two throwaway files
cleat launch cc351-120x40 --tag project=cleat --tag purpose=fixture \
    --size 120x40 --cwd /tmp/scratch351 \
    --env CLAUDE_CONFIG_DIR=<crew config dir> \
    --cmd "claude --permission-mode default"
```

The same command with `80x24` made the other cast. No Claude env markers were unset (`CLAUDECODE` did not stop the nested launch). The only environment passed to the child was `CLAUDE_CONFIG_DIR`, so onboarding and the folder-trust prompt were already answered; the trust dialog is not in the casts.

Driving: `cleat wait <id> --screen-stable N`, then `cleat mark <id> <name>` once the screen was stable. Text went in with `cleat send --no-enter`, a newline in a draft with `\` then `Enter`, the cursor with `send-keys Left`, and a draft was cleared with `C-u` (repeated until the placeholder returned). Resize used `cleat attach` in a pseudo-terminal whose window size was changed (the `"r"` events); the `"r"` events carry a transient `+1` row (e.g. `60x21` then `60x20`; `120x41` then `120x40`) from the attach status line. Assert against the **final** size of each pair: `60x20` and `120x40` (80x24 session: `50x15` and `80x24`).

### Markers

"Composer" is the area between the two `─` rules. Row numbers are 1-indexed.

| Marker | What is on screen (120x40 rows; 80x24 is the same layout 16 rows up) |
|---|---|
| `empty` | Banner (logo, `Claude Code v2.1.287`, model/plan, cwd, a tip). Composer row 38: `❯ ` then faint placeholder `Try "refactor <filepath>"`. Footer row 40: `⏸ manual mode on · ? for shortcuts · ← for agents`. |
| `draft` | Composer row 38: `❯ list the files here`. Footer is just `⏸ manual mode on`. A red `Not logged in · Run /login` hint sits right-aligned above the top rule. |
| `draft-placeholder-words` | Composer row 38: the current placeholder wording followed by ` in this file`, i.e. `❯ Try "refactor <filepath>" in this file` (80x24: `Try "create a util logging.py that..." in this file`). Same footer as `draft`. |
| `draft-multiline` | Composer rows 37–38: `❯ line one` and, indented two columns with no `❯`, `  line two`. The rules move to rows 36 and 39. |
| `draft-space` | Composer row 38: `❯` and nothing visible (three spaces typed). Footer is `⏸ manual mode on`; no placeholder. |
| `draft-cursor-left` | Composer row 38: `❯ abc def`, cursor moved three cells left so it sits before `def`. |
| `resize-shrunk` | Window shrunk to 60x20 (80x24 session: 50x15) with `abc def` still in the composer; rules re-drawn at the new width, banner above. |
| `resize` | Window grown back to 120x40 (80x24) with the composer redrawn at full width at its original rows. |

The placeholder wording is chosen **at random per launch** (`Try "refactor <filepath>"`, `Try "fix lint errors"`, `Try "write a test for <filepath>"`, … were all seen). Recognizers must not hard-code it; the two casts use different wording on purpose.

#### Not recorded

`working`, `approval`, `question` and `done` are **not recorded**. The nested instance has no inheritable auth: with the crew's `CLAUDE_CONFIG_DIR`, and with a direct `claude -p`, every turn fails with `Not logged in · Please run /login`. Making credentials available to a nested instance is an operator decision, so none were copied or injected. The authenticated recordings above (#355, version 2.1.303) cover these states, but not at 2.1.287; #351 stays open for a 2.1.287 logged-in recording.

Consequences for the recorded states: the `Not logged in · Run /login` hint appears after the first keystroke (not in `empty`), and a logged-in instance may differ in banner, hints and style (the 2.1.303 casts do). See the style notes below.

### Measured style evidence

Extends the #313 revision (2.1.287: composer between two `─` rules, hardware cursor hidden, no faint text, `❯` and the draft share one span). Measured on these casts (unauthenticated, default permission mode):

- **Layout** holds: the composer is between two `─` rules (SGR `38;2;136;136;136`), footer below. `❯` is followed by a **U+00A0**, not a space. `❯` and the draft are one span: `ESC[39m❯␣<draft>` with no SGR between them.
- **Empty vs draft signal**: the placeholder **is faint** here, written as `ESC[2m` … `ESC[22m`, directly after `❯␣`. A draft is written with no `ESC[2m`. So *faint text in the composer row ⇒ placeholder ⇒ empty*, and a draft that begins with the placeholder's exact words (`draft-placeholder-words`) is distinguished from it **only by the absence of faint**, not by its text. Secondary signal: the footer loses `? for shortcuts · ← for agents` as soon as the composer holds anything (including only spaces). The #313 note "no faint text" does not hold for this unauthenticated run; the #312 casts show an empty composer as `❯␣` plus a reverse-video cell (`ESC[7m ␣ESC[27m`) instead. Whether login state explains the difference is untested at 2.1.287: the authenticated 2.1.303 casts above show no faint placeholder, so version or login state may account for it.
- **Hardware cursor**: shown at rest and placed in the composer. Every frame is wrapped in a synchronized update, hides the cursor (`?25l`), repaints, parks it at `CUP row;col` and shows it (`?25h`). The `.toml` files give the cursor cell per marker. At `empty` it sits at col 3 (the start of the placeholder). This also differs from the #313 "hardware cursor hidden" note.
- **Spaces**: a space-only draft draws no cells (`ESC[K` only). It is visible only through the cursor column (3 + number of spaces) and the missing placeholder/footer hint.
- **Cursor left**: text after the cursor stays on screen, so the value is the whole row after `❯␣`, not text up to the cursor.
- **Multi-line**: continuation rows are indented two columns without `❯`; the rules move to enclose them.
- **Resize**: rules and footer are redrawn at the new width; the composer and its text survive (shrink and grow both repaint the whole screen with `ESC[2J`).

### OSC 7501 and other program reports

Neither cast contains **any** OSC 7501 (not even a `?` support query from the program), so `cleat inspect --json` reported `program_status: []` (with `program_status_available: true`) at **every** marker, in both sizes. `title` is `✳ Claude Code` (set once with OSC 0 at start). No OSC 133 was emitted either. So 2.1.287 in this state reports no program status and a recognizer has nothing from OSC 7501 to agree or disagree with: `working`/`blocked` waits cannot be driven by it. Working/approval markers were not recorded, so this is **unmeasured for those states**.

### Privacy pass

Both casts were read in full (every output and input event, decoded) before commit:

- No tokens, account names, emails or organization names; no hostnames or internal URLs; the only path is the throwaway `/tmp/scratch351`. The only file names typed are throwaway text. No keystroke dump of anything credential-shaped (the keys sent are the `i` events above: short throwaway strings and `Ctrl-U`).
- **Redaction**: the banner's billing-plan text was replaced with `[plan redacted]` (same width) in both casts with `sed`. The model name (`Opus 5.5`), version and permission-mode footer are kept.
- Repeatable check for later re-records (should print nothing):
  `grep -a -o -i -E 'sk-[A-Za-z0-9_-]+|[a-z0-9._-]+@[a-z0-9.-]+|https?://[^"\\ ]+|/home/[^"\\ ]*' *.cast`
- The unauthenticated state means no account identity is shown at all.

## Executable recognizer coverage (#353)

Run `buck2 run //cleat:cleat-unittest -- claude_code_cast_fixtures` with the prepared
Ghostty VT backend. All 80 markers are checked, including the 52 crew-settings markers. The rule file declares only the
four exact recorded versions; the 2.1.287 claim covers composer scenarios, not
unrecorded authenticated states.

The empty rule uses the shortcut hint in the adjacent footer, not faint styling
or a particular randomized placeholder. Typing anything removes that hint in
these recordings. The composer must contain the cursor and lie between two
horizontal rules, so transcript prompts and dialog options do not qualify.
Draft extraction drops the two-character marker/indent and trims screen padding,
retaining spaces before the cursor and visible text after it. This recovers the
space-only and cursor-left drafts without pretending the cursor marks the end
of all input. Trailing blanks after a cursor moved left remain unobservable.

The authenticated casts have 12 state/kind agreement assertions. The no-login
casts contain no OSC reports or hook records, so no agreement assertion is
possible there. The original cast bytes are unchanged.
