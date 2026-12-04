# driftwm-desktop → Rust rewrite plan (GTK 4)

Target stack: **Rust + gtk4-rs (GTK 4 Widgets, no C++) + zbus**. Movement is handed to the compositor:
`widget = "movable"` (driftwm PR #349) + the icon window handing itself to the compositor's drag
state with `gdk::Toplevel::begin_move()` (= `xdg_toplevel::move`). Both context menus (desktop and
per-icon) are **data**: they come from a config file, and anything driftwm-related in them is an
arbitrary command, not a hard-coded mapping.

Why not cxx-Qt, and why GTK over egui/iced/Slint, is settled with measurements in
[`docs/gui-framework.md`](docs/gui-framework.md). Short version: cxx-Qt cannot compile on
rustc 1.95 (it emits `include!` inside an `extern` block — unfixed upstream), and egui/iced sit on
winit, which has no drag *source* and a text-only clipboard, so the two features this app is most
likely to be judged on (drag icons into Dolphin, paste a screenshot onto the desktop) are
impossible there.

## 0. Verified reference points

| Source | What was checked |
| --- | --- |
| `docs/window-rules.md:19-23, 314, 318-349` (driftwm) | `widget = "movable"` beats `true`; `msg move` is the sanctioned way for external desktop-icon clients to scatter icons; **booleans are sticky-on** — a later `widget = false` does nothing; widget moves never enter the session store |
| driftwm `src/handlers/xdg_shell.rs:452`, `:549`, `:646`, `:691` | `move_request`/`resize_request` refuse only *immovable* widgets; `check_grab` needs a live button grab on our surface; popups are tracked for dismissal |
| driftwm `src/config/types.rs:754-800`, `:885`, `:963`, `:1083` | rule matching (glob/`/regex/`, `title`), `WidgetKind::{Fixed,Movable}`, `widget_is_immovable()` |
| driftwm `src/ipc/mod.rs:769-841`, `:860-893`, `src/state/mod.rs:1479` | `cmd_move` moves any canvas widget (refuses pinned/fullscreen/not-on-screen-yet); `cmd_resize` refuses immovable widgets **and** anything under an interactive grab or still settling |
| driftwm `src/ipc/{protocol,client}.rs` | NDJSON over `$XDG_RUNTIME_DIR/driftwm/ipc-<WAYLAND_DISPLAY>.sock`, `DRIFTWM_SOCKET` override, `Request`/`Reply`/`Event` shapes, `WindowInfo.{id,pid,is_widget,position,size}`, `Cursor` reply carries screen **and** canvas point, `msg camera|zoom|action|bookmark` grammar |
| driftwm `docs/config.md:771-816, 932-967` | `[keybindings]` actions (`zoom-reset`, `home-toggle`, `go-to-bookmark`, `exec`, `exec-terminal`, `spawn`); mouse-binding actions are a *separate*, smaller vocabulary |
| **GTK4 probe in this sandbox** (gtk4-rs 0.11.5 / GTK 4.22.5 / rustc 1.95.0, release build, run under `weston(headless) ← driftwm 0.21.1`) | one process, three `gtk::Window`s: `app_id` `driftwm.desktop` → **`is_widget: true`**, `driftwm.desktop.dialog` and `driftwm.desktop.menu` → **`is_widget: false`** (rules matched exactly as designed); **0.00 % CPU over 12 s idle** (`/proc/<pid>/stat`), **38.9 MB RSS**, 5 threads, 674 KB binary |
| **GTK4 API surface** (`gdk4 0.11`, `gtk4 0.11`) | `gdk::Toplevel::begin_move` (C `gdk_toplevel_begin_move`, exported by `libgtk-4.so`) → `xdg_toplevel::move`; `Window::builder().decorated(false)`; `gdk::ContentProvider::for_bytes("<any mime>", …)` / `for_value(strv)` / `new_union(…)`; `gdk::Clipboard::read_async`; `gtk::DragSource::connect_prepare → Option<ContentProvider>` + `connect_drag_begin`; `gtk::Popover::{popup, set_autohide, connect_closed}`; `glib::MainContext::invoke` (cross-thread hop onto the UI loop) |
| **app_id mechanism** | GTK derives the Wayland app_id from the *process* (GApplication id, else `prgname`) at map time. `gdk_wayland_toplevel_set_application_id` exists in the C library but is not bound by gdk4-sys and is overridden at map — **[measured]** the working recipe is `glib::set_prgname(id)` → `WidgetExt::realize` → `present()`, restored afterwards |
| **cxx-Qt, for the record** | rustc 1.95.0 rejects `include!` in `extern` blocks in editions 2018/2021/2024; `cxx-qt-gen/src/writer/rust/mod.rs:68` emits `include ! (< QtCore / QObject >);` inside `unsafe extern "C++"` in *every* bridge — still true on master `9d542a1` (2026-12-02). Plain `cxx` 1.0.205 + Qt 6.11.3 + moc do build here, so Qt remains the fallback (R2 §16), just without Rust-side QObjects |

Unverified items are tagged `SPIKE`; a milestone settles each one before anything builds on it.

---

## 1. Scope

**In**: gtk4-rs in pure Rust (windows, menus, dialogs, drag, clipboard — no C++, no codegen) •
zbus for portals/`FileManager1` **and** a new `org.driftwm.Desktop` service • native driftwm IPC
client (no subprocesses in the app) • compositor-driven dragging with position saved on drag end •
config-driven menus (desktop + per-icon) with custom commands, nested submenus, icon-size and
refresh actions • clipboard **paste onto the desktop** for files *and* for text/image, the latter
through a KDE-style name dialog, reachable from menus **and** IPC • icon windows / dialogs / menu
surface under three fixed app ids • a headless `./debug.sh` compositor harness (§14.1) • Nix flake
rewrite, README, docs, CI.

**Out** (§17): wallpaper layer, launcher editor GUI, drag-onto-trash widget, multi-directory
profiles, preferences window, GSettings theme autodetection, NDJSON parity socket.

**Explicitly dropped** (decided, no revisit): cxx-Qt and any C++ UI layer (§0,
`docs/gui-framework.md`); egui/eframe and iced (no drag source, text-only clipboard); a state-schema
converter; configurable app ids; a `[mouse.on-window]` drag recipe — dragging is initiated by our own
windows and by nothing else; keeping the Python tree runnable (`driftwm_desktop/` is deleted in the
first commit — git history is the reference, this file is the map).

---

## 2. What the redesign deletes

Everything that existed because widgets used to be nailed to the canvas.

| Removed | Python today | Replacement |
| --- | --- | --- |
| Manual drag tracking, delta accumulation, anti-acceleration fixes | `widget.py:mousePressEvent/mouseMoveEvent/mouseReleaseEvent` (~100 LoC) | one `begin_move()` call (§5.2) |
| Zoom/scale compensation ("1 surface px == 1 canvas unit") | `widget.py:206-235`, commits `2335816`, `6a2ab22`, `77168b1` | compositor maps pointer→canvas |
| Per-motion `Popen("driftwm msg move …")` | `driftwm.py:move_window_async` | nothing — compositor owns the drag |
| Neighbour/cluster snapping logic and its tests | (never ours) | compositor-side, untouched |
| `ClosedHandCursor` override and press/release bookkeeping | `widget.py:216, 256-272` | nothing |
| "daemon disabled until restore" boot guard | `daemon.py:enabled`, `manager.py:_finalize_restore` | per-item `settled` state (§8) |
| `driftwm` binary as an app runtime dependency | `driftwm.py:shutil.which` | raw socket client (`driftwm msg` stays available for *user-configured* menu commands) |
| Cross-process `--reset` via state-file watching | `manager.py:_on_file_changed` | D-Bus method call (§10) |
| `QFile::moveToTrash`/`gio trash`/`kioclient` ladder | `actions.py:move_to_trash` | `trash` crate (FDO trash spec) |
| `configparser` + `shlex` .desktop parsing | `parser.py:120-190` | `gio::DesktopAppInfo` (+ `gio::AppInfo` for the open-with list) |
| `dbus-python` portal call | `actions.py:open_with` | zbus proxy |
| PyQt5 + Qt5 Wayland, and the `.desktop`-doubled app id hack | `widget.py`, `config.py` | GTK4 in Rust; per-window app id via the guard in §7 |
| v1 state file tolerance | `state.py` | schema v2 only |
| `desktop_launchers.py` + `driftwm-desktop` python wrappers | root | cargo binary |

Net: ~700 LoC of gesture/IPC plumbing collapses to ~150 LoC of position syncing, and the whole
program is one language.

---

## 3. Architecture

```
                    ┌───────────────────────── driftwm (compositor) ─────────────────────────┐
                    │ widget = "movable": icons are canvas furniture that can be moved.      │
                    │ drag / gesture / nudge / msg move → canvas position (Y-up, frame centre)│
                    └───────▲──────────────────────────────────────────────▲─────────────────┘
   begin_move()             │                       NDJSON: State / Subscribe / Cursor / Move
 (xdg_toplevel.move)        │                                                │
┌───────────────────────────┴──────────────┐        ┌───────────────────────────┴──────────────┐
│ GTK main context (glib)                  │        │ driftwm client (Rust thread)             │
│ icon windows · popover menus · dialogs · │        │ • one-shot requests (own connection)     │
│ DragSource · Clipboard · IconTheme ·     │◄──────►│ • long-lived subscriber                  │
│ Pango metrics — all Rust, no C++         │ invoke │ • never writes geometry under a live drag │
└───────────────────────▲──────────────────┘        └───────────┬──────────────────────────────┘
                        │                                        │ StateInfo snapshots
      ┌─────────────────┴────────────────────────────────────────▼────────────────┐
      │ Rust core: app · item store · position store · grid · sizes · menus       │
      │ config/menu_spec (TOML) · menu/builtin (action registry) · menu/dynamic   │
      │ fs/actions · fs/paste · fs/watcher · i18n · driftwm-actions-via-exec      │
      └────────▲────────────────────────────────────────▲─────────────────────────┘
               │ glib::MainContext::invoke              │
   ┌───────────┴───────────────┐         ┌──────────────┴──────────────────────┐
   │ zbus thread (zruntime)    │         │ org.driftwm.Desktop — our own IPC   │
   │ portal OpenURI(ask=true), │         │ name ownership = single instance    │
   │ FileManager1.Show*        │         │ ⇄ CLI subcommands / driftwm `exec`  │
   └───────────────────────────┘         └─────────────────────────────────────┘
```

### 3.1 Repository layout

```
Cargo.toml  Cargo.lock          # no build.rs: gtk4-rs needs pkg-config only
assets/menu.default.toml        # compiled-in default menus (§9.5, §9.6)
assets/locales/{en,pl}.json     # UI strings, JSON catalogues kept
src/
  main.rs cli.rs app.rs error.rs
  config/
    mod.rs                      # TOML: [desktop], [grid], [menu] settings
    menu_spec.rs                # Menu/Item deserialisation + validation + cycles
    default.rs                  # include_str!("../../assets/menu.default.toml")
  driftwm/
    protocol.rs                 # vendored wire types (SPDX header + rev comment)
    client.rs subscriber.rs     # NDJSON client, subscribe loop, classified retry
  model/
    item.rs store.rs            # DesktopItem, scan/diff, name → window
    position.rs grid.rs         # PositionStore (schema v2), camera grid maths
    size.rs                     # icon size presets + per-item overrides
    entry.rs mime.rs            # gio::DesktopAppInfo + actions, MIME→icon-name chains
  menu/
    mod.rs                      # MenuEntry tree builder (spec + context → entries)
    render.rs                   # Vec<MenuEntry> → gio::Menu + SimpleActionGroup (D7)
    builtin.rs                  # action registry (fixed ids → handler)
    dynamic.rs                  # submenus: applications, open_with, icon_size…
    exec.rs                     # placeholder expansion, sh -c / argv spawn
  fs/
    actions.rs                  # launch/trash/delete/rename/properties/reveal/terminal
    paste.rs                    # clipboard → desktop (§6.1)
    clip.rs                     # content providers: copy/cut payloads, uri-list, image
    watcher.rs                  # notify (inotify) → diff events
  ipc/
    service.rs command.rs       # org.driftwm.Desktop, shared Command enum
  ui/
    mod.rs                      # gtk::init, AppIdGuard, main-context bridge, quit
    icon_window.rs              # the per-icon gtk::Window
    menus.rs                    # PopoverMenu popup + free-window fallback (D7)
    dialogs.rs                  # rename / confirm / save-as / app chooser / properties
    i18n.rs                     # JSON catalogues, {key} substitution
tests/
  fixtures/*.json fake_compositor.rs   # §14.2 scripted driftwm IPC server
  live_compositor.rs                   # #[ignore]d, needs a real driftwm session
config.example.toml
debug.sh                               # §14.1: weston(headless) ← driftwm ← app harness
debug/driftwm.toml                     # the exact rules we document, used by the harness
package.nix flake.nix docs/{configuration.md,window-rules.md,ipc.md,development.md,gui-framework.md}
```

No `cpp/`, no `build.rs`, no moc, no codegen step: `cargo build` is the whole build.

---

## 4. GTK 4 decisions

GTK **4.22.5** (nixpkgs), gtk4-rs **0.11** with the `v4_14` feature (whatever the API we use needs),
rustc **1.95.0**. Measured numbers behind these choices are in §0 and `docs/gui-framework.md`.

### D1 — GTK in Rust, mechanism still separated from policy

The C++/Rust split in the earlier revision existed only because Qt's widgets were unreachable from
Rust. With gtk4-rs that constraint is gone, so the split becomes a module boundary inside Rust:
`ui/` touches widgets and nothing else; everything that *decides* lives in `model/`, `menu/`, `fs/`,
`ipc/`, `config/` and is unit-testable without a display.

```rust
// src/ui/mod.rs — the whole UI contract of the core, no widget types leak out of ui/.
pub trait UiHandle: Send + Sync + 'static {
    fn apply(&self, view: ItemView);                    // create-or-update an icon window
    fn close(&self, id: ItemId);
    fn set_hovered(&self, id: ItemId, hovered: bool);
    fn popup_desktop_menu(&self, ctx: MenuContext);     // D7: popover at the cursor
    fn popup_icon_menu(&self, id: ItemId, ctx: MenuContext);
    fn ask_text(&self, req: AskText) -> oneshot::Receiver<Option<String>>;
    fn confirm(&self, req: Confirm) -> oneshot::Receiver<bool>;
    fn choose_app(&self, req: ChooseApp) -> oneshot::Receiver<Option<AppId>>;
    fn toast(&self, msg: String);                       // transient status, no modal
    fn quit(&self);
}

// Events the widgets send back — the only way into the core.
pub enum UiEvent {
    Activated { id: ItemId, double: bool },
    ContextMenu { id: Option<ItemId>, screen: (i32, i32) },
    DragBegin { id: ItemId },                            // before begin_move()
    MenuInvoked { token: MenuToken },
    MoveGrabbed { id: ItemId },                          // begin_move() accepted
    DialogAnswered { id: DialogId, answer: DialogAnswer },
}
```

Every `UiHandle` method hops onto the GLib main context (`glib::MainContext::invoke`, verified
present in glib-rs) so no thread but the UI thread touches a widget. Events come back over an
`mpsc::Sender<UiEvent>`; the core never holds a widget reference — windows are addressed by
`ItemId`/`DialogId`, and `ui/` keeps the `HashMap<ItemId, gtk::Window>`.

**Idle behaviour is a design requirement, not an optimisation.** GLib's main loop blocks in `poll()`
until an event arrives: measured **0.00 % CPU over 12 s** with three windows mapped. Therefore no
timers that tick while nothing happens (§5.2's debounce timers are `glib::Timeout` sources created
on demand and destroyed when they fire — no polling loop, no 16 ms heartbeat).

### D2 — build with cargo, discover GTK with pkg-config

```nix
nativeBuildInputs = [ pkg-config wrapGAppsHook4 gobject-introspection ];
buildInputs       = [ gtk4 librsvg hicolor-icon-theme adwaita-icon-theme ];
# gtk4-rs links through pkg-config only: no qmake, no cmake, no moc, no cxx codegen.
```

`cargo test`, `clippy`, `rustfmt` and `rust-analyzer` all work on the real code because there is no
generated bridge. Tests that need a display run inside the harness (§14); everything else runs
headless. `GTK_A11Y=none` in the debug harness (atspi has no bus here); production keeps a11y on.

### D3 — the icon window

One `gtk::Window` per item:

```rust
let w = gtk::Window::builder()
    .title(&item.name)                 // driftwm's per-window title, used by rules & IPC
    .decorated(false)                  // no CSD, no titlebar
    .resizable(false)                  // compositor resize margins can't fatten an icon
    .build();
w.set_size_request(width, height);     // both axes, from Pango metrics (§6)
```

Layout: a vertical `gtk::Box` (icon `gtk::Image` + label `gtk::Label`, `justify=Center`,
`ellipsize=NONE`, `max_width_chars=-1` so text never truncates) with `set_size_request` on the
window so the label defines the width. Hover highlight from the theme: add/remove the
`css-class` `desktop-icon-hover` on the box and ship ~10 lines of CSS with `gtk::CssProvider`
(priority `FALLBACK`) so the *user's* theme still supplies colours.

Input: one `gtk::GestureDrag` (threshold from `[desktop] drag_threshold_px`) for the move grab, one
`gtk::GestureClick` for press/release/right-click, and `gtk::EventControllerMotion` for hover —
the gesture pair is what keeps click, double-click (`is_triplet` / our own `launch_debounce_ms`)
and drag mutually exclusive without hand-written state.

### D4 — app ids: one guard, three fixed values

Window-rule booleans are sticky-on, so a dialog can never be "un-widgeted" by a second rule — it
needs a different app_id. GTK derives the Wayland app_id from the **process** at map time, so the
guard names the process per window, around realize:

| Kind | app_id (hard-coded, not configurable) | Behaviour |
| --- | --- | --- |
| Desktop icons | `driftwm.desktop` | matches the user's `widget = "movable"` rule |
| Dialogs (rename, confirm, chooser) | `driftwm.desktop.dialog` | ordinary window: title bar, focus, above, in Alt-Tab |
| Menu window (D7 fallback) | `driftwm.desktop.menu` | focusable, closes on focus-out/Escape/click-away |

```rust
/// RAII: GTK fixes a surface's app_id from prgname when the surface is created,
/// so we name the process only for the duration of realize+present. [measured]
pub struct AppIdGuard { previous: Option<String> }

impl AppIdGuard {
    pub fn new(id: &'static str) -> Self {
        let previous = glib::get_prgname().map(|s| s.to_string());
        glib::set_prgname(Some(id));
        Self { previous }
    }
}
impl Drop for AppIdGuard {
    fn drop(&mut self) { glib::set_prgname(self.previous.as_deref()); }
}

// usage — order matters: realize creates the wl_surface, present maps it.
let _guard = AppIdGuard::new(AppId::DIALOG.id());
gtk::WidgetExt::realize(&window);
window.present();
```

`gdk_wayland_toplevel_set_application_id` is exported by `libgtk-4.so` but returns void and GTK
overwrites the value at map — measured. The guard is therefore the mechanism, and `doctor` (§10)
re-asserts all three ids through `driftwm msg state` forever after, so a GTK change that breaks it
fails loudly instead of silently turning dialogs into unmovable canvas furniture.

Our own window filter is `app_id == "driftwm.desktop" && is_widget && pid == std::process::id()`
(`WindowInfo.pid` comes from socket credentials) — never `starts_with`.

### D5 — threads

* **GTK main context** — owns every widget; nothing else touches one.
* **`driftwm` thread** — subscriber connection + one-shot requests; pushes snapshots into the core.
* **`zbus` thread** — its own runtime (`zruntime` 0.2.4, single-threaded, because zbus 6 removed the
  blocking API); portals and the exported `org.driftwm.Desktop` service live here.
* **`watcher` thread** — `notify` inotify.
* **Into the UI loop** — `glib::MainContext::invoke(f)` (thread-safe, wakes the loop, runs `f` on the
  UI context). No eventfd, no `QSocketNotifier` equivalent, no timer polling.
* Menu `exec` commands: `spawn`ed detached (`sh -c`), never awaited; failure logged with the command.
* Async work (clipboard reads, paste, trash, portals) uses `glib::MainContext` task APIs or the
  worker threads above; the UI thread never blocks on I/O.

### D6 — clipboard and drag: content providers, not MIME ladders

GDK's content providers are the analogue of a MIME-data container, and they do accept arbitrary MIME
types — this is what makes §6.1 possible at all:

| need | GTK4 API |
| --- | --- |
| offer a file list with the KDE cut flag | `ContentProvider::new_union(&[ ContentProvider::for_value(&strv /*text/uri-list*/), ContentProvider::for_bytes("x-special/gnome-copied-files", b"copy:file:///a\n") ])`, then `gdk::Clipboard::set_content(&provider)` |
| read whatever the clipboard holds | `clipboard.content()` → `formats()` (probe) → `clipboard.read_async(&["x-special/gnome-copied-files"], …)` / `read_value_async::<Vec<String>>()` / `read_async(&["image/png"], …)` |
| drag URIs out (acceptance #6) | `gtk::DragSource` on the icon window: `connect_prepare → Some(ContentProvider::for_value(&strv))`, `set_actions(COPY \| LINK)`, `connect_drag_begin` to set the drag icon (`set_icon`) |
| drop onto the desktop window (if any) | `gtk::DropTarget` for `text/uri-list` |
| text/image to and from | `ContentProvider::for_bytes("image/png", …)`, `for_value(&glib::GString)` |

`SPIKE (M6)`: verify `x-special/gnome-copied-files` and `text/uri-list` round-trip against Dolphin
and Nautilus (offered *and* consumed), and that a screenshot tool's `image/png` offer is readable
through `read_async`. Fallback if GTK's built-in (de)serializers fight us: implement the
`ContentSerialize`/`ContentDeserialize` traits by hand, or drive the clipboard through
`wl-clipboard-rs`/`wayland-client` on the same display connection.

### D7 — menus: `gio::Menu` model + `gtk::PopoverMenu`, free-window fallback

`GtkModelButton` is not bound in gtk4-rs 0.11, so menus are built the way GTK wants them: a **menu
model** plus a **scoped action group**. That fits this plan exactly, because menu content is already
data (§9) — the engine flattens the spec to `Vec<MenuEntry>` (pure Rust, unit-tested) and then:

```rust
// src/menu/render.rs — one gio::MenuItem per MenuEntry, no widget code involved.
let item = gio::MenuItem::new(Some(&entry.label), Some(&action_name));
item.set_icon(Some(&gio::ThemedIcon::new(&entry.icon_name)));   // §9.2 `icon`
item.set_submenu(Some(&submodel));                              // nested (§9.1/§9.5)
// visibility & sensitivity ride on the action, which is what PopoverMenu renders:
// hidden-when="no-action" / "action-disabled", radio/check marks from action state.
let action = gio::SimpleAction::new_stateful(&action_name, None, &token_variant);
action.set_enabled(entry.enabled);                              // greyed out, not hidden
action.connect_activate(clone!(tx => move |_, _| tx.send(UiEvent::MenuInvoked { token }).ok()));
```

Radio icon-size entries use stateful actions with a target value (§6), so the check mark is the
theme's business, not ours. Separators are `gio::Menu::append_section`. Headers are labels with no
action (`"label"` only, which `PopoverMenu` renders as a section heading).

* **Both menus are popups, anchored to a helper surface of our own.** `gtk::Popover` is an
  `xdg_popup` on Wayland, which driftwm tracks for dismissal (`handlers/xdg_shell.rs:691`), so
  `set_autohide(true)` gives Escape, focus-out and click-away for free and the compositor draws
  no frame. The canvas has no widget of ours, so the desktop menu opens from a 1×1 window parked
  at the requested canvas point — titled `driftwm-desktop-menu-*`, so a window rule can reach it.
* **Not parented to the icon** (this is where the plan was wrong). The obvious parent for an
  icon's menu is the icon's own window, and the icon windows are `widget = "movable"` —
  compositor furniture that will not be given keyboard focus. An autohide popover grabs the
  pointer, the grab is refused for an unfocusable parent, and GTK pops the menu straight back
  down: it opens and draws nothing at all. Measured against a nested driftwm. So an icon's menu
  uses the same owned 1×1 anchor, moved to the icon's cell, which is where the menu should appear
  anyway. A window rule must not make `driftwm.desktop.menu` unfocusable or this bug returns.
* **Submenus are pages, not nested popups.** A popup inside a popup is a second grab on a canvas
  the compositor owns; `ui::menus::pages` turns each level of the row tree into a named page of
  one `gtk::Stack`, with a Back row named for the page it leads to. Depth is then free.
* **SPIKE (M4) — done.** Confirmed against a headless driftwm with a GL renderer: a popover on a
  mapped 1×1 parent renders, follows the parent when the compositor moves it, and closes itself.
  An earlier attempt failed with `surface missing from known popups`, which was ours: the helper
  window was mapped at `0x0`, so there was no surface for a positioner to hang anything off. The
  real-window shell (`ui/menus.rs::popup_free`) remains as the fallback when there is no
  compositor socket to place anything with, and shares `page_stack` with the popup so a row
  cannot behave differently between the two.

### D8 — icons, MIME, text metrics

* Icon candidates per item (§12 "MIME-themed icons with fallback chains") are resolved in this order:
  `.desktop` `Icon=` (themed name or absolute path) → `gio::ContentType::icon()` for the file's MIME →
  generic per-kind names (`text-x-generic`, `folder`, `image-x-generic`) → `gtk::Image::set_from_icon_name`.
  Lookup through `gtk::IconTheme::lookup_icon` with `&[&suffix]` chains so `-symbolic` and size
  variants are considered; missing icons log once per name, not per frame.
* SVG comes through librsvg (a GTK build dependency); Nix must ship the pixbuf loader cache —
  `wrapGAppsHook4` + `librsvg` do that (§15).
* Sizes: `gtk::Image::set_pixel_size(px)` for the four presets (§6), no re-encoding.
* Metrics: Pango (`pango::Layout` from the widget's pango context → `pixel_size()`) to size the
  window from the label; theme fonts come from the user's GTK settings, so label metrics follow the
  theme without us configuring anything.
* MIME for `Open With`: `gio::ContentType::guess` + `gio::AppInfo::all()` filtered by
  `supported_types()`, with `gio::AppInfo::launch_uris` as the local fallback behind the portal.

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

### 5.2 D9 — the whole drag protocol in four steps

1. **press** — `GestureClick::pressed` records the position and the button; nothing else.
2. **motion past threshold** — `GestureDrag::drag_begin` (GTK applies its own drag threshold; we
   tune it with `[desktop] drag_threshold_px`) → `UiEvent::DragBegin` → `begin_move()`:

```rust
// src/ui/icon_window.rs — hand the pointer to the compositor, then let go completely.
if let (Some(seat), Some(ptr)) = (display.default_seat(), display.default_seat().and_then(|s| s.pointer())) {
    if let Ok(toplevel) = window.surface().and_then(|s| s.downcast::<gdk::Toplevel>().ok()) {
        toplevel.begin_move(&ptr, 1 /* left */, 0.0, 0.0, gtk::gdk::CURRENT_TIME);
    }
}
```

   `begin_move` sends `xdg_toplevel::move` with the last input serial; driftwm's `move_request` bails
   **only** for immovable widgets (`handlers/xdg_shell.rs:452`), so a `widget = "movable"` icon
   enters the compositor's move grab. `check_grab` only checks the grab belongs to our client, which
   the press guarantees. Threshold-based (rather than press-time) keeps click and double-click
   reaching us: a grab started on press would swallow the release and break launch-on-double-click.
3. **driftwm does everything else** — pointer→canvas mapping at any zoom, the actual move, widget↔widget
   snapping, cluster carry-along, the settle animation. We compute nothing and hold nothing; during
   the grab the client gets no motion events at all.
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
* Widgets never enter driftwm's session store, so **our state file is the only durability layer**
  for icon positions.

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

| Preset | Icon px | Label scale | Window basis |
| --- | --- | --- | --- |
| `sm` | 32 | 0.85 | `max(icon+20, text+20) × icon+label+margins` |
| `md` | 48 | 1.00 | default |
| `lg` | 72 | 1.15 | |
| `xl` | 96 | 1.30 | optional preset |

* The label font is the theme's, scaled by the preset (`PangoAttributes`/`gtk::CssProvider` on the
  label, not a hard-coded family), so sizes stay coherent with the user's fonts.
* Changing size → relabel, remeasure with Pango, `set_size_request` + `queue_resize`, write the new
  frame centre for the same top-left anchor (so the icon doesn't drift), persist.
* Reachable three ways, all the same code path: **per-icon menu** submenu `Icon Size ▸`
  (check-marked radio actions), **desktop menu** applying to all icons, and **IPC**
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

What the clipboard holds decides the behaviour. Probing happens on the UI thread (it needs the
`gdk::Clipboard` for that display) and the copying itself on a worker:

| Clipboard offers | Action |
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

`SPIKE (M5)`: `x-special/gnome-copied-files` fidelity both ways (D-§0 lists the fallbacks).

---

## 7. Windows: three fixed app ids

See D4 for the mechanism and the measurement. Summary:

| Kind | app_id | Behaviour |
| --- | --- | --- |
| Desktop icons | `driftwm.desktop` | matches the user's `widget = "movable"` rule |
| Dialogs | `driftwm.desktop.dialog` | ordinary window: title bar, focus, above, in Alt-Tab |
| Menu window (D7 fallback) | `driftwm.desktop.menu` | focusable, closes on focus-out/Escape/click-away |

* Icons measured `is_widget: true`, dialog and menu `is_widget: false` against a real driftwm.
* Every window is created through `AppIdGuard`, so no icon can inherit the wrong id and there is no
  user setting to get wrong.
* `driftwm-desktop doctor` asserts the three ids via `driftwm msg state` and reports any drift
  (including a GTK version that changes the app_id source).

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
* Nested menus are flattened into `Vec<MenuEntry>` with a `path`, then rendered into a `gio::Menu`
  model (D7), so menu building is pure Rust and unit-testable — no display needed for these tests.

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
show_hidden = false          # dotfiles are skipped like every other desktop; toggle at runtime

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

* `apps` — installed `.desktop` entries, from XDG application dirs (`gio::AppInfo::all()`,
  `should_show()`): `[menu.apps] categories = ["Utility","Development"]`, `limit = 25`,
  `show_icon = true`, `recent = true` (launch frequency kept in a small
  `~/.local/state/driftwm-desktop/launches.json`), `filter_key = true` (type-ahead).
* `open_with` — apps for the target MIME, portal first with `gio::AppInfo` data as fallback.
* `icon_size` — the radio submenu from §6, checked against current state (stateful actions).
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
Rendering is `PopoverMenu` + scoped actions (D7) with the `driftwm.desktop.menu` real-window fallback
behind the same `Vec<MenuEntry>`; either way the menu closes on Escape, focus-out or a click
elsewhere.

---

## 10. Our own IPC (`org.driftwm.Desktop`)

**D10 — zbus session service; name ownership *is* single-instance.**

* `org.driftwm.Desktop` @ `/org/driftwm/Desktop`, interface `org.driftwm.Desktop`. Failing to acquire
  the name means an instance is up: the CLI forwards the command and exits. (Replaces the
  state-file-watching `--reset` hack and any `single-instance` crate.)
* One `Command` enum is the contract for D-Bus, the CLI and (M8) an optional NDJSON socket mirroring
  driftwm's style.
* Handlers run on the zbus thread and hop onto the UI context with `MainContext::invoke`; anything
  that answers a caller uses a `oneshot` back to the zbus thread, so no awaited work blocks the UI.

| Method / CLI | Args | Effect |
| --- | --- | --- |
| `Menu` / `menu` | `--at cursor\|canvas\|screen`, `x`, `y`, `--target FILE` | open desktop menu (§9.6, rendered per D7); `cursor` (default) resolves via `Request::Cursor` |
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
new forms. (`watch` is why GTK must be initialisable without a compositor for CLI subcommands: only
`run`/`menu`/`paste`-style UI paths call `gtk::init`; the rest stay GTK-free.)

---

## 11. State file — schema v2 only

`$XDG_STATE_HOME/driftwm-desktop.json`, atomic temp-file + rename. **No v1 compatibility reader**: an
unrecognised or missing file starts an empty store (logged at `info`), and positions are rebuilt by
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
| `daemon.py` | 162 | `driftwm/subscriber.rs` + `model/position.rs` | thread+lock+timers → one stream consumer with debounce (no polling loop at all) |
| `widget.py` UI | ~260 | `ui/icon_window.rs` | `gtk::Window` + `Box` + `Image` + `Label`, gestures, hover css, Pango sizing |
| `widget.py` drag | ~100 | *deleted* | `begin_move()` (§5.2) |
| `widget.py` menu | ~110 | `menu/{mod,build,dynamic}.rs`, `ui/menus.rs` | hard-coded `QMenu` → spec-driven `gio::Menu` + `PopoverMenu` |
| `actions.py` | 274 | `fs/{actions,paste,clip}.rs`, `ui/dialogs.rs` | `trash`, zbus portals, GDK content providers |
| `parser.py` | 207 | `model/{entry,mime}.rs` | `gio::DesktopAppInfo` (+ actions) and `gio::ContentType`; icon candidate chain kept |
| `i18n.py` | 56 | `ui/i18n.rs` | JSON catalogues stay (translation PRs stay trivial); `{key}` substitution |
| `desktop_launchers.py`, wrappers | 28 | deleted | cargo binary |

Behaviour worth keeping: MIME-themed icons with fallback chains, `.desktop` `Actions=`, launch
debounce, text-width autosizing without ellipsis, cut/copy with the KDE cut flag, rename in place,
trash vs. permanent delete with confirmation, properties, Open With (portal first), inotify add/remove/
change, camera-anchored grid, Ctrl/Shift+drag export to external apps.

---

## 13. Milestones

| # | Deliverable | Exit criteria | Est |
| --- | --- | --- | --- |
| **M0** | Skeleton + harness + Nix + CI | `nix build` → binary; `./debug.sh smoke` boots weston+driftwm and one of our windows shows up with `app_id == "driftwm.desktop"`, `is_widget: true` asserted from `msg state --json` + a screenshot; the dialog window asserts `app_id == "driftwm.desktop.dialog"` and `is_widget: false`; Python tree deleted; fmt/clippy/tests in `nix flake check` | 2 |
| **M1** | **SPIKE: client-initiated drag + save** | plain left-drag moves one icon at zoom 0.4/1/2 via `begin_move()` (no `alt`), double-click still launches; final position read back and persisted within 300 ms of drag end (asserted with `./debug.sh msg move --id <n>` against the app's own IPC move path, plus a screenshot); press-vs-drag gesture decision recorded in `docs/development.md`; nothing in the diff computes a coordinate | 1 |
| **M2** | driftwm client + fake compositor | protocol serde round-trips vs `tests/fixtures/*.json`; `state/cursor/move/subscribe` pass against `tests/fake_compositor.rs`; classified retry covered by tests | 2 |
| **M3** | Icons + model | icons for a dir with themed icons and Pango-autosized labels, hover, inotify diff, camera-anchored grid, `settle` machine | 3 |
| **M4** | Position store + sizes + menu surface | drag/alt-drag/gesture/`msg move` all recorded; boot race impossible; `rearrange`/`reset`/`restore`; icon size presets + per-item override with re-anchor; **anchored `PopoverMenu` verified against headless driftwm (placement + auto-close without a grab), or D7's `driftwm.desktop.menu` fallback taken and recorded** | 2 |
| **M5** | Menu engine + config file | TOML menus parsed/validated/hot-reloaded; default asset drives both menus; built-in ids implemented; `exec` with placeholders; `config check`; nested submenus incl. dynamic `apps`; **clipboard content providers round-trip `x-special/gnome-copied-files` + `text/uri-list` against a real file manager** | 4 |
| **M6** | File ops + dialogs | per-icon menu functional end-to-end (launch, actions, open with, cut/copy/paste, rename, trash, delete, properties, reveal, terminal here); dialogs confirmed non-widget (`msg state`); drag-out of a URI into an external app produces `text/uri-list` | 3 |
| **M7** | Our IPC + doctor | `org.driftwm.Desktop` callable from CLI; second instance forwards and exits; canvas right-click opens the menu through a driftwm binding; `doctor` + `status` ship (doctor asserts ids, socket, config, rule, optional binaries, RSS/CPU sanity) | 2 |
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
    `msg state` (three distinct app ids, asserted by `doctor`).
13. `--lang pl` covers menus, dialogs, and `--help` epilogues; missing keys fall back to English.
14. Idle CPU ≈ 0 %; no growth over 1000 synthetic state events (fake compositor). Reference point:
    the GTK4 probe measured 0.00 % / 38.9 MB with three windows.
15. Paste: files land in the desktop dir (copy, and move when the clip is cut) with `name (2).ext`
    collision handling; a clipboard image and plain text each prompt **once** for a filename and write
    the right bytes; `driftwm-desktop paste` from a driftwm keybinding behaves identically.
16. Dotfiles are absent by default; `show_hidden = true` (config edit, `toggle_hidden` menu action, or
    `driftwm-desktop toggle-hidden`) makes them appear, and the setting persists across restarts.
17. `./debug.sh smoke` passes with no monitor attached: stack up, `is_widget: true` count matches the
    fixture, screenshot written, teardown leaves nothing running.

### 13.2 Verified against the nested stack, and what each one exposed

Every item above that can be checked without a hand on a mouse has been, against weston(headless,
GL) ← driftwm ← this desktop. Four of them contradicted the code as written:

| Check | Result |
| --- | --- |
| 3 `driftwm msg move …` persists | passes; the state file records the point the compositor was asked for and restart agrees |
| 11 the menu opens at the asked canvas point | **failed** — `place_menu` drained a snapshot mailbox that was already empty, so no menu had ever been placed; it opened wherever driftwm chose |
| 11 the menu is a surface, not a window | a popup now: `menu --icon notes.txt` draws the menu and the canvas still holds six windows |
| 12 dialogs take focus and close | `./debug.sh dialogs` presses Open With's rows, Cancel, Rename's accept and Create Shortcut's accept; each answers with the right type of value and leaves no surface behind |
| 9 icon size from the CLI | passes; `default_size` persists and overrides `[desktop] icon_size` when a state file exists |
| — sorting | **failed** — see §18.1: `SortByName` folded into `rearrange`, whose comparator was "is a directory" over `HashMap` keys |
| — "Open With" contents | **failed** — the list came only from `all_for_type`, which is empty without `mimeinfo.cache` |
| — spurious startup warnings | the config watcher warned about a config directory it never created; now it creates it and stays quiet |

`SIGTERM` and `SIGINT` save and exit (the flag-with-no-poller problem in §18.1), a stress run of
menus, open-with, selection, all four sorts and a hide/show cycle produces **no GLib criticals**,
and no `GListStore` or `GtkListView` remains anywhere in the tree to produce the old one.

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
| `state` / `msg …` | `driftwm msg` against the debug instance — assert widget count, positions, sizes, app ids |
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
* **A session bus.** Portals and our own `org.driftwm.Desktop` need one and a headless sandbox has
  none, so the script starts a private `dbus-daemon` and exports its address — which also makes
  single-instance forwarding testable without a desktop session.

GTK-specific environment the harness sets (all learned here): `GSK_RENDERER=cairo` (no GPU: the
Vulkan/GL renderer probes and warns otherwise), `GTK_A11Y=none` (no atspi bus), `GDK_BACKEND=wayland`
(never X11), and `XDG_DATA_DIRS` including the icon themes so themed icons resolve.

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
  None of these construct a widget (§D1), so they run in plain `cargo test` with no display.
* **Property** (`proptest`) — `grid → centre → grid` idempotence; size change keeps the top-left anchor.
* **GTK side** — tests that must touch `IconTheme`, Pango metrics or content providers run inside the
  harness (`eval "$(./debug.sh --print-env)" && cargo test -- --ignored`), which gives them a real
  Wayland display; nothing pretends an offscreen platform exists.
* **Live, `#[ignore]`d** (`live_compositor.rs`) — spawn/move/read-back/destroy against real driftwm:
  the same command runs the whole suite against the headless stack, no monitor required
  (pointer-driven cases excluded).
* **`doctor` is a shipped test** — socket reachable, rule present and exact, the three app ids distinct
  and mapped as intended, state file writable, menu config valid, optional binaries present. First
  thing asked for in bug reports.
* **CI** (`nix flake check`) — fmt, clippy `-D warnings`, nextest, `cargo doc`, package build, plus a
  smoke run of `--help`, `config check`, `status` with no compositor (must exit gracefully — the CLI
  paths that do not call `gtk::init`).

---

## 15. Nix packaging

`rustPlatform.buildRustPackage` (crane if rebuild latency hurts; §3.1 works with both):

```nix
nativeBuildInputs = [ pkg-config gobject-introspection wrapGAppsHook4 ];
buildInputs       = [ gtk4 librsvg ];           # librsvg = SVG theme icons
cargoHash         = lib.fakeHash;               # `nix build` prints the real one
preCheck          = ''export GDK_BACKEND=wayland GTK_A11Y=none'';
# No codegen step at all: cargo build is the build. Tests that need a display are #[ignore]d and
# run inside ./debug.sh (§14.2), so `nix flake check` never wants a compositor.
```

* Runtime deps: `xdg-utils` (fallback opener) + icon themes (`hicolor-icon-theme`,
  `adwaita-icon-theme`) + `glib-networking`/dconf only if a theme needs them. **No** Python/PyQt, no
  Qt, no `dbus-python`, and no hard dependency on the `driftwm` binary — user-configured `exec` menu
  commands may want it, and `doctor` says so.
* `wrapGAppsHook4` sets `XDG_DATA_DIRS`, the GDK pixbuf loader path (SVG icons) and the gsettings
  schema path; set `GDK_BACKEND=wayland` in the wrapper. Install `driftwm-desktop.desktop` so the app
  id resolves to an icon elsewhere (and so GTK's own app-id → desktop-file lookup succeeds).
* Data to `$out/share/driftwm-desktop/{locales/*.json,menu.default.toml}` with `include_str!`
  fallbacks, so `cargo run` from a source tree works and locale/menu PRs need no rebuild.
* Flake: `packages.default`, `apps.default`, `overlays.default`,
  `checks.{fmt,clippy,test}`, `devShells.default` (rustc, cargo, pkg-config, `gtk4`, `librsvg`,
  `hicolor-icon-theme`, `adwaita-icon-theme`, `gsettings-desktop-schemas`, `driftwm` for manual
  session tests, `weston`, `cargo-nextest`, `rust-analyzer`), `nixosModules.default` with
  `services.driftwm-desktop.{enable,package}` plus a generated note rendering the recommended
  `widget = "movable"` rule (driftwm owns its config; we don't write into it).

---

## 16. Risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| GTK changes how it derives the Wayland app_id (today: prgname at map) | wrong rules match, dialogs become unmovable furniture | mechanism is one `AppIdGuard` (D4); `doctor` asserts all three ids via `msg state`; measured on 4.22.5; fallback = hand-written FFI for `gdk_wayland_toplevel_set_application_id` + set it before realize |
| `PopoverMenu` mis-placed, clipped, or never auto-closes without a seat grab | desktop menu unusable | D7 verified-in-scope spike in M4; same entry list drives the `driftwm.desktop.menu` real-window fallback |
| `x-special/gnome-copied-files` / uri-list fidelity through GDK content providers | cut/paste fidelity, §6.1 | M5 spike against Dolphin/Nautilus; fallbacks: custom `ContentSerialize`, or `wl-clipboard-rs`/`wayland-client` on the same display |
| GTK's Vulkan/GL renderer misbehaving on a GPU-less session | no icons painted, noisy logs | `GSK_RENDERER=cairo` in the harness and in the wrapper option; documented, switchable |
| GTK4 draws CSD/resize handles on decorated windows | dialog geometry differs from driftwm's frame maths | icons use `decorated(false)`; dialogs are ordinary windows and driftwm's rule gives them decoration; sizes asserted from `msg state` in M6 |
| glib main context + zbus runtime + driftwm thread interactions | deadlock or missed wakeups | one direction only: threads → `MainContext::invoke`, never the reverse; UI never awaits I/O; `zruntime` keeps zbus single-threaded |
| Config-driven menus can be misconfigured | broken menu | strict local validation, `config check`, compiled-in default always available, errors name the exact index |
| `exec` commands run arbitrary programs | surprise, stalls | detached, unawaited, logged, `timeout_sec` for logging only; `%`-code typos rejected before any shell sees them |
| Writes under a live drag are lost (`move` silently, `resize` loudly) | lost placements | §5.3 debounce + classified retry |
| Upstream IPC drift (no version negotiation) | silent breakage | tolerant serde, loud one-time warnings, `doctor`, fixture refresh on every driftwm bump |
| Icon themes missing or mismatched under Nix | ugly icons | `wrapGAppsHook4` + explicit icon themes + librsvg; `[desktop] icon_theme` override |
| N surfaces (one per icon) | memory/startup | measured 38.9 MB with 3 windows; `Status` reports the count; batch `present()` after placement if it flickers |

---

## 17. Follow-ups

Wallpaper/canvas layer · `.desktop` launcher editor GUI · drag-icon-onto-trash target ·
preferences window · per-directory profiles · `ext-workspace`/bookmark-aware UI · `import` from other
launchers · GSettings/kdeglobals icon-theme detection · NDJSON parity socket · menu `recent` ranking
beyond the small launches counter · an alternative raw-`wayland-client` icon surface (no GTK) if the
footprint ever matters more than the native theme.

---

## 18. Settled decisions

| Question | Decision |
| --- | --- |
| GUI stack | **GTK 4 via gtk4-rs, pure Rust, no C++** — evidence and the alternatives measured in `docs/gui-framework.md`; cxx-Qt dropped because rustc 1.95 rejects its generated `include!` (unfixed upstream); egui/iced dropped because winit has no drag source and their clipboards are text-only |
| Fallback ladder if GTK fails a spike | Qt 6 with a plain `cxx` bridge (C++ shell, no Rust-side QObjects) → raw `wayland-client` icon surfaces |
| Canvas menu rendering | **`gtk::Popover`** — a real `xdg_popup` — anchored to a 1×1 window of our own that the compositor places. Submenus are pages, not nested popups. Measured, not assumed: see D7 |
| Icon size presets | `sm/md/lg/xl` = 32/48/72/96 accepted, `md` as the default (§6) |
| Icon app_id | stays **`driftwm.desktop`** — compatible with existing users' rules and the current README; the auxiliary ids are `driftwm.desktop.dialog` and `driftwm.desktop.menu`; mechanism = `AppIdGuard` (D4) |
| Polling fallback for state | **none**. The subscription is a hard requirement; no `--no-subscribe` flag, no `msg state` polling |
| Dotfiles | respected (skipped) by default, configurable via `[desktop] show_hidden` and the `toggle_hidden` menu action / `ToggleHidden` IPC method |
| Metadata/MIME/icon stack | GLib's own: `gio::DesktopAppInfo`, `gio::ContentType`, `gtk::IconTheme` — no second parser |

All three `SPIKE`s were run against a real nested driftwm and are closed: `begin_move` reaches the
compositor as `move_request` (M1), popover anchoring works from a mapped 1×1 parent — the failure
recorded earlier was a `0x0` parent, our bug (M4), and the clipboard round-trips both formats
against `gio` consumers (M5).

### 18.1 As-built, where the build disagreed with the plan

Four things the plan said that turned out to be wrong in ways worth recording, each measured
against a running compositor rather than reasoned about:

* **Window titles are a join key, and one line kept overwriting it.** `Window::set_app_id` is
  write-once in GTK4, so `AppId`/`AppIdGuard` set it at construction. The icon window then had
  `set_title(name)` applied to show the file name, which replaced `driftwm-desktop-icon-<name>`
  with `<name>`, so `ui::icon_name_of` matched nothing: no window was read as an icon, so none
  was placed, none was selected, and nothing was saved. Icons looked unfixed rather than
  mislabelled. The title is now set once, in the builder, and the file name lives in the label
  widget and in the `AppId`-keyed lookup.
* **Occupancy cannot be exact point equality.** Two icons land in the same cell whenever the
  camera moves between their placements, because the first free slot is computed against
  positions that are already stale. `first_free_slot` now asks whether anything stands within
  half a cell of the slot centre (`model/grid.rs`).
* **A compositor position report is not a fact about intent.** `Placements` (`model/placement.rs`)
  is a small state machine — `Asking`, `AtRest`, `GivenUp` — that separates "not honoured yet",
  which must be reasserted, from "the user moved this", which must be adopted, from "settled",
  which is the only moment a position may be written to state. Without it, transient `(0, 0)`
  configure positions were saved as layout and icons piled up.
* **`place_menu` never ran.** It read the snapshot mailbox that `on_snapshot` had already emptied
  to get there, so it answered `None` on every frame and every menu opened wherever the
  compositor felt like putting it, while the log reported `sent: menu`. It now takes the snapshot
  being processed.

Two omissions are deliberate:

* **M8, the NDJSON socket, is not built.** The plan allowed a second transport for tools that
  cannot speak D-Bus. Every verb that plan wanted is reachable as `driftwm-desktop <verb>`, which
  speaks D-Bus once and exits; a second listener would be a second thing to secure for no added
  capability. The NDJSON fixtures in `tests/` still exercise the client half.
* **Signals quit through the UI thread, not a flag.** `signal_hook::flag::register` sets an
  `AtomicBool` that nothing polled, so `SIGTERM` stopped the bus and left the process running
  without a session bus — the layout was lost on the eventual kill. A dedicated thread blocks on
  `SIGINT`/`SIGTERM` and queues `UiInbound::Quit`, so the UI thread runs `Core::quit()`, which
  saves positions before leaving the loop.

### 18.2 As-built, after the reports came in

Things the first uses found that this plan did not say, each with the measurement that settled it:

* **Menus are popups, hung off a window of our own.** §D7 allowed either. A `GtkPopover` is a real
  `xdg_popup`: no compositor frame, invisible to the window list, dismissed by a click anywhere. A
  popup still needs a parent surface, and a canvas belongs to the compositor, so each menu hangs
  from a 1×1 `driftwm-desktop-menu-*` window moved to the requested canvas point first. Anchoring
  to an icon window was tried and abandoned: furniture the compositor will not focus has its grab
  refused, and the menu closed itself without drawing a row.
* **Submenus are pages of one popup, not nested popups.** Each level is another page of a
  `gtk4::Stack`, so depth costs a Back row rather than a second pointer grab.
* **A row that cannot apply is not drawn.** §9.2 greyed such rows out with `enabled`. There is no
  insensitive state now: `when` decides whether a row exists, which is what "Paste, when there is
  something to paste" always meant.
* **A hand-drawn row must split a detailed action name.** Radio rows share one stateful action and
  name themselves `radio::<index>`; a `MenuButton` parses that detail into the parameter and a
  surface that draws its own rows does not, so `activate_action("radio::2")` looked up an action
  that does not exist and did nothing silently — every icon-size row dead, while the unit tests
  that only inspected state stayed green. `menu/render.rs::activate` does the split, and
  `examples/menu_click_probe.rs` emits the clicks.
* **Reading one's own clipboard selection deadlocks the UI thread.** The owner writes the pipe,
  and the compositor asks it on the thread that called `read_async`. `clip::read` refuses to read
  what this client owns; our own copies are answered from memory, a cut is spendable once, and a
  foreign read borrows a 1×1 window until the compositor says this window holds the keyboard.
* **The config file is created on the first run.** §12 let a desktop run with no file at all, on
  compiled-in defaults. Writing the defaults and then always loading from disk makes the watched
  path, the path `config-check` validates and the path the menus came from one thing, and the file
  a person goes looking for is there. An unwritable directory is still not fatal: the defaults stay
  in memory and the log says so once.
* **Templates are checked against their call sites.** A translation file is data and a missing
  substitution prints `{version}` to a person's face; `ui/i18n.rs` walks every shipped template and
  requires every `{name}` it asks for to be passed by every call site that uses it. Dead keys whose
  placeholders no code supplied were deleted rather than patched.
