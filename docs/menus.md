# Menus

Every menu the desktop shows — the canvas menu, the icon menu, and everything reachable from
either — is data in the config file. Nothing about the rows is hard-coded in the UI: the surface
receives a rendered tree and draws it.

The file is written for you on the first run, and it *replaces* the defaults rather than adding to
them: a config with three `[[desktop_menu]]` rows gives a three-row menu, which is why starting
from the file the desktop wrote is easier than typing one from memory.

This page is the reference for the menu rows. Settings around the file itself — where it lives,
what else is in it, what is watched — are in **[docs/config.md](config.md)**; `PLAN.md` §9 has
the reasoning.

```console
$ driftwm-desktop config-check   # every problem in the file, non-zero exit if any
$ cargo run --example menu_dump  # print the built trees, and complain about what is wrong
```

The file the first run writes is exactly what `menu_dump` prints with no argument, which is the
quickest way to read the shipped menus before editing them.

---

## One table per row

Rows are TOML tables in one of three arrays — `[[desktop_menu]]`, `[[icon_menu]]`, or
`[[menus.<name>]]` — and they are shown in the order written. Unknown keys are an error, not a
shrubbery: `config-check` names the key and the row.

| key | meaning |
| --- | --- |
| `action` | a built-in verb, from the table below |
| `label` | `"New Folder"` or `{ en = "New Folder", pl = "Nowy folder" }`; a built-in's label is already translated |
| `icon` | themed icon name; a built-in has a sensible one |
| `when` | do not draw the row unless this condition holds |
| `exec` | a command string to run; `%-codes` expand first |
| `argv` | the same command as an array, when arguments contain spaces |
| `cwd` | working directory for `exec` / `argv` |
| `timeout_sec` | kill the child after this many seconds |
| `menu` | either a submenu's own rows (`menu = "views"` with `[[menus.views]]`) or a dynamic source, from the second table below |
| `separator` | `true` draws a line; a row with nothing else in it |

A row with neither `action`, `exec`, `argv` nor `menu` is rejected by the validator, because a
row that does nothing is a bug someone has to find by clicking.

### Conditions

`when` takes one of seven words. It is not an expression language, and that is deliberate: every
combination anyone has asked for so far is a row scoped one way or another, which two rows do
more clearly.

There is no second key for greying a row out, and there used to be one. A row that cannot be used
should not be in the way: "Paste" sitting insensitive over an empty clipboard is a line every
person reads on the way to the rows they can use, on every open, forever. `when` decides whether
a row exists, and that is the whole decision.

| condition | on the canvas menu | on an icon menu |
| --- | --- | --- |
| `always` | shown | shown |
| `file` | never | the item is a file |
| `dir` | never | the item is a folder |
| `desktop` | shown (there is no target) | never |
| `clip` | the clipboard offers something pasteable | same |
| `selected` | an item is selected | same |
| `never` | hidden — the way to keep a row in the file, switched off | same |

The classic mistake is a row that is right for a folder and wrong for a file. "Reveal in Files"
and "Open a terminal here" both belong to one item, and "open the folder this is in" means
something different depending on what the item is, so the shipped menus scope them:

```toml
[[icon_menu]]
action = "open_in_files"
when   = "dir"          # a folder: open the folder itself

[[icon_menu]]
action = "reveal"
when   = "file"         # a file: open its parent with it selected

[[icon_menu]]
action = "open_terminal_here"
when   = "dir"          # a terminal belongs to a directory, not to a text file
```

## Built-in actions

Ids are stable: they are the only part of the menu system a config depends on that is not
user-editable, so renaming one is a deliberate act and there is a test that they are unique and
parse back to themselves.

| area | ids |
| --- | --- |
| create | `new_folder`, `new_file`, `new_launcher`, `paste` |
| desktop | `refresh`, `rearrange_icons`, `sort_by_name`, `sort_by_type`, `sort_by_size`, `sort_by_date`, `reset_grid`, `restore_positions`, `toggle_icons`, `show_all`, `toggle_hidden`, `reload_config` |
| icon size | `icon_size_sm`, `icon_size_md`, `icon_size_lg`, `icon_size_xl` for the target; `icon_size_all_sm` … `icon_size_all_xl` for every item |
| open | `launch`, `open`, `open_with`, `open_in_files`, `reveal`, `open_terminal_here` |
| edit | `copy`, `cut`, `rename`, `trash`, `delete_permanently`, `properties` |
| window | `reload_window`, `close_widget`, `minimize`, `focus` |
| app | `about`, `quit` |

Worth knowing what three of these actually do, because the obvious reading is wrong:

- `toggle_icons` hides or shows every icon, and the canvas keeps its layout; `show_all` only
  shows.
- `toggle_hidden` flips *dotfile* visibility, not icon visibility. It is the row that answers
  "where did my `.bashrc` go".
- `sort_by_*` rearrange on a real ordering (folders first, then the sort key, then the name,
  case-insensitively) — see `src/model/sort.rs`, which is pure and unit-tested precisely because
  an order that depends on hash iteration looks like it works.

## Dynamic submenus

`menu = "<name>"` with no `[[menus.<name>]]` table names a submenu the desktop builds each time
it opens, from the state of the machine:

| name | rows |
| --- | --- |
| `apps` | installed `.desktop` entries, grouped one submenu per freedesktop category |
| `open_with` | applications that can take this file's MIME type, plus everything else known |
| `open_in` | file managers that could take this folder |
| `icon_size` | the four presets, checked against the current one |
| `bookmarks` | the user's GTK bookmarks and the desktop directory |
| `desktop_subdirs` | folders inside the desktop directory |

### Rows that show state

Two kinds of row carry a tick, and they are different things:

* **A radio row** is one of a group, of which exactly one is marked: the four size presets. Which
  one is marked depends on what the menu is about — the icon under the pointer, if there is one,
  and its own override before the desktop default. A group asks one question, so a level that
  contains both the per-item rows and the `icon_size_all_*` rows marks the item's answer only;
  the wider question goes unmarked rather than standing beside it as a second size for one thing.
* **A check row** is a switch, marked or not on its own: `toggle_hidden` is ticked while dotfiles
  are on the desktop.

Rows are marked by their action, not by a key in the config — `action = "icon_size_lg"` is a radio
row because the action *is* a size. Anything else you write is a plain row, and `when` remains the
only condition that decides whether a row exists at all.

`apps` answers to `[menu.apps]`:

```toml
[menu.apps]
categories = []      # empty means every category
limit = 25           # rows per submenu, not per applications list
show_icon = true
filter_key = true    # type-ahead, where the surface supports one
```

`limit` is per category on purpose. A cap on the whole list silently deletes every category
after whichever sorts first, which is a bug that looks like a short menu rather than a bug.

An application belongs to exactly one submenu — the first main category it claims, taken in the
freedesktop order rather than the order in its own `Categories=`, so an update to one entry does
not move an application between menus. Anything claiming no main category lands in `Other`.

## Nesting

`[menu] max_depth` (default 4) is how deep a config may go before `config-check` complains.

A submenu is **a page of the same popup**, not a nested popup: the surface is one
`GtkPopover` — a real `xdg_popup` — and each submenu is another page in a `gtk4::Stack` inside
it, with a Back row pointing at its parent page. Pages cost nothing, follow the parent when the
compositor moves it, and add no second pointer grab on a canvas the compositor owns.

Because the tree is built before it is drawn, a submenu whose rows all vanished under `when`
filtering is **dropped** rather than left as a row that opens an empty page. `menu_dump` prints
`(empty here; the surface drops this row)` at the depth where that happens.

## Launchers

A `.desktop` file's `[Desktop Action …]` sections become rows inserted next to the row that
launches it — once each. A launcher with `New Window` and `New Private Window` shows those two
rows and nothing else, and `driftwm-desktop launch NAME --action ACTION` reaches the same
actions from a keybinding.

## Command rows and `%-codes`

`exec` and `argv` run after placeholder expansion. These are every code this program knows:

| code | value |
| --- | --- |
| `%path` | absolute path of the target |
| `%file` | file name of the target |
| `%name` | display name (`Name=` of a launcher, else the file name) |
| `%dir` | directory containing the target |
| `%desktop` | the desktop directory |
| `%canvas_x`, `%canvas_y` | canvas point under the cursor, Y-up |
| `%screen_x`, `%screen_y` | screen point of the cursor |
| `%output` | output the cursor is on |
| `%zoom` | canvas zoom at invocation |
| `%uri` | the clipboard's first URI, when it holds a URI list |

`%%` is a literal percent. A code that exists but has no value here (`%uri` with an empty
clipboard) expands to nothing; a code that has never been heard of is passed through untouched
with one warning, because it is probably an argument of the user's own.

```toml
[[desktop_menu]]
label = { en = "Zoom to fit", pl = "Dopasuj zoom" }
exec  = "driftwm msg action zoom-to-fit"
when  = "desktop"
```

## Labels and languages

`label = { en = "…", pl = "…" }` resolves the running language, then its base tag (`pl` from
`pl-PL`), then English, then anything available. Built-in rows come with translations compiled
in for English and Polish, and runtime JSON files under `assets/locales/` may add more; a
missing translation falls back to English rather than showing a raw key.

## Checking what you wrote

```console
$ driftwm-desktop config-check
$ cargo run --example menu_dump -- ~/.config/driftwm-desktop/config.toml
```

`config-check` reports parse errors, unknown keys, unknown action and dynamic names, rows too
deep, and rows that do nothing. `menu_dump` goes further and answers the two questions a
screenshot answers badly: *is anything actually nested*, and *does any label appear twice*. It
builds the menu three times — empty canvas, a folder, a file — because the same file answers
differently in each, and exits non-zero when a menu would draw nothing at all.
