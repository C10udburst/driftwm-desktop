# `org.driftwm.Desktop` — the desktop's own IPC

Two things talk to a running desktop: the `driftwm-desktop` binary and anything else on the
session bus. Both speak the same contract, so a driftwm keybinding, a shell pipeline and a
GUI client all do exactly what a menu click does.

```
driftwm-desktop paste          ──┐
gdbus call … Run '{"command":"paste"}' ──┤──▶ org.driftwm.Desktop ──▶ UI thread ──▶ the canvas
python/any bus client          ──┘         (zbus thread)          (glib idle)
```

The human-facing side — every verb, the flags, the exit codes, keybinding recipes — is
**[docs/cli.md](cli.md)**. This page is the wire contract.

One `Command` enum (`src/ipc/command.rs`) is the whole contract. It serialises to JSON, that
JSON travels as one D-Bus string argument, and the daemon decodes it back. There is no second
schema to keep in step.

## The bus object

| | |
| --- | --- |
| Bus name | `org.driftwm.Desktop` |
| Object path | `/org/driftwm/Desktop` |
| Interface | `org.driftwm.Desktop` |

**Name ownership is the single-instance lock.** The first daemon to claim the name draws the
desktop; a second one refuses to start rather than drawing a second set of icons that would
fight the first over every position. A session bus that is absent or deaf is *not* fatal — the
desktop starts anyway and simply cannot be reached from a shell.

### Methods

| Method | In | Out | Notes |
| --- | --- | --- | --- |
| `Run` | `json: s` | `s` | Decode a `Command` and queue it. Replies as soon as it is queued — the desktop is not a request/response service. Bad JSON is an `org.freedesktop.DBus.Error.InvalidArgs`. |
| `Status` | — | `s` | The status blob, JSON (below). Read without waking the UI thread. |
| `Ping` | — | `s` | `"pong"`. Liveness for scripts. |

The reply to `Run` is the command's own description (`"paste"`, `"move-to notes.txt -210 150"`),
which is what the CLI prints as `sent: …`. A caller that needs the *outcome* reads the state
file, `Status`, or the log.

### `Status`

`items` counts what the desktop directory holds after filters, `hidden` is whether the icons are
shown at all, and `selected` is how many icons the desktop is holding selected — the one number
a compositor cannot read for itself, which is why `copy --selected` exists rather than a keybinding
that names files.

```json
{
  "items": 6,
  "hidden": false,
  "selected": 0,
  "icon_size": "md",
  "desktop_dir": "/home/me/Desktop",
  "state_file": "/home/me/.local/state/driftwm-desktop.json",
  "camera": [0.0, 0.0],
  "zoom": 1.0,
  "outputs": ["winit"],
  "output": "winit",
  "compositor": "/run/user/1000/driftwm/ipc-wayland-1.sock",
  "dropped_snapshots": 0,
  "queued": 0
}
```

`dropped_snapshots` and `queued` are the self-diagnosis: the first counts compositor snapshots
thrown away because the UI was still busy with a newer one (normal, and cheap), the second is
how many commands are waiting. A `dropped_snapshots` that climbs while nothing is happening
means placement is taking longer than a compositor frame.

## The `Command` JSON

The discriminator is `"command"`; everything else rides in `"args"`, which is omitted when the
command takes nothing. Unknown fields are rejected, absent optional fields mean "no opinion".
Every form below is copied from `--dry-run --json`, so any of them can be checked without a
running desktop or a bus.

| Verb | JSON |
| --- | --- |
| `toggle` | `{"command":"toggle"}` |
| `show` / `hide` | `{"command":"show"}` |
| `quit` | `{"command":"quit"}` |
| `refresh` | `{"command":"refresh"}` |
| `rearrange` | `{"command":"rearrange"}` |
| `reset-grid` | `{"command":"reset-grid"}` |
| `sort ORDER` | `{"command":"sort","args":{"order":"size"}}` — `name`, `type`, `size`, `date`. Folders first in every order, the name breaking ties, so one input always gives one layout |
| `restore NAME` | `{"command":"restore","args":{"name":"notes.txt"}}` |
| `menu` | `{"command":"menu","args":{"root":"desktop"}}` |
| `menu --icon X` | `{"command":"menu","args":{"root":"icon","name":"notes.txt"}}` |
| `menu --at X Y` | `{"command":"menu","args":{"root":"desktop","screen":[120.0,340.0]}}` |
| `menu apps` | `{"command":"menu","args":{"root":{"named":"apps"}}}` |
| `paste` | `{"command":"paste"}` |
| `copy A B` | `{"command":"copy","args":{"names":["a.txt","b.txt"],"cut":false}}` |
| `cut A` | `{"command":"copy","args":{"names":["a.txt"],"cut":true}}` |
| `copy --selected` | `{"command":"copy_selection","args":{"cut":false}}` |
| `cut --selected` | `{"command":"copy_selection","args":{"cut":true}}` |
| `select-all` | `{"command":"select_all"}` |
| `deselect` | `{"command":"deselect"}` |
| `select-rect X0 Y0 X1 Y1` | `{"command":"select_rect","args":{"corners":[-100.0,200.0,100.0,-200.0]}}` — either corner order; an icon is inside when its centre is |
| `icon-size lg` | `{"command":"icon_size","args":{"size":"lg"}}` |
| `icon-size notes.txt lg` | `{"command":"icon_size","args":{"name":"notes.txt","size":"lg"}}` |
| `icon-size notes.txt` | `{"command":"icon_size","args":{"name":"notes.txt"}}` — ask, don't set |
| `launch X` | `{"command":"launch","args":{"name":"firefox.desktop"}}` |
| `launch X --action new-window` | `{"command":"launch","args":{"name":"firefox.desktop","action":"new-window"}}` |
| `open-with NAME` | `{"command":"open_with","args":{"name":"report.pdf"}}` — the chooser, no menu needed |
| `open-terminal` | `{"command":"open_terminal"}` — a terminal on the desktop directory |
| `open-terminal projects` | `{"command":"open_terminal","args":{"name":"projects"}}` — a folder inside it |
| `open-files` | `{"command":"open_files"}` — a file manager on the desktop directory |
| `open-files projects` | `{"command":"open_files","args":{"name":"projects"}}` |
| `move-to NAME X Y` | `{"command":"move_to","args":{"name":"notes.txt","at":[-210,150]}}` |
| `config_check` | `{"command":"config_check"}` — the CLI's `config-check` reads the file itself and needs no running instance, so this form exists for a compositor that wants to ask the desktop which config *it* loaded |

A submenu can be the whole menu: `driftwm-desktop menu apps` opens the applications list and
stops there, which is what a launcher keybinding wants. The name is either one of the built-in
dynamic lists (`apps`, `open_with`, `open_in`, `icon_size`, `bookmarks`, `desktop_subdirs`) or
any `[[menus.foo]]` table from the config, and an unknown name is an error that lists the
names which do exist.

`menu`'s point is a **canvas** point — the same units `move-to` takes, Y-up — because the
window that draws the menu is placed by the compositor on the canvas, not on a screen. The
surface has no way to know which output the pointer was over, and on a canvas that question
has no answer: the canvas spans them all. It is the same space `driftwm msg move` takes.

## From a shell

```console
$ driftwm-desktop paste                     # forwards, prints "sent: paste"
$ driftwm-desktop --json toggle
{"ok":true,"command":"toggle","reply":"toggle"}
$ driftwm-desktop --dry-run --json icon-size lg
{"command":"icon_size","args":{"size":"lg"}}
$ driftwm-desktop status
6 items, icon size md, on /home/me/Desktop
camera 0 0  zoom 1.000
state  /home/me/.local/state/driftwm-desktop.json
driftwm /run/user/1000/driftwm/ipc-wayland-1.sock
```

`--dry-run` is the one path that never touches the bus, so it works with no desktop running —
which is what makes it usable from a test or a completion function.

Straight on the bus, for anything that is not this binary:

```console
$ gdbus call --session --dest org.driftwm.Desktop \
    --object-path /org/driftwm/Desktop \
    --method org.driftwm.Desktop.Run '{"command":"paste"}'
```

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | done, or forwarded |
| 1 | an error the user has to read (bad config, missing item, an already-running instance) |
| 3 | nobody owns the bus name, or there is no session bus — the hint says to start it |

## Diagnostics

Three verbs read the machine instead of asking the desktop, so all three work when nothing
is running — which is when they matter:

| Verb | Reads | Exits |
| --- | --- | --- |
| `config-path [--json]` | which config, state file and desktop directory will be used | 0 |
| `config-check [--json]` | whether the config parses, and every row it would drop | 1 on a problem |
| `doctor [--json]` | the list below | 1 on a failure |

`doctor` asserts nine things, each with the remedy in the same line:

```console
$ driftwm-desktop doctor
FAIL  desktop-dir    /home/me/Desktop cannot be read (No such file or directory) — create it,
                     or point --desktop-dir and XDG_DESKTOP_DIR at the directory that is your desktop
ok    state          no state file at ~/.local/state/driftwm-desktop.json; the grid decides
ok    config         ~/.config/driftwm-desktop/config.toml does not exist; built-in menus in use
warn  compositor     no driftwm session: WAYLAND_DISPLAY is not set and DRIFTWM_SOCKET overrides nothing
warn  widget-rule    no compositor socket to ask
warn  instance       nothing owns org.driftwm.Desktop — start it with a bare `driftwm-desktop`
warn  bus-services   no portal and no FileManager1: Open With uses the built-in chooser
warn  terminal       none of xdg-terminal-exec, foot is on PATH — set `[desktop] terminal`
ok    language       "pl_PL.UTF-8" → speaking pl (en, pl)

9 check(s), 5 warning(s), 1 failure(s)
```

Only a `FAIL` makes the exit non-zero. A warning is a machine that will still work — no
terminal installed costs one menu row, not the session.

The `widget-rule` line is the one worth having: it reads the compositor's own window list
and asserts that every `driftwm.desktop` window is a widget and that nothing under
`driftwm.desktop.dialog` or `driftwm.desktop.menu` is. That is the fact which decides
whether icons sit on the canvas or arrive as ordinary floating windows, and it is a fact
about the running session that no config file can confirm.

Every question `doctor` asks outside the process goes through `crate::probe`, with a
deadline of 1.2 s each: a session bus that is up and silent costs it a warning and a
second, not a Ctrl-C.

## The keyboard, and who can actually see it

An icon window claims keys on itself, with a controller per window:

| Key | Does |
| --- | --- |
| click | select this icon alone |
| Ctrl+click | add or remove this icon from the selection |
| Shift+click | select the run of icons from the last clicked one to this one |
| Ctrl+A | select every icon |
| Ctrl+C / Ctrl+X | copy / cut the selection (`text/uri-list` plus the GNOME cut flag) |
| Ctrl+V | paste into the desktop directory |
| Delete | to trash, one per selected item |
| F2 | rename the first selected item |
| Escape | clear the selection |

**Whether a key reaches the desktop is the compositor's decision, not ours.** These windows
are desktop widgets, and a widget that is never given keyboard focus never sees a keypress —
so the same nine things are also verbs, and a verb can be driven from anywhere:

| Verb | Asks the running desktop to |
| --- | --- |
| `select-all` | select every icon |
| `deselect` | select nothing |
| `select-rect X0 Y0 X1 Y1` | select what falls inside a box of canvas coordinates |
| `copy --selected` | put the selection on the clipboard |
| `cut --selected` | put the selection on the clipboard as a move |
| `paste` | paste the clipboard into the desktop directory |
| `trash NAME…`, `rename NAME NEW`, `launch NAME` | do that, to named items |
| `open-with NAME` | open one item through the chooser (the portal's ask, or our own list) |
| `open-terminal [FOLDER]` | open a terminal on the desktop directory, or a folder inside it |
| `open-files [FOLDER]` | open a file manager on the same |

A rubber band is the same division of labour. A press on empty canvas is a press on the
compositor: no client under it is told anything, so no desktop can draw its own selection
rectangle. driftwm owns the gesture — the drag, the rectangle, the modifiers — and the
selection is one call at the end:

```text
drag begins on empty canvas  →  driftwm draws the band
drag ends                   →  driftwm-desktop select-rect X0 Y0 X1 Y1
```

That last line is the shape of the call rather than a copyable config line: driftwm has to
supply the two corners, and only the compositor knows them.

The corners may come in either order, and negative numbers are normal: the canvas Y runs up
from an origin in the middle. An icon is inside when its centre is.

Binding `Ctrl+c` globally is not recommended — it would be taken from every terminal on the
machine — and neither is `Ctrl+a`. `SUPER+c` and `SUPER+a` are the sane forms of the same
ideas.

## From driftwm

Menu entries can be commands (§9.4), so a driftwm binding drives the desktop with no plugin:

```toml
# ~/.config/driftwm/config.toml
[[keybind]]
keys = "SUPER+v"
exec = "driftwm-desktop paste"

[[keybind]]
keys = "SUPER+Return"
exec = "driftwm-desktop menu"

[[keybind]]
keys = "SUPER+l"
exec = "driftwm-desktop launch firefox.desktop"
```

`exec` runs on the compositor, which means the command runs with `WAYLAND_DISPLAY` and
`DRIFTWM_SOCKET` already pointing at the right session.

## The signals

Everything the desktop does unasked is announced, so a script can wait for a fact instead of
polling for it:

| Signal | Body | When |
| --- | --- | --- |
| `Ready` | — | the desktop has its windows, its bus name, and its UI loop |
| `ItemAdded` | `s name` | a file appeared on the desktop |
| `ItemRemoved` | `s name` | a file left it — trashed, deleted, or moved out |
| `ItemRenamed` | `s from, s to` | a file kept its cell and changed its name |
| `PositionsSaved` | — | the state file was written |
| `ConfigReloaded` | — | the config file was reloaded, by the watcher or by a menu row |

```console
$ gdbus monitor --session --dest org.driftwm.Desktop
The name org.driftwm.Desktop was not provided by any .service files   # until the desktop starts
/org/driftwm/Desktop: :ItemAdded('notes.txt')
/org/driftwm/Desktop: :PositionsSaved()
```

They are emitted from the bus thread, off a queue the UI thread pushes into without waiting:
`zbus` emits asynchronously and the UI thread must never await anything, because a desktop
that waits on D-Bus is a desktop that has stopped drawing. Losing the session bus therefore
costs the announcements and nothing else.

## Not there yet

* **`Status` is a snapshot, not a subscription.** For live compositor state the desktop
  subscribes to driftwm itself (NDJSON on `$XDG_RUNTIME_DIR/driftwm/ipc-$WAYLAND_DISPLAY.sock`);
  that stream is consumed, not mirrored. A second fan-out for clients is not implemented.
* **No NDJSON socket of our own** (plan M8, optional there precisely because it is not
  needed). The plan's reason for it was a second way to send a `Command`; `driftwm-desktop`
  already is that way — the CLI parses argv into the same enum and forwards it over the bus,
  so a socket would add a port, a parser and an authentication question in exchange for
  nothing a caller can ask for today. If a non-Unix caller ever needs it, the command enum is
  the contract and the socket is a transport that can be bolted on without touching a
  handler.

