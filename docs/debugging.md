# Debugging against a nested compositor

`./debug.sh` runs the desktop inside a real compositor with no monitor attached:

```
weston (headless)   ←   driftwm (nested winit backend)   ←   driftwm-desktop
   wayland-0 / headless-0        wayland-N                       one client
```

Screenshots come from weston, so they show what driftwm actually painted: the canvas, the icons,
the widget-rule effects, a menu's real shape. Nothing here is a mock — if a rule does not fire or
a popup does not follow its parent, this is where you find out.

Two Wayland displays exist and mixing them up is the one real trap:

| variable | points at | used by |
| --- | --- | --- |
| `$WESTON_DISPLAY` | weston itself (`headless-0`) | `weston-screenshooter` |
| `$WAYLAND_DISPLAY` | driftwm (`wayland-N`, chosen at boot) | the desktop, its windows, the widget rule, `driftwm msg` |

`up` reads both from the logs and writes them to `debug/run/env`. Nothing is guessed.

## Verbs

```console
$ ./debug.sh up              # weston + driftwm, private session bus, writes debug/run/env
$ ./debug.sh app             # the desktop, against the fixture directory debug/desktop
$ ./debug.sh shot NAME       # the whole canvas  -> debug/shots/NAME.png
$ ./debug.sh shotw ID        # one window's own surface -> debug/shots/window-ID.png
$ ./debug.sh state           # `driftwm msg state --json`
$ ./debug.sh msg ARGS …      # any `driftwm msg` verb against this instance
$ ./debug.sh menu            # ask the running instance to open the canvas menu
$ ./debug.sh dialogs         # drive dialog buttons; assert each answers and closes
$ ./debug.sh apps            # what GIO sees, per MIME type
$ ./debug.sh smoke           # up + app + settle + state + shot + down (KEEP=1 leaves it up)
$ ./debug.sh shell           # interactive shell with the stack's environment
$ ./debug.sh down            # tear down          ./debug.sh clean  remove the sandbox
```

`source debug/run/env` puts the same environment in a shell that did not start the stack. Every
path is under `debug/`: a private `XDG_RUNTIME_DIR`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`,
`XDG_STATE_HOME`, so a debug run cannot touch the real desktop or its layout.

Knobs, all environment:

| variable | default | why you would change it |
| --- | --- | --- |
| `RENDERER` | `pixman` | `gl` where mesa allows it; see the dmabuf note below |
| `DRIFTWM` | a store path | point at your own build, e.g. `DRIFTWM=~/driftwm/target/release/driftwm` |
| `DESKTOP_BIN` | `cargo run` | run the binary you already built instead of rebuilding |
| `WIDTH`, `HEIGHT` | 1024×768 | a canvas tall enough to overflow a menu |
| `SHARE_BUS` | unset | reuse the caller's session bus — see "one instance" |
| `KEEP` | unset | `smoke` leaves the stack running |

The desktop's own state lives at `debug/run/state/driftwm-desktop.json`. That file is the answer
to "did the position actually get saved", and it is small enough to read: `items` maps name to
`{"x":…,"y":…}`, plus `default_size`, `sizes`, `hidden_items`, `saved_at`.

## Before believing anything: one instance

Every confusing result in this project's history came down to this. The desktop owns
`org.driftwm.Desktop` on the session bus, and CLI verbs talk to whoever owns it. A second
instance started against the same bus makes every command ambiguous, and a process that survived
an earlier experiment will happily answer while a newer binary sits idle.

```console
$ pkill -9 -x driftwm-desktop; rm -f debug/run/desktop.pid debug/logs/desktop.log
$ source debug/run/env
$ RUST_LOG=driftwm_desktop=debug DESKTOP_BIN=$PWD/target/debug/driftwm-desktop \
    nohup ./debug.sh app > debug/logs/app.log 2>&1 &
```

Then check who is running before interpreting a log line:

```console
$ pgrep -a driftwm-desktop
$ ./target/debug/driftwm-desktop status        # which instance answered
```

`up` starts a **private session bus** so `org.driftwm.Desktop` cannot already be taken by the
login session. `SHARE_BUS=1` deliberately reuses the caller's bus, which is how you test against
real portals — and how you accidentally talk to your real desktop.

## Reading logs

```console
$ tail -f debug/logs/desktop.log      # the desktop
$ tail -f debug/logs/driftwm.log      # the compositor
$ tail -f debug/logs/weston.log       # the nested host
```

`RUST_LOG=driftwm_desktop=debug` turns on the placement, menu, clipboard and command traces. The
level that matters is per-crate: `RUST_LOG=driftwm_desktop=debug,warn` keeps dependencies quiet.

`driftwm-desktop doctor` is the fastest way to know whether the environment is what the desktop
thinks it is: the directory, the config, the state file, the compositor, whether the widget rule
fired on `driftwm-desktop-icon-*`, whether an instance answers on the bus, portals, binaries, and
the language. Failures exit non-zero; warnings are advice.

### What is normal to see in a sandbox

| line | from | verdict |
| --- | --- | --- |
| `icon theme Adwaita resolves nothing; icons will be placeholders` | the desktop | the machine has no icon theme installed. Not a resolution bug — the fallback drawing is the intended behaviour, and the fix is to install a theme or set `[desktop] icon_theme` |
| `WARNING: debug protocol has been enabled` | weston | weston was started with `--debug` so `shot` works. Expected |
| `[EGL] 0x300d (BAD_SURFACE) eglQuerySurface` | driftwm/smithay | the compositor's GL renderer queried a surface that had just gone away. Ordinary window teardown does it: hiding and showing the six fixture icons produces one per cycle, and so does asking for a window screenshot. Not caused by anything the desktop does differently from itself |
| `dmabuf import failed to mmap: Operation not permitted` | weston | the **pixman** renderer cannot import the nested GL compositor's buffers. Start with `RENDERER=gl` |

## Things the sandbox cannot do, and what to do instead

**A real pointer grab cannot be synthesised.** An autohide popover holds a Wayland pointer grab,
and nothing in a headless stack can press a button somewhere. Menu *dismissal* is therefore
verified by reading the code and by the `dialog_probe`, and by pointing a real desktop at the
same config; menu **placement, contents, stacking and row behaviour** are all verifiable here.

**`gtk::Button::activate()` does not fire click handlers in a headless session.** The dialog probe
emits the `clicked` signal — the one GTK's own click gesture emits — instead. When you write a
probe that pushes a button, emit `clicked`; when you write production code, never rely on
`activate()` reaching a `connect_clicked` handler.

**The headless screenshots come out vertically flipped.** The pixels are the right pixels and
geometry measured on them is correct, but do not trust "it looks upside-down" as a bug report, and
do not compare two screenshots' vertical positions without flipping one. A per-window capture
(`./debug.sh shotw`) is not flipped, so when orientation matters, capture the window.

**Another application's clipboard cannot be held here.** `wl-copy --foreground`, the obvious way
to own a selection while the desktop reads it, dies within seconds against this nested stack with
`wl_display_dispatch: Broken pipe` — the compositor on the way to weston does not keep a data
source alive. So a paste of *someone else's* copy is not testable in the sandbox, and neither is
the failure mode that matters: a client that is not focused and therefore never shown the bytes.
What is testable, and tested, is the desktop's own copy (answered from memory), the refusal to
read one's own selection (which would park the loop), and the borrowed 1×1 window a foreign read
maps in order to hold the keyboard while asking.

**Icon themes may be missing**, which is why icons in these screenshots are grey placeholders.
Icon *resolution* is tested in unit tests against names, not against this machine.

## Probes

Each is a small `examples/*.rs` program that answers one question the test suite cannot, because
the answer depends on a live compositor, a live application database, or GTK's real behaviour.

| program | the question it answers | how |
| --- | --- | --- |
| `menu_dump` | is anything nested, is anything repeated, would any menu draw nothing | builds the canvas/folder/file menus from a config and prints the trees; exits non-zero on a dead or doubled menu |
| `dialog_probe` | does each dialog answer with the right value, and does its window actually go away | `./debug.sh dialogs` — drives Open With rows, Cancel, Rename accept, Create Shortcut accept |
| `apps_probe` | why is the application list empty | prints `XDG_DATA_HOME`, `XDG_DATA_DIRS`, the MIME database, `all()`, `all_for_type()`, the default handler |
| `clip_probe` | what does the clipboard advertise, and what comes back when asked | offers a URI list, reads it back, prints the mime types and the answer |
| `popup_probe` | does a `GtkPopover` follow a window the compositor moves | the spike that decided menus should be popups |
| `menu_click_probe` | does a row a person clicks actually tell the desktop — including a row on a submenu page, and a radio row | builds the shipped menu, renders the real surface, emits `clicked` on every button and prints which ones did nothing |

```console
$ cargo run --example menu_dump
$ cargo run --example menu_dump -- ~/.config/driftwm-desktop/config.toml
$ ./debug.sh dialogs
$ ./debug.sh apps
$ cargo run --example clip_probe -- /some/file
```

`apps_probe` found a real one: a valid hand-written `.desktop` entry can be visible to
`AppInfo::all()` and absent from `all_for_type()`, because the latter is driven by
`mimeinfo.cache`, which only exists if someone ran `update-desktop-database`. "Open With"
therefore lists the default handler, then the MIME claimants, then everything else known, rather
than trusting one cache.

## Checking a specific behaviour

| you want to know | do this |
| --- | --- |
| did a menu open where asked | `./target/debug/driftwm-desktop menu --at -300 200` then `./debug.sh shot x`; check the anchor's frame in `./debug.sh state` |
| is a menu above the icons | open one over an icon (`menu --icon NAME`) and shoot |
| did the layout survive | move a window with `driftwm msg move`, quit the desktop, start it again, compare `debug/run/state/driftwm-desktop.json` |
| is the widget rule firing | `./debug.sh state` and count `"is_widget": true`; or `driftwm-desktop doctor` |
| what is selected | `driftwm-desktop select-rect X0 Y0 X1 Y1` then `status --json` |
| did sorting work | `driftwm-desktop sort name` (or `type`, `size`, `date`) and read the icon order out of `./debug.sh state` |
| clipboard | `copy notes.txt` then `paste`, and look for `paste asked` / `pasting what this desktop itself copied` in the log |
| one window's pixels | `./debug.sh shotw <id>` — the id is in `./debug.sh state` |

## When the stack itself is the problem

```console
$ ./debug.sh down && rm -rf debug/run && RENDERER=gl ./debug.sh up
```

`down` kills the processes it started; `rm -rf debug/run` also clears the private runtime dir,
which is where stale `wayland-N.lock` files and a wedged session bus live. A nested stack whose
compositor has died does not report it cleanly: GTK answers `Failed to initialize GTK` with no
reason, which is the signal to tear the whole thing down rather than debug the app.

`debug/run/env` is rewritten by every `up`. If a shell still has an old `WAYLAND_DISPLAY` in it,
it is talking to a display that no longer exists — re-source the file.
