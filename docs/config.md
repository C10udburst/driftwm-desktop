# Configuration

Three places hold things, and only two of them are yours to edit.

| File | What | Written by |
| --- | --- | --- |
| `~/.config/driftwm-desktop/config.toml` | menus, grid, presets, themes, language | **the desktop, on its first run** — then you |
| `~/.local/state/driftwm-desktop.json` | positions, per-item sizes, hidden items, the dotfile toggle | the desktop |
| `$(xdg-user-dir DESKTOP)` | the icons themselves | you, and anything else that touches files |

`driftwm-desktop config-path` prints all three, and `--json` prints them as an object:

```console
$ driftwm-desktop config-path --json
{"config":"/home/me/.config/driftwm-desktop/config.toml","desktop_dir":"/home/me/Desktop","state":"/home/me/.local/state/driftwm-desktop.json"}
```

## The config is written for you

On the first run, if nothing is at the config path, the desktop writes the built-in defaults
there and reads them back. That is deliberate: the moment you are looking for the file it exists,
and the path the watcher watches, the path `config-check` validates and the path the menus came
from are one thing. (`config-init` does the same write on demand; `--force` replaces a file that
went wrong.)

```console
$ driftwm-desktop config-init          # write the defaults; refuses to overwrite, --force overrides
$ driftwm-desktop config-check         # every problem in the file, non-zero exit if any
$ driftwm-desktop config-path          # where it is looking
```

The file is **watched**: save it and the running desktop reloads its menus, grid, themes and
preset without a restart. A file that no longer parses is reported and the running config is
kept — a typo while editing should not cost you a desktop.

Unknown keys are errors, not silently dropped (`deny_unknown_fields`), so `config-check` names
the key and the row that got it wrong. Rows that are individually wrong are dropped with a
report and the rest of the menu is kept.

## `[desktop]`

| key | default | meaning |
| --- | --- | --- |
| `lang` | `"auto"` | locale for labels: `en`, `pl`, `pl-PL`, anything; `--lang` wins over this |
| `icon_size` | `"md"` | preset for items with no per-item override — `sm`, `md`, `lg`, `xl` |
| `icon_backing` | `0.0`, and `0.3` in the file the first run writes | 0.0–1.0. A plate behind every icon, painted as `alpha(@theme_bg_color, a)` — the same colour the theme gives right-click menu popovers, so the plate reads as menu surface rather than selection — with the hover and selection highlights lifted above it. Absent from a config it is 0.0 — nothing behind an icon, as this desktop did before the option existed; the file the first run writes starts at 0.3, because a label that survives any wallpaper is the friendlier place to begin. Raise or lower it when a wallpaper swallows or frames the labels |
| `show_hidden` | `false` | dotfiles on the desktop, like every other desktop |
| `terminal` | `""` | last resort for "open a terminal here", tried after the portal and `$TERMINAL` |
| `icon_theme` | `""` | name an icon theme for file and launcher icons; empty follows the system |
| `gtk_theme` | `""` | name a widget theme; it is used only if it ships `gtk-4.0/gtk.css` |
| `prefer_dark` | unset | `true` or `false` to force the variant; unset follows GTK settings, KDE's colour scheme, then the desktop portal |
| `drag_threshold_px` | `4` | motion past this hands the window to the compositor's move grab |
| `commit_idle_ms` | `200` | a tracked window quiet this long has finished moving, so its position can be saved |
| `save_debounce_ms` | `300` | at most one state write per quiet stretch |
| `launch_debounce_ms` | `800` | a second launch of the same item inside this is suppressed |

## `[grid]`

| key | default | meaning |
| --- | --- | --- |
| `columns` | `8` | slots across before the layout wraps |
| `spacing` | `[140, 100]` | canvas units between slots. Canvas units are zoom-invariant, so there is no scale factor anywhere near these numbers |
| `origin` | `[-350, 250]` | the first slot's offset from the camera centre, **Y-up** — negative Y is below the centre, which is most of the canvas |

## `[menu]`

| key | default | meaning |
| --- | --- | --- |
| `max_depth` | `4` | how deep a submenu may go before `config-check` complains |
| `show_icons` | `true` | draw icons in menu rows |

`[menu.apps]` configures the dynamic applications submenu — `categories`, `limit` (per category,
not per list, on purpose), `show_icon`, `filter_key`. See **[docs/menus.md](docs/menus.md)**.

## A short example

```toml
[desktop]
lang = "auto"
icon_size = "md"
icon_backing = 0.18          # a faint plate; readable over any wallpaper
show_hidden = false

[grid]
columns = 8
spacing = [140, 100]
origin = [-350, 250]

[[desktop_menu]]
action = "new_folder"

[[desktop_menu]]
label = { en = "Zoom to fit", pl = "Dopasuj zoom" }
exec  = "driftwm msg action zoom-to-fit"   # any command string; %-codes expand first
when  = "desktop"                           # only on the canvas, never on an icon
```

The menus themselves — every key, condition, built-in action id and `%-code` — are in
**[docs/menus.md](docs/menus.md)**.

## The state file

`~/.local/state/driftwm-desktop.json` holds what you chose, not what was measured:

| key | |
| --- | --- |
| `items` | each name's canvas position, `{"x": -210, "y": 150}` |
| `sizes` | per-item size overrides; a name absent means the default |
| `default_size` | the desktop-wide preset, once you have changed it |
| `hidden_items` | items you hid individually |
| `show_hidden` | the dotfile toggle — written only once you have touched it, because until then `[desktop] show_hidden` answers |
| `desktop_dir` | which directory these placements belong to |
| `version` | the schema; a newer number is read with its unknown fields kept |
| `saved_at` | when it was last written |

It is written **atomically** (temp file in the same directory, then `rename`), compactly, and
with any field this build does not know left in place — so a file written by a newer desktop
survives a downgrade instead of being quietly rewritten without those fields.

Positions are saved when a move **settles**, debounced, and never for a placement the desktop
asked for itself: that would record our own grid arithmetic as your choice.

A name that has left the directory keeps its slot. Delete a file and restore it a month later and
it comes back where you had it, which is the one thing here worth remembering longer than it
exists.

## Pointing a run somewhere else

```console
$ driftwm-desktop --desktop-dir ~/Pictures/desk            # another directory, another state
$ driftwm-desktop --config ./experiment.toml
$ driftwm-desktop --lang pl
```

`--desktop-dir` moves the icons *and* the state file's namespace, which is the easiest way to try
the desktop without touching your real one. Command line wins over config, always.

## Languages

English is compiled in; every other language is a JSON file read at runtime from
`$XDG_DATA_HOME/driftwm-desktop/locales`, then `XDG_DATA_DIRS`, then
`$XDG_CONFIG_HOME/driftwm-desktop/locales`, then `$DRIFTWM_DESKTOP_DATADIR/locales`. `en` and
`pl` ship in the box. A missing key falls back to English; an unknown one prints itself rather
than vanishing, and a test walks the source so a label cannot be written without an English entry
beside it.

To add one: copy `assets/locales/en.json` to `xx.json`, translate the values, send a pull
request. No code changes, no rebuild.
