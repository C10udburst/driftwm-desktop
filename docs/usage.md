# Using it

What the mouse does, what the keyboard does, and what Wayland actually allows a clipboard to do.

## Mouse

| gesture | |
| --- | --- |
| click an icon | select it, clearing the rest |
| Ctrl+click | toggle one icon's selection |
| Shift+click | select the run between the last click and this one, in scan order |
| drag an icon | hand the window to driftwm's move grab — the compositor owns the gesture, the zoom mapping and the settle |
| drag with Ctrl or Shift held | drag *out*: offer the file to whatever is under the pointer |
| click empty canvas | nothing is selected; the press belongs to the compositor, not to a client |
| right-click | the menu — on an icon, the icon's; on the canvas, the desktop's |
| hover | the icon lights up; a long label is ellipsised with the whole text in a tooltip |

Selection and hover are drawn on the icon itself (a plate at a slightly stronger alpha), so they
survive a theme that ships no "selected" icon.

## State you can see in a menu

Two rows report a setting rather than only offering one, and both mark themselves:

* **Icon Size** ticks the size the menu is *about*. Opened on an icon, that is the icon's own
  preset — its override if it has one, the desktop default if it does not. Opened on the canvas,
  it is the desktop default. When the two differ, the icon's answer wins the tick: a menu that
  marked the desktop's preset inside an icon's own menu would tell you the click you just made
  did nothing.
* **Show Hidden Files** is ticked while dotfiles are on the desktop, so the row says which of the
  two states you are in before you click it.

A row that cannot apply is not drawn at all — there is no greyed-out state to interpret
([docs/menus.md](menus.md)).

## Closing a widget

"Close widget" on an icon's menu closes that window. The file is untouched: it is still on the
desktop, still in the store, and still holding its cell.

Any of these draws it again — they are the same pass that lays the icons out, and laying the
desktop out means laying all of it out:

```console
$ driftwm-desktop sort name      # or rearrange, or any other order
$ driftwm-desktop refresh
$ driftwm-desktop show           # after a hide
```

A closed icon is the only way to lose one temporarily, and it survives a restart (positions are
kept per name, not per window).

## A terminal, a file manager

`open-terminal` and `open-files` — on the canvas, or on a folder inside the desktop — look for
something to run in this order: `[desktop] terminal`, `$TERMINAL`, `xdg-terminal-exec`, the
terminal scheme handler, then every terminal and file manager we can name, skipping what is not
installed. Nothing found is a legible failure: the log and the dialog list what was looked for,
which is a different sentence from the first `No such file or directory` and its three candidates.

## Keyboard

These work **when one of the desktop's windows has focus**. Since driftwm may never focus a
widget, every one of them also has a verb you can bind — see
**[docs/cli.md](cli.md#keybinding-recipes)**.

| key | |
| --- | --- |
| click / Ctrl+click / Shift+click | as above |
| `Ctrl+A` | select all |
| `Ctrl+C`, `Ctrl+X` | copy, cut |
| `Ctrl+V` | paste |
| `Delete` | move to trash |
| `F2` | rename |
| `Escape` | clear the selection; close a dialog or a menu |

## Rubber bands

A press on empty canvas is a press on the **compositor**: no client under it is told anything, so
the desktop cannot draw a rubber band and does not try. driftwm draws it and ends the gesture with
one call:

```console
$ driftwm-desktop select-rect X0 Y0 X1 Y1
```

Canvas coordinates, either corner order (negative numbers are normal — Y grows upward, so most of
the canvas is negative), and an icon is inside when its centre is.

## The clipboard, and who is shown what

Wayland gives a clipboard's *offer* to every client and its *bytes* to the focused one only. Most
of what follows is consequences of that sentence.

**Copying out.** A copy or cut offers `text/uri-list` **and** the GNOME
`x-special/gnome-copied-files` flag in one union, so a file manager reads cut versus copy
correctly instead of guessing.

**Pasting what this desktop copied** is answered from memory. The desktop remembers what it
offered and hands the paths straight back while GTK says this client still owns the selection.
That is not laziness: an icon is furniture the compositor will not focus, so asking the compositor
for a copy we ourselves made waits for a delivery that is never coming. Reading our own selection
would be worse than pointless — the client that owns it is the one that has to write the pipe, on
the thread that asked — so `read` refuses, and a **cut is spendable once**: after the move lands,
the remembered offer is gone and a second Paste says so rather than repeating anything.

**Pasting somebody else's copy** needs the keyboard, so the desktop takes it: a 1×1 window is
mapped, the read waits for the compositor to say this window is active, and the window is
destroyed when the answer arrives. A compositor that declines to focus us gets one attempt and
then a readable warning, not a Paste that waits forever.

**Paste accepts** files (one or many), plain text, images (named by MIME, with a suggested name
offered) and URLs. A single `http(s)` URL becomes a `.desktop` link file rather than a mystery
file with no extension.

**Names never collide.** Pasting something that is already there writes `Report (2).pdf`, then
`(3)`, and a refusal is reported by name rather than swallowed.

## Open With

"Open With" lists the default handler, then every application that declares this MIME type, then
every other application it knows, in that order — because an editor that never wrote a
`MimeType=` still opens a PDF when you hand it one, and a chooser that trusts
`mimeinfo.cache` alone will show you an empty list on a machine where the applications are
perfectly well installed. Type to filter, Enter to choose, Cancel is silence.

When a desktop portal is running, the ask goes to the portal instead, so you get the session's own
chooser.

## Launchers

A `.desktop` launcher shows its real name and icon, launches through `Exec=`, and offers its
`[Desktop Action …]` entries as rows on its own menu — once each. `--action` reaches the same
actions from a keybinding:

```console
$ driftwm-desktop launch firefox.desktop --action new-private-window
```

## Trash and delete

`Delete` and the menu's "Move to Trash" use the freedesktop trash (so a file manager's "Restore"
works). "Delete Permanently" asks first, naming the file, and refuses to pretend it used the
trash.
