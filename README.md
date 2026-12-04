# driftwm-desktop

Desktop icons for **[DriftWM](https://github.com/malbiruk/driftwm)**, the infinite-canvas
Wayland compositor. Rust, GTK 4, the compositor's own IPC. No compositor patching, no
layer-shell hack, no compositor release needed to add a feature.

![driftwm-desktop preview](demo.png)

Every icon is a real Wayland surface that driftwm treats as desktop furniture: it pans and
zooms with the canvas, sits under your windows, stays out of Alt-Tab, and is moved by the
compositor rather than by us.

## What you get

- **Icons for your desktop directory** — themed, sized per item, live-watched, laid out on a
  camera-anchored grid so two icons never land on top of each other.
- **Drags that actually work at any zoom.** A drag hands the window to driftwm and lets go; the
  position saved is the one the compositor ended up at, which is the one you dragged to.
- **Menus that are text files.** Both menus — right-click the canvas, right-click an icon — are
  TOML: labels, icons, order, submenus, translations, and arbitrary commands with `%path%`,
  `%canvas_x%`, `%zoom%`. A new driftwm capability becomes a menu row, not a release.
- **Popups, not windows.** A menu is an `xdg_popup`, so driftwm draws no frame around it, the
  window list never hears about it, and clicking anywhere closes it.
- **A clipboard other applications understand** — `text/uri-list` plus the GNOME
  cut/copy flag, so a file manager shows the right thing, and paste handles files, text, images
  and URLs (a URL becomes a `.desktop` link rather than a mystery).
- **Reach.** `driftwm-desktop <verb>` from a shell or a keybinding, and `org.driftwm.Desktop` on
  D-Bus with signals for the things the desktop does unasked. The name on the bus *is* the
  single-instance lock.
- **`driftwm-desktop doctor`**, which asserts what the desktop depends on and prints the fix.

## Install

```console
$ nix run github:malbiruk/driftwm-desktop        # try it, install nothing
```

As a systemd service on NixOS, a Home Manager package, or an overlay — and building from a
clone with `cargo` — see **[docs/setup.md](docs/setup.md)**.

## Tell driftwm these are icons

Icons are furniture only because driftwm agrees they are. One rule:

```toml
# ~/.config/driftwm/config.toml
[[window_rules]]
app_id     = "driftwm.desktop"
title      = "driftwm-desktop-icon-*"
widget     = "movable"
decoration = "none"

autostart = ["driftwm-desktop"]
```

`widget = "movable"` is what lets a click on an icon drag it, and the `title` keeps the rule off
the desktop's dialogs — a dialog turned into furniture has no keyboard focus and no close
button. **[docs/setup.md](docs/setup.md)** explains each line, and `driftwm-desktop doctor`
tells you which of them your session actually did.

## First run

Point it at a directory and it draws. The first run writes its config to
`~/.config/driftwm-desktop/config.toml` — the menus you just right-clicked, in text — so there
is something there to edit, and the running desktop reloads it the moment you save.

```console
$ driftwm-desktop                    # run it
$ driftwm-desktop config-path        # where the config, state and icons live
$ driftwm-desktop doctor             # what your session is and isn't doing
```

## From a shell

Anything you can do with a mouse has a verb, because a compositor keybinding can only call a
program:

```console
$ driftwm-desktop select-all
$ driftwm-desktop copy --selected
$ driftwm-desktop sort size
$ driftwm-desktop open-terminal
$ driftwm-desktop menu apps --at -300 200
$ driftwm-desktop status --json
```

The whole list, the flags and the exit codes: **[docs/cli.md](docs/cli.md)**.

## Reading

|                                                        |                                                                        |
| ------------------------------------------------------ | ---------------------------------------------------------------------- |
| **[docs/setup.md](docs/setup.md)**                     | installing it, and the driftwm rules in full                           |
| **[docs/config.md](docs/config.md)**                   | every setting, the state file, what is watched                         |
| **[docs/menus.md](docs/menus.md)**                     | the menu file: keys, conditions, every built-in action, `%-codes`      |
| **[docs/usage.md](docs/usage.md)**                     | mouse, keyboard, selection, and what Wayland lets a clipboard do       |
| **[docs/cli.md](docs/cli.md)**                         | verbs, flags, keybinding recipes                                       |
| **[docs/ipc.md](docs/ipc.md)**                         | the D-Bus interface and the driftwm protocol it speaks                 |
| **[docs/troubleshooting.md](docs/troubleshooting.md)** | symptoms, causes, what `doctor` checks                                 |
| **[docs/debugging.md](docs/debugging.md)**             | developing against a nested compositor, and what a sandbox cannot show |

## How it works, briefly

A client cannot position a Wayland surface; it can ask, and then believe what comes back. So
this desktop keeps no private idea of where things are: it asks driftwm for a cell, watches the
snapshots settle, and remembers the position the compositor reported. Nothing is polled and the
UI thread never waits — the compositor pushes state, files change in, and the desktop reacts.

Written against driftwm 0.21+ with `widget = "movable"` support
([driftwm PR #349](https://github.com/malbiruk/driftwm/pull/349)); the window-rule errors you
get without it are in the troubleshooting page.

## Contributing

```console
$ nix-shell -p pkg-config gtk4 librsvg rustc cargo gcc --run 'cargo test --all-targets'
```

207 unit tests hold the parts that need no display; integration tests run the real client and
subscriber against a scripted compositor that refuses, lags and floods frames on demand;
`./debug.sh` runs the whole stack nested under weston, which is where screenshots and window
rules are settled. **[docs/debugging.md](docs/debugging.md)** covers all three.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
