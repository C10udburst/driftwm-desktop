# driftwm-desktop → Rust rewrite plan

Target stack: **Rust + cxx-Qt (Qt 6 Widgets in C++) + zbus**. Movement is handed to the compositor:
`widget = "movable"` (driftwm PR #349) + the icon window forcing itself into the compositor's drag
state with `QWindow::startSystemMove()`. Both context menus (desktop and per-icon) are **data**: they
come from a config file, and anything driftwm-related in them is an arbitrary command, not a
hard-coded mapping.

## 0. Verified reference points

| Source | What was checked |
| --- | --- |
| `docs/window-rules.md:19-23, 314, 318-349` (driftwm) | `widget = "movable"` beats `true`; `msg move` is the sanctioned way for external desktop-icon clients to scatter icons; **booleans are sticky-on** — a later `widget = false` does nothing; widget moves never enter the session store |
| driftwm `src/handlers/xdg_shell.rs:452`, `:549`, `:646`, `:691` | `move_request`/`resize_request` refuse only *immovable* widgets; `check_grab` needs a live button grab on our surface; popups are tracked for dismissal |
| driftwm `src/config/types.rs:754-800`, `:885`, `:963`, `:1083` | rule matching (glob/`/regex/`, `title`), `WidgetKind::{Fixed,Movable}`, `widget_is_immovable()` |
| driftwm `src/ipc/mod.rs:769-841`, `:860-893`, `src/state/mod.rs:1479` | `cmd_move` moves any canvas widget (refuses pinned/fullscreen/not-on-screen-yet); `cmd_resize` refuses immovable widgets **and** anything under an interactive grab or still settling |
| driftwm `src/ipc/{protocol,client}.rs` | NDJSON over `$XDG_RUNTIME_DIR/driftwm/ipc-<WAYLAND_DISPLAY>.sock`, `DRIFTWM_SOCKET` override, `Request`/`Reply`/`Event` shapes, `WindowInfo.{id,pid,is_widget,position,size}`, `Cursor` reply carries screen **and** canvas point, `msg camera|zoom|action|bookmark` grammar |
| driftwm `docs/config.md:771-816, 932-967` | `[keybindings]` actions (`zoom-reset`, `home-toggle`, `go-to-bookmark`, `exec`, `exec-terminal`, `spawn`); mouse-binding actions are a *separate*, smaller vocabulary |
| qt/qtwayland `6.9` `qwaylandwindow.cpp:163-178`, `:1794-1800` | app_id comes **verbatim** from `QGuiApplication::desktopFileName()` at surface creation (no `.desktop` stripping anymore); `startSystemMove()` → `xdg_toplevel::move` with the last input device/serial |
| KDAB/cxx-qt `0.10.0` README, `examples/` | Qt 5.15 + all Qt 6; QWidgets marked "limited" (no `QMenu`/`QDrag`/`QInputDialog` in Rust); `CxxQtBuilder` in `build.rs`; Qt discovered through qmake; `examples/demo_threading` |
| zbus changelog `6.0.0` (2026-10-16), `zbus/src/` tree | **blocking API and blocking proxies removed**; any runtime accepted via `Builder::runtime`; `zruntime` 0.2.4 is the single-threaded option |
| nixpkgs on this machine | `qt6.qtbase` 6.11.3, rustc/cargo 1.95.0, crane 0.21.6, **no `cxx-qt` package** (`nix eval nixpkgs#cxx-qt` → not found) |

Unverified items are tagged `SPIKE`; a milestone settles each one before anything builds on it.

---

## 1. Scope

**In**: cxx-Qt (C++ widget shell, Rust logic) • zbus for portals/`FileManager1` **and** a new
`org.driftwm.Desktop` service • native driftwm IPC client (no subprocesses in the app) •
compositor-driven dragging with position saved on drag end • config-driven menus (desktop + per-icon)
with custom commands, nested submenus, icon-size and refresh actions • clipboard **paste onto the
desktop** for files *and* for text/image, the latter through a KDE-style name dialog, reachable from
menus **and** IPC • icon windows / dialogs / menu window under three fixed app ids • a headless
`./debug.sh` compositor harness (§14.1) • Nix flake rewrite, README, docs, CI.

**Out** (§17): wallpaper layer, launcher editor GUI, drag-onto-trash widget, multi-directory profiles,
preferences window, GSettings theme autodetection, NDJSON parity socket.

**Explicitly dropped from the earlier draft of this plan** (decided): no state-schema converter, no
configurable app ids, no `[mouse.on-window]` drag recipe — dragging is initiated by our own windows
and by nothing else — and no requirement that the Python tree stay runnable during the port;
`driftwm_desktop/` is deleted in the first commit (git history is the reference, this file is the map).

---

## 2. What the redesign deletes

Everything that existed because widgets used to be nailed to the canvas.

| Removed | Python today | Replacement |
| --- | --- | --- |
| Manual drag tracking, delta accumulation, anti-acceleration fixes | `widget.py:mousePressEvent/mouseMoveEvent/mouseReleaseEvent` (~100 LoC) | one `start_system_move()` call |
| Zoom/scale compensation ("1 surface px == 1 canvas unit") | `widget.py:206-235`, commits `2335816`, `6a2ab22`, `77168b1` | compositor maps pointer→canvas |
| Per-motion `Popen("driftwm msg move …")` | `driftwm.py:move_window_async` | nothing — compositor owns the drag |
| Neighbour/cluster snapping logic and its tests | (never ours) | compositor-side, untouched |
| `ClosedHandCursor` override and press/release bookkeeping | `widget.py:216, 256-272` | nothing |
| "daemon disabled until restore" boot guard | `daemon.py:enabled`, `manager.py:_finalize_restore` | per-item `settled` state (§8) |
| `driftwm` binary as an app runtime dependency | `driftwm.py:shutil.which` | raw socket client (`driftwm msg` stays available for *user-configured* menu commands) |
| Cross-process `--reset` via state-file watching | `manager.py:_on_file_changed` | D-Bus method call (§10) |
| `QFile::moveToTrash`/`gio trash`/`kioclient` ladder | `actions.py:move_to_trash` | `trash` crate (FDO trash spec) |
| `configparser` + `shlex` .desktop parsing | `parser.py:120-190` | `freedesktop-desktop-entry` |
| `dbus-python` portal call | `actions.py:open_with` | zbus proxy |
| v1 state file tolerance, `.desktop`-doubled app id hack | `state.py`, `config.py` | schema v2 only; Qt 6 sets app_id verbatim |
| `desktop_launchers.py` + `driftwm-desktop` python wrappers | root | cargo binary |

Net: ~700 LoC of gesture/IPC plumbing collapses to ~150 LoC of position syncing.

---

## 3. Architecture

```
                    ┌───────────────────────── driftwm (compositor) ─────────────────────────┐
                    │ widget = "movable": icons are canvas furniture that can be moved.      │
                    │ drag / gesture / nudge / msg move → canvas position (Y-up, frame centre)│
                    └───────▲──────────────────────────────────────────────▲─────────────────┘
        startSystemMove()   │                       NDJSON: State / Subscribe / Cursor / Move
        (xdg_toplevel.move) │                                                │
┌───────────────────────────┴──────────┐          ┌───────────────────────────┴──────────────┐
│ C++ shell (cpp/) — mechanism only    │          │ driftwm client (Rust thread)             │
│ IconWindow, MenuWindow, dialogs,     │◄─cxx-qt─►│ • one-shot requests (own connection)     │
│ QDrag, QClipboard, QMimeDatabase,    │  bridge  │ • long-lived subscriber                  │
│ QIcon::fromTheme, QFontMetrics       │          │ • never writes geometry under a live drag │
└───────────────────────▲──────────────┘          └───────────┬──────────────────────────────┘
                        │ Qt main thread                      │ StateInfo snapshots
      ┌─────────────────┴──────────────────────────────────────▼─────────────────┐
      │ Rust core: app · item store · position store · grid · sizes · menus      │
      │ menu/spec.rs (TOML) · menu/builtin.rs (action registry) · dynamic menus │
      │ fs/actions · fs/watcher · i18n · config · driftwm-actions-via-exec       │
      └────────▲──────────────────────────────────────────────▲──────────────────┘
               │ commands/events (mpsc + QSocketNotifier)      │
   ┌───────────┴───────────────┐         ┌────────────────────┴────────────────────┐
   │ zbus thread (zruntime)    │         │ org.driftwm.Desktop — our own IPC       │
   │ portal OpenURI(ask=true), │         │ name ownership = single instance        │
   │ FileManager1.Show*        │         │ ⇄ CLI subcommands / driftwm `exec` bind │
   └───────────────────────────┘         └─────────────────────────────────────────┘
```

### 3.1 Repository layout

```
Cargo.toml  Cargo.lock  build.rs                 # cxx-qt-build drives codegen + C++ compile
assets/menu.default.toml                         # compiled-in default menus (§9.5, §9.6)
assets/locales/{en,pl}.json                      # UI strings, JSON catalogues kept
src/
  main.rs cli.rs app.rs error.rs
  config/
    mod.rs                                       # TOML: [desktop], [grid], [menu] settings
    menu_spec.rs                                 # Menu/Item deserialisation + validation + cycles
    default.rs                                   # include_str!("../../assets/menu.default.toml")
  driftwm/
    protocol.rs                                  # vendored wire types (SPDX header + rev comment)
    client.rs subscriber.rs                      # NDJSON client, subscribe loop, classified retry
  model/
    item.rs store.rs                             # DesktopItem, scan/diff, name → window
    position.rs grid.rs                          # PositionStore (schema v2), camera grid maths
    size.rs                                      # icon size presets + per-item overrides
    entry.rs mime.rs                             # .desktop parsing, MIME→icon-name candidate chains
  menu/
    mod.rs                                       # MenuEntry tree builder (spec + context → entries)
    builtin.rs                                   # action registry (fixed ids → handler)
    dynamic.rs                                   # submenus: applications, open_with, icon_size…
    exec.rs                                      # placeholder expansion, sh -c / argv spawn
  fs/actions.rs watcher.rs                       # launch/trash/delete/rename/copy/paste, inotify
  ipc/
    service.rs command.rs                        # org.driftwm.Desktop, shared Command enum
  ui/
    bridge.rs icon_window.rs menus.rs dialogs.rs i18n.rs
cpp/
  iconwindow.{h,cpp} menuwindow.{h,cpp}          # QWidget shells, hover paint, QMenu/submenu
  dialogs.{h,cpp} drag.{h,cpp} qtutil.{h,cpp}    # dialogs, QDrag+QMimeData, theme/MIME/clipboard
tests/
  fixtures/*.json fake_compositor.rs             # §14.2 scripted driftwm IPC server
  live_compositor.rs                             # #[ignore]d, needs a real driftwm session
config.example.toml                              # documented example, same shape as the default
debug.sh                                         # §14.1: weston(headless) ← driftwm ← app harness
debug/driftwm.toml                               # the exact rules we document, used by the harness
package.nix flake.nix docs/{configuration.md,window-rules.md,ipc.md,development.md}
```

---

## 4. cxx-Qt decisions

Qt **6.11.3**, rustc **1.95.0**, cxx-qt **0.10.0** from crates.io (absent from nixpkgs).

### 4.1 D1 — C++ widget shell, Rust brain

cxx-qt wraps QtCore/QtGui/QtQuick/QML and marks QWidgets "limited": no `QMenu`, `QDrag`,
`QInputDialog`, or graphics effects in Rust — exactly what this app is made of. So:

* **C++ (`cpp/`)**: the only QtWidgets code. Mechanism, zero policy: layout, hover paint, menu
  rendering, dialogs, `QDrag`, clipboard, theme/MIME/metric lookups.
* **Rust (`src/`)**: every decision — what exists, where it sits, what a click means, what a menu
  contains.

```rust
// src/ui/bridge.rs — SKETCH; exact cxx-qt 0.10 macro shape confirmed in M0 against the book.
// One cxx-qt QObject controller in Rust (signals + invokables) + a plain cxx interface over the
// opaque C++ widget shell. Signals flow Rust→C++, intents flow C++→Rust. No shared mutable state.
#[cxx_qt::cxxbridge(name = "IconController")]
mod ffi {
    struct ItemView {
        id: i64, name: String, label: String, title: String,
        icon_candidates: Vec<String>,   // fallback chain, best first
        pixmap_png: Vec<u8>,            // pre-resolved icon; empty → C++ theme lookup
        width: i32, height: i32, hovered: bool,
    }
    struct MenuEntry {                  // flat, depth-tagged; nested menus included (§9.1)
        path: Vec<i32>, label: String, icon: String, enabled: bool,
        checked: bool, is_separator: bool, has_submenu: bool, token: i64,
    }
    struct ClipKind {                   // clipboard snapshot; exactly one payload is non-empty
        kind: String,                   // "uri" | "text" | "image" | "none"
        mime: String, uris: Vec<String>, text: String, bytes: Vec<u8>,
    }
    extern "Rust" {
        type Controller;
        fn clicked(self: &mut Controller, id: i64);
        fn double_clicked(self: &mut Controller, id: i64);
        fn context_menu(self: &mut Controller, id: i64, sx: i32, sy: i32);
        fn drag_begin(self: &mut Controller, id: i64);      // before startSystemMove()
        fn menu_invoked(self: &mut Controller, token: i64);
        fn position_dirty(self: &mut Controller, id: i64);  // drag end / external move
    }
    extern "C++" {
        type IconWindow;                                    // C++ QWidget subclass
        fn show(self: Pin<&mut IconWindow>);
        fn close(self: Pin<&mut IconWindow>);
        fn apply(self: Pin<&mut IconWindow>, v: &ItemView);
        fn set_app_id(id: &str);                            // QGuiApplication::setDesktopFileName
        fn start_system_move(w: Pin<&mut IconWindow>) -> bool;
        fn start_file_drag(w: Pin<&mut IconWindow>, uri: &str);
        fn popup_menu(anchor: Pin<&mut IconWindow>, entries: &[MenuEntry], x: i32, y: i32);
        fn popup_menu_free(entries: &[MenuEntry], x: i32, y: i32) -> bool;   // fallback shell, §9.7
        fn ask_text(title: &str, prompt: &str, current: &str) -> String;
        fn confirm(title: &str, body: &str, danger: bool) -> bool;
        fn choose_app(title: &str, apps: &[AppEntry]) -> String;
        fn mime_for(path: &str) -> MimeInfo;
        fn icon_png(candidates: &[String], px: i32) -> Vec<u8>;
        fn clipboard_set(uris: &[String], cut: bool);   // text/uri-list + gnome-copied-files
        fn clipboard_probe() -> ClipKind;               // kind/mime/payload, drives §6.1
        fn ask_save_name(title: &str, suggested: &str) -> String;   // text/image paste dialog
        fn text_metrics(label: &str, px: i32) -> [i32; 2];
    }
}
```

`IconWindow` is one `QWidget` per icon: `Qt::FramelessWindowHint | Qt::Window`,
`WA_TranslucentBackground`, ARGB format, `QVBoxLayout` of icon `QLabel` + label `QLabel` (both
`WA_TransparentForMouseEvents`), `QGraphicsDropShadowEffect` on the text, fixed size (min == max) so
compositor resize margins can't fatten an icon, hover highlight from `QPalette::Highlight`.

### 4.2 D2 — `CxxQtBuilder` in `build.rs`, CMake as fallback

```rust
// build.rs
fn main() {
    cxx_qt_build::CxxQtBuilder::new()
        .qt_module("Gui").qt_module("Widgets")
        .file("src/ui/bridge.rs")
        .cpp_paths(["cpp"])
        .build();
}
```

Cargo-first keeps `buildRustPackage`/crane, `cargo test`, `clippy`, and `rust-analyzer` ordinary. Qt
discovery goes through qmake, whose nixpkgs wrapper has historically fed cxx-qt paths it mis-parsed
([KDAB/cxx-qt#590](https://github.com/KDAB/cxx-qt/issues/590),
[#530](https://github.com/KDAB/cxx-qt/issues/530)) → pin `QMAKE` and `CMAKE_PREFIX_PATH` (§15).
Fallback if the sandbox fights us: CMake-first with the Rust lib through Corrosion; §3.1 survives
either way, only `build.rs`/`package.nix` change.

### 4.3 Threads

* **Qt main thread** — owns every widget; nothing else touches one.
* **`driftwm` thread** — subscriber connection + one-shot requests; pushes snapshots, never blocks UI.
* **`zbus` thread** — `zruntime` (0.2.4, single-threaded) because zbus 6 removed its blocking API;
  portals and the exported service live here. Escape hatch: pin `zbus = 5` for `zbus::blocking`.
* **`watcher` thread** — `notify` inotify.
* Back into the UI loop: mpsc drained by a `QSocketNotifier` on an `eventfd` (fallback 16 ms
  `QTimer`), running boxed closures on the main thread — same shape as cxx-qt's `demo_threading`.
* Menu `exec` commands: `spawn`ed detached (`sh -c`), never awaited; failure logged with the command.

---

## 5. Movement: compositor-owned, client-initiated

### 5.1 The only driftwm configuration we need

```toml
# ~/.config/driftwm/config.toml
[[window_rules]]
app_id     = "driftwm.desktop"     # icons only — dialogs/menu use different ids (§7)
widget     = "movable"
decoration = "none"

autostart = ["driftwm-desktop"]

# Optional: surface the desktop menu on canvas right-click / a shortcut (§9, §10)
[mouse.on-canvas]
right = "exec driftwm-desktop menu"
[keybindings]
"mod+d" = "exec driftwm-desktop menu"
```

Dragging is **never** wired through driftwm mouse bindings: `[mouse.on-window] "left" =
"move-window"` would make dragging a global compositor behaviour, applying to every window and
depending on user config. Our icon windows ask for the move grab themselves (§5.2), which is the only
behaviour we want and needs no binding at all. `driftwm-desktop doctor` prints the snippet above and
flags deviations (stale `widget = true`, rule matched by glob so broadly it catches dialogs, missing
autostart).

### 5.2 D3 — the whole drag protocol in four steps

1. `mousePressEvent` — remember press position, that's all.
2. `mouseMoveEvent` past `drag_threshold_px` (default 4) → `start_system_move()`. Qt 6.9 sends
   `xdg_toplevel::move` with the last input serial; driftwm's `move_request` bails **only** for
   immovable widgets (`handlers/xdg_shell.rs:452`), so a `widget = "movable"` icon enters the
   compositor's move grab. `check_grab` only checks the grab belongs to our client, which the press
   guarantees. Threshold (rather than press-time) keeps click and double-click reaching us: a grab
   started on press would swallow the release and break launch-on-double-click.
3. **driftwm does everything else** — pointer→canvas mapping at any zoom, the actual move, widget↔widget
   snapping, cluster carry-along, the settle animation. We compute nothing and hold nothing; during the
   grab the client gets no motion events at all.
4. On drag end we only *observe*: the subscription stream reports the window at frame rate; when a
   tracked id is quiet for `commit_idle_ms` (default 200) we read the final position once
   (`Request::Move { window: Id, to: None }`) and store it. No release-event assumption — during a
   compositor grab there may be none.

The same observer handles alt+drag, gestures, keyboard nudges and `driftwm msg move` from any other
tool: whoever moves a window, the stream is the single source of truth, so no code path in this app
computes a coordinate.

Save guarantees: coalesced flush after 300 ms of quiet, forced flush on quit, `SIGTERM`, and every
mutating D-Bus method.

### 5.3 Write etiquette (from upstream)

* `cmd_move` (`ipc/mod.rs:769-841`) moves **any** canvas widget — this is precisely what
  `docs/window-rules.md:314` calls the sanctioned way for "external desktop-icon clients [to] scatter
  icons across the canvas" — and refuses only pinned / fullscreen / *not-on-screen-yet* windows. So
  restore is robust, and "not on screen yet" simply means retry on the next snapshot.
* Interactive grabs beat writes: `cmd_resize` refuses them loudly ("under an interactive move or
  resize, or still settling one", `:860-893`), `cmd_move` accepts and the next drag tick overwrites.
  Therefore: never write geometry for an item that moved in the last 250 ms of stream.
* Refusals are classified — `not on screen yet` → next snapshot; `interactive move` → backoff
  (3 tries: 150/300/600 ms); anything else → one `WARN`. Never per-frame spam.
* Widgets never enter driftwm's session store, so **our state file is the only durability layer** for
  icon positions.

### 5.4 Coordinates, settled once

driftwm reports and accepts the **visible frame centre**, **Y-up**, in canvas units.

* Persisted coordinates are frame centres; top-left↔centre conversion lives only in `grid.rs` and
  uses the item's own height so rows align on top edges instead of jittering with label height.
* Keep the current camera-anchored grid: origin `(-350, +250)` from camera, spacing `140 × 100`,
  8 columns — all configurable (§9.2).
* No zoom factor anywhere in this codebase. Canvas units are zoom-invariant.

---

## 6. Icon sizes and refresh

**Sizes** (`model/size.rs`), a preset plus per-item overrides, all persisted in schema v2:

| Preset | Icon px | Label px | Window basis |
| --- | --- | --- | --- |
| `sm` | 32 | 10 | `max(icon+20, text+20) × icon+label+margins` |
| `md` | 48 | 11 | default |
| `lg` | 72 | 12 | |
| `xl` | 96 | 13 | optional preset |

* Changing size → relabel, recompute size from `QFontMetrics`, `apply()` the new fixed size, write the
  new frame centre for the same top-left anchor (so the icon doesn't drift), persist.
* Reachable three ways, all the same code path: **per-icon menu** submenu `Icon Size ▸`
  (check-marked radio entries), **desktop menu** applying to all icons, and **IPC**
  (`SetIconSize`, §10) so `driftwm-desktop icon-size lg report.pdf` / `… --all md` work from a binding
  or script.
* `[desktop] icon_size = "md"` sets the default for items with no override; grid spacing follows the
  largest item in a row (`grid.rs`), so `lg` icons don't overlap.

**Refresh** — three distinct verbs, because "refresh" is ambiguous and each belongs in a menu:

| Item | Scope | Effect |
| --- | --- | --- |
| `refresh` | desktop | rescan the directory (add/remove/rename diff), reload config + locales, re-resolve icons |
| `reload_window` | one icon | re-parse metadata (`.desktop`, MIME, label), re-resolve icon, recompute size |
| `restore_positions` | desktop | re-apply stored positions to live windows (fixes drift after a compositor hiccup) |

### 6.1 Paste onto the desktop

One implementation (`fs/paste.rs`) behind three front-ends — the `paste` menu item, the `Paste`
D-Bus method, and `driftwm-desktop paste` — so a driftwm keybinding pastes identically to the menu:

```toml
# ~/.config/driftwm/config.toml
[keybindings]
"mod+ctrl+v" = "exec driftwm-desktop paste"
```

**The destination is always the desktop directory.** No `--into`: every caller that would want one is
a file manager that already has its own paste.

What the clipboard holds decides the behaviour; `QClipboard` is read on the Qt thread, never in a
worker (that is why probing lives on the C++ side):

| Clipboard holds | Action |
| --- | --- |
| `x-special/gnome-copied-files` + `text/uri-list` | copy every URI in; **cut** flag → move. Collisions become `name (2).ext`; pasting a directory into itself is refused with a message, not silently skipped |
| `image/*` with no source file (screenshot tools, browsers) | KDE-style **save-as dialog** for the filename (suggested `Image.png`, a typed extension honoured), then write the bytes |
| `text/plain` | same dialog, suggested `Text.txt`, `.txt` appended unless the typed name already has an extension |
| a single `http(s)` URI | write a `.desktop` link file, name from the dialog |
| anything else | no-op: one log line, no window |

Rules: one paste at a time (a concurrent `Paste` answers *busy* rather than racing a second dialog);
the dialog is a `driftwm.desktop.dialog` window (§7), so it is focusable and typeable even when the
paste came from a keybinding with no pointer grab; a successful paste triggers `refresh` so the new
file gets its icon at once (inotify would catch it either way); `Paste` returns the written paths and
the CLI exits non-zero when every entry failed.

---

## 7. Windows: three fixed app ids

Window-rule booleans are sticky-on, so a dialog can never be "un-widgeted" by a second rule — it needs
a different app_id, which Qt 6 hands us per window: `QWaylandWindow::create()` reads
`QGuiApplication::desktopFileName()` verbatim at surface creation (`qwaylandwindow.cpp:163-164`).

| Kind | app_id (hard-coded, not configurable) | Behaviour |
| --- | --- | --- |
| Desktop icons | `driftwm.desktop` | matches the user's `widget = "movable"` rule |
| Dialogs (rename, confirm, chooser) | `driftwm.desktop.dialog` | ordinary window: title bar, focus, above, in Alt-Tab |
| Menu window (§9.7) | `driftwm.desktop.menu` | focusable, closes on focus-out/Escape/click-away |

* `ui::AppIdGuard` sets the id, forces window-handle creation (`winId()`), restores
  `driftwm.desktop` on drop — RAII, so no icon can inherit the wrong id and no user setting exists to
  get wrong.
* Our own window filter is `app_id == "driftwm.desktop" && is_widget && pid == std::process::id()`
  (`WindowInfo.pid` comes from socket credentials) — never `starts_with`.
* The Qt 5 `.desktop`-doubling hack is gone (Qt 6 does no stripping); **M0 asserts** the resulting
  `app_id` via `driftwm msg state`, and `doctor` re-asserts it forever after.

---

## 8. driftwm client (app ↔ compositor: raw protocol)

Vendor the wire types from upstream `src/ipc/protocol.rs` (MIT/Apache-2.0; keep SPDX headers plus a
"vendored from driftwm `<rev>`" comment) and write the client after `src/ipc/client.rs:316-375`. This
path stays raw because it is hot (subscribe, restore) and needs typed replies.

* Socket: `$DRIFTWM_SOCKET` else `$XDG_RUNTIME_DIR/driftwm/ipc-<WAYLAND_DISPLAY>.sock`, with a clear
  message when neither exists. `DRIFTWM_SOCKET` also lets the test harness point us at a fake (§14).
* NDJSON: one `Request` per line, one `Reply` per line.
* Used: `State`, `Subscribe`, `Cursor`, `Move`, `Resize`, `Focus`, `Pin`, `Close`, `Action`.
* `Subscribe` = push mode after the ack, frame-rate snapshots, slow subscribers drop → always
  re-derive from the whole snapshot, never diff across drops.
* Tolerant deserialisation (`#[serde(default)]`, unknown fields ignored) + one-time loud `WARN` on an
  unparseable shape, surfaced again by `doctor`.

```rust
pub struct IpcHandle { /* mpsc::Sender<Job> → driftwm thread */ }
impl IpcHandle {
    fn state(&self) -> Result<StateInfo>;
    fn cursor(&self) -> Result<CursorReply>;                       // screen x/y + canvas point
    fn move_to(&self, id: u64, x: i32, y: i32) -> Result<()>;      // §5.3 classified retry
    fn read_pos(&self, id: u64) -> Result<(i32, i32)>;
    fn resize(&self, id: u64, w: i32, h: i32) -> Result<()>;
    fn focus(&self, sel: WindowSelector) -> Result<()>;
    fn subscribe(&self, sink: mpsc::Sender<StateInfo>) -> JoinHandle<()>;
}
```

Ids are session-stable, never durable: ids are re-resolved from titles on every snapshot that shows a
window appearing or vanishing.

**Restore without sleeps.** The subscriber tells us the instant a title appears; we place it once, and
only after the stream position agrees with the target (±2 px) do we mark the item `settled` and let
the store record its future moves. The per-item machine
`Unknown → Placed → Settled → Tracking` replaces Python's 250 ms delay + polling loop and is what the
boot race actually needs: un-settled items can never write to the store.

---

## 9. Menus: everything configurable

Both menus — desktop (canvas right-click) and per-icon — are built from one TOML file. Nothing about
their content, order, labels, icons, or actions is hard-coded beyond the ids of built-in handlers.

### 9.1 File, loading, validation

* `$XDG_CONFIG_HOME/driftwm-desktop/config.toml` (`--config PATH` overrides; `XDG_CONFIG_DIRS` as
  fallback). `driftwm-desktop config init|path|check` manage it.
* Missing file → the **compiled-in default** (`assets/menu.default.toml`, same content as
  `config.example.toml`). Users get file + example, never a required setup step.
* The file is watched (`notify`); a change hot-reloads menus, locales, and `[desktop]` settings,
  resizing/relabeling windows as needed. `refresh` and `reload` do it on demand.
* Validation is strict and *local*: an unknown action id, a submenu cycle, or a depth > `max_depth`
  (default 4) drops that one item with an error naming its index and path
  (`desktop_menu[7].menu = "nope": unknown menu`), never aborts startup. `config check` prints all of
  them and exits non-zero — the thing to run after editing.
* Nested menus are flattened into `Vec<MenuEntry>` with a `path` for the C++ shell to rebuild, so menu
  building is pure Rust and unit-testable.

### 9.2 Item vocabulary

```toml
[[desktop_menu]]                       # one table = one entry, in order
action   = "new_folder"                # built-in id (§9.3)
label    = "Nowy folder"               # optional override; table form for several languages:
                                       #   label = { en = "New Folder", pl = "Nowy folder" }
icon     = "folder-new"                # freedesktop icon name
when     = "always"                    # always|file|dir|desktop|clip|selected  (visibility)
enabled  = "clip"                      # same grammar; false → greyed out, not hidden

[[desktop_menu]]                       # arbitrary command — this is how driftwm is driven (§9.4)
label    = "Reset zoom"
icon     = "zoom-original"
exec     = "driftwm msg zoom 1.0"

[[desktop_menu]]                       # nested submenu
label    = "Launch"
menu     = "apps"

[[desktop_menu]]
separator = true

[[desktop_menu]]
label    = "Section header"            # a `label` with no action/exec/menu renders as a header
```

Settings live beside the menus:

```toml
[desktop]
lang = "auto"                # or "en" / "pl" / any code
icon_size = "md"             # default preset (§6); per-item overrides live in the state file
drag_threshold_px = 4
commit_idle_ms = 200
save_debounce_ms = 300
launch_debounce_ms = 800
show_hidden = false            # dotfiles are skipped like every other desktop; toggle at runtime

[grid]
columns = 8
spacing = [140, 100]
origin = [-350, 250]         # relative to the camera

[menu]
max_depth = 4
show_icons = true
```

### 9.3 Built-in action ids

Fixed ids (labels/icons default from the locale catalogues); any of them may be re-labelled, moved or
removed by config.

| Area | ids |
| --- | --- |
| Create | `new_folder`, `new_file`, `new_launcher`, `paste` (files, text or image — §6.1) |
| Desktop | `refresh`, `rearrange_icons`, `sort_by_name`, `reset_grid`, `restore_positions`, `toggle_icons`, `show_all`, `toggle_hidden` (flips `[desktop] show_hidden` and rescans), `reload_config` |
| Size | `icon_size_sm`, `icon_size_md`, `icon_size_lg`, `icon_size_xl`, `icon_size_all_sm|md|lg|xl` (desktop-scope variants apply to every item) |
| Open | `launch`, `open`, `open_with`, `open_in_files`, `reveal`, `open_terminal_here` (portal `org.freedesktop.Terminals` → `$TERMINAL` → config `[desktop] terminal`) |
| Edit | `rename`, `copy`, `cut`, `trash`, `delete_permanently`, `properties` |
| Window | `close_widget`, `minimize`, `focus` |
| App | `about`, `quit` |
| Dynamic submenu | `menu = "apps"` (installed `.desktop` entries), `"open_with"`, `"open_in"`, `"icon_size"`, `"bookmarks"`, `"desktop_subdirs"` |

### 9.4 Arbitrary commands

Anything driftwm-related in a menu is a **command string**, not a mapping we maintain — so the menu can
reach every current and future `driftwm msg` subcommand and every `[keybindings]` action without an
app release:

```toml
# [[desktop_menu]] sections are ordinary tables: one key per line.
[[desktop_menu]]
label = "Reset zoom"
icon  = "zoom-original"
exec  = "driftwm msg zoom 1.0"

[[desktop_menu]]
label = "Go to origin"
exec  = "driftwm msg camera 0 0"

[[desktop_menu]]
label = "Zoom to fit"
exec  = "driftwm msg action zoom-to-fit"       # any [keybindings] action works

[[desktop_menu]]
label = "Work view"
exec  = "driftwm msg action go-to-bookmark work"

[[desktop_menu]]
label = "Terminal"
argv  = ["alacritty", "--working-directory", "%desktop"]   # shell-free form
cwd   = "%desktop"
```

* `exec` runs through `sh -c`, detached and unawaited; `argv = ["alacritty", "--wd", "%desktop"]` is
  available for shell-free launches; `cwd` defaults to the desktop dir; `timeout_sec` (default 10)
  only bounds the *logging* of the child, never blocks the UI.
* Placeholders, expanded before launch: `%path` `%file` `%name` `%dir` (target item; empty for
  desktop scope), `%desktop` (desktop dir), `%canvas_x` `%canvas_y` `%screen_x` `%screen_y`
  `%output` `%zoom` (menu invocation context, from `Request::Cursor`), and `%uri` for clipboard URIs.
  Unexpanded `%`-codes are a `config check` error, so typos can't reach a shell.
* Non-zero exits and spawn failures are logged (one line, with the command and stderr tail); a missing
  `driftwm` binary degrades to that one item failing, and `doctor` names it. **The app itself never
  shells out** — only user-configured commands do.

### 9.5 Dynamic submenus

Provided by `menu/dynamic.rs`, each an ordinary submenu that regenerates on open:

* `apps` — installed `.desktop` entries, from XDG application dirs: `[menu.apps] categories =
  ["Utility","Development"]`, `limit = 25`, `show_icon = true`, `recent = true` (launch frequency
  kept in a small `~/.local/state/driftwm-desktop/launches.json`), `filter_key = true` (type-ahead).
* `open_with` — apps for the target MIME, portal first with in-app chooser data as fallback.
* `icon_size` — the radio submenu from §6, checked against current state.
* `bookmarks`, `desktop_subdirs` — driftwm bookmarks (read through our own `Request::Bookmark`) and
  the desktop's subfolders, so a folder's contents can be launched directly.

### 9.6 Default desktop menu (shipped in `assets/menu.default.toml`)

```
New Folder                      new_folder          folder-new
New Text File                   new_file            text-x-generic
──
Paste                           paste               edit-paste        (enabled when clip)
──
Open in Files                   open_in_files       system-file-manager
Open Terminal Here              open_terminal_here  utilities-terminal
──
Rearrange Icons                 rearrange_icons     view-grid
Sort by Name                    sort_by_name        view-sort-name
Reset Grid                      reset_grid          view-grid
──
Icon Size ▸ Small/Medium/Large  icon_size           (radio, checked)
──
Refresh                         refresh             view-refresh
──
Launch ▸ …                      menu = apps         applications-all
Views ▸ Reset zoom / Go to origin / Zoom to fit /
        Home toggle / Bookmarks ▸                  (exec + submenu examples, §9.4)
──
About · Quit                                        about / quit
```

### 9.7 Default per-icon menu

```
Open / Launch (bold)          launch              item icon
<.desktop Actions>            auto, from the entry  (Immich Albums/Map/Photos…)
Open With ▸                   open_with
Open in Files · Reveal        open_in_files / reveal
Open Terminal Here            open_terminal_here
──
Cut · Copy                    cut / copy
Rename…                       rename
──
Move to Trash                 trash
Delete Permanently…           delete_permanently  (confirm dialog)
Properties                    properties
──
Icon Size ▸                   icon_size           (radio, this item only)
Reload Window                 reload_window
──
Close Widget                  close_widget
```

Both menus are the *same* engine with a different root (`desktop_menu` / `icon_menu`) plus a
`when`/`enabled` context, so per-item and desktop menus share validation, i18n and rendering.

**Rendering — decided: anchored `QMenu`, real window as fallback.** Per-icon menus pop from the icon's
own window, where a real press and serial exist. The canvas menu has no seat grab, so it opens an
anchored `QMenu` from a 1×1 helper surface parked at the requested canvas point — native theming,
native submenu handling, native auto-close, and driftwm already tracks popups for dismissal
(`handlers/xdg_shell.rs:691`). If M4 shows that anchoring mis-places or clips it, or that auto-close
never fires without a grab, the same `Vec<MenuEntry>` drops into the `driftwm.desktop.menu` real-window
shell (`popup_menu_free`, §4.1) — a presentation swap only, no engine change. Either way the menu
closes on Escape, focus-out or a click elsewhere.

---

## 10. Our own IPC (`org.driftwm.Desktop`)

**D6 — zbus session service; name ownership *is* single-instance.**

* `org.driftwm.Desktop` @ `/org/driftwm/Desktop`, interface `org.driftwm.Desktop`. Failing to acquire
  the name means an instance is up: the CLI forwards the command and exits. (Replaces the
  state-file-watching `--reset` hack and any `single-instance` crate.)
* One `Command` enum is the contract for D-Bus, the CLI and (M8) an optional NDJSON socket mirroring
  driftwm's style.

| Method / CLI | Args | Effect |
| --- | --- | --- |
| `Menu` / `menu` | `--at cursor\|canvas\|screen`, `x`, `y`, `--target FILE` | open desktop menu (§9.7); `cursor` (default) resolves via `Request::Cursor` |
| `Refresh` / `refresh` | — | rescan dir, reload config + locales, re-resolve icons |
| `Rearrange` / `rearrange` | `--sort name\|type\|none` | re-lay icons on the grid |
| `ResetGrid` / `reset` | — | forget stored positions, re-grid |
| `Restore` / `restore` | — | re-apply stored positions |
| `IconSize` / `icon-size` | `sm\|md\|lg\|xl` [`--all` \| `NAME`] | §6 |
| `Paste` / `paste` | — | paste the clipboard onto the desktop (§6.1); returns the written paths |
| `Copy` / `copy`, `Cut` / `cut` | `path…` | put paths on the clipboard (`cut` sets the KDE cut flag) |
| `Show` / `Hide` / `Toggle` | — | icon visibility |
| `ToggleHidden` / `toggle-hidden` | — | flip `[desktop] show_hidden` and rescan (dotfiles, §9.2) |
| `Launch` | `path` [`--action ID`] | launch/open, incl. `.desktop` action |
| `MoveTo` | `name`, `x`, `y` | place one item, persist |
| `ConfigCheck` | — | validation report (also a CLI command) |
| `Status` | — | JSON: dir, counts, ids, socket, sizes, versions, rule self-diagnosis |
| `Quit` | — | flush state, exit |
| Signals | `Ready`, `ItemAdded/Removed/Renamed`, `PositionsSaved`, `ConfigReloaded` | for scripts/shells |

Since menu entries can be `exec` commands, a driftwm binding can drive any of this directly —
`exec driftwm-desktop menu` for the menu, `exec driftwm-desktop paste` to paste onto the desktop from
the keyboard (§6.1), `exec driftwm-desktop icon-size lg --all` to rescale everything.

CLI (clap 4.6): `run` (default) `menu` `refresh` `rearrange` `reset` `restore` `icon-size` `paste`
`copy <path>…` `cut <path>…` `show` `hide` `toggle` `launch` `status` `doctor`
`config {init,path,check}` `watch` (headless position tracking, was `--daemon`) `quit`
`completions <shell>`. **Clean break**: no legacy aliases —
`--daemon`/`--no-daemon`/`--restore-only`/`--reset-positions` simply disappear, README documents the
new forms.

---

## 11. State file — schema v2 only

`$XDG_STATE_HOME/driftwm-desktop.json`, atomic temp-file + rename. **No v1 compatibility reader**:
an unrecognised or missing file starts an empty store (logged at `info`), and positions are rebuilt by
the grid on first run.

```json
{
  "version": 2,
  "desktop_dir": "/home/me/Desktop",
  "default_size": "md",
  "sizes": { "report.pdf": "lg" },
  "items": {
    "report.pdf": { "x": -280, "y": 120, "w": 96, "h": 78 }
  },
  "hidden_items": ["archive"],
  "launches": { "firefox.desktop": 41 },
  "saved_at": 1764000000
}
```

* `w`/`h` come from `WindowInfo.size`, for exact top-edge grid alignment (§5.4).
* `hidden_items` stores per-item visibility (the show/hide feature); the dotfile policy is **config**
  (`[desktop] show_hidden`), never state, so two machines with the same state file can differ.
* Writes coalesce (300 ms quiet) with forced flushes (§5.2); unknown keys are preserved on round-trip
  so a downgrade loses nothing it didn't already ignore.

---

## 12. Porting map

| Python | LoC | Rust home | Notes |
| --- | --- | --- | --- |
| `cli.py` | 111 | `cli.rs`, `main.rs` | clap subcommands (§10), no legacy aliases |
| `config.py` | 43 | `config/mod.rs` | `user-dirs.dirs` parsing, `dirs`; app ids fixed in code |
| — | — | `config/menu_spec.rs`, `menu/*` | **new**: TOML menus, action registry, dynamic submenus, `exec` |
| `driftwm.py` | 102 | `driftwm/{protocol,client,subscriber}.rs` | raw NDJSON (§8), no subprocesses |
| `state.py` | 48 | `model/position.rs` | schema v2, atomic write, no converter |
| `manager.py` | 381 | `app.rs`, `model/{store,grid,size}.rs` | spawn/diff/place; settle machine instead of sleeps; the hard-coded "skip dotfiles" rule becomes `[desktop] show_hidden` |
| `daemon.py` | 162 | `driftwm/subscriber.rs` + `model/position.rs` | thread+lock+timers → one stream consumer with debounce |
| `widget.py` UI | ~260 | `cpp/iconwindow.cpp`, `ui/icon_window.rs` | layout, hover, metrics, shadow |
| `widget.py` drag | ~100 | *deleted* | `start_system_move()` (§5.2) |
| `widget.py` menu | ~110 | `menu/*`, `cpp/menuwindow.cpp` | hard-coded QMenu → config-driven engine |
| `actions.py` | 274 | `fs/actions.rs`, `ui/dialogs.rs`, `cpp/qtutil.cpp` | `trash`, zbus portals, Qt clipboard |
| `parser.py` | 207 | `model/{entry,mime}.rs` | `freedesktop-desktop-entry` 0.8.4 + Qt `QMimeDatabase`; icon candidate chain kept |
| `i18n.py` | 56 | `i18n.rs` | JSON catalogues stay (translation PRs stay trivial); `{key}` substitution |
| `desktop_launchers.py`, wrappers | 28 | deleted | cargo binary |

Behaviour worth keeping: MIME-themed icons with fallback chains, `.desktop` `Actions=`, launch
debounce, text-width autosizing without ellipsis, cut/copy with the KDE cut flag, rename in place,
trash vs. permanent delete with confirmation, properties, Open With (portal first), inotify add/remove/
change, camera-anchored grid, Ctrl/Shift+drag export to external apps.

---

## 13. Milestones

| # | Deliverable | Exit criteria | Est |
| --- | --- | --- | --- |
| **M0** | Skeleton + harness + Nix + CI | `nix build` → binary; `./debug.sh smoke` boots weston+driftwm and a window of ours shows up with `app_id == "driftwm.desktop"` asserted from `msg state --json` + a screenshot; Python tree deleted; fmt/clippy/tests in `nix flake check` | 2 |
| **M1** | **SPIKE: client-initiated drag + save** | plain left-drag moves one icon at zoom 0.4/1/2 via `startSystemMove()` (no `alt`), double-click still launches; final position read back and persisted within 300 ms of drag end (asserted with `./debug.sh msg move --id <n>` against the app's own IPC move path, plus a screenshot); press-vs-move-event decision recorded in `docs/development.md`; nothing in the diff computes a coordinate | 1 |
| **M2** | driftwm client + fake compositor | protocol serde round-trips vs `tests/fixtures/*.json`; `state/cursor/move/subscribe` pass against `tests/fake_compositor.rs`; classified retry covered by tests | 2 |
| **M3** | Icons + model | icons for a dir with themed icons and autosized labels, hover, inotify diff, camera-anchored grid, `settle` machine | 3 |
| **M4** | Position store + sizes | drag/alt-drag/gesture/`msg move` all recorded; boot race impossible; `rearrange`/`reset`/`restore`; icon size presets + per-item override with re-anchor; **anchored-`QMenu` canvas menu verified against headless driftwm, or §9.7's real-window fallback taken and recorded** | 2 |
| **M5** | Menu engine + config file | TOML menus parsed/validated/hot-reloaded; default asset drives both menus; built-in ids implemented; `exec` with placeholders; `config check`; nested submenus incl. dynamic `apps` | 4 |
| **M6** | File ops + dialogs | per-icon menu functional end-to-end (launch, actions, open with, cut/copy/paste, rename, trash, delete, properties, reveal, terminal here); dialogs confirmed non-widget | 3 |
| **M7** | Our IPC + doctor | `org.driftwm.Desktop` callable from CLI; second instance forwards and exits; canvas right-click opens the menu through a driftwm binding; `doctor` + `status` ship | 2 |
| **M8** | Docs + polish | README rewritten (`widget = "movable"`, config reference, driftwm binding recipes, menu cookbook), `config.example.toml` complete, locales updated, demo screenshot, `v1.0.0` tag | 2 |

### 13.1 Acceptance checklist

1. Left-drag at zoom 0.4/1/2 tracks the pointer exactly; no acceleration; no modifier; no user mouse
   binding involved.
2. Double-click launches, second launch inside 800 ms suppressed; right-click opens the icon menu.
3. `alt+drag`, a gesture, `nudge-window`, and `driftwm msg move` all move icons; all persist.
4. Positions survive a compositor restart (our file); a corrupt state file degrades to fresh grid, no
   crash.
5. Snapping happens (driftwm's doing) and we neither implement nor fight it.
6. `ctrl+drag`/`shift+drag` exports `text/uri-list` into Dolphin, VS Code, a browser, a terminal.
7. Editing `config.toml` changes menu content, order, labels, icons within one right-click; a bad
   entry drops only itself; `config check` reports it.
8. "Reset zoom" / "Go to origin" / "Zoom to fit" menu items work as plain `driftwm msg` commands; a
   missing `driftwm` binary names itself in the log instead of failing silently.
9. Icon size: per-icon and all-icons, from menu *and* from `driftwm-desktop icon-size`; survives
   restart; grid spacing follows the change.
10. `refresh` picks up new/removed/renamed files; `reload window` fixes a stale `.desktop`.
11. Canvas right-click opens the desktop menu at the click point; Escape/focus-out closes it.
12. Dialogs have title bars, take focus, appear above windows, and never appear as widgets in
    `msg state`.
13. `--lang pl` covers menus, dialogs, and `--help` epilogues; missing keys fall back to English.
14. Idle CPU ≈ 0 %; no growth over 1000 synthetic state events (fake compositor).
15. Paste: files land in the desktop dir (copy, and move when the clip is cut) with `name (2).ext`
    collision handling; a clipboard image and plain text each prompt **once** for a filename and write
    the right bytes; `driftwm-desktop paste` from a driftwm keybinding behaves identically.
16. Dotfiles are absent by default; `show_hidden = true` (config edit, `toggle_hidden` menu action, or
    `driftwm-desktop toggle-hidden`) makes them appear, and the setting persists across restarts.
17. `./debug.sh smoke` passes with no monitor attached: stack up, `is_widget: true` count matches the
    fixture, screenshot written, teardown leaves nothing running.

---

## 14. Testing: a real headless compositor, a fake one, and unit tests

Development happens with no monitor and no GPU, so there are two harnesses: **weston in headless
mode running real driftwm** (`./debug.sh`) for anything involving surfaces, window rules and
rendering, and a **scripted fake compositor** for the state machine, retry and store logic inside
ordinary `cargo test`.

### 14.1 `./debug.sh` — weston(headless) ← driftwm ← app

`debug.sh` in the repo root brings up the stack these assumptions were written against, with a private
`XDG_RUNTIME_DIR`, a private session bus, a fixture desktop and weston screenshots. **Already verified
in this sandbox**: `up` → `state` → `msg camera` → `shot` → `down`.

| Command | What it does |
| --- | --- |
| `up` | `weston --backend=headless --renderer=pixman --socket=headless-0`, then `driftwm --backend winit --config debug/driftwm.toml`; writes `debug/run/env` |
| `app` | starts the app against `debug/desktop` (fixture: `.txt`, `.md`, `.jpg`, a folder, a `.desktop` with two `Actions`, plus `.hidden-dir` to exercise `show_hidden`) |
| `shot NAME` | weston screenshot → `debug/shots/NAME.png` |
| `state` / `msg …` | `driftwm msg` against the debug instance — assert widget count, positions, sizes |
| `menu` / `shell` / `smoke` / `down` / `clean` | open the desktop menu / join the env / full pass / teardown / wipe |

Three things it exists to get right, each learned by running it:

* **Two Wayland displays.** weston owns `headless-0`; driftwm creates its own `wayland-N`. The app,
  its windows, the widget rule and `driftwm msg` must use **driftwm's** display, while
  `weston-screenshooter` must use **weston's**. `up` parses `Listening on WAYLAND_DISPLAY=…` out of
  driftwm's log instead of guessing, and exports both (`WAYLAND_DISPLAY`, `WESTON_DISPLAY`,
  `DRIFTWM_SOCKET`). Any other tool joins with `eval "$(./debug.sh --print-env)"`.
* **Version gate.** `up` runs `driftwm --check-config` on a config containing `widget = "movable"` and
  stops with a named cause on a build that lacks PR #349 — released 0.21.1 answers
  `invalid type: string "movable", expected a boolean`, and nothing about dragging is testable there.
  Verified: the store path now defaulted in `debug.sh` accepts it.
* **A session bus.** Portals and our own `org.driftwm.Desktop` need one and a headless sandbox has
  none, so the script starts a private `dbus-daemon` and exports its address — which also makes
  single-instance forwarding testable without a desktop session.

Reach and limits: everything IPC-driven is fully scriptable (`move`, `resize`, `pin`, `zoom`,
`camera`, bookmarks → assert on `msg state --json` plus a screenshot), but **pointer input is not**,
so M1's drag feel still needs a human on a real session — with the fake compositor covering the
state-machine half of it.

### 14.2 The scripted compositor

* **`tests/fake_compositor.rs`** — a real unix-socket server speaking the vendored protocol: answers
  `State`/`Move`/`Cursor`, pushes `Event::State` lines on a script, simulates a drag (N frames of
  motion then quiet), refuses writes (`not on screen yet`, `interactive move`), drops snapshots for a
  slow subscriber. Selected via `DRIFTWM_SOCKET` (upstream honours it, `client.rs:339`), so the same
  binary runs against fake or real compositor.
* **Unit** — protocol serde on fixtures + edge cases (missing `pid`, unknown fields, empty
  `windows`); grid maths and Y-up/top-edge conversions; store atomicity + round-trip key preservation;
  `.desktop` parsing (actions, localized names, `%`-codes); menu spec validation (unknown id, cycle,
  depth, bad placeholder); placeholder expansion; debounce and the settle machine on a virtual clock.
* **Property** (`proptest`) — `grid → centre → grid` idempotence; size change keeps the top-left anchor.
* **Qt side** — `QT_QPA_PLATFORM=offscreen` for anything that must touch `QFontMetrics`/icon loading.
* **Live, `#[ignore]`d** (`live_compositor.rs`) — spawn/move/read-back/destroy against real driftwm:
  `eval "$(./debug.sh --print-env)" && cargo test -- --ignored` runs the whole suite against the
  headless stack, no monitor required (pointer-driven cases excluded).
* **`doctor` is a shipped test** — socket reachable, rule present and exact, ids distinct, state file
  writable, menu config valid, optional binaries present. First thing asked for in bug reports.
* **CI** (`nix flake check`) — fmt, clippy `-D warnings`, nextest, `cargo doc`, package build, plus a
  smoke run of `--help`, `config check`, `status` with no compositor (must exit gracefully).

---

## 15. Nix packaging

`rustPlatform.buildRustPackage` (crane if rebuild latency hurts; §3.1 works with both):

```nix
nativeBuildInputs = [ cmake pkg-config qt6.qtbase.dev wrapQtAppsHook ];
buildInputs       = [ qt6.qtbase qt6.qtsvg ];      # qtsvg for SVG theme icons
QMAKE             = "${qt6.qtbase.dev}/bin/qmake"; # cxx-qt finds Qt via qmake; never let it guess
CMAKE_PREFIX_PATH = [ qt6.qtbase ];
QT_QPA_PLATFORM  ?= "offscreen";                   # tests must not need a compositor
cargoHash         = lib.fakeHash;                  # `nix build` prints the real one
```

* Runtime deps: `xdg-utils` (fallback opener) + icon themes (`hicolor-icon-theme`,
  `adwaita-icon-theme`). **No** Python/PyQt/Qt5/`dbus-python`/`glib`, and no hard dependency on the
  `driftwm` binary — user-configured `exec` menu commands may want it, and `doctor` says so.
* `wrapQtAppsHook` (Qt 6) sets `XDG_DATA_DIRS` for icon themes; set `QT_QPA_PLATFORM=wayland`; install
  `driftwm-desktop.desktop` so the app id resolves to an icon elsewhere.
* Data to `$out/share/driftwm-desktop/{locales/*.json,menu.default.toml}` with `include_str!`
  fallbacks, so `cargo run` from a source tree works and locale/menu PRs need no rebuild.
* Flake: `packages.default`, `apps.default`, `overlays.default`, `checks.{fmt,clippy,test}`,
  `devShells.default` (rust, cmake, pkg-config, `qt6.qtbase`, `qt6.qtsvg`, adwaita icons, `driftwm`
  for manual session tests, `cargo-nextest`, `rust-analyzer`, `clang`), `nixosModules.default` with
  `services.driftwm-desktop.{enable,package}` plus a generated note rendering the recommended
  `widget = "movable"` rule (driftwm owns its config; we don't write into it).

---

## 16. Risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| `startSystemMove()` serial rejected when called from a move event | drag UX | `check_grab` only validates grab ownership (verified) → M1 confirms live; fallback: call on press + rely on driftwm's own drag threshold, keep double-click via `QApplication::doubleClickInterval` |
| Canvas menu has no seat grab | desktop menu mis-placed/clipped, or never auto-closes | anchored `QMenu` verified in M4 against headless driftwm; `popup_menu_free` real-window fallback behind the same entry list |
| cxx-qt + nixpkgs qmake path breakage | build blocked | pin `QMAKE`/`CMAKE_PREFIX_PATH`; Corrosion/CMake fallback; pin cxx-qt 0.10.0 |
| Qt 6 app_id semantics changed vs the Qt 5 hack we relied on | wrong rules match | M0 asserts via `msg state`; `doctor` re-checks; ids hard-coded |
| zbus 6 dropped blocking; async↔Qt bridging | complexity, deadlocks | `zruntime` thread, no awaited work on the UI thread; escape hatch `zbus = 5` |
| Config-driven menus can be misconfigured | broken menu | strict local validation, `config check`, compiled-in default always available, errors name the exact index |
| `exec` commands run arbitrary programs | surprise, stalls | detached, unawaited, logged, `timeout_sec` for logging only; `%`-code typos rejected before any shell sees them |
| Writes under a live drag are lost (`move` silently, `resize` loudly) | lost placements | §5.3 debounce + classified retry |
| Upstream IPC drift (no version negotiation) | silent breakage | tolerant serde, loud one-time warnings, `doctor`, fixture refresh on every driftwm bump |
| Wayland clipboard custom MIME (`x-special/gnome-copied-files`) | cut/paste fidelity | verify in M6; fall back to `wl-copy`/data-control |
| Icon themes missing or mismatched under Nix | ugly icons | wrap `XDG_DATA_DIRS`, `[desktop] icon_theme` |
| N surfaces (one per icon) | memory/startup | unchanged from today; `Status` reports the count; batch `show()` after placement if it flickers |

---

## 17. Follow-ups

Wallpaper/canvas layer · `.desktop` launcher editor GUI · drag-icon-onto-trash target ·
preferences window · per-directory profiles · `ext-workspace`/bookmark-aware UI · `import` from other
launchers · GSettings/kdeglobals icon-theme detection · NDJSON parity socket · menu `recent` ranking
beyond the small launches counter.

---

## 18. Settled decisions

| Question | Decision |
| --- | --- |
| Canvas menu rendering | **anchored `QMenu`**; if M4 shows it clipped, misplaced, or unable to auto-close without a grab, fall back to the `driftwm.desktop.menu` real window (§9.7) |
| Icon size presets | `sm/md/lg/xl` = 32/48/72/96 accepted, `md` as the default (§6) |
| Icon app_id | stays **`driftwm.desktop`** — compatible with existing users' rules and the current README; the auxiliary ids are `driftwm.desktop.dialog` and `driftwm.desktop.menu` |
| Polling fallback for state | **none**. The subscription is a hard requirement; no `--no-subscribe` flag, no `msg state` polling |
| Dotfiles | respected (skipped) by default, configurable via `[desktop] show_hidden` and the `toggle_hidden` menu action / `ToggleHidden` IPC method |

Remaining unknowns are all `SPIKE`s with a milestone attached (M1 drag serial, M4 menu anchoring,
M5 clipboard MIME fidelity), not open design questions.
