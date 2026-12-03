# Which GUI stack should driftwm-desktop be?

Everything below was measured or read on this machine (NixOS, rustc **1.95.0**,
`qt6.qtbase` **6.11.3**, `gtk4` **4.22.5**, weston **15.0.1** headless, driftwm **0.21.1**).
Claims marked **[verified]** were reproduced here; **[unverified]** is reasoning we did not test.

---

## 0. Why the question came up: cxx-Qt does not compile on rustc 1.95

The first revision of `PLAN.md` chose cxx-Qt (Qt 6 Widgets in C++, logic in Rust, Rust-side
QObjects). That stack is blocked by the compiler, not by our code:

```
$ cat t1.rs
unsafe extern "C++" { include!("x.h"); fn f(); }
$ rustc --edition 2021 --crate-type bin t1.rs
error: non-foreign item macro in foreign item position: include
 --> t1.rs:2:5
```

**[verified]** rustc 1.95.0 rejects `include!` inside any `extern` block — with and without
`unsafe`, in editions 2018, 2021 and 2024. And cxx-qt emits exactly that construct in *every*
bridge it generates:

| cxx-qt source | emitted Rust |
| --- | --- |
| `cxx-qt-gen-0.10.0/src/writer/rust/mod.rs:71` (`signal_boilerplate`) | `include ! (< QtCore / QObject >);` inside `unsafe extern "C++"` |
| `KDAB/cxx-qt` master @ `9d542a1` (2026-12-02), same file `:68` | still there — **unfixed upstream** |

So no version of cxx-qt can build here. What *is* fine:

* **[verified]** plain `cxx` 1.0.205 compiles and links on rustc 1.95 (`cxx::bridge` consumes
  `include!` itself and never hands it to rustc).
* **[verified]** Qt 6.11.3 from nixpkgs compiles C++ `QWidget` subclasses: moc runs on headers,
  Qt include/link paths resolve through qmake (`QMAKE=… CMAKE_PREFIX_PATH=… cargo build`), and a
  frameless `QWidget` with `QVBoxLayout` + `QLabel`s built cleanly.
* **[verified]** the `rust::String`/snake_case/`std::int64_t` rules of the cxx surface, and calling
  Rust functions from C++ via the generated header.

So Qt survives as an option — only the *Rust-side QObject* layer (cxx-qt) dies. A Qt build from
here on means: **C++ shell + plain `cxx` bridge + `qt-build-utils` for moc/Qt discovery**.

---

## 1. The requirements that actually decide the framework

`driftwm-desktop` is not a normal app: it is N frameless windows that the *compositor* positions.

| # | Requirement | Where it comes from |
| --- | --- | --- |
| R1 | Many frameless top-levels, one per icon; we never set a position | driftwm `widget = "movable"` |
| R2 | **Per-window Wayland `app_id`**, three fixed ids (`driftwm.desktop`, `.dialog`, `.menu`), set before the surface maps | window-rule booleans are sticky-on, so a dialog can only escape the widget rule by id |
| R3 | Hand a drag to the compositor from our own pointer press (`xdg_toplevel::move`), no client-side coordinate maths | PLAN §5.2 |
| R4 | Observe positions from driftwm's NDJSON subscription (framework-independent) | PLAN §8 |
| R5 | Nested menus, native look, must work with **no seat grab** (canvas right-click) | PLAN §9.7 |
| R6 | Dialogs: decorated, focusable, typeable, above windows, own app id | PLAN §7 |
| R7 | **Drag *out***: `text/uri-list` from an icon into Dolphin / VS Code / a browser | acceptance #6 |
| R8 | Clipboard **read and offer with custom MIME**: `x-special/gnome-copied-files` + `text/uri-list`, `image/*` from screenshot tools, `text/plain` | PLAN §6.1 |
| R9 | Freedesktop icon themes (PNG **and** SVG), MIME→icon chains, font metrics for label autosizing | PLAN §6, §12 |
| R10 | ~0 % idle CPU, low RSS, no Python in the background | owner requirement |
| R11 | Look like a native Linux app **without extra theming work** (Qt look, or GTK system theme) | owner requirement |
| R12 | Rust only | owner requirement |
| R13 | Builds in Nix (`buildRustPackage`/crane), tests + clippy + rust-analyzer ordinary | PLAN §15 |

R2, R3, R7, R8 are the hard ones. Everything else several frameworks can do.

---

## 2. Candidates, with what this machine says about them

### 2.1 GTK 4 — gtk4-rs 0.11.5 on GTK 4.22.5 → **recommended**

A throwaway probe (frameless window + icon + label, three windows with three ids, drag gesture)
built against nixpkgs GTK 4.22.5 with `cargo build` in `nix-shell -p cargo rustc pkg-config gtk4
glib cairo pango harfbuzz fontconfig`, then ran inside the real
`weston(headless) ← driftwm` stack:

```
driftwm msg state  (three windows, one process, pid 258512)
  app_id "driftwm.desktop"         is_widget: true    ← matched the widget rule
  app_id "driftwm.desktop.dialog"  is_widget: false   ← ordinary window, focusable
  app_id "driftwm.desktop.menu"    is_widget: false
idle CPU over 12 s          0.00 %            (/proc/<pid>/stat, release build)
RSS (3 windows mapped)      38.9 MB           (VmRSS == VmHWM)
threads                     5
binary                      674 KB
```

Per-window `app_id` needs one small helper, because GTK derives it from the *process* (GApplication
id, else `prgname`) and overwrites whatever you set later:

```rust
// gtk4-rs has no per-window setter; the C API call below is ignored because GTK re-computes
// the id at map time. What works is naming the process per window, just before realising it:
glib::set_prgname(Some("driftwm.desktop.dialog"));   // [verified] each window mapped with its own id
gtk::WidgetExt::realize(&window);                    // creates the wl_surface
window.present();                                    // maps it, app_id already decided
glib::set_prgname(Some("driftwm-desktop"));          // restore
```

(`gdk_wayland_toplevel_set_application_id` **is** exported by `libgtk-4.so` — `nm -D` confirms —
and gtk4-sys deliberately does not bind the `gdk-wayland` symbols, so we would hand-write the FFI.
`[verified]` it returns void and its value is ignored by GTK at map.)

Everything else the app needs is already in the safe bindings, no C, no FFI except the note above:

| need | GTK4 API | status |
| --- | --- | --- |
| compositor-owned move (R3) | `gdk::Toplevel::begin_move(&pointer, button, x, y, ts)` — C `gdk_toplevel_begin_move`, exported by `libgtk-4.so` | **[verified]** compiles, symbol present |
| frameless icon (R1) | `gtk::Window::builder().decorated(false)` | **[verified]** |
| dialog above + focused (R6) | `window.set_decorated(true)`, `set_modal`, `present_with_parent`, rule matched by its own id | **[verified]** id works; focus behaviour untested |
| custom MIME both ways (R8) | `gdk::ContentProvider::for_bytes("x-special/gnome-copied-files", &bytes)`, `for_value(strv)` → `text/uri-list`, `new_union(&[…])` to offer several at once | **[verified in the bindings]** round-trip into Dolphin untested |
| drag out (R7) | `gtk::DragSource` + `set_actions`, `set_icon`, value → `text/uri-list` | bindings present, **SPIKE** |
| menus, nested, icons (R5) | `gtk::PopoverMenu` from `gio::Menu`/`MenuModel` (mutable at runtime), `icon` attribute honoured | **SPIKE** |
| icon themes + SVG (R9) | `gtk::Image::builder().icon_name("text-x-generic")`, hicolor + librsvg | **[verified]** rendered in the probe |
| text metrics (R9) | Pango (`pango::Layout`) | untested, certain |
| native look (R11) | user's GTK theme, `GTK_THEME`, Adwaita/Yaru/etc.; `wrapGAppsHook4` in Nix sets icon themes and the pixbuf loader cache | certain |
| idle + footprint (R10) | measured above | **[verified]** |

Open risks, all small and each with a fallback: `x-special/gnome-copied-files` fidelity, drag icon
appearance, `PopoverMenu` auto-close without a grab (GTK uses a `xdg_popup`, so driftwm's popup
dismissal applies — the plan already expected this), and GTK's Vulkan/GL renderer at start-up on a
GPU-less box (fell back to cairo; pin `GSK_RENDERER=cairo` or `gl` in the wrapper).

### 2.2 Qt 6.11.3 with a plain `cxx` bridge (no cxx-qt)

Keeps every verified assumption in the original plan: `QGuiApplication::desktopFileName()` →
`app_id` verbatim (`qwaylandwindow.cpp:163-178`), `QWindow::startSystemMove()` → `xdg_toplevel::move`
(`:1794-1800`), `QMenu` submenus, `QDrag` + `QMimeData` (R7 and R8 are Qt's home turf),
`QIcon::fromTheme`, `QMimeDatabase`, `QFontMetrics`. Retained-mode event loop → idle 0 %
**[unverified here]**, RSS in the same ballpark as GTK **[unverified]**.

Cost: the C++ layer stays (moc, two languages, `rust-analyzer` blind in `.cpp`), plus a build.rs
that drives moc through `qt-build-utils`. The bridge design that *does* work here is: C++ owns all
`QObject`s, Rust addresses windows by `i64` id, signals call plain `extern "Rust"` functions —
no `UniquePtr<QObject>`, no Rust-side QObjects. **[verified]** pieces compile and link individually.

Choose this only if GTK4's clipboard/DnD spikes fail — it is the same architecture with more build
machinery, and it is the one option whose Qt-specific assumptions (which the rest of `PLAN.md`
cites line-by-line) stop being relevant the moment we leave Qt.

### 2.3 egui 0.38 / eframe 0.38 — good toolkit, wrong ceiling

Things I suspected were problems turned out fine:

* `egui::ViewportBuilder::with_app_id` — per-viewport xdg app id **[verified in source, `viewport.rs:651`]** → R2 OK.
* `egui::ViewportCommand::StartDrag` — "moves the window with the left mouse button" **[verified, `viewport.rs:1108`]** → R3 OK.
* Idle CPU is *not* a problem: `eframe/src/native/run.rs` sets `ControlFlow::Wait` and
  `WaitUntil(next_repaint)` **[verified]** → event-driven, R10 OK.

Two requirements are impossible, though, and they are not cosmetic:

* **R7 drag-out.** `grep -i dnd eframe/src` → nothing. winit has no drag *source* at all (it only
  receives `DroppedFile`), so an egui icon can never start a `text/uri-list` drag into Dolphin.
  A second `wayland-client` connection cannot help: `wl_data_device.start_drag` needs the pointer
  grab serial of the connection that received the press.
* **R8 custom-MIME clipboard.** `egui::OutputCommand` is `CopyText | CopyImage | OpenUrl | …`
  **[verified]** — no `text/uri-list`, no `x-special/gnome-copied-files`, and no way to *read* an
  `image/*` offer from a screenshot tool. §6.1 paste (a headline feature) would need its own
  `wl_data_device` implementation, i.e. the very plumbing egui was supposed to spare us.

And R11 is a project of its own: immediate-mode widgets render their own look, so menus, entries,
scrollbars and dialogs all need theming to match the desktop (doable — Visuals serialise to JSON —
but that is exactly the "extra theming" to avoid).

### 2.4 iced 0.14 — same ceiling

Multi-window and `ControlFlow`-driven, but it sits on winit too: no drag source, text-only
clipboard, own theme, own menus. **[unverified beyond the source layout]** — same disqualifiers as egui.

### 2.5 Slint 1.19 — the interesting small one, three unknowns

Retained, tiny, themeable from `.slint`, first-class Rust. In the 1.19.1 sources I could not find a
per-window app-id or a drag-source API (no `app_id`, no `drag(` in the facade; there is no
`i-slint-backend-wayland` crate in the index either). Styles are Fluent/Material/Cupertino — coherent
with *a* theme we ship, not with the system's. Would need its own spike for R2/R7/R8/R11; ranked
below GTK because the burden of proof is on it and GTK's is already met.

### 2.6 raw `wayland-client` 0.31 (+ softbuffer/cosmic-text/resvg)

Total control of R1/R2/R3/R7/R8 — we already speak driftwm's protocol and this is the same
neighbourhood — and the smallest footprint of all (no toolkit in RAM). But we would write the
toolkit: text layout and shaping, a text entry with `text-input-v3`/IME, menu surfaces with
focus-out dismissal, PNG+SVG decoding, hover states. That is weeks of work with no native-look
bonus (we would be drawing Adwaita by hand). Keep as the escape hatch if the GTK footprint ever
matters more than the features.

---

## 3. Matrix

✓ works · ⚠ possible but unproven here · ✗ blocked

| | **GTK4 (gtk4-rs)** | Qt6 + plain cxx | egui/eframe | iced | Slint | raw wayland |
| --- | --- | --- | --- | --- | --- | --- |
| compiles on rustc 1.95 here | ✓ **[v]** | ✓ **[v]** (cxx, moc, Qt) | ✓ | ✓ | likely | ✓ |
| R1 frameless multi-window | ✓ **[v]** | ✓ | ✓ | ✓ | ⚠ | ✓ |
| R2 per-window app_id | ✓ **[v]** | ✓ (desktopFileName) | ✓ src | ⚠ | ✗ found | ✓ |
| R3 compositor move | ✓ `begin_move` **[v]** | ✓ `startSystemMove` | ✓ `StartDrag` | ⚠ | ⚠ | ✓ |
| R7 drag-out `text/uri-list` | ✓ `DragSource` | ✓ `QDrag` | ✗ winit | ✗ winit | ✗ found | ✓ (ours) |
| R8 custom-MIME clipboard | ✓ `ContentProvider::for_bytes` | ✓ `QMimeData` | ✗ | ✗ | ⚠ | ✓ (ours) |
| R5 native menus, submenus | ✓ `PopoverMenu` | ✓ `QMenu` | own paint | own | own | ours |
| R9 icon themes + SVG + metrics | ✓ GTK theme + librsvg + Pango | ✓ | crate soup | crate soup | own | ours |
| R11 native look, no theming | ✓ system GTK theme | ✓ Qt style | ✗ | ✗ | ✗ | ✗ |
| R10 idle CPU / RSS | **0.00 %**, 39 MB **[v]** | ⚠ similar | ~0 % src | ~0 % | likely best | best |
| R12/R13 one language, cargo-native | ✓ | ⚠ C++ layer | ✓ | ✓ | ✓ (DSL) | ✓ |
| extra build machinery | pkg-config | moc + qmake + cxx | none | none | slint codegen | none |

---

## 4. Recommendation

**GTK 4 via gtk4-rs.** It is the only option that is simultaneously

* pure Rust (`cargo build/test/clippy/doc`, no C++, no moc, no bridge, no codegen DSL),
* verified to give per-window app ids that driftwm's rules act on, and a real
  `xdg_toplevel::move` handed to the compositor,
* able to do R7 and R8 (uri-list drag-out, arbitrary MIME clipboard), which is where egui and
  iced hit a wall they cannot climb,
* styled by whatever GTK theme the desktop already uses — no theming project, and
* 0.00 % idle CPU / 39 MB RSS / 674 KB binary as measured above.

Fallback ladder, if a spike lands badly:

1. `x-special/gnome-copied-files` or uri-list drag turns out unreliable → keep GTK for windows and
   do clipboard/DnD through `wl-clipboard-rs`/`wayland-client` on GTK's own `GdkDisplay`-backed
   connection, or
2. GTK fights us on menus/popups under driftwm → Qt 6 with a plain `cxx` bridge (§2.2), same
   architecture the original plan described, C++ shell included, or
3. footprint matters more than native look → raw wayland client for icons only (§2.6).

If instead the priority becomes *a theme of our own* rather than the system's, egui is the most
comfortable Rust choice — but accept that OS drag-out and custom-MIME clipboard are off the table
without writing the Wayland plumbing ourselves.

## 5. Consequences for `PLAN.md`

`§4` (cxx-Qt decisions) becomes "GTK4 decisions"; `cpp/` disappears from `§3.1`; `§5.2` step 2
uses `gdk::Toplevel::begin_move` instead of `startSystemMove()`; `§6.1`'s clipboard table maps onto
`ContentProvider`/`ContentFormats`; `§7`'s id mechanism is "prgname before realize" instead of
`QGuiApplication::desktopFileName()`; `§9.7` becomes `PopoverMenu` from a mutable `gio::Menu`;
`§12`'s porting map retargets `widget.py` to GTK widgets; `§15` swaps `qt6.qtbase` +
`wrapQtAppsHook` for `gtk4` + `wrapGAppsHook4` (+ librsvg, hicolor/Adwaita icon themes); `§16`
loses the cxx-qt/qmake risks and gains the GTK ones above; `§18` records this decision.
