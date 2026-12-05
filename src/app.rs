//! The application core: the only place that owns widgets, and the only place that
//! decides anything about them.
//!
//! Three streams feed this module and one authority answers: the compositor subscription
//! (where windows are), inotify (what is on the desktop) and the bus (what someone asked
//! for). Everything widget-shaped happens on the main thread; the two worker threads push
//! into [`crate::ui::Bridge`] and never see a widget. Position is never computed from a
//! guess about the screen — the grid stores canvas points, the compositor turns them into
//! window positions, and the snapshot tells us what it did (§5.1).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk4::prelude::*;

use crate::cli::Args;
use crate::config::menu_spec::{ConfigFile, Root};
use crate::config::Paths;
use crate::driftwm::protocol::{OutputInfo, Refusal, StateInfo, WindowInfo};
use crate::driftwm::subscriber::{LatestSnapshot, Subscriber};
use crate::driftwm::Client;
use crate::error::{Error, Result};
use crate::fs::{actions, clip, paste, watcher};
use crate::ipc::service::StatusHandle;
use crate::ipc::{Command, Service};
use crate::menu::{self, builtin::Builtin, render, ActionKind, MenuEntry, MenuKind, Visibility};
use crate::model::grid::{Grid, Point, Size};
use crate::model::item::DesktopItem;
use crate::model::position::PositionStore;
use crate::model::size::IconSize;
use crate::model::store;
use crate::ui::{self, dialogs, i18n::I18n, icon_window::IconWindow, menus, Bridge, UiInbound};

/// Distance in canvas units, either axis: the compositor settles in integer steps and a
/// frame can be one pixel off after a resize.
fn off(a: Point, b: Point, tolerance: i32) -> bool {
    (a.0 - b.0).abs() > tolerance || (a.1 - b.1).abs() > tolerance
}

/// How far a reported position may sit from the one we asked for before it counts as the
/// user having moved the window, rather than the compositor still settling.
const TOLERANCE: i32 = 4;

thread_local! {
    /// Widgets hold callbacks that reach the core through this weak handle: a click that
    /// arrives during teardown is a no-op, not a use-after-free.
    static CORE: RefCell<Option<Weak<RefCell<Core>>>> = const { RefCell::new(None) };
}

fn core_weak() -> Weak<RefCell<Core>> {
    CORE.with(|c| c.borrow().clone().unwrap_or_default())
}

/// Run `f` if the core is still alive and not already borrowed. A menu action re-enters
/// here (it queues more work through the bridge), so a double borrow would panic.
fn with_core<F>(weak: &Weak<RefCell<Core>>, f: F)
where
    F: for<'a> FnOnce(&'a mut Core),
{
    let Some(rc) = weak.upgrade() else { return };
    let cell: &RefCell<Core> = &rc;
    let Ok(mut guard) = cell.try_borrow_mut() else {
        // Re-entrant: a menu action that queued work through the bridge is already
        // running, so this event is a no-op rather than a panic.
        return;
    };
    f(&mut guard);
}

pub struct Core {
    paths: Paths,
    cfg: ConfigFile,
    i18n: I18n,
    bridge: Bridge,
    status: StatusHandle,
    /// The bus thread's announcement queue: non-blocking, lossless, and never awaited.
    events: crate::ipc::service::Notifier,
    stop: Arc<AtomicBool>,

    items: BTreeMap<String, DesktopItem>,
    positions: PositionStore,
    grid: Grid,

    windows: Vec<Rc<IconWindow>>,
    /// Item name → the compositor's window id, relearned from every snapshot. Ids are
    /// never durable, so this map is rebuilt rather than saved (§8).
    win_ids: HashMap<String, u64>,
    /// The canvas point the most recent menu was opened at. A menu on the desktop has no
    /// target item, so this is the only "here" its `%canvas_x%` and friends can mean.
    menu_point: Option<Point>,
    /// Per window: whether we have asked for a placement, whether the compositor has
    /// honoured it, and therefore whether a report elsewhere is the user's doing or merely
    /// configure traffic still in flight (§5.2). The reasoning lives in `model::placement`.
    placements: crate::model::placement::Placements,
    /// Names that have appeared in a snapshot at least once. A window we mapped a moment ago is
    /// absent from the compositor's list too, and is very much alive; only a name that has been
    /// seen and then stops being seen has lost its widget.
    seen: std::collections::HashSet<String>,
    /// Size we last asked for, so a resize is not re-sent every snapshot.
    asked_size: HashMap<u64, Size>,
    /// Where the compositor last said each of our windows is, in canvas units.
    reported: HashMap<u64, Point>,

    client: Option<Client>,
    snapshot: Arc<LatestSnapshot>,
    camera: (f64, f64),
    zoom: f64,
    outputs: Vec<OutputInfo>,

    latches: actions::Latches,
    /// The items the user selected with click, Ctrl+click or Shift+click, and what Ctrl+C
    /// copies. A desktop widget cannot grab the pointer, so the selection is simply ours to
    /// remember — and to repaint whenever the scan changes what is on the canvas.
    selected: BTreeSet<String>,
    /// The last item clicked without Shift: the end a Shift+click extends the selection
    /// from, kept because clicking a second icon must not move it.
    select_anchor: Option<String>,
    /// Placeholder icons are one configuration story, not one per file: told once.
    warned_icons: Cell<bool>,
    hidden: bool,
    menus: menus::OpenMenus,
    /// The menu that is open and has not been placed yet: its window title and the canvas
    /// point it wants. Placed from a snapshot, because a Wayland client cannot place itself
    /// and the compositor only knows the window exists once it is mapped (§D7).
    menu_wanted: Option<(String, Point)>,
    /// The rendered models stay alive while their surface is open.
    _rendered: Vec<render::Rendered>,
    /// Where an item was before it went to trash, so a restore from trash can put it back
    /// in the same cell (§3.4).
    scratch: HashMap<String, Point>,
    /// The loop `quit` stops; `gtk_main` does not exist in GTK 4.
    main_loop: gtk4::glib::MainLoop,
    _subscriber: Option<Subscriber>,
    _watcher: watcher::WatcherHandle,
    _service: Service,
}

impl Core {
    fn new(
        main_loop: gtk4::glib::MainLoop,
        paths: Paths,
        mut cfg: ConfigFile,
        lang: Option<&str>,
        bridge: Bridge,
        stop: Arc<AtomicBool>,
    ) -> Result<Rc<RefCell<Core>>> {
        std::fs::create_dir_all(&paths.desktop_dir)
            .map_err(|e| Error::io("create the desktop directory", e))?;

        let mut i18n = I18n::load(None);
        let setting = lang.unwrap_or(&cfg.desktop.lang);
        i18n.set_lang(&crate::ui::i18n::detect(setting));

        // State first: a desktop that was told to show its dotfiles shows them from the
        // first frame, not from the second.
        let had_state = paths.state.exists();
        let mut positions = PositionStore::load(&paths.state);
        // A size chosen on the menu and a size in the config file are the same setting seen
        // from two ends: the config is the default, the state file is the choice made on top
        // of it. Once there is a state file the choice wins, or "Large" would hold for
        // exactly one session.
        if had_state {
            cfg.desktop.icon_size = positions.default_size;
        } else {
            positions.default_size = cfg.desktop.icon_size;
        }
        let show_hidden = positions.show_hidden.unwrap_or(cfg.desktop.show_hidden);
        let items = store::index(&store::scan(&paths.desktop_dir, show_hidden, i18n.lang()));
        let grid = Grid::new(cfg.grid.columns, cfg.grid.spacing, cfg.grid.origin);

        let client = match Client::from_env() {
            Ok(c) if c.exists() => Some(c),
            Ok(c) => {
                tracing::warn!(
                    "no compositor at {}; icons will not be placed",
                    c.socket_path().display()
                );
                None
            }
            Err(e) => {
                tracing::warn!("{e}");
                None
            }
        };

        // The subscriber owns its thread; the wake closure runs there and is the only way
        // a compositor event reaches the UI loop.
        // The subscriber owns its thread and hands the newest snapshot to the UI loop.
        // The slot is how the wake closure reaches the snapshot store that `start` returns:
        // the closure runs only after the assignment below, on the subscriber's first event.
        let slot: Arc<std::sync::Mutex<Option<Arc<LatestSnapshot>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let (snapshot, _subscriber) = match client.clone() {
            Some(client) => {
                let bridge = bridge.clone();
                let for_wake = Arc::clone(&slot);
                let (snap, sub) = Subscriber::start(client, move || {
                    let guard = for_wake.lock().unwrap();
                    if let Some(latest) = guard.as_ref() {
                        if let Some(state) = latest.take() {
                            bridge.try_send_lossy(UiInbound::Snapshot(Box::new(state)));
                        }
                    }
                });
                *slot.lock().unwrap() = Some(snap.clone());
                (snap, Some(sub))
            }
            None => (Arc::new(LatestSnapshot::default()), None),
        };

        let (service, status, events) =
            crate::ipc::service::start(bridge.clone(), Arc::clone(&stop))?;
        let _watcher = watcher::spawn(&paths.desktop_dir, Some(&paths.config), bridge.clone())?;

        let core = Rc::new(RefCell::new(Core {
            paths,
            cfg,
            i18n,
            bridge,
            status,
            events,
            stop,
            items,
            positions,
            grid,
            windows: Vec::new(),
            win_ids: HashMap::new(),
            seen: std::collections::HashSet::new(),
            menu_point: None,
            placements: crate::model::placement::Placements::default(),
            asked_size: HashMap::new(),
            reported: HashMap::new(),
            client,
            snapshot,
            camera: (0.0, 0.0),
            zoom: 1.0,
            outputs: Vec::new(),
            latches: actions::Latches::default(),
            selected: BTreeSet::new(),
            select_anchor: None,
            warned_icons: Cell::new(false),
            hidden: false,
            menus: menus::OpenMenus::default(),
            menu_wanted: None,
            _rendered: Vec::new(),
            scratch: HashMap::new(),
            main_loop,
            _subscriber,
            _watcher,
            _service: service,
        }));
        CORE.with(|c| *c.borrow_mut() = Some(Rc::downgrade(&core)));
        {
            let mut core = core.borrow_mut();
            core.sync_windows();
            core.update_status();
        }
        // A snapshot may already have arrived while we were building the windows.
        if let Some(state) = core.borrow().snapshot.take() {
            core.borrow_mut().on_snapshot(state);
        }
        Ok(core)
    }

    // ------------------------------------------------------------------ windows

    fn view_for(&self, item: &DesktopItem) -> ui::icon_window::ItemView {
        ui::icon_window::ItemView {
            label: item.label().to_string(),
            icon: self.resolve_icon(item),
            size: self.positions.icon_size(&item.name),
            hovered: false,
            selected: self.selected.contains(&item.name),
            drag_threshold_px: self.cfg.desktop.drag_threshold_px,
        }
    }

    /// Walk the item's candidate chain until the theme resolves one (D8), falling back to
    /// an absolute path when a candidate is one.
    fn resolve_icon(&self, item: &DesktopItem) -> Option<String> {
        if item.icon_candidates.iter().any(|c| c.contains('/')) {
            return item
                .icon_candidates
                .iter()
                .find(|c| c.contains('/'))
                .cloned();
        }
        let display = gtk4::gdk::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        let hit = item
            .icon_candidates
            .iter()
            .find(|name| theme.has_icon(name))
            .cloned();
        if hit.is_none() && !self.warned_icons.replace(true) {
            // Every candidate missing is never the file's fault: the theme in force has
            // nothing in it, so GTK will paint its internal `image-missing` everywhere.
            tracing::warn!(
                "icon theme {} resolves nothing; icons will be placeholders \
                 (set [desktop] icon_theme, or install the theme)",
                ui::theme::resolved_icon_theme().unwrap_or_else(|| "<none>".into())
            );
        }
        hit.or_else(|| item.icon_candidates.first().cloned())
    }

    fn window_for(&self, name: &str) -> Option<Rc<IconWindow>> {
        self.windows.iter().find(|w| w.name() == name).cloned()
    }

    /// Create what appeared, destroy what vanished, update what changed. Nothing is ever
    /// reordered: a window's identity is its file name (§3.3).
    fn sync_windows(&mut self) {
        let have: HashSet<String> = self.windows.iter().map(|w| w.name().to_string()).collect();
        for (name, item) in &self.items {
            if have.contains(name) {
                let window = self.window_for(name).expect("just listed");
                window.update(&self.view_for(item));
                continue;
            }
            let weak = core_weak();
            let on_event =
                Rc::new(move |ev| with_core(&weak, move |core| core.on_widget_event(ev)));
            let window = Rc::new(IconWindow::new(item, &self.view_for(item), on_event));
            window.show();
            self.windows.push(Rc::clone(&window));
        }
        let gone: Vec<String> = self
            .windows
            .iter()
            .map(|w| w.name().to_string())
            .filter(|n| !self.items.contains_key(n))
            .collect();
        for name in gone {
            if let Some(window) = self.window_for(&name) {
                self.win_ids.remove(&name);
                self.windows.retain(|w| w.name() != name);
                window.destroy();
            }
            self.positions.forget(&name);
            self.selected.remove(&name);
        }
    }

    fn on_widget_event(&mut self, ev: ui::icon_window::WidgetEvent) {
        use ui::icon_window::WidgetEvent as Ev;
        match ev {
            Ev::Activated {
                name,
                double,
                ctrl,
                shift,
            } => {
                if double {
                    // The second press launches. Whatever the first press selected is
                    // moot: the thing under the pointer is the thing being opened.
                    self.selected.clear();
                    self.select_anchor = Some(name.clone());
                    self.paint_selection();
                    self.activate(&name, true);
                } else {
                    self.select(&name, ctrl, shift);
                }
            }
            Ev::Shortcut { what, .. } => {
                use ui::icon_window::Shortcut as K;
                match what {
                    K::Copy => self.clipboard_offer(&self.selection_paths(), false),
                    K::Cut => self.clipboard_offer(&self.selection_paths(), true),
                    K::Paste => self.paste(),
                    K::Trash => {
                        let names: Vec<String> = self.selected.iter().cloned().collect();
                        for name in names {
                            self.trash_one(&name);
                        }
                    }
                    K::Rename => {
                        if let Some(first) = self.selected.iter().next() {
                            let first = first.clone();
                            self.rename_one(&first);
                        }
                    }
                    K::Deselect => self.clear_selection(),
                    K::SelectAll => {
                        self.selected = self.items.keys().cloned().collect();
                        self.select_anchor = self.selected.iter().next().cloned();
                        self.paint_selection();
                    }
                }
            }
            Ev::ContextMenu { name, screen } => self.open_menu(
                Root::Icon,
                Some(name),
                Some([screen.0 as f64, screen.1 as f64]),
            ),
            Ev::DragBegin { name } => {
                if let Some(window) = self.window_for(&name) {
                    window.begin_move();
                }
            }
            Ev::DragExport { name } => {
                // Offer what the surface is holding, which is the path the drag started
                // on even if the scan has since replaced the item behind it.
                if let Some(window) = self.window_for(&name) {
                    self.clipboard_offer(&[window.path().to_path_buf()], false);
                }
            }
            Ev::Hover { name, hovered } => {
                if let Some(window) = self.window_for(&name) {
                    window.set_hovered(hovered);
                }
            }
            Ev::Closed { name } => {
                // The widget answered a close and is on its way out. Forget the window, keep the
                // item and its cell: the file is where it was, and the next layout pass draws it
                // again. Nothing here recreates it on the spot — a person who closed a widget and
                // watched it reappear in the same frame would call that a bug, not a rescue.
                self.win_ids.remove(&name);
                self.seen.remove(&name);
                self.selected.remove(&name);
                self.windows.retain(|w| w.name() != name);
                self.paint_selection();
                tracing::info!(
                    "{name}: its widget is closed; the file stays, and Rearrange, Sort, Refresh or Show will draw it again"
                );
            }
        }
    }

    /// Click one item: plain replaces the selection, Ctrl toggles membership, Shift
    /// extends from the anchor along the scan order the icons are laid out in.
    fn select(&mut self, name: &str, ctrl: bool, shift: bool) {
        let anchor = self.select_anchor.clone();
        if shift {
            if let Some(from) = anchor.as_deref() {
                let order: Vec<String> =
                    self.windows.iter().map(|w| w.name().to_string()).collect();
                let range = range_between(&order, from, name);
                if !range.is_empty() {
                    if ctrl {
                        self.selected.extend(range);
                    } else {
                        self.selected = range.into_iter().collect();
                    }
                    self.paint_selection();
                    return;
                }
            }
            self.selected.insert(name.to_string());
        } else if ctrl {
            if !self.selected.remove(name) {
                self.selected.insert(name.to_string());
            }
        } else {
            self.selected.clear();
            self.selected.insert(name.to_string());
        }
        self.select_anchor = Some(name.to_string());
        self.paint_selection();
    }

    fn clear_selection(&mut self) {
        self.selected.clear();
        self.select_anchor = None;
        self.paint_selection();
    }

    /// Push the selection onto every window. Cheap and total: the set is small and a
    /// class the widget already has is not re-added.
    /// Centre inside the rubber band, or inside nothing: an empty drag selects nothing, and
    /// a box drawn anywhere selects what it covers.
    fn paint_selection(&mut self) {
        for window in &self.windows {
            let on = self.selected.contains(window.name());
            window.set_selected(on);
        }
        self.update_status();
    }

    /// The selected paths, in scan order rather than the map's order, because a paste and
    /// a clipboard offer should present them the way they appear on the canvas.
    fn selection_paths(&self) -> Vec<std::path::PathBuf> {
        self.windows
            .iter()
            .filter(|w| self.selected.contains(w.name()))
            .map(|w| w.path().to_path_buf())
            .collect()
    }

    // ------------------------------------------------------------------ compositor

    fn on_snapshot(&mut self, state: StateInfo) {
        self.camera = state.camera;
        self.zoom = state.zoom.max(0.01);
        self.outputs = state.outputs.clone();
        self.win_ids.clear();

        let pid = std::process::id();
        // Both identities, because either can be the one the session is configured for:
        // our own pid, our icon id, and a title that says icon rather than menu or dialog.
        let ours: Vec<_> = Client::our_windows(&state, ui::AppId::Icon.id(), pid)
            .into_iter()
            .filter(|w| ui::icon_name_of(&w.title).is_some())
            .collect();
        self.reported = ours
            .iter()
            .map(|w| (w.id, (w.position[0], w.position[1])))
            .collect();
        for w in &ours {
            // An unknown name is a window we no longer have an item for; destroying the
            // window is what closes it, and the compositor sees that.
            if let Some(name) = ui::icon_name_of(&w.title) {
                if self.items.contains_key(name) {
                    self.win_ids.insert(name.to_string(), w.id);
                    self.seen.insert(name.to_string());
                }
            }
        }
        for w in &ours {
            self.reconcile(w);
        }
        self.prune_closed();
        self.place_all();
        self.place_menu(&state);
        self.update_status();
    }

    /// Drop the widgets the compositor no longer has.
    ///
    /// A closed icon leaves the GTK object standing with no surface behind it, and `sync_windows`
    /// makes a window only for an item that has none — so without this, "Close widget" cost the
    /// person an icon for the rest of the session and no amount of rearranging brought it back.
    /// Hidden icons are left alone: their surfaces are missing because we asked for that, and
    /// showing them again is a `show`, not a rebuild.
    fn prune_closed(&mut self) {
        if self.hidden {
            return;
        }
        let dead: Vec<String> = self
            .windows
            .iter()
            .filter(|w| self.seen.contains(w.name()) && !self.win_ids.contains_key(w.name()))
            .map(|w| w.name().to_string())
            .collect();
        for name in dead {
            self.win_ids.remove(&name);
            self.selected.remove(&name);
            self.windows.retain(|w| w.name() != name);
            self.seen.remove(&name);
            tracing::info!(
                "{name}: its widget is closed; the file stays, and Rearrange, Sort, Refresh or Show will draw it again"
            );
        }
    }

    /// Record what the user did to one of our windows, if anything.
    ///
    /// A report is only meaningful against what we asked for, and the difference between two
    /// sentences arrives on one channel: *"not there yet"* — configure still in flight, an
    /// animation still running, driftwm's own map-time placement of a freshly mapped widget —
    /// and *"it moved and stopped"*, which is somebody having moved it. Believing the first
    /// one is how a saved desktop ends up with three icons in one cell and a `(0, 0)` nobody
    /// chose; the machine behind this refuses to (§5.2).
    fn reconcile(&mut self, w: &WindowInfo) {
        let reported = (w.position[0], w.position[1]);
        let Some(name) = ui::icon_name_of(&w.title).map(str::to_string) else {
            return;
        };
        let news = self.placements.report(w.id, reported, TOLERANCE);
        match news {
            crate::model::placement::News::Ignore => {}
            crate::model::placement::News::Honoured => {}
            crate::model::placement::News::Reassert { at } => {
                // Not there yet. Asking again is the whole recovery: driftwm's placement of a
                // new widget lands after ours, and the second request wins.
                if let Some(client) = &self.client {
                    if let Err(e) = client.move_to(w.id, at.0, at.1) {
                        tracing::debug!("re-assert {name}: {e}");
                    }
                }
            }
            crate::model::placement::News::GivenUp => {
                tracing::warn!(
                    "{name}: driftwm will not move window {} where asked; leaving it alone",
                    w.id
                );
            }
            crate::model::placement::News::Adopted { at } => {
                // A drag, a keybinding, or `driftwm msg move`: whatever the person did to the
                // icon is now the layout. Held in memory until the window stops — a gesture
                // writes the file once, not once per frame.
                self.positions.set_position(&name, at);
            }
            crate::model::placement::News::Settled => self.save_positions(),
        }
    }

    /// Push every item onto the canvas: a remembered cell if we have one, otherwise the
    /// first free slot next to the ones already taken (§5.3).
    fn place_all(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        // What is already standing on the canvas, in canvas units: the placement we remember
        // for each icon, and — for the icons we have never placed, which driftwm dropped
        // wherever its own placement policy felt like — where the compositor says they are
        // right now. Both matter, because the grid is camera-relative and the camera is not
        // still while the first icons are being measured: an icon that arrives two snapshots
        // late computes its slot against a camera that has moved, and the only thing telling
        // it that slot 0 is already somebody else's is the distance to where that somebody
        // actually is.
        let mut on_canvas: Vec<(u64, Point)> = Vec::new();
        let mut waiting: Vec<(String, u64, Size)> = Vec::new();
        let mut jobs: Vec<(String, u64, Point, Size)> = Vec::new();

        for window in self.windows.clone() {
            let name = window.name().to_string();
            let Some(id) = self.win_ids.get(&name).copied() else {
                continue;
            };
            let size = window.measure();
            if size.0 == 0 || size.1 == 0 {
                // Nothing to place yet: the compositor has not reported a size, and asking
                // for a 1x1 widget would flash. `update_size` wakes us when it lands.
                continue;
            }
            match self.positions.position(&name) {
                Some(p) => {
                    on_canvas.push((id, p));
                    jobs.push((name, id, p, size));
                }
                None => waiting.push((name, id, size)),
            }
        }
        for (name, id, size) in waiting {
            let around: Vec<Point> = on_canvas
                .iter()
                .filter(|(other, _)| *other != id)
                .map(|(_, p)| *p)
                .collect();
            let slot = self.grid.first_free_slot(self.camera, &around);
            let centre = self.grid.slot_centre(self.camera, slot);
            tracing::debug!(
                "slot {name} (window {id}) → cell {slot} at {centre:?}, {around:?} with camera {:?}",
                self.camera
            );
            on_canvas.push((id, centre));
            jobs.push((name, id, centre, size));
        }

        for (name, id, centre, size) in jobs {
            if self.positions.position(&name).is_none() {
                self.positions.set_position(&name, centre);
            }
            if self.asked_size.get(&id).map(|s| *s != size).unwrap_or(true) {
                // The size we last asked for is the size the window has, and it is already
                // in memory — remembering the measurement in the state file as well only
                // meant a relayout rewrote the file to record what was about to change.
                let old = self.asked_size.get(&id).copied().unwrap_or(size);
                // A size change moves the centre if the top edge is to stay put (§6).
                let anchored = Grid::reanchor(centre, old, size);
                if let Err(e) = client.resize(id, size.0, size.1) {
                    tracing::debug!("resize {name}: {e}");
                }
                if let Err(e) = client.move_to(id, anchored.0, anchored.1) {
                    tracing::debug!("place {name}: {e}");
                }
                self.asked_size.insert(id, size);
                self.placements.ask(id, anchored);
                if anchored != centre {
                    self.positions.set_position(&name, anchored);
                }
            } else if self
                .reported
                .get(&id)
                .map(|p| off(*p, centre, TOLERANCE))
                .unwrap_or(true)
            {
                if let Err(e) = client.move_to(id, centre.0, centre.1) {
                    tracing::debug!("place {name}: {e}");
                }
                self.placements.ask(id, centre);
            }
        }
        // A window that has stopped moving is the only reason to write here: the frames of a
        // drag are one decision, and `reconcile` flushes it when the motion ends.
        self.save_positions();
    }

    fn save_positions(&mut self) {
        match self.positions.save(&self.paths.state) {
            Ok(()) => {
                // Whatever was held in memory for a window that had not stopped is on disk
                // now, so the next report of the same position is not news.
                self.placements.mark_saved();
                self.events.positions_saved();
            }
            Err(e) => tracing::error!("{e}"),
        }
    }

    // ------------------------------------------------------------------ commands

    fn on_command(&mut self, cmd: Command) {
        // One line per command the desktop acts on. Every "that verb did nothing" report has
        // to be answerable from the log, and the answer is either "it never arrived" or the
        // next line the arm itself writes.
        tracing::debug!(command = ?cmd, "on the UI thread");
        match cmd {
            Command::Toggle => self.set_visible(self.hidden),
            Command::Show => self.set_visible(true),
            Command::Hide => self.set_visible(false),
            Command::Quit => self.quit(),
            Command::Refresh => {
                self.rescan();
            }
            Command::Rearrange => self.rearrange(),
            Command::Sort { order } => {
                match crate::model::sort::SortOrder::parse(order.as_str()) {
                    Some(mode) => self.arrange(mode),
                    // Say what was wrong and what would have worked; a bare "invalid argument"
                    // makes the person guess at a verb they typed exactly as documented.
                    None => {
                        let ok = crate::model::sort::SortOrder::ALL
                            .iter()
                            .map(|o| o.key())
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.error(&format!("no such sort order {order:?}; try one of: {ok}"));
                    }
                }
            }
            Command::ResetGrid => {
                for name in self.items.keys() {
                    self.positions.forget(name);
                }
                self.save_positions();
                self.rearrange();
            }
            Command::Restore { name } => {
                self.positions.forget(&name);
                self.save_positions();
                self.sync_windows();
                self.place_all();
            }
            Command::Menu { root, name, screen } => match root {
                crate::ipc::MenuRoot::Desktop => self.open_menu(Root::Desktop, name, screen),
                crate::ipc::MenuRoot::Icon => self.open_menu(Root::Icon, name, screen),
                crate::ipc::MenuRoot::Named(submenu) => {
                    self.open_named(&submenu, name.as_deref(), screen)
                }
            },
            Command::Paste => self.paste(),
            Command::Copy { names, cut } => {
                let paths: Vec<PathBuf> = names
                    .iter()
                    .filter_map(|n| self.items.get(n))
                    .map(|i| i.path.clone())
                    .collect();
                self.clipboard_offer(&paths, cut);
            }
            Command::CopySelection { cut } => {
                let paths = self.selection_paths();
                if paths.is_empty() {
                    // Silence, not an error dialog: a keybinding on an empty selection is
                    // the user changing their mind, not something going wrong.
                    tracing::debug!("copy with nothing selected");
                    return;
                }
                self.clipboard_offer(&paths, cut);
            }
            Command::SelectAll => {
                self.selected = self.items.keys().cloned().collect();
                self.select_anchor = self.windows.first().map(|w| w.name().to_string());
                self.paint_selection();
            }
            Command::Deselect => {
                self.selected.clear();
                self.select_anchor = None;
                self.paint_selection();
            }
            Command::SelectRect { corners } => {
                let inside = rect_contains(corners);
                self.selected = self
                    .windows
                    .iter()
                    .filter_map(|w| {
                        self.positions
                            .position(w.name())
                            .map(|point| (w.name().to_string(), point))
                    })
                    .filter(|(_, point)| inside(*point))
                    .map(|(name, _)| name)
                    .collect();
                self.select_anchor = self
                    .selected
                    .iter()
                    .min_by_key(|n| self.windows.iter().position(|w| w.name() == **n))
                    .cloned();
                self.paint_selection();
            }
            Command::IconSize { name, size } => {
                self.icon_size_command(name.as_deref(), size.as_deref())
            }
            Command::Launch { name, action } => self.launch(&name, action.as_deref()),
            Command::OpenWith { name } => {
                if self.items.contains_key(&name) {
                    self.run_builtin(Builtin::OpenWith, Some(name));
                } else {
                    tracing::warn!("no item {name} on {}", self.paths.desktop_dir.display());
                }
            }
            Command::OpenTerminal { name } => match self.desktop_path(name.as_deref()) {
                Some(at) => self.terminal_at(&at),
                None => self.missing_in_desktop(name.as_deref()),
            },
            Command::OpenFiles { name } => match self.desktop_path(name.as_deref()) {
                Some(at) => self.reveal_at(&at),
                None => self.missing_in_desktop(name.as_deref()),
            },
            Command::MoveTo { name, at } => {
                if self.items.contains_key(&name) {
                    self.positions.set_position(&name, (at[0], at[1]));
                    if let Some(id) = self.win_ids.get(&name).copied() {
                        self.placements.forget(id);
                    }
                    self.save_positions();
                    self.place_all();
                } else {
                    tracing::warn!("no item {name} on {}", self.paths.desktop_dir.display());
                }
            }
            Command::ConfigCheck => {
                let problems = self.cfg.validate();
                if problems.is_empty() {
                    tracing::info!("{} is valid", self.paths.config.display());
                }
                for p in problems {
                    tracing::warn!("{p}");
                }
            }
        }
    }

    fn icon_size_command(&mut self, name: Option<&str>, size: Option<&str>) {
        let preset = match size.map(IconSize::parse) {
            Some(None) => {
                tracing::warn!("no such icon size; try sm, md, lg or xl");
                return;
            }
            Some(Some(size)) => size,
            None => {
                tracing::info!("icon size is {}", self.cfg.desktop.icon_size.id());
                return;
            }
        };
        match name {
            None => {
                self.cfg.desktop.icon_size = preset;
                self.positions.set_default_size(preset);
            }
            Some(name) => self.positions.set_icon_size(name, preset),
        }
        self.save_positions();
        // The window keeps its top edge: the centre shifts by half the height difference.
        for window in self.windows.clone() {
            let name = window.name().to_string();
            if matches!(name.as_str(), n if name != n) {
                continue;
            }
            if let Some(item) = self.items.get(&name) {
                window.update(&self.view_for(item));
            }
        }
        self.place_all();
    }

    fn set_visible(&mut self, visible: bool) {
        self.hidden = !visible;
        if visible {
            // "Show" means the desktop as it is now, not the windows that happen to survive. An
            // icon whose widget was closed is still a file on the desktop, and there is no other
            // way to get it back.
            self.sync_windows();
        }
        for window in self.windows.clone() {
            if visible {
                window.show();
            } else {
                window.window().set_visible(false);
            }
        }
        if visible {
            self.place_all();
        }
        tracing::info!("icons {}", if visible { "shown" } else { "hidden" });
        self.update_status();
    }

    /// A name from another process, resolved inside the desktop directory. No name means the
    /// directory itself; a name that is not there is refused rather than trusted, because a
    /// command that crosses a process boundary must not get to name paths the desktop does not
    /// own.
    fn desktop_path(&self, name: Option<&str>) -> Option<PathBuf> {
        let Some(name) = name else {
            return Some(self.paths.desktop_dir.clone());
        };
        let candidate = self.paths.desktop_dir.join(name);
        candidate.exists().then_some(candidate)
    }

    fn missing_in_desktop(&self, name: Option<&str>) {
        self.error(&format!(
            "nothing named {} in {}",
            name.unwrap_or("(unnamed)"),
            self.paths.desktop_dir.display()
        ));
    }

    /// A terminal looking at `dir`. The menu row and the verb share this, so a keybinding and a
    /// click cannot drift apart on which terminal wins or what gets said when none does.
    fn terminal_at(&self, dir: &Path) {
        let dir = if dir.is_dir() {
            dir.to_path_buf()
        } else {
            dir.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        if let Err(e) = actions::open_terminal(&dir, &self.cfg.desktop.terminal) {
            self.error(&e.to_string());
        }
    }

    /// Show `path` in a file manager — the folder itself when it *is* a folder.
    fn reveal_at(&self, path: &Path) {
        if let Err(e) = actions::reveal(path) {
            self.error(&e.to_string());
        }
    }

    /// The preset one item is drawn at: its own override, or the desktop-wide preset.
    fn effective_size(&self, name: &str) -> IconSize {
        self.positions
            .sizes
            .get(name)
            .cloned()
            .unwrap_or(self.positions.default_size)
    }

    fn quit(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.save_positions();
        self.main_loop.quit();
    }

    // ------------------------------------------------------------------ item actions

    fn activate(&mut self, name: &str, _double: bool) {
        let Some(item) = self.items.get(name).cloned() else {
            return;
        };
        let debounce = std::time::Duration::from_millis(self.cfg.desktop.launch_debounce_ms.max(1));
        // Nothing is recorded about the launch itself: a double-click used to rewrite the
        // state file to bump a counter that only ever ordered the `apps` submenu.
        if let Err(e) = actions::launch(&item, &mut self.latches, debounce) {
            self.error(&e.to_string());
        }
    }

    fn launch(&mut self, name: &str, action: Option<&str>) {
        let Some(item) = self.items.get(name).cloned() else {
            tracing::warn!("no item {name}");
            return;
        };
        let debounce = std::time::Duration::from_millis(self.cfg.desktop.launch_debounce_ms.max(1));
        let outcome = match action {
            Some(action) => actions::launch_action(&item, action, &mut self.latches, debounce),
            None => actions::launch(&item, &mut self.latches, debounce),
        };
        if let Err(e) = outcome {
            self.error(&e.to_string());
        }
    }

    /// The dotfile policy in force: what the person last toggled on the desktop, or the
    /// config's answer if they never touched it.
    fn show_hidden(&self) -> bool {
        self.positions
            .show_hidden
            .unwrap_or(self.cfg.desktop.show_hidden)
    }

    fn rescan(&mut self) {
        let items = store::index(&store::scan(
            &self.paths.desktop_dir,
            self.show_hidden(),
            self.i18n.lang(),
        ));
        // What the bus hears is the diff. A rescan runs on every inotify batch, so a
        // blanket "everything changed" would tell a listener nothing it could not guess and
        // cost a signal per file on the desktop each time.
        for gone in self.items.keys() {
            if !items.contains_key(gone) {
                self.events.item_removed(gone);
            }
        }
        for fresh in items.keys() {
            if !self.items.contains_key(fresh) {
                self.events.item_added(fresh);
            }
        }
        self.items = items;
        self.sync_windows();
        self.place_all();
        self.update_status();
    }

    /// Lay every item on the grid from the camera centre out, in the order the desktop
    /// lists them. Only the positions change; nothing here reorders a window (§5.3).
    /// Pack every icon into the grid, in `mode`'s order.
    ///
    /// The grid is camera-anchored, so a rearrange follows the view rather than resetting it:
    /// the top-left slot stays wherever the top-left icon already is, and a desktop arranged
    /// from the far corner stays in the far corner.
    fn arrange(&mut self, mode: crate::model::sort::SortOrder) {
        // Every layout pass is also the way back from a closed widget: laying the desktop out
        // means laying all of it out, and a closed icon is still a file on the desktop.
        self.sync_windows();
        // The order comes from `model::sort`, which is pure and tested. What it replaces is a
        // comparison of "is a directory" over `HashMap` keys: five of six items compared equal,
        // so the layout kept hash order and changed between runs of the same program on the
        // same files. A row labelled "Sort by Name" must not be a dice roll.
        let rows: Vec<crate::model::sort::Sortable> = self
            .items
            .values()
            .map(|i| {
                let size = std::fs::metadata(&i.path).map(|m| m.len()).unwrap_or(0);
                crate::model::sort::Sortable::of(i, size)
            })
            .collect();
        let names = crate::model::sort::order(&rows, mode);
        let first = self
            .windows
            .iter()
            .filter_map(|w| self.positions.position(w.name()))
            .min_by_key(|p| (-p.1, p.0))
            .unwrap_or_else(|| self.grid.slot_centre(self.camera, 0));
        for (index, name) in names.iter().enumerate() {
            let col = (index % self.grid.columns) as i32;
            let row = (index / self.grid.columns) as i32;
            let point = (
                first.0 + col * self.grid.spacing[0],
                first.1 - row * self.grid.spacing[1],
            );
            self.positions.set_position(name, point);
        }
        // Every remembered cell is about to be replaced, and no window is mid-anything.
        self.placements = crate::model::placement::Placements::default();
        tracing::info!(
            order = mode.key(),
            items = names.len(),
            "arranged the desktop"
        );
        self.save_positions();
        self.place_all();
    }

    fn rearrange(&mut self) {
        self.arrange(crate::model::sort::SortOrder::Name);
    }

    // ------------------------------------------------------------------ clipboard

    fn clipboard_offer(&mut self, paths: &[PathBuf], cut: bool) {
        // Both clipboard entry points say what they found, because the alternative is a Copy
        // or Paste that vanishes without a trace and a bug report that has nothing in it.
        let Some(display) = gtk4::gdk::Display::default() else {
            tracing::warn!("no GDK display, so the clipboard is unreachable");
            return;
        };
        let clipboard = gtk4::gdk::Display::clipboard(&display);
        tracing::debug!(count = paths.len(), cut, "offering to the clipboard");
        if let Err(e) = clip::offer(&clipboard, paths, cut) {
            tracing::warn!("{e}");
        }
    }

    fn paste(&mut self) {
        let Some(display) = gtk4::gdk::Display::default() else {
            tracing::warn!("no GDK display, so the clipboard is unreachable");
            return;
        };
        let clipboard = gtk4::gdk::Display::clipboard(&display);
        let state = clip::ClipState::of(&clipboard);
        tracing::debug!(
            files = state.files,
            text = state.text,
            image = state.image,
            uri = state.uri,
            "paste asked; what the clipboard advertises"
        );
        if !state.pasteable() {
            // Wayland hands a clipboard's offer to whichever client holds the keyboard, and
            // a desktop widget usually holds nothing. So "the clipboard looks empty" is the
            // normal answer to a paste asked for from a terminal — the formats are not
            // visible to us, not absent. Say it where the person can find it, because every
            // other symptom of that is a paste that silently did nothing.
            tracing::warn!(
                "the clipboard offers us nothing: formats visible to this surface are \
                 files={files} text={text} image={image} uri={uri} — on Wayland only the \
                 focused client is shown them, so paste from a menu the compositor has \
                 focused, or give the desktop focus first",
                files = state.files,
                text = state.text,
                image = state.image,
                uri = state.uri,
            );
            return;
        }
        // Our own copy, answered from memory. The clipboard's bytes go only to the focused
        // client, and an icon is furniture the compositor will not focus, so asking driftwm
        // for what we ourselves copied can wait forever. GTK is the authority on whether we
        // still hold the selection, so a copy made elsewhere in the meantime wins correctly.
        if let Some(owned) = clip::still_ours(&clipboard) {
            tracing::debug!(
                files = owned.paths.len(),
                cut = owned.cut,
                "pasting what this desktop itself copied"
            );
            self.on_clip(clip::ClipContent::Files {
                paths: owned.paths,
                cut: owned.cut,
            });
            return;
        }
        if clipboard.is_local() {
            // Still our selection, nothing remembered: that is a cut whose move is done.
            // Asking for its bytes would be pointless even if it were safe, and it is not
            // safe — see `clip::read`, whose first act is to refuse a read of our own.
            tracing::warn!(
                "this desktop still owns the selection, and has nothing to paste from it: a \
                 cut is pasted once, and the files are already where they were moved to"
            );
            return;
        }
        self.read_with_focus(clipboard);
    }

    /// Read somebody else's selection from a window that can hold the keyboard.
    ///
    /// Wayland shows a selection's bytes to the focused client, and this desktop's windows are
    /// icons — furniture the compositor was told not to focus. So pasting another application's
    /// copy needs a seat, and the only seat a Wayland client can be offered is a window: this
    /// one is 1×1, exists for the length of one read, and is gone when the answer arrives.
    ///
    /// Nothing here polls or sleeps. `is-active` is the compositor saying we hold the keyboard,
    /// and that is what the read waits for; the one-shot timer is the same call in case we are
    /// never given it, so a compositor that declines focus produces a readable warning rather
    /// than a Paste that waits forever. Both paths run the read at most once.
    fn read_with_focus(&mut self, clipboard: gtk4::gdk::Clipboard) {
        let window = menus::anchor_window();
        let started = Rc::new(Cell::new(false));
        let start = {
            let started = Rc::clone(&started);
            let window = window.clone();
            let clipboard = clipboard.clone();
            Rc::new(move || {
                if started.replace(true) {
                    return;
                }
                let window = window.clone();
                let weak = core_weak();
                clip::read(&clipboard, move |content| {
                    // Out with the seat, whether the answer was a file list or nothing at all:
                    // a 1×1 window that outlives its read is an icon nobody placed.
                    window.destroy();
                    with_core(&weak, move |core| core.on_clip(content));
                });
            })
        };
        {
            let start = Rc::clone(&start);
            window.connect_is_active_notify(move |w| {
                if w.is_active() {
                    start();
                }
            });
        }
        tracing::debug!("borrowing a 1×1 window to hold the keyboard for this read");
        menus::present_anchor(&window);
        let eventually = Rc::clone(&start);
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            eventually()
        });
    }

    fn on_clip(&mut self, content: clip::ClipContent) {
        let desktop = self.paths.desktop_dir.clone();
        let exists = |p: &Path| p.exists();
        match content {
            // Loud on purpose. Every other symptom of an empty clipboard is a Paste that
            // appears to do nothing, and the reason is a Wayland rule no one thinks to
            // suspect: only the focused client is shown what the clipboard holds.
            clip::ClipContent::Nothing => {
                tracing::warn!(
                    "nothing to paste: the clipboard offered no bytes. On Wayland a selection's \
                     contents are shown only to the focused client, so paste from a window the \
                     compositor has focused"
                );
            }
            clip::ClipContent::Files { paths, cut } => {
                let plan = paste::plan_files(&paths, cut, &desktop, &exists);
                let written = self.run_plan(plan);
                // A cut is spendable once. The files are elsewhere now, and a second Paste
                // would only complain about names that no longer exist — so the remembered
                // offer goes, and `is_local` stops answering for a move already done.
                if cut && written > 0 {
                    clip::forget();
                }
            }
            clip::ClipContent::Image { bytes, mime } => {
                let suggestion = paste::suggestion(
                    &clip::ClipContent::Image {
                        bytes: vec![],
                        mime: mime.clone(),
                    },
                    &self.i18n,
                )
                .unwrap_or_else(|| "Image.png".into());
                let weak = core_weak();
                dialogs::ask_text(
                    &self.i18n.tr("paste", &[]),
                    &self.i18n.tr("paste_image_prompt", &[]),
                    &suggestion,
                    &self.i18n,
                    move |name| {
                        if let Some(name) = name {
                            with_core(&weak, move |core| {
                                let plan = paste::plan_bytes(
                                    bytes.clone(),
                                    &mime,
                                    &core.paths.desktop_dir,
                                    &name,
                                    &|p| p.exists(),
                                );
                                core.run_plan(plan);
                            });
                        }
                    },
                );
            }
            clip::ClipContent::Text(text) => {
                let suggestion = self.i18n.tr("text_suggestion", &[]);
                let weak = core_weak();
                dialogs::ask_text(
                    &self.i18n.tr("paste", &[]),
                    &self.i18n.tr("paste_text_prompt", &[]),
                    &suggestion,
                    &self.i18n,
                    move |name| {
                        if let Some(name) = name {
                            with_core(&weak, move |core| {
                                let plan = paste::plan_text(
                                    text.clone(),
                                    &core.paths.desktop_dir,
                                    &name,
                                    &|p| p.exists(),
                                );
                                core.run_plan(plan);
                            });
                        }
                    },
                );
            }
            clip::ClipContent::Url(url) => {
                let plan = paste::plan_url(url, &desktop, "", &exists);
                self.run_plan(plan);
            }
        }
    }

    /// Run a paste plan, and report how many files actually landed.
    fn run_plan(&mut self, plan: paste::Plan) -> usize {
        for (path, reason) in &plan.refused {
            self.error(&format!("{}: {reason}", path.display()));
        }
        if plan.is_empty() {
            return 0;
        }
        let (written, errors) = paste::execute(&plan);
        for e in errors {
            self.error(&e.to_string());
        }
        self.rescan();
        // A new file lands in the free slot nearest the ones already placed, which is
        // where a paste from a file manager would have put it.
        let landed = written.len();
        for path in written {
            if let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) {
                if self.positions.position(&name).is_none() {
                    let slot = self.grid.first_free_slot(self.camera, &self.occupied());
                    self.positions
                        .set_position(&name, self.grid.slot_centre(self.camera, slot));
                }
            }
        }
        self.save_positions();
        self.place_all();
        landed
    }

    // ------------------------------------------------------------------ menus

    fn open_menu(&mut self, root: Root, name: Option<String>, screen: Option<[f64; 2]>) {
        self.menus.close_all();
        let (entries, problems) = self.menu_rows(name.as_deref(), |ctx| menu::build(root, ctx));
        for problem in problems {
            // One bad row costs one row: the menu still opens with everything else (§9.1).
            tracing::warn!("{}: {}", problem.path, problem.message);
        }
        if entries.is_empty() {
            tracing::debug!("{} holds nothing to show", root.key());
            return;
        }
        self.show_menu(entries, root, name, screen);
    }

    /// One submenu as the whole menu: `driftwm-desktop menu apps`.
    fn open_named(&mut self, submenu: &str, target: Option<&str>, screen: Option<[f64; 2]>) {
        self.menus.close_all();
        // The item travels with the request. `menu icon_size --icon todo.md` asks for one file's
        // submenu, and dropping the name here made the page answer about the desktop instead:
        // no mark, no per-item rows, and a submenu that looked like it ignored the icon.
        let (entries, problems) =
            self.menu_rows(target, |ctx| match menu::build_named(submenu, ctx) {
                Some(rows) => (rows, Vec::new()),
                None => (Vec::new(), Vec::new()),
            });
        for problem in problems {
            tracing::warn!("{}: {}", problem.path, problem.message);
        }
        if entries.is_empty() {
            // Naming the alternatives is the whole message: a menu that opens nothing and
            // says nothing is indistinguishable from a keybinding that did not fire.
            self.error(&format!(
                "no submenu named \"{submenu}\". The config names {}; the built-in dynamic \
                ones are {}.",
                if self.cfg.menus.is_empty() {
                    "nothing".to_string()
                } else {
                    self.cfg
                        .menus
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                },
                menu::builtin::DYNAMIC
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            return;
        }
        self.show_menu(entries, Root::Desktop, target.map(str::to_string), screen);
    }

    /// The rows of a menu, with every `when` and dynamic source evaluated
    /// against the item the menu was opened on. Both open paths need this, and the borrow
    /// of `self` has to be over before either of them can show anything.
    fn menu_rows(
        &self,
        name: Option<&str>,
        build: impl FnOnce(
            &menu::BuildContext<'_>,
        ) -> (
            Vec<MenuEntry>,
            Vec<crate::config::menu_spec::ValidationError>,
        ),
    ) -> (
        Vec<MenuEntry>,
        Vec<crate::config::menu_spec::ValidationError>,
    ) {
        let item = name.and_then(|n| self.items.get(n));
        let is_dir = item
            .map(|i| i.kind == crate::model::item::ItemKind::Directory)
            .unwrap_or(false);
        let visibility = match item {
            Some(_) => Visibility::for_item(is_dir),
            None => Visibility::default(),
        };
        let clip_ready = gtk4::gdk::Display::default()
            .map(|d| clip::ClipState::of(&gtk4::gdk::Display::clipboard(&d)).pasteable())
            .unwrap_or(false);
        let visibility = Visibility {
            clip: clip_ready,
            selected: !self.selected.is_empty(),
            ..visibility
        };
        let ctx = menu::BuildContext {
            spec: &self.cfg,
            i18n: &self.i18n,
            visibility,
            item,
            // The size the menu is *about*, not the size the config file mentions. Marking the
            // configured preset in an icon's own menu meant the row lit up where the desktop
            // default was, while the icon itself was whatever the person had last set it to —
            // so setting it looked like a row that did nothing.
            current_size: Some(match name {
                Some(n) => self.effective_size(n),
                None => self.positions.default_size,
            }),
            default_size: self.positions.default_size,
            show_hidden: self.show_hidden(),
            client: self.client.as_ref(),
            desktop_dir: &self.paths.desktop_dir,
        };
        build(&ctx)
    }

    /// Draw the rows and put the window where the pointer was.
    fn show_menu(
        &mut self,
        entries: Vec<MenuEntry>,
        root: Root,
        name: Option<String>,
        screen: Option<[f64; 2]>,
    ) {
        let weak = core_weak();
        let target = name.clone();
        let rendered = render::render(&entries, move |entry| {
            let target = target.clone();
            with_core(&weak, move |core| core.run_entry(entry, target));
        });
        if rendered.is_empty() {
            return;
        }
        let target = self.menu_target(root, name.as_deref(), screen);
        self.menu_point = Some(target);
        // A menu is a popup surface whenever there is something to hang it from: the icon's
        // own window for an icon menu, or a 1×1 window we place at the canvas point for a menu
        // opened on empty canvas. Only with no compositor at all — nowhere to put anything —
        // does it fall back to a window of its own.
        let cap = menus::fit_height(self.active_output().map(|o| o.size[1]).unwrap_or(0));
        let surface = match self.menu_anchor() {
            Some(anchor) => {
                let owns = anchor.1;
                if owns {
                    menus::present_anchor(&anchor.0);
                }
                let surface = menus::popup_on(&rendered, &self.i18n, &anchor.0, owns, cap);
                if !owns {
                    // Hung off a window that is already on screen: raise it now.
                    surface.show_popup();
                }
                surface
            }
            None => menus::popup_free(&rendered, &self.i18n, cap),
        };
        // Then pull the point in, so a menu asked for near an edge is a menu with a scrollbar
        // rather than a menu with rows nobody can reach.
        let target = self.clamp_into_view(target, surface.natural_size());
        self.menu_wanted = Some((surface.title().to_owned(), target));
        // The model and the action group must outlive this call; GTK holds the widgets, we
        // hold the `Rendered` that owns them.
        self._rendered.retain(|r| !r.is_empty());
        self._rendered.push(rendered);
        self.menus.push(surface);
    }

    /// The window a menu's popup hangs from, and whether this menu owns it.
    ///
    /// Always an owned 1×1 window, placed at the menu's point before the popup is raised.
    ///
    /// The obvious parent for an icon's menu is the icon's own window, and that was tried
    /// first: the popup then grabs the pointer, and a widget window is furniture the compositor
    /// will not focus, so the grab is refused and GTK pops the menu straight back down — the
    /// menu opens and draws nothing at all. A tiny window of our own is focusable, the compositor
    /// moves it wherever the menu was asked to open, and the popup follows it (measured against
    /// driftwm: placed, drawn, and repositioned with the parent). Closing the menu destroys it.
    fn menu_anchor(&self) -> Option<(gtk4::Window, bool)> {
        // No compositor means nothing to place the anchor with, so a popup would open wherever
        // the window happened to land. The window surface says so honestly instead.
        self.client.as_ref()?;
        Some((menus::anchor_window(), true))
    }

    /// Where a menu should sit, in canvas units.
    ///
    /// An icon's menu goes at the icon, which the position store already knows. A canvas
    /// menu goes where it was asked to go; with no coordinate asked, at the pointer — and
    /// the pointer's canvas point comes from the compositor, because only the compositor
    /// can turn a global screen position into a canvas one. Failing all of that, the camera
    /// centre, which is where a menu is at least reachable.
    fn menu_target(&self, root: Root, name: Option<&str>, screen: Option<[f64; 2]>) -> Point {
        if root == Root::Icon {
            if let Some(n) = name {
                if let Some(p) = self.positions.position(n) {
                    return (p.0, p.1);
                }
            }
        }
        if let Some([x, y]) = screen {
            return (x.round() as i32, y.round() as i32);
        }
        if let Some(canvas) = self
            .client
            .as_ref()
            .and_then(|c| c.cursor().ok())
            .and_then(|c| c.canvas)
        {
            return (canvas.0.round() as i32, canvas.1.round() as i32);
        }
        (self.camera.0.round() as i32, self.camera.1.round() as i32)
    }

    /// Pull a menu's anchor point inside the view that is actually on screen.
    ///
    /// The canvas is unbounded and a window can be parked anywhere on it, but a popup is
    /// placed against its parent by the positioner and driftwm never re-clamps it to the
    /// output: asked for near the top edge, the menu renders with its first rows off screen.
    /// Y grows upward on the canvas, and a popup grows *up* from its anchor, so the anchor's
    /// ceiling is the top of the view minus the menu's own height, and its floor is a margin
    /// off the bottom. A menu taller than the view cannot be rescued by arithmetic and is
    /// left at the vertical centre, where its scrollbar is the only way to see the rest.
    fn clamp_into_view(&self, want: Point, menu: (i32, i32)) -> Point {
        let Some(out) = self.active_output() else {
            return want;
        };
        let zoom = if self.zoom > 0.0 { self.zoom } else { 1.0 };
        let half_w = (out.size[0] as f64 / 2.0) / zoom;
        let half_h = (out.size[1] as f64 / 2.0) / zoom;
        // Canvas units, from pixels: the menu is measured in the output's pixels.
        let w = menu.0 as f64 / zoom;
        let h = menu.1 as f64 / zoom;
        let margin = 12.0;

        let (want_x, want_y) = (want.0 as f64, want.1 as f64);
        let x = if w >= half_w * 2.0 {
            self.camera.0
        } else {
            want_x
                .max(self.camera.0 - half_w + w / 2.0 + margin)
                .min(self.camera.0 + half_w - w / 2.0 - margin)
        };
        let y = if h >= half_h * 2.0 {
            self.camera.1
        } else {
            want_y
                .max(self.camera.1 - half_h + margin)
                .min(self.camera.1 + half_h - h - margin)
        };
        (x.round() as i32, y.round() as i32)
    }

    /// Hand the open menu to the compositor to place. The window is only movable once it
    /// is mapped, so this runs from the snapshot that first shows it, and stays pending —
    /// never on a timer — until that snapshot arrives (§5.3).
    fn place_menu(&mut self, state: &crate::driftwm::protocol::StateInfo) {
        let Some((title, centre)) = self.menu_wanted.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        // The snapshot we are standing in, not the mailbox: `on_snapshot` took the mailbox
        // empty to get here, and reading it again answered `None` forever — which is how a
        // menu ended up wherever driftwm felt like putting it while the log still said
        // `sent: menu`.
        let pid = std::process::id();
        let ids = [crate::ui::AppId::Menu.id(), crate::ui::AppId::Icon.id()];
        let Some(window) = Client::our_windows_any(state, &ids, pid)
            .into_iter()
            .find(|w| w.title == title)
        else {
            return;
        };
        match client.move_to(window.id, centre.0, centre.1) {
            Ok(()) => {
                // Focus is what lets Escape and typing reach it, and what the close-on-blur
                // rule needs in order to mean anything.
                if let Err(e) = client.focus(window.id) {
                    tracing::debug!("focus menu: {e}");
                }
                // The anchor is where the person clicked, so the popup can be raised now: a
                // popup is positioned by the compositor relative to its parent, and raising it
                // earlier would show it wherever the window first landed.
                self.menus.raise_popup(&title);
                self.menu_wanted = None;
            }
            Err(e) if matches!(Refusal::of(&e), Refusal::NotOnScreenYet) => {}
            Err(e) => {
                tracing::warn!("cannot place the menu at ({}, {}): {e}", centre.0, centre.1);
                self.menu_wanted = None;
            }
        }
    }

    /// Everything a `%`-code can resolve to, from the snapshot the UI already holds — no
    /// extra round trip while a menu is open (§6.5).
    fn placeholders(&self, name: Option<&str>) -> menu::exec::Placeholders {
        let item = name.and_then(|n| self.items.get(n));
        let path = item.map(|i| i.path.to_string_lossy().into_owned());
        let centre = item.and_then(|i| self.positions.position(&i.name));
        // The compositor is the only thing that can say where the pointer is in canvas
        // units, and a menu opened on the desktop has nothing else to be "at": without this
        // fall-through, `%canvas_x%` in a desktop-menu command expanded to nothing at all.
        let cursor = self.client.as_ref().and_then(|c| c.cursor().ok());
        let canvas = centre
            .map(|p| (p.0 as f64, p.1 as f64))
            .or(self.menu_point.map(|p| (p.0 as f64, p.1 as f64)))
            .or(cursor.as_ref().and_then(|c| c.canvas));
        menu::exec::Placeholders {
            path: path.clone(),
            file: item.map(|i| i.name.clone()),
            name: item.map(|i| i.display_name.clone()),
            dir: item
                .and_then(|i| i.path.parent())
                .map(|p| p.to_string_lossy().into_owned()),
            desktop: self.paths.desktop_dir.to_string_lossy().into_owned(),
            canvas,
            screen: cursor.as_ref().map(|c| (c.x, c.y)),
            output: cursor
                .as_ref()
                .map(|c| c.output.clone())
                .filter(|o| !o.is_empty())
                .or_else(|| {
                    self.outputs
                        .iter()
                        .find(|o| o.active)
                        .map(|o| o.name.clone())
                }),
            zoom: Some(self.zoom),
            uri: None,
        }
    }

    /// The output the camera is on, which is the one a `%output` names.
    fn active_output(&self) -> Option<&OutputInfo> {
        self.outputs
            .iter()
            .find(|o| o.active)
            .or_else(|| self.outputs.first())
    }

    fn run_entry(&mut self, entry: MenuEntry, target: Option<String>) {
        let kind = match entry.kind {
            MenuKind::Leaf(kind) => kind,
            MenuKind::Separator | MenuKind::Header => return,
            MenuKind::Submenu(_) => {
                // GTK opens a submenu itself; an `exec` on a submenu row is the config's
                // way of running a command instead of opening, which render has already
                // wired as a leaf.
                return;
            }
        };
        match kind {
            ActionKind::Builtin(builtin) => self.run_builtin(builtin, target),
            ActionKind::Command(spec) => {
                let ph = self.placeholders(target.as_deref());
                if let Err(e) = menu::exec::spawn(&spec, &ph) {
                    tracing::warn!("{}: {e}", spec.describe());
                }
            }
            ActionKind::LaunchApp { id } => match actions::app_by_id(&id) {
                Some(app) => {
                    if let Err(e) = app.launch_uris(&[], None::<&gtk4::gio::AppLaunchContext>) {
                        self.error(&format!("{id}: {e}"));
                    }
                }
                None => self.error(&format!("{id} is not installed")),
            },
            ActionKind::OpenWith { id } => {
                let Some(path) = target
                    .and_then(|n| self.items.get(&n))
                    .map(|i| i.path.clone())
                else {
                    return;
                };
                if let Err(e) = actions::open_with_app(&path, &id) {
                    self.error(&e.to_string());
                }
            }
            ActionKind::GoToBookmark { name } => {
                if let Some(client) = &self.client {
                    if let Err(e) = client.action(&format!("goto-bookmark {name}")) {
                        tracing::warn!("bookmark {name}: {e}");
                    }
                }
            }
            ActionKind::OpenPath { path } => {
                if let Err(e) = actions::open_path(&path) {
                    self.error(&e.to_string());
                }
            }
        }
    }

    /// The closed vocabulary of built-ins. Anything the config can express is handled in
    /// `run_entry`; this is the code behind the ids that need live state (§6.3).
    fn run_builtin(&mut self, builtin: Builtin, target: Option<String>) {
        let item = target.as_ref().and_then(|n| self.items.get(n)).cloned();
        // Canvas rows have no icon target: they act on the desktop directory
        // itself, the way the CLI verbs do. An empty path here made every
        // spawn fail with ENOENT, because current_dir("") never resolves.
        let desktop_dir = self.paths.desktop_dir.clone();
        let path = || {
            item.clone()
                .map(|i| i.path.clone())
                .unwrap_or_else(|| desktop_dir.clone())
        };
        match builtin {
            Builtin::NewFolder => self.ask_name(true),
            Builtin::NewFile => self.ask_name(false),
            Builtin::NewLauncher => {
                let weak = core_weak();
                dialogs::new_launcher(&self.i18n, move |fields| {
                    let Some(fields) = fields.and_then(|f| f.resolve()) else {
                        tracing::debug!(
                            "the launcher form was cancelled, or left without a command"
                        );
                        return;
                    };
                    with_core(&weak, move |core| {
                        match actions::write_launcher(
                            &core.paths.desktop_dir,
                            &fields.name,
                            &fields.exec,
                            &fields.icon,
                        ) {
                            Ok(p) => core.after_create(&p),
                            Err(e) => core.error(&e.to_string()),
                        }
                    });
                });
            }
            Builtin::Paste => self.paste(),
            Builtin::Refresh => self.rescan(),
            // "Rearrange" tidies into the default order; each `Sort by …` row picks its own.
            // They used to be one arm, which is how "Sort by Name" ended up answering whatever
            // hash order the items happened to be in.
            Builtin::RearrangeIcons => self.rearrange(),
            Builtin::SortByName => self.arrange(crate::model::sort::SortOrder::Name),
            Builtin::SortByType => self.arrange(crate::model::sort::SortOrder::Type),
            Builtin::SortBySize => self.arrange(crate::model::sort::SortOrder::Size),
            Builtin::SortByDate => self.arrange(crate::model::sort::SortOrder::Date),
            Builtin::ResetGrid => self.on_command(Command::ResetGrid),
            Builtin::RestorePositions => {
                self.scratch.clear();
                self.save_positions();
                self.place_all();
            }
            Builtin::ToggleIcons => self.set_visible(self.hidden),
            Builtin::ToggleHidden => {
                // The row is labelled "Show Hidden Files", so this is about dotfiles and
                // not about whether the desktop has its icons at all — which is what
                // `ToggleIcons`, `show` and `hide` are for.
                let now = !self.show_hidden();
                self.positions.set_show_hidden(now);
                self.save_positions();
                self.rescan();
                tracing::info!("dotfiles {}", if now { "shown" } else { "hidden" });
            }
            Builtin::ShowAll => {
                for name in self.items.keys() {
                    self.positions.set_hidden(name, false);
                }
                self.save_positions();
                self.rescan();
            }
            Builtin::ReloadConfig => match ConfigFile::load(&self.paths.config) {
                Ok((cfg, _)) => {
                    let keep_hidden = self.hidden;
                    self.cfg = cfg;
                    self.events.config_reloaded();
                    self.i18n
                        .set_lang(&crate::ui::i18n::detect(&self.cfg.desktop.lang));
                    self.grid = Grid::new(
                        self.cfg.grid.columns,
                        self.cfg.grid.spacing,
                        self.cfg.grid.origin,
                    );
                    self.hidden = keep_hidden;
                    self.sync_windows();
                    self.place_all();
                    tracing::info!("reloaded {}", self.paths.config.display());
                }
                Err(e) => self.error(&e.to_string()),
            },
            Builtin::IconSizeSm
            | Builtin::IconSizeMd
            | Builtin::IconSizeLg
            | Builtin::IconSizeXl => {
                let size = match builtin {
                    Builtin::IconSizeSm => IconSize::Sm,
                    Builtin::IconSizeMd => IconSize::Md,
                    Builtin::IconSizeLg => IconSize::Lg,
                    _ => IconSize::Xl,
                };
                match target {
                    Some(name) => self.icon_size_command(Some(&name), Some(size.id())),
                    None => self.icon_size_command(None, Some(size.id())),
                }
            }
            Builtin::IconSizeAllSm
            | Builtin::IconSizeAllMd
            | Builtin::IconSizeAllLg
            | Builtin::IconSizeAllXl => {
                let size = match builtin {
                    Builtin::IconSizeAllSm => IconSize::Sm,
                    Builtin::IconSizeAllMd => IconSize::Md,
                    Builtin::IconSizeAllLg => IconSize::Lg,
                    _ => IconSize::Xl,
                };
                self.cfg.desktop.icon_size = size;
                self.icon_size_command(None, Some(size.id()));
            }
            Builtin::Launch | Builtin::Open => {
                if let Some(name) = target {
                    self.activate(&name, true);
                }
            }
            Builtin::OpenWith => {
                let Some(name) = target else { return };
                let Some(item) = item else { return };
                let weak = core_weak();
                let choices = open_with_choices(&item);
                if choices.is_empty() {
                    // Nothing in GIO's database takes this type. The built-in chooser is
                    // the fallback (§12), and with no applications at all there is nothing
                    // to choose: say so instead of opening an empty dialog.
                    self.error(&self.i18n.tr("no_applications", &[]));
                    return;
                }
                dialogs::choose_app(
                    &self.i18n.tr("open_with", &[]),
                    choices,
                    &self.i18n,
                    move |id| {
                        if let Some(id) = id {
                            with_core(&weak, move |core| {
                                if let Some(item) = core.items.get(&name) {
                                    let path = item.path.clone();
                                    if let Err(e) = actions::open_with_app(&path, &id) {
                                        core.error(&e.to_string());
                                    }
                                }
                            });
                        }
                    },
                );
            }
            Builtin::OpenInFiles | Builtin::Reveal => self.reveal_at(&path()),
            Builtin::OpenTerminalHere => self.terminal_at(&path()),
            Builtin::Copy => self.clipboard_offer(&[path()], false),
            Builtin::Cut => self.clipboard_offer(&[path()], true),
            Builtin::Rename => {
                let Some(name) = target else { return };
                self.rename_one(&name);
            }
            Builtin::Trash => {
                let Some(name) = target else { return };
                self.trash_one(&name);
            }
            Builtin::DeletePermanently => {
                let Some(name) = target else { return };
                let item_path = path();
                let weak = core_weak();
                dialogs::confirm(
                    &self.i18n.tr("delete", &[]),
                    &self.i18n.tr("delete_prompt", &[("name", name.as_str())]),
                    &self.i18n,
                    move |yes| {
                        if yes {
                            with_core(&weak, move |core| {
                                if let Err(e) = actions::delete_permanently(&item_path) {
                                    core.error(&e.to_string());
                                } else {
                                    core.positions.forget(&name);
                                    core.save_positions();
                                    core.rescan();
                                }
                            });
                        }
                    },
                );
            }
            Builtin::Properties => {
                if let Err(e) = actions::properties(&path()) {
                    self.error(&e.to_string());
                }
            }
            Builtin::ReloadWindow => {
                if let Some(name) = target {
                    // A rescan, not a repaint of one window: an icon whose widget went away comes
                    // back through `sync_windows`, which a hand-rolled update would skip.
                    self.rescan();
                    if let Some(item) = self.items.get(&name) {
                        let item = item.clone();
                        if let Some(window) = self.window_for(&name) {
                            window.update(&self.view_for(&item));
                        }
                    }
                }
            }
            Builtin::CloseWidget | Builtin::Minimize => {
                if let Some(id) = target.as_ref().and_then(|n| self.win_ids.get(n)).copied() {
                    if let Some(client) = &self.client {
                        let _ = client.close(id);
                    }
                }
            }
            Builtin::Focus => {
                if let Some(id) = target.as_ref().and_then(|n| self.win_ids.get(n)).copied() {
                    if let Some(client) = &self.client {
                        let _ = client.focus(id);
                    }
                }
            }
            Builtin::About => {
                // The catalogue spells the body out with placeholders, because "which desktop
                // directory, how many icons, where is the state file" is what anyone actually
                // wants to know and no translation can guess it. Passing no arguments is what
                // put literal `{desktop}` text on the screen.
                let desktop = self.paths.desktop_dir.display().to_string();
                let state = self.paths.state.display().to_string();
                let icons = self.items.len().to_string();
                let body = self.i18n.tr(
                    "about_body",
                    &[
                        ("version", env!("CARGO_PKG_VERSION")),
                        ("desktop", &desktop),
                        ("icons", &icons),
                        ("state", &state),
                    ],
                );
                dialogs::info(&self.i18n.tr("about", &[]), &body, &self.i18n)
            }
            Builtin::Quit => self.quit(),
        }
    }

    /// Ask what to call the new folder or file, then make it.
    ///
    /// A cancel is silence: the desktop has enough empty-looking things in it already. The
    /// suggestion is only a starting point — `unique_name` still numbers a collision instead
    /// of overwriting the file that was already there.
    fn ask_name(&mut self, folder: bool) {
        let weak = core_weak();
        let title = self
            .i18n
            .tr(if folder { "new_folder" } else { "new_file" }, &[])
            .to_string();
        let prompt = self
            .i18n
            .tr(
                if folder {
                    "new_folder_prompt"
                } else {
                    "new_file_prompt"
                },
                &[],
            )
            .to_string();
        let suggestion = if folder { "New Folder" } else { "Untitled" };
        dialogs::ask_text(&title, &prompt, suggestion, &self.i18n, move |typed| {
            let Some(typed) = typed.filter(|t| !t.trim().is_empty()) else {
                return;
            };
            with_core(&weak, move |core| {
                let made = if folder {
                    actions::new_folder(&core.paths.desktop_dir, Some(&typed))
                } else {
                    actions::new_file(&core.paths.desktop_dir, Some(&typed))
                };
                match made {
                    Ok(p) => core.after_create(&p),
                    Err(e) => core.error(&e.to_string()),
                }
            });
        });
    }

    /// Move one item to trash, remembering the cell it sat in so a restore can put it back.
    /// Also what Delete does, once per selected item.
    fn trash_one(&mut self, name: &str) {
        let Some(item) = self.items.get(name).cloned() else {
            return;
        };
        if let Some(centre) = self.positions.position(name) {
            self.scratch.insert(name.to_string(), centre);
        }
        self.selected.remove(name);
        match actions::trash(&item.path) {
            Ok(()) => self.rescan(),
            Err(e) => self.error(&e.to_string()),
        }
    }

    /// Ask for a new name. Also what F2 does.
    fn rename_one(&mut self, name: &str) {
        let weak = core_weak();
        let named = name.to_string();
        dialogs::ask_text(
            &self.i18n.tr("rename", &[]),
            &self.i18n.tr("rename_prompt", &[]),
            name,
            &self.i18n,
            move |typed| {
                if let Some(typed) = typed {
                    let current = named.clone();
                    with_core(&weak, move |core| core.rename(&current, &typed));
                }
            },
        );
    }

    fn rename(&mut self, name: &str, typed: &str) {
        let Some(item) = self.items.get(name) else {
            return;
        };
        let from = item.path.clone();
        match actions::rename(&from, typed) {
            Ok(to) => {
                let renamed = to
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // The position belongs to the file, not to its name.
                if let Some(centre) = self.positions.position(name) {
                    if !renamed.is_empty() {
                        self.positions.set_position(&renamed, centre);
                    }
                    self.positions.forget(name);
                }
                self.latches.forget(&from);
                if !renamed.is_empty() && renamed != name {
                    self.events.item_renamed(name, &renamed);
                }
                self.save_positions();
                self.rescan();
            }
            Err(e) => self.error(&e.to_string()),
        }
    }

    fn after_create(&mut self, path: &Path) {
        self.rescan();
        if let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) {
            if self.positions.position(&name).is_none() {
                let slot = self.grid.first_free_slot(self.camera, &self.occupied());
                self.positions
                    .set_position(&name, self.grid.slot_centre(self.camera, slot));
                self.save_positions();
            }
            self.place_all();
        }
    }

    /// The points our icons stand on, for the slot search: the placement we remember for
    /// each of them, plus, for the ones that have settled, where the compositor says they
    /// are. A window still being moved to its slot is deliberately missing — it is reporting
    /// the `(0, 0)` of a configure that has not landed, and counting that as an occupied cell
    /// is what sent new icons to the wrong end of the grid.
    fn occupied(&self) -> Vec<Point> {
        let mut out: Vec<Point> = self
            .items
            .keys()
            .filter_map(|name| self.positions.position(name))
            .collect();
        out.extend(
            self.reported
                .iter()
                .filter(|(id, _)| self.placements.is_resting(**id))
                .map(|(_, point)| *point),
        );
        out
    }

    fn error(&self, message: &str) {
        tracing::error!("{message}");
        dialogs::info(&self.i18n.tr("error", &[]), message, &self.i18n);
    }

    fn update_status(&mut self) {
        self.status.set(serde_json::json!({
            "items": self.items.len(),
            "selected": self.selected.len(),
            "hidden": self.hidden,
            "icon_size": self.cfg.desktop.icon_size.id(),
            "desktop_dir": self.paths.desktop_dir.to_string_lossy(),
            "state_file": self.paths.state.to_string_lossy(),
            "camera": [self.camera.0, self.camera.1],
            "zoom": self.zoom,
            "outputs": self.outputs.iter().map(|o| o.name.clone()).collect::<Vec<_>>(),
            "output": self.active_output().map(|o| o.name.clone()),
            "compositor": self.client.as_ref().map(|c| c.socket_path().to_string_lossy().into_owned()),
            "dropped_snapshots": self.snapshot.dropped(),
            "queued": self.bridge.queued(),
        }));
    }
}

/// The applications that could take this item: the ones GIO associates with its MIME type
/// first, then every other application the session knows.
///
/// The second half is not padding. GIO answers `all_for_type` from `mimeinfo.cache`, the index
/// `update-desktop-database` writes, and that file simply does not exist for a data directory
/// nobody has refreshed — most often a person's own `~/.local/share/applications`, where hand-
/// written entries live. Measured: an entry declaring `MimeType=text/plain;` is returned by
/// `AppInfo::all()`, is absent from `all_for_type("text/plain")` until the cache is generated,
/// and `Open With` then claims nothing can open the file. A chooser that hides most of the
/// applications to make its association look up is the wrong way round: claimants go first
/// because they are the likely answer, and everything else stays in the list because a person
/// choosing "Open With" has already decided to pick.
fn open_with_choices(item: &DesktopItem) -> Vec<dialogs::AppChoice> {
    let mut rows: Vec<dialogs::AppChoice> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut add = |app: &gtk4::gio::AppInfo| {
        let Some(id) = app.id() else { return };
        let id = id.to_string();
        if seen.contains(&id) {
            return;
        }
        seen.push(id.clone());
        rows.push(dialogs::AppChoice {
            name: app.display_name().to_string(),
            id,
            icon: None,
        });
    };

    // The default handler above the rest, then the other claimants, then everyone.
    let default = gtk4::gio::AppInfo::default_for_type(&item.mime, false)
        .and_then(|a| a.id())
        .map(|i| i.to_string());
    if let Some(default) = default.as_deref() {
        if let Some(app) = gtk4::gio::AppInfo::all()
            .into_iter()
            .find(|a| a.id().map(|i| i.as_str() == default).unwrap_or(false))
        {
            add(&app);
        }
    }
    let claimants: Vec<String> = gtk4::gio::AppInfo::all_for_type(&item.mime)
        .into_iter()
        .filter_map(|app| {
            let id = app.id()?;
            let id = id.to_string();
            add(&app);
            Some(id)
        })
        .collect();
    for app in gtk4::gio::AppInfo::all() {
        add(&app);
    }
    // Names, not ids: the claimants are deliberately in front, so only the tail is sorted and
    // the head keeps its order. One pass over `claimants`, not one GIO query per row.
    let head = rows
        .iter()
        .take_while(|r| claimants.contains(&r.id))
        .count();
    rows[head..].sort_by_key(|a| a.name.to_lowercase());
    rows
}

/// Is another desktop already on the bus? Asked on a worker thread with a deadline: the
/// bus name is the lock that keeps two daemons from drawing the same canvas twice, but a
/// session bus that is up and not answering must never be able to stop a desktop starting.
/// So a silent bus answers "no", and this instance carries on without the lock.
fn already_running() -> bool {
    crate::probe::yes_within(
        std::time::Duration::from_millis(1500),
        crate::ipc::service::instance_up,
    )
}

/// Hand `[desktop]`'s theme knobs and everything the session records to GTK, and log
/// what was chosen. Cheap and idempotent, so a config reload re-runs it.
fn apply_look(cfg: &ConfigFile) {
    let look = ui::theme::discover(&ui::theme::Overrides {
        icon_theme: cfg.desktop.icon_theme.clone(),
        gtk_theme: cfg.desktop.gtk_theme.clone(),
        prefer_dark: cfg.desktop.prefer_dark,
    });
    ui::theme::apply(&look);
    // The plate behind the icons is a colour question the person answers, not a theme one:
    // `0.0` paints nothing, and anything above is the text colour at that alpha.
    ui::icon_window::set_icon_backing(cfg.desktop.icon_backing);
}

/// Start the desktop and run until the bus, a menu or the compositor asks us to stop.
pub fn run(_args: Args, paths: Paths, lang: Option<String>, _json: bool) -> Result<()> {
    // Before a single window: the first daemon owns the bus name, and a second one would
    // spend its life fighting it over every position.
    if already_running() {
        return Err(Error::other(format!(
            "{} is already owned by another driftwm-desktop",
            crate::ipc::service::BUS_NAME
        )));
    }
    ui::init()?;
    // The file is created on this first run if it is not there, so everything downstream — the
    // watcher, `config check`, the next restart — reads the same path the menus came from.
    let (cfg, _) = ConfigFile::load_creating(&paths.config)?;
    tracing::info!("using {}", paths.config.display());
    for p in cfg.validate() {
        // Report at startup the same way `config check` does, then carry on without them.
        tracing::warn!("{p}");
    }
    apply_look(&cfg);
    let lang = lang.unwrap_or_else(|| cfg.desktop.lang.clone());

    let stop = Arc::new(AtomicBool::new(false));

    let main_loop = gtk4::glib::MainLoop::new(None, false);
    let (bridge, _runner) = ui::UiRunner::new(4096)?;
    let core = Core::new(
        main_loop.clone(),
        paths,
        cfg,
        Some(&lang),
        bridge.clone(),
        Arc::clone(&stop),
    )?;

    // Ctrl-C and `kill` are requests to save and quit, not hard kills. They are handled as
    // GLib sources on the loop's own context, so the layout is written by the same code a
    // menu item runs and nothing races the UI thread. What this is *not* is a flag some
    // other party polls: a flag nobody reads leaves a process that survives every `kill`
    // while its D-Bus service has already gone, which is one of the ways this desktop used to
    // lose an afternoon's icon placement without ever appearing to exit.
    {
        // glib 0.22 dropped its safe unix-signal sources, so the signals arrive the way every
        // other external fact does: a thread blocks on them and queues the work to the UI
        // loop, which is the only thread allowed to touch a widget or the state file.
        let mut signals = signal_hook::iterator::Signals::new([libc::SIGINT, libc::SIGTERM])
            .map_err(|e| Error::other(format!("install a signal handler: {e}")))?;
        let bridge = bridge.clone();
        std::thread::Builder::new()
            .name("dw-signals".into())
            .spawn(move || {
                for signal in signals.forever() {
                    tracing::info!("signal {signal}: saving the layout and exiting");
                    // Retry rather than drop: this is the one message the process must not
                    // lose, and a queue that is momentarily full is not a reason to keep
                    // running. This thread has nothing else to do, so waiting is free.
                    while bridge.send(UiInbound::Quit).is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            })
            .map_err(|e| Error::other(format!("spawn the signal thread: {e}")))?;
    }

    ui::set_inbound_handler(move |batch| {
        let weak = core_weak();
        for item in batch {
            match item {
                UiInbound::Snapshot(state) => with_core(&weak, |core| core.on_snapshot(*state)),
                UiInbound::FsChanged => with_core(&weak, |core| core.rescan()),
                UiInbound::Quit => with_core(&weak, |core| core.quit()),
                UiInbound::ConfigChanged => {
                    with_core(&weak, |core| {
                        match ConfigFile::load(&core.paths.config) {
                            Ok((cfg, _)) => {
                                core.cfg = cfg;
                                core.grid = Grid::new(
                                    core.cfg.grid.columns,
                                    core.cfg.grid.spacing,
                                    core.cfg.grid.origin,
                                );
                                core.i18n
                                    .set_lang(&crate::ui::i18n::detect(&core.cfg.desktop.lang));
                                apply_look(&core.cfg);
                                core.warned_icons.set(false);
                                core.sync_windows();
                                core.place_all();
                                // The watcher reloaded it, which is the usual way this
                                // happens, so the bus hears about it too.
                                core.events.config_reloaded();
                                tracing::info!("config reloaded");
                            }
                            // The running config wins: a typo must not cost the desktop
                            // its menus (§9.1).
                            Err(e) => tracing::error!("keeping the running config: {e}"),
                        }
                    });
                }
                UiInbound::Command(cmd) => with_core(&weak, move |core| core.on_command(cmd)),
                UiInbound::ChildExited { id, ok } => {
                    tracing::debug!(
                        "child {id} exited {}",
                        if ok { "cleanly" } else { "with an error" }
                    );
                }
            }
        }
    });

    tracing::info!(
        "driftwm-desktop is running on {} ({} items)",
        core.borrow().paths.desktop_dir.display(),
        core.borrow().items.len()
    );
    // The bus is told the same thing the log is. Waiting for the first snapshot instead
    // would be more precise and much less useful: with no compositor there is no snapshot,
    // and a listener would wait forever for news of a desktop that is, in fact, running.
    core.borrow().events.ready();
    main_loop.run();
    // Whatever the last gesture left in memory goes out here. Quitting from the menu, from
    // Ctrl-C and from `kill` make the same promise, and the loop can also end because the
    // compositor went away.
    core.borrow_mut().save_positions();
    tracing::debug!("driftwm-desktop stopped");
    Ok(())
}

/// The inside of a rubber band, given two opposite corners in either order.
///
/// The order is not the caller's problem: a drag gives one corner and the pointer, and
/// which of them is upper-left depends on the way the person moved, and on which way the
/// canvas Y runs. An icon is inside when its centre is, which is what the eye does with a
/// rectangle drawn over a grid.
fn rect_contains(corners: [f64; 4]) -> impl Fn((i32, i32)) -> bool {
    let [ax, ay, bx, by] = corners;
    let (x0, x1) = (ax.min(bx), ax.max(bx));
    let (y0, y1) = (ay.min(by), ay.max(by));
    move |(x, y)| {
        f64::from(x) >= x0 && f64::from(x) <= x1 && f64::from(y) >= y0 && f64::from(y) <= y1
    }
}

/// The inclusive run of names from `anchor` to `target` in the order given — which is the
/// order the icons were scanned in, and therefore the order the user reads them.
///
/// Empty when either name is missing, so a selection whose anchor has since been deleted
/// falls back to selecting the clicked item alone rather than the whole desktop.
fn range_between(order: &[String], anchor: &str, target: &str) -> Vec<String> {
    let (Some(a), Some(b)) = (
        order.iter().position(|n| n == anchor),
        order.iter().position(|n| n == target),
    ) else {
        return Vec::new();
    };
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    order[lo..=hi].to_vec()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_rubber_band_selects_by_centre_and_not_by_corner_order() {
        let corners = rect_contains([100.0, 200.0, 300.0, 400.0]);
        assert!(
            corners((100, 200)),
            "the edge is inside, as a rubber band's is"
        );
        assert!(corners((250, 350)));
        assert!(!corners((99, 300)));
        assert!(!corners((301, 400)));
        // The same box, drawn the other way round: from bottom-right to top-left.
        let reversed = rect_contains([300.0, 400.0, 100.0, 200.0]);
        assert!(reversed((250, 350)));
        assert!(!reversed((99, 300)));
        // A canvas runs Y-up, so a band dragged downward has the greater Y first.
        let downward = rect_contains([0.0, 0.0, 100.0, -100.0]);
        assert!(downward((50, -50)));
        assert!(!downward((50, 10)));
    }

    use super::{range_between, rect_contains};

    #[test]
    fn shift_click_spans_the_icons_between_the_anchor_and_the_target() {
        let order: Vec<String> = ["a.txt", "b.txt", "c.txt", "d.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            range_between(&order, "a.txt", "c.txt"),
            vec!["a.txt", "b.txt", "c.txt"]
        );
        assert_eq!(
            range_between(&order, "d.txt", "b.txt"),
            vec!["b.txt", "c.txt", "d.txt"],
            "a selection dragged upwards is the same run of icons"
        );
        // An anchor that has been deleted selects nothing rather than everything.
        assert!(range_between(&order, "gone.txt", "c.txt").is_empty());
    }
}
