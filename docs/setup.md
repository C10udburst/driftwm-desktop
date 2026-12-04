# Setting it up

Install, and the parts of driftwm's configuration this desktop depends on.

## Requirements

- driftwm **0.21+** with `widget = "movable"` support
  ([driftwm PR #349](https://github.com/malbiruk/driftwm/pull/349)). The released 0.21.1 binary
  does not have it: it fails `--check-config` with `invalid type: string "movable", expected a
  boolean`, and without it icons can be pinned to the canvas but not dragged by hand.
- GTK **4.14+**, `pkg-config`, `glib`, `librsvg`, a Rust toolchain **1.85+**.
- Optional, each changing behaviour only where it exists: the desktop portal (the "Open With"
  ask and "open in files"), an entry in `user-dirs.dirs` for the desktop directory, a
  `terminal` setting or `$TERMINAL` for the terminal rows.

## Try it without installing

```console
$ nix run github:malbiruk/driftwm-desktop      # or `nix run .` from a clone
```

## NixOS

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

## Home Manager, or any package list

```nix
{ pkgs, driftwm-desktop, ... }:
{ home.packages = [ driftwm-desktop.packages.${pkgs.system}.default ]; }
```

There is also `driftwm-desktop.overlays.default`, which puts `pkgs.driftwm-desktop` in scope.

## From source

```console
$ nix-shell -p pkg-config gtk4 librsvg rustc cargo gcc --run 'cargo run'
```

or `cargo build --release` with the same dependencies on any distribution.

---

## The window rule

Icons are canvas furniture only because driftwm says they are:

```toml
# ~/.config/driftwm/config.toml
[[window_rules]]
app_id     = "driftwm.desktop"
widget     = "movable"
decoration = "none"
```

| field | what it does |
| --- | --- |
| `widget` | the window is compositor furniture: no frame, no Alt-Tab entry, below ordinary windows, moved with the canvas |
| `widget = "movable"` | furniture a pointer can pick up. Plain `widget = true` pins it, and the icons cannot be dragged by hand |
| `decoration = "none"` | no shadow, no rounded crop around a transparent icon |

### Narrow it by title, and why

Windows carry names so a rule can be more specific than "everything this program opens":

| window | app id | title |
| --- | --- | --- |
| an icon | `driftwm.desktop` | `driftwm-desktop-icon-<name>` |
| the 1×1 window a menu's popup hangs from | `driftwm.desktop.menu` | `driftwm-desktop-menu-<n>` |
| a dialog | `driftwm.desktop.dialog` | its own words — "Rename", "New Folder", "Open With…" |

Match the desktop broadly and the rule catches its dialogs too, and a dialog made into furniture
arrives with no keyboard focus and no close button — a window that cannot be dismissed. So scope
the furniture rule to the icon title:

```toml
[[window_rules]]
app_id     = "driftwm.desktop"
title      = "driftwm-desktop-icon-*"
widget     = "movable"
decoration = "none"
```

The menu anchor needs the opposite care: a popup whose parent cannot be focused is refused its
grab and closes itself without drawing a row, so do not make `driftwm.desktop.menu` unfocusable.
If you want it out of the way visually, move it rather than demote it.

### Autostart

```toml
autostart = ["driftwm-desktop"]
```

### Checking what the session actually did

```console
$ driftwm-desktop doctor
```

It asserts the directory, the config, the state file, the compositor socket, **whether the
widget rule fired on an icon**, whether an instance answers on the bus, the portals and
binaries that change behaviour, and the language. Failures exit non-zero and print the rule or
the setting that would fix them.
