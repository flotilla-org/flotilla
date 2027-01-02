# Notices and the sidebar's footer

What Wheelhouse has to tell a person: an error a command logged, what the core
or the sidebar refused, a table a fleet wouldn't give, or that the fleet isn't
being followed. All of it goes through one store (flotilla-org/wheelhouse#110).

## The store

`wheelhouse-core/src/notices.rs` keeps the notices and has every rule about
them; the host tells it what happened, passes the time in, and draws what it
says. There is one for the process, so each window's count and list are the
same. Nothing is saved.

A notice has its text, where it is from in words, the window it is about, when
it last happened and, where there is one, a place to go: a View, or a file. The
place is the host's own bytes, which the core gives back as they are.

They come in three ways:

- **Posted**: something happened. It stays until the person dismisses it. The
  same text from the same place again is the same notice, from now.
- **Held**: something is so. Its source gives everything it has to say each
  time, and what it no longer says goes. One dismissed meanwhile stays away
  until it has gone and come back.
- **A fleet**: whether each fleet the Dashboard reads is followed, and why not.
  It isn't while there is no route to it, it hasn't let this machine in, its
  host offers a different publication, its list of tables can't be read, or it
  refuses a table the sidebar reads. One not followed for more than five
  seconds is the one failure that takes over.

Who gives them (`native/src/uishell/uishell_notices.c`):

| Source | Notice |
|---|---|
| `log_user_error*` | Posted, from the command that logged it, or else the View being built. `UIShell_NoticesFrom` names another source and a file |
| An activation's error in the core | Posted, and the core then forgets it |
| The sidebar's `uishell_sidebar_say` and `uishell_sidebar_set_error` | Posted |
| The core's diagnostics | Held |
| A View's update that failed | Held, until the update succeeds |
| What a connected subscription says | Held |
| A subscription's connection | A fleet |

A log scope inside the frame's keeps its errors to itself unless its end passes
them on (`log_scope_end_into_parent`), so a probe that expects to fail says
nothing.

## Where they show

**The count** is at the right of the sidebar's footer, only when there is a
notice: "2 problems", or the number alone where the footer is narrow. With the
sidebar hidden it is in the title bar. The footer's left has the shortcuts,
which don't move when it comes and goes.

**The list** opens from the count, over the panels, wide enough to read. Each
notice is there in full, wrapped, with where it is from, when, a link to go
there, and Dismiss.

**The pop-up** is for what the person just did: an error of a command they ran,
an activation refused, a word from the sidebar. It comes up from the count's
corner, stays seven seconds (longer under the pointer), and shrinks into the
count. A newer one takes its place. Try again runs the command again, for the
last command that failed. What the app does by itself (saving its
files) and what an automation client asks for are only listed.

**A failure that takes over** is a pop-up like any other, from the same corner,
until it is over: since when the fleet isn't followed, and that what is shown
may be out of date. It differs in what it is, not in how it is drawn: it has a
red mark, no Dismiss and no time-out, and it isn't counted. It shows in every
window, and a pop-up that comes meanwhile floats past it, so neither hides the
other. Like them it moves nothing, in the sidebar or the window. Try again
reads what was refused again, for every fleet. Details opens the list beside
it, which then begins with why. The sidebar's rows from a fleet not followed
are dimmed meanwhile. Not following the fleet is one. The other is a fleet that took
this computer out, which says that it no longer has permission there.

A pop-up is no wider than the sidebar where that is wide enough to read it in,
so that one that stays up is not over the workspace. Over a narrow sidebar it
reaches past it.

## Time

The core is given a monotonic clock, for the pop-up and the five seconds, and
the person's own, for "14:02". It says when it next needs a frame, so nothing
polls. A diagnostic sets both (`RD_FrameReplay.notice_time`).

## The footer while arranging

[Arrange mode](arrange-mode.md) covers the sidebar. Its sections and its footer
are outlined, the sections that were closed are listed above the footer with
Bring back, beside New section, and the shortcuts are added, removed and
dragged. Settings can't be removed. They are saved as a setting of yours
([settings.md](settings.md#the-footers-shortcuts)).

## Pictures

Each state in both themes, with a narrow sidebar and a wide one, as
`--notices_diagnostics --notices_screenshots:DIR` draws them:
[nothing to read](notices/1-quiet.png), [the list](notices/2-list.png),
[something just failed](notices/3-just-failed.png),
[the fleet isn't followed](notices/4-fleet-lost.png), with
[another notice](notices/4-fleet-lost-and-another.png) and
[its details](notices/4-fleet-lost-details.png),
[arranging](notices/5-arranging.png), and with the sidebar hidden
[the count](notices/6-hidden.png) and
[the fleet not followed, alone and with another notice](notices/6-hidden-fleet-lost.png).
