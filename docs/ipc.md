# `org.driftwm.Desktop` — the desktop's own IPC

Two things talk to a running desktop: the `driftwm-desktop` binary and anything else on the
session bus. Both speak the same contract, so a driftwm keybinding, a shell pipeline and a
GUI client all do exactly what a menu click does.

```
driftwm-desktop paste          ──┐
gdbus call … Run '{"command":"paste"}' ──┤──▶ org.driftwm.Desktop ──▶ UI thread ──▶ the canvas
python/any bus client          ──┘         (zbus thread)          (glib idle)
```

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

```json
{
  "items": 6,
  "hidden": false,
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
| `restore NAME` | `{"command":"restore","args":{"name":"notes.txt"}}` |
| `menu` | `{"command":"menu","args":{"root":"desktop"}}` |
| `menu --icon X` | `{"command":"menu","args":{"root":"icon","name":"notes.txt"}}` |
| `menu --at X Y` | `{"command":"menu","args":{"root":"desktop","screen":[120.0,340.0]}}` |
| `paste` | `{"command":"paste"}` |
| `copy A B` | `{"command":"copy","args":{"names":["a.txt","b.txt"],"cut":false}}` |
| `cut A` | `{"command":"copy","args":{"names":["a.txt"],"cut":true}}` |
| `copy --selected` | `{"command":"copy_selection","args":{"cut":false}}` |
| `cut --selected` | `{"command":"copy_selection","args":{"cut":true}}` |
| `icon-size lg` | `{"command":"icon_size","args":{"size":"lg"}}` |
| `icon-size notes.txt lg` | `{"command":"icon_size","args":{"name":"notes.txt","size":"lg"}}` |
| `icon-size notes.txt` | `{"command":"icon_size","args":{"name":"notes.txt"}}` — ask, don't set |
| `launch X` | `{"command":"launch","args":{"name":"firefox.desktop"}}` |
| `launch X --action new-window` | `{"command":"launch","args":{"name":"firefox.desktop","action":"new-window"}}` |
| `move-to NAME X Y` | `{"command":"move_to","args":{"name":"notes.txt","at":[-210,150]}}` |
| `config check` | `{"command":"config_check"}` |

`menu`'s `screen` is a screen point, not a canvas point: it is where the pointer was, or where
a script wants the menu. `move-to`'s `at` is a canvas point — the visible frame centre, Y-up,
the same space `driftwm msg move` takes.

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

## The keyboard

An icon window claims these keys itself, on the window — they are not compositor
bindings, and nothing is forwarded:

| Key | Does |
| --- | --- |
| click | select this icon alone |
| Ctrl+click | add or remove this icon from the selection |
| Shift+click | select the run of icons from the last clicked one to this one |
| Ctrl+A | select every icon |
| Ctrl+C / Ctrl+X | copy / cut the selection (`text/uri-list` plus the GNOME cut flag) |
| Ctrl+V | paste at… well, onto the desktop directory |
| Delete | to trash, one per selected item |
| F2 | rename the first selected item |
| Escape | clear the selection |

Whether any of this reaches the desktop is the compositor's decision, not ours: these
windows are desktop widgets, and giving a desktop widget keyboard focus is something
driftwm may decline to do forever. The clipboard verbs therefore have a second door —
`driftwm-desktop copy --selected` — which asks the running desktop to copy *its*
selection and can be driven from anywhere, including a driftwm keybinding. Binding
`Ctrl+c` globally is not recommended: it would be taken from every terminal on the
machine. `SUPER+c` is the sane form of the same idea.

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

## Not there yet

* **Signals.** The plan calls for `Ready`, `ItemAdded`, `ItemRemoved`, `ItemRenamed`,
  `PositionsSaved` and `ConfigReloaded`. Nothing emits them: a script that cares polls
  `Status`, or watches the state file, which is written atomically (temp file plus `rename`)
  and so is safe to `inotifywait`.
* **`Status` is a snapshot, not a subscription.** For live compositor state the desktop
  subscribes to driftwm itself (NDJSON on `$XDG_RUNTIME_DIR/driftwm/ipc-$WAYLAND_DISPLAY.sock`);
  that stream is consumed, not mirrored. A second fan-out for clients is not implemented.
* **No NDJSON socket of our own** (plan M8). The CLI-over-D-Bus path covers every command.
* **No `doctor`.** The plan's tenth section asks for a verb that asserts the three app ids
  against `driftwm msg state`, checks the socket, the config, the widget rule and a few
  optional binaries. It is not written. Until it is, `status` answers what the running
  desktop sees, `config-check` what the config parses to, and `config-path --json` which
  directories the desktop will read — which between them cover most of what `doctor` was
  for, minus the assertions about what the compositor actually did with our app ids.
