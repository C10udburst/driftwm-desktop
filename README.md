# driftwm-desktop

Desktop icons for the **[DriftWM](https://github.com/malbiruk/driftwm)** infinite-canvas
Wayland compositor — written in Rust against GTK 4 and the compositor's own IPC.

Each icon is a real, frameless, transparent Wayland surface that driftwm treats as desktop
furniture: it pans and zooms with the canvas, sits below ordinary windows, stays out of
Alt-Tab, and is moved by the compositor rather than by us. That division is the whole design.
A client cannot position a Wayland surface; it can ask the compositor to, and then believe
what the compositor reports back. So the desktop keeps no idea of its own about where things
are — it asks for a place, watches snapshots settle, and remembers the position the
compositor ended up at, which is the position a user dragged to.

![driftwm-desktop preview](demo.png)

---

## What it does

**Icons**
- Every file in the XDG desktop directory (`~/Desktop`, `~/Pulpit`, whatever
  `xdg-user-dir DESKTOP` says — `$HOME/…` and `~` spellings in `user-dirs.dirs` are both
  understood).
- Camera-anchored grid with slot reservation, so icons land in cells instead of on top of
  each other, and a first-free-slot search that never displaces something already placed.
- Per-icon size presets (`sm`–`xl`), remembered per item, plus a desktop default.
- Themed icons from `.desktop` entries and the freedesktop MIME database, with sensible
  fallbacks for types a theme does not name.
- Live watching of the directory: files appear, vanish and change while the desktop runs.

**Moving them**
- A drag hands the window to driftwm (`xdg_toplevel` move) and then *lets go*: the compositor
  owns the gesture, the zoom mapping, the snapping and the settle animation. We read the
  result out of the next snapshots instead of guessing a pixel-to-canvas ratio.
- Positions save on settle, debounced, atomically (temp file plus `rename`), and a save never
  happens for a placement we asked for ourselves.

**Selecting and the clipboard**
- Click, Ctrl+click to toggle, Shift+click for a run in scan order, with hover and selection
  drawn on the icon itself.
- Copy and cut offer `text/uri-list` plus the GNOME `x-special/gnome-copied-files` flag, so
  nautilus-style file managers see cut versus copy.
- Paste handles files, text, images and URLs; a single `http(s)` URL becomes a `.desktop`
  link file rather than a mystery.
- Drag *out* to other applications: hold Ctrl or Shift while dragging an icon.
- "Open With" lists every installed application — the ones that declare this MIME type lead,
  the rest are grouped by category — because an editor that never wrote `MimeType=` still
  opens a PDF when you hand it one. A desktop portal handles the ask when one is running.
- A launcher's own `[Desktop Action …]` entries appear on its menu.

**Menus**
- Both menus are TOML: labels, icons, order, enable conditions, translations. Nothing about
  them is compiled in — the compiled-in default *is* that file.
- Menus are **popup surfaces**, not windows: a menu is a `GtkPopover`, which is a real
  `xdg_popup`, so driftwm draws no frame around it, the window list never hears about it, and a
  click anywhere else closes it. A popup needs a parent surface and a canvas belongs to the
  compositor, so each menu hangs from a 1×1 window of the desktop's own that the compositor
  moves to the requested canvas point before the popup is raised. It is titled
  `driftwm-desktop-menu-*`, so a window rule can hold it out of the way, and it is destroyed
  when the menu closes.
- Submenus nest as deep as the config goes (`Apps > Office > …`). A submenu is a *page* of the
  one menu surface rather than a second popup: a popup inside a popup is a second grab on a
  canvas the compositor owns, and the depth of a page costs nothing but a Back row.
  client can place a popup at.
- Anything driftwm-related in a menu is a command string with `%`-codes (`%path%`,
  `%canvas_x%`, `%desktop%`, `%zoom%`, …), so a new compositor capability needs no release
  from us.
- Rows that create things ask: New Folder and New Text File prompt for a name, and New
  Launcher is a form — name, command, icon.

**Reach**
- `driftwm-desktop <verb>` from a shell, a script or a compositor keybinding: the CLI, D-Bus
  (`org.driftwm.Desktop`) and the running instance all speak one `Command` enum. Name
  ownership on the bus *is* the single-instance lock.
- Signals for the things the desktop does unasked: `Ready`, `ItemAdded`, `ItemRemoved`,
  `ItemRenamed`, `PositionsSaved`, `ConfigReloaded`.
- `driftwm-desktop doctor` asserts what the desktop depends on and names the fix: directory,
  config, state, compositor socket, whether the widget rule actually fired, whether an
  instance is up, portal and terminal availability, language.

---

## Install

### Nix (flake)

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    driftwm-desktop.url = "github:malbiruk/driftwm-desktop";
    driftwm-desktop.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { self, nixpkgs, driftwm-desktop, ... }: {
    nixosConfigurations.my-host = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        driftwm-desktop.nixosModules.default
        { services.driftwm-desktop.enable = true; }
      ];
    };
  };
}
```

Home Manager, or any other system package list:

```nix
{ pkgs, driftwm-desktop, ... }:
{ home.packages = [ driftwm-desktop.packages.${pkgs.system}.default ]; }
```

There is also `driftwm-desktop.overlays.default`, which puts `pkgs.driftwm-desktop` in scope.

### Try it without installing

```console
$ nix run github:malbiruk/driftwm-desktop      # or `nix run .` from a clone
```

### From source

Rust 1.85+, GTK 4.14+, and the usual `pkg-config`/`glib` tooling:

```console
$ nix-shell -p pkg-config gtk4 librsvg rustc cargo gcc --run 'cargo run'
```

---

## Configure driftwm

Icons are canvas furniture only because driftwm agrees they are. Add the rule:

```toml
# ~/.config/driftwm/config.toml
[[window_rules]]
app_id     = "driftwm.desktop"
widget     = "movable"
decoration = "none"
```

`widget = "movable"` is what lets a click on an icon drag it. `widget = true` pins it and the
icons cannot be moved by hand.

Windows are named so a rule can be narrower than "everything this program opens". Icons carry
a `driftwm-desktop-icon-*` title, the 1×1 window a menu's popup hangs from carries
`driftwm-desktop-menu-*`, and dialogs their own human titles ("Rename", "New Folder").
Narrowing is worth doing: a rule that matches the desktop's windows broadly also catches its
dialogs, and a dialog made into furniture has no keyboard focus and no close button. It should
not make the menu anchor unfocusable either — a popup whose parent cannot be focused is refused
its grab and closes itself without drawing a row.

```toml
[[window_rules]]
app_id     = "driftwm.desktop"
title      = "driftwm-desktop-icon-*"
widget     = "movable"
decoration = "none"
```

Autostart it:

```toml
autostart = ["driftwm-desktop"]
```

`driftwm-desktop doctor` tells you which of these the running session actually did.

---

## Configure the desktop

| File | What |
| --- | --- |
| `~/.config/driftwm-desktop/config.toml` | menus, grid, presets, themes |
| `~/.local/state/driftwm-desktop.json` | positions, per-item sizes, hidden items, the dotfile toggle |
| `$(xdg-user-dir DESKTOP)` | the icons themselves |

Neither file is required. With no config the compiled-in defaults are used — and those
defaults *are* the shipped TOML, so `config-init` writes exactly what a desktop with no file
does today. The state file is written atomically, compactly, and with any field this build
does not know left in place, so a newer desktop's file survives a downgrade. A name that has
left the directory keeps its slot: delete a file and restore it a month later and it comes
back where you had it, which is the one thing here worth remembering longer than it exists.

```console
$ driftwm-desktop config-init            # refuses to touch an existing file; --force overrides
$ driftwm-desktop config-check           # every problem in the file, non-zero exit if any
$ driftwm-desktop config-path            # where it is looking
```

The file is watched: save it and the running desktop reloads its menus, grid and preset.
Every key, condition, built-in action id and `%-code` is in **[docs/menus.md](docs/menus.md)**.

A short tour of the settings:

```toml
[desktop]
lang = "auto"                # or "en", "pl", any locale code
icon_size = "md"             # sm | md | lg | xl
show_hidden = false          # dotfiles on the desktop
icon_backing = 0.0           # 0.0–1.0: a plate behind every icon, in the text's own colour
terminal = ""                # last resort for "open a terminal here", after the portal
icon_theme = ""              # follow the system unless named
gtk_theme = ""               # must ship gtk-4.0/gtk.css to be used at all
save_debounce_ms = 300       # at most one state write per quiet stretch
drag_threshold_px = 4        # motion past this starts the compositor move grab

[grid]
columns = 8
spacing = [140, 100]         # canvas units, zoom-invariant
origin = [-350, 250]         # first slot relative to the camera centre, Y-up

[[desktop_menu]]
action = "new_folder"

[[desktop_menu]]
label = { en = "Zoom to fit", pl = "Dopasuj zoom" }
exec  = "driftwm msg action zoom-to-fit"   # any command string; %-codes expand first
when  = "desktop"                           # always | file | dir | desktop | clip | selected | never
```

`when` is the only condition a row answers to, and what it does is *not draw the row*. There is
no greyed-out state: "Paste" over an empty clipboard used to sit there insensitive, which is a
line every person reads on the way to the rows they can use, on every open, forever. Write
`when = "clip"` and it is simply not there until there is something to paste.
```

`--desktop-dir` points a run (and its state) at another directory, which is the easiest way to
try the desktop without touching your real one.

---

## The command line

```console
$ driftwm-desktop --help
```

| Verb | |
| --- | --- |
| `toggle`, `show`, `hide` | icon visibility |
| `refresh` | re-read the desktop directory now |
| `rearrange`, `sort name\|type\|size\|date`, `reset-grid`, `restore NAME` | layout, and forgetting one placement |
| `menu [SUBMENU]`, `menu --icon NAME`, `menu --at X Y` | open a menu; `menu apps` opens one submenu as the whole menu |
| `open-with NAME` | the chooser for which application should open this file |
| `select-all`, `deselect`, `select-rect X0 Y0 X1 Y1` | selection, for the compositor to drive |
| `copy [NAMES]`, `cut [NAMES]`, `copy --selected`, `paste` | clipboard |
| `icon-size [NAME] [PRESET]` | read or set a preset; `all` means every item |
| `launch NAME [--action ACTION]` | activate a launcher |
| `move-to NAME X Y` | place one item at a canvas point |
| `status [--json]` | what the running desktop says about itself |
| `doctor [--json]` | assert the environment and name the fixes |
| `config-init`, `config-check`, `config-path` | the config file |
| `completions SHELL` | bash, zsh, fish, nushell, tcsh |
| `quit` | ask the desktop to exit |

Global flags: `--config PATH`, `--desktop-dir PATH`, `--lang LOCALE`, `--json`, `--dry-run`,
`--log-file PATH`, `-V`.

Every verb runs against the instance that owns `org.driftwm.Desktop`; if none does, the verb
says so and exits 3, rather than quietly starting a second desktop. Full protocol, `%-code`
list and D-Bus signals: **[docs/ipc.md](docs/ipc.md)**.

---

## Keyboard and mouse

Typed keys reach the desktop only if the compositor gives one of its windows keyboard focus,
and these are desktop widgets, so driftwm may decline forever. Every keyboard action therefore
has a verb, and a verb can be bound anywhere:

```toml
[[keybind]]
keys = "SUPER+a"
exec = "driftwm-desktop select-all"

[[keybind]]
keys = "SUPER+c"
exec = "driftwm-desktop copy --selected"
```

Binding `Ctrl+a` or `Ctrl+c` globally is not recommended: it takes the keystroke from every
terminal on the machine.

A rubber band is the same division of labour. A press on empty canvas is a press on the
compositor — no client under it is told anything — so driftwm draws the band and ends the
gesture with one call: `driftwm-desktop select-rect X0 Y0 X1 Y1`, canvas coordinates, either
corner order (negative numbers are normal), and an icon is inside when its centre is.

When a widget *does* have focus, the desktop answers these itself: click, Ctrl+click,
Shift+click, Ctrl+A, Ctrl+C/X/V, Delete, F2, Escape.

---

## Translations

English is compiled in; every other language is a JSON file, loaded at runtime from
`$XDG_DATA_HOME/driftwm-desktop/locales`, `XDG_DATA_DIRS`, `$XDG_CONFIG_HOME/driftwm-desktop/locales`,
or `$DRIFTWM_DESKTOP_DATADIR/locales`. `en` and `pl` ship in the box. A missing key falls back
to English, and an unknown one prints itself rather than vanishing — and a test walks the
source reading the first argument of every `tr( … )` call, so a label cannot be written without
an English entry beside it.

To add a language: copy `assets/locales/en.json` to `xx.json`, translate the values, and send
a pull request. No code changes, no rebuild.

---

## Troubleshooting

Start with the one command that reads all of this for you:

```console
$ driftwm-desktop doctor
```

| Symptom | |
| --- | --- |
| `… already owned by another driftwm-desktop` | an instance is running; use its verbs, or `driftwm-desktop quit` |
| Icons appear as ordinary windows, in Alt-Tab | the widget rule did not match — `doctor`'s `widget-rule` check prints the exact rule to add |
| A dialog will not close, or its buttons do nothing | that window is furniture: the rule matches dialogs too. Narrow it by title (see above) |
| A menu opens in the middle of the screen instead of at the pointer | there is no compositor socket, so nothing could place it |
| A menu opens and shows nothing | its popup was anchored to a window the compositor will not focus, so the grab was refused and the menu closed itself instantly. Menus hang from their own 1×1 anchor for exactly this reason; a rule that makes `driftwm.desktop.menu` unfocusable brings it back |
| Paste does nothing | A copy made *here* always pastes: the desktop remembers what it offered and hands it back while GTK says it still owns the selection. A copy made in another client is the hard case — Wayland shows a clipboard's bytes only to the client holding the keyboard, and icons are furniture the compositor will not focus — so the desktop briefly maps a 1×1 window, takes the seat, and reads from that. The journal names the formats that were visible and whether a read timed out |
| The desktop is empty but the directory is not | `config-path --json` prints the directory actually in use; `user-dirs.dirs` is read with `$HOME/…` and `~/…` both understood |

Logs go to the journal (or `--log-file`). `RUST_LOG=driftwm_desktop=debug` turns on the
detail, including every menu row clicked and every dialog answer.

---

## Development

```console
$ nix-shell -p pkg-config gtk4 librsvg rustc cargo gcc   --run 'cargo test --all-targets'
$ nix-shell -p rustc cargo clippy pkg-config gtk4 librsvg gcc --run 'cargo clippy --all-targets -- -D warnings'
$ nix-shell -p rustfmt --run 'rustfmt --edition 2021 $(find src tests examples -name "*.rs")'
```

`rustfmt` rather than `cargo fmt`: the format tool ships as its own package here, and
`cargo fmt` fails with `no such command` in a shell that has a perfectly good compiler.

Unit tests hold the parts that need nothing: the grid's slot arithmetic, the position store's
round-trip and legacy eviction, the config validator, the paste planner, refusal
classification, the menu builder and its expressions, the shell-quoting of `%-code`
expansion. Integration tests run the real client and subscriber against a **scripted
compositor** — a fake that speaks the NDJSON protocol over a real Unix socket, and can refuse
in each of the ways driftwm refuses, lag, and push a thousand frames while you watch the
latest-wins coalescing. Fixtures record wire shapes, so a protocol change breaks a test rather
than a session.

`./debug.sh` runs the whole stack nested — weston, then driftwm with the config in
`debug/driftwm.toml`, then the desktop against a scratch desktop directory — which is the only
way to see what the compositor really did with a placement.

```sh
./debug.sh up        # weston + driftwm; RENDERER=gl for a GL-backed headless output
./debug.sh app       # the desktop against debug/desktop, private session bus by default
./debug.sh msg …     # straight to the compositor's IPC
./debug.sh shot NAME # the whole canvas, to debug/shots/NAME.png
./debug.sh shotw ID  # one window's own surface, at its real size and orientation
./debug.sh dialogs   # press every dialog's buttons; assert each answers and closes
./debug.sh apps      # what gio sees: applications, MIME database, one file's type
./debug.sh down
```

`dialogs` exists because GTK4 activates a button through its internal click gesture, which wants
real pointer state nothing headless can synthesize; the probe emits `clicked` itself, which is
the same signal the gesture emits, and everything past that point is the program's own code.
`apps` exists because "no application can open this" has three causes — no `.desktop` files, no
MIME database, no `mimeinfo.cache` — and they look identical from the screen.

---

## Related

- [DriftWM](https://github.com/malbiruk/driftwm) — the compositor
- [DriftWM IPC](https://github.com/malbiruk/driftwm/blob/master/docs/ipc.md) — the protocol this speaks
- [docs/ipc.md](docs/ipc.md) — this desktop's own bus interface and CLI contract
- [docs/menus.md](docs/menus.md) — the menu file: every key, condition, built-in id and `%-code`
- [docs/debugging.md](docs/debugging.md) — the nested stack, the probes, and what a sandbox cannot show you
- [docs/gui-framework.md](docs/gui-framework.md) — the GTK 4 spike, with the measurements
- [PLAN.md](PLAN.md) — the rewrite plan this implements, decisions included

## License

GPL-3.0-only. See [LICENSE](LICENSE).
