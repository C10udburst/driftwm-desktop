# The command line

```console
$ driftwm-desktop --help
$ driftwm-desktop completions bash > ~/.local/share/bash-completion/completions/driftwm-desktop
```

Every verb is a subcommand of one binary, and every verb talks to the instance that is already
running. If none is, the verb says so and exits **3** rather than quietly starting a second
desktop — two desktops laying out the same six icons is not a state anyone wants to debug.

| Verb | |
| --- | --- |
| `toggle`, `show`, `hide` | icon visibility |
| `refresh` | re-read the desktop directory now |
| `rearrange` | lay the icons out on the grid again |
| `sort name\|type\|size\|date` | a real order: folders first, then the key, then the name, case-insensitively |
| `reset-grid` | forget every remembered position, then rearrange |
| `restore NAME` | forget where one icon was put |
| `menu [SUBMENU]` | open a menu; `menu apps` opens one submenu as the whole menu |
| `menu --icon NAME` | the menu for one item |
| `menu --at X Y` | open at a canvas point (Y-up; negative numbers are the norm) |
| `select-all`, `deselect` | selection, for the compositor to drive |
| `select-rect X0 Y0 X1 Y1` | select what falls in a box — the two ends of a rubber band, either order |
| `copy [NAMES]`, `cut [NAMES]` | put items on the clipboard |
| `copy --selected`, `cut --selected` | …the ones the desktop has selected |
| `paste` | paste the clipboard into the desktop directory |
| `icon-size [NAME] [PRESET]` | read or set a preset; `all` means every item |
| `launch NAME [--action ACTION]` | activate a launcher, or one of its `Desktop Action`s |
| `open-with NAME` | the chooser for which application should open this file |
| `open-terminal [FOLDER]` | a terminal on the desktop directory, or on a folder inside it |
| `open-files [FOLDER]` | a file manager on the same |
| `move-to NAME X Y` | place one item at a canvas point |
| `status [--json]` | what the running desktop says about itself |
| `doctor [--json]` | assert the environment and name the fixes |
| `config-init [--force]`, `config-check`, `config-path` | the config file (see [docs/config.md](config.md)) |
| `completions SHELL` | bash, zsh, fish, nushell, tcsh |
| `quit` | ask the desktop to save and exit |

## Global flags

| flag | |
| --- | --- |
| `--config PATH` | the config file, instead of `$XDG_CONFIG_HOME/driftwm-desktop/config.toml` |
| `--desktop-dir PATH` | the directory whose contents become icons — and the state namespace that goes with it |
| `--lang LOCALE` | labels in another language for this run |
| `--json` | machine-readable output on stdout |
| `--dry-run` | log the command that would be sent, and send nothing |
| `--log-file PATH` | also log to a file, not only the journal |
| `-V`, `-h` | version, help |

`--dry-run --json` is the way to see a verb's wire form without a running desktop: it prints the
`Command` JSON that `org.driftwm.Desktop.Run` would receive. Those forms are catalogued in
**[docs/ipc.md](ipc.md)**.

## Exit codes

| code | |
| --- | --- |
| 0 | done, or sent (a verb forwards a command; the outcome is in the state, `status` or the log) |
| 1 | a check failed — `doctor`, or `config-check` with problems in the file |
| 3 | no instance is running, so the verb had nowhere to go |

## Keybinding recipes

Typed keys reach the desktop only if the compositor gives one of its windows keyboard focus, and
these are widgets, so driftwm may decline forever. Every keyboard action therefore has a verb,
and a verb can be bound anywhere:

```toml
# ~/.config/driftwm/config.toml
[[keybind]]
keys = "SUPER+a"
exec = "driftwm-desktop select-all"

[[keybind]]
keys = "SUPER+c"
exec = "driftwm-desktop copy --selected"

[[keybind]]
keys = "SUPER+v"
exec = "driftwm-desktop paste"

[[keybind]]
keys = "SUPER+Return"
exec = "driftwm-desktop menu"

[[keybind]]
keys = "SUPER+l"
exec = "driftwm-desktop launch firefox.desktop"

[[keybind]]
keys = "SUPER+Escape"
exec = "driftwm-desktop open-terminal"
```

`open-terminal` and `open-files` are the two rows a compositor keybinding most often wants and
that no keyboard shortcut on an icon can reach, because the desktop is furniture and furniture is
not focused.

`exec` runs on the compositor, which means the command already has `WAYLAND_DISPLAY` and
`DRIFTWM_SOCKET` pointing at the right session.

Binding bare `Ctrl+a` or `Ctrl+c` globally is not recommended: it takes the keystroke from every
terminal on the machine.

## Telling the desktop things from a script

The CLI is the friendly form of a D-Bus interface. To watch what it does instead of polling:

```console
$ gdbus monitor --session --dest org.driftwm.Desktop
/org/driftwm/Desktop: :ItemAdded('notes.txt')
/org/driftwm/Desktop: :PositionsSaved()
```

Signals: `Ready`, `ItemAdded`, `ItemRemoved`, `ItemRenamed`, `PositionsSaved`, `ConfigReloaded`.
Methods are `Run`, `Status`, `Ping`. **[docs/ipc.md](ipc.md)** is the whole contract.
