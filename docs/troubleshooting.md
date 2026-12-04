# Troubleshooting

Start with the one command that reads the whole situation for you:

```console
$ driftwm-desktop doctor
```

It checks the desktop directory, the config file, the state file, the compositor socket,
**whether the widget rule actually fired on an icon**, whether an instance answers on the bus,
the portals and binaries that change behaviour, and the language. Failures exit non-zero and
print the rule or setting that would fix them.

## Symptoms

| Symptom | Cause and fix |
| --- | --- |
| driftwm refuses its config: `invalid type: string "movable", expected a boolean` | the compositor predates `widget = "movable"` ([driftwm PR #349](https://github.com/malbiruk/driftwm/pull/349)). Run a driftwm that has it — see [docs/setup.md](setup.md#requirements) |
| Icons appear as ordinary windows, in Alt-Tab, with decorations | the widget rule did not match. `doctor`'s `widget-rule` check prints the exact rule; the usual culprit is `app_id` or a `title` pattern that does not match `driftwm-desktop-icon-*` |
| Icons appear but cannot be dragged | `widget = true` pins furniture; the rule needs `widget = "movable"` |
| A dialog will not close, or its buttons do nothing | that window got turned into furniture too. Narrow the rule by title so it matches icons only ([docs/setup.md](setup.md#narrow-it-by-title-and-why)) |
| A menu opens in the middle of the screen instead of where asked | there is no compositor socket to place its anchor window, so nothing could move it |
| A menu opens and shows nothing | the popup's parent cannot be focused, so its grab was refused and it closed itself instantly. Menus hang from their own 1×1 `driftwm.desktop.menu` window for exactly this reason; a rule that makes that app id unfocusable brings the failure back |
| Paste does nothing | A copy made *here* always pastes — the desktop answers from what it remembers offering. A copy made in another client needs the keyboard, so the desktop briefly maps a 1×1 window and reads from that. The journal names the formats that were visible and whether a read timed out ([docs/usage.md](usage.md#the-clipboard-and-who-is-shown-what)) |
| "the clipboard offered no bytes" | the same thing seen from the other side: the offer was visible, the bytes were not, because they go to the focused client only. Paste from a window the compositor has focused |
| "Open With" lists nothing, though applications are installed | three different causes that look identical: no `.desktop` files where GIO looks, no MIME database, or no `mimeinfo.cache` because nobody ran `update-desktop-database`. `./debug.sh apps` prints which one it is |
| The desktop is empty but the directory is not | `config-path --json` prints the directory actually in use. `user-dirs.dirs` is read with `$HOME/…` and `~/…` both understood; a `--desktop-dir` on the autostart line overrides it |
| `… is already owned by another driftwm-desktop` | an instance is running — that name *is* the single-instance lock. Use its verbs, or `driftwm-desktop quit` |
| Icons land on top of each other | the grid is fine; usually the widget rule fired only partly, so some windows are not being reported back. Check `doctor`, then `status --json` for `items` versus what you see |
| Positions do not survive a restart | positions are saved when a move *settles*, which needs snapshots. `status --json` shows `dropped_snapshots` and whether `compositor` is a socket at all; a desktop with no compositor cannot see where it ended up |
| Nothing appears at all, and the log says `gtk::init: Failed to initialize GTK` | no usable Wayland display: `WAYLAND_DISPLAY` unset, or pointing at a compositor that has died |
| Icons are grey placeholders with their labels | the icon theme resolves nothing. Install a theme or set `[desktop] icon_theme`. This is a missing file, not a resolution bug — and in a sandbox with no themes installed it is the expected look |
| `… could not be created (Read-only file system)` about the config | the defaults stay in memory and the desktop runs; nothing will override them. Point `--config` somewhere writable |
| A row in the menu is missing | its `when` condition does not hold. A row that cannot apply is deliberately absent rather than greyed out — and a submenu whose rows all vanished is dropped entirely ([docs/menus.md](menus.md)) |
| `cannot run konsole`, or one line and nothing happens | a configured terminal that is not installed used to end the search. Now the next candidate is tried, and when nothing at all is installed the message names every name that was looked for. Fix: `[desktop] terminal = "foot"` — anything on `$PATH`, with flags if you like — or install `xdg-terminal-exec` and let the session decide |
| "Open in Files" opens nothing | the same story with file managers: no default registered for `inode/directory`, and none of the names we know installed. The message lists them. `driftwm-desktop open-files` reaches the same code from a keybinding |
| An icon disappeared and nothing brought it back | "Close widget" closes the window and keeps the file; any layout pass redraws it — `sort`, `rearrange`, `refresh`, or `show` after a hide ([docs/usage.md](usage.md#closing-a-widget)) |
| `config-check` lists a problem you do not see | the file is validated row by row: bad rows are dropped with a report and the rest of the menu loads. The running desktop does the same and logs it |

## Logs

Logs go to the journal, or to `--log-file`. `RUST_LOG` sets the detail per crate:

```console
$ RUST_LOG=driftwm_desktop=debug driftwm-desktop
$ journalctl --user -u driftwm-desktop -f
```

At `debug` you get every menu row invoked and dialog answer, each placement request and what the
snapshots settled to, every clipboard format and read, and every command received over D-Bus. A
`warn` is something the desktop worked around; an `error` is something it could not do and said so
instead of pretending.

## Developing, with screenshots

If you are hunting a layout or window-rule problem rather than a configuration one, run the stack
nested — weston, then driftwm, then this desktop — and take screenshots of what the compositor
actually painted: **[docs/debugging.md](debugging.md)**. It also lists what a headless sandbox
cannot show you (a real pointer grab, another client's clipboard, an unflipped full-canvas
capture), which is worth knowing before a phantom gets debugged.
