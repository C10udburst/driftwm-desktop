//! The UI side of the boundary: widgets live here, decisions do not (§D1).
//!
//! Threading, once (§D5): the GLib main context owns every widget, so work from the
//! driftwm subscriber, the inotify watcher and the zbus service arrives through
//! [`Bridge`], a queue plus a wake fd that a `unix_fd_add_local` source drains on the UI
//! context. That is the only direction: threads → UI, never UI → thread, and no timer
//! ever ticks while nothing happens.

pub mod dialogs;
pub mod i18n;
pub mod icon_window;
pub mod menus;
pub mod theme;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};

pub use i18n::I18n;

/// The three app ids this program ever uses (D4). Window-rule booleans are sticky-on, so
/// a dialog cannot be "un-widgeted" by a later rule — it needs its own id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppId {
    /// Desktop icons: matches the user's `widget = "movable"` rule.
    Icon,
    /// Rename / confirm / save-as / chooser: an ordinary window, focusable, in Alt-Tab.
    Dialog,
    /// The menu surface behind the popover fallback.
    Menu,
}

impl AppId {
    pub const ICON: &'static str = "driftwm.desktop";
    pub const DIALOG: &'static str = "driftwm.desktop.dialog";
    pub const MENU: &'static str = "driftwm.desktop.menu";

    pub fn id(self) -> &'static str {
        match self {
            AppId::Icon => Self::ICON,
            AppId::Dialog => Self::DIALOG,
            AppId::Menu => Self::MENU,
        }
    }

    pub fn all() -> [AppId; 3] {
        [AppId::Icon, AppId::Dialog, AppId::Menu]
    }
}

/// The id a window carries when nothing said otherwise: the process name, which
/// [`init`] sets to the icon id before `gtk::init` so that a window realized outside any
/// guard is still recognisably ours rather than `driftwm-desktop`, the name of the file.
pub const APP_ID: &str = AppId::ICON;

/// RAII: GTK takes a surface's Wayland app_id from the process name when the surface is
/// created and writes it again at map, so the process is named only for the duration of
/// `realize` + `present`. Measured on GTK 4.22.5 under `weston ← driftwm`, where three
/// windows in one process came out with three ids and three rule matches.
///
/// That is a library behaviour, not a protocol promise, so identity is also written into
/// the title — see [`ICON_TITLE_PREFIX`] — and every consumer reads the title first. If a
/// future GTK stops honouring the per-window id, `doctor` says so instead of the desktop
/// quietly becoming furniture.
pub struct AppIdGuard {
    previous: Option<gtk4::glib::GString>,
}

impl AppIdGuard {
    pub fn new(id: &str) -> Self {
        let previous = gtk4::glib::prgname();
        gtk4::glib::set_prgname(Some(id));
        Self { previous }
    }

    /// Create, realize and map a window under `id`, then restore the process name.
    /// Order matters: `realize` creates the `wl_surface`, `present` maps it.
    pub fn with<T>(id: &str, f: impl FnOnce() -> T) -> T {
        let _guard = Self::new(id);
        f()
    }
}

impl Drop for AppIdGuard {
    fn drop(&mut self) {
        gtk4::glib::set_prgname(self.previous.as_deref());
    }
}

/// The prefix on every icon window's title.
///
/// The second identity, and the one that costs nothing to honour: icons are undecorated,
/// so the prefix is invisible on the desktop and visible to the compositor, which matches
/// titles in its window rules either way. It also means `doctor` can tell an icon from a
/// menu or a dialog even when every window of ours has arrived under the same id — the
/// failure in which the rename dialog becomes desktop furniture, with no keyboard focus and
/// no close button, and the person says "the dialog's buttons do nothing".
///
/// A session may therefore be configured either way, and both are correct:
///
/// ```toml
/// # by id, which is how the plan specified it
/// [[window_rules]]
/// app_id = "driftwm.desktop"
/// widget = "movable"
/// decoration = "none"
///
/// # …or narrowed by title, which also pins the ids of a GTK that stopped honouring them
/// [[window_rules]]
/// app_id = "driftwm.desktop"
/// title  = "driftwm-desktop-icon-*"
/// widget = "movable"
/// decoration = "none"
/// ```
pub const ICON_TITLE_PREFIX: &str = "driftwm-desktop-icon-";

/// The title an icon window carries.
pub fn icon_title(name: &str) -> String {
    format!("{ICON_TITLE_PREFIX}{name}")
}

/// The item behind a title, or `None` when the window is not an icon.
///
/// A file really called `driftwm-desktop-icon-report.pdf` would be read as ours with the
/// prefix eaten. Nobody will name a file that; the alternative is trusting a library
/// behaviour that the compositor can only be asked about after the fact.
pub fn icon_name_of(title: &str) -> Option<&str> {
    title
        .strip_prefix(ICON_TITLE_PREFIX)
        .filter(|n| !n.is_empty())
}

/// Initialise GTK, mapping its error onto ours. Only the UI paths call this: `status`,
/// `config check` and the forwarding subcommands stay GTK-free (§10).
pub fn init() -> Result<()> {
    // Before `gtk::init`, because that is where the id is read: a desktop whose windows
    // reach the compositor as `driftwm-desktop` (the binary's name) matches no rule at all.
    gtk4::glib::set_prgname(Some(APP_ID));
    gtk4::init().map_err(|e| Error::gui("gtk::init", e.to_string()))
}

/// What a worker thread can ask of the UI loop. Everything in here is `Send`; widget
/// types never cross the boundary.
#[derive(Debug)]
pub enum UiInbound {
    /// The compositor stream moved: re-derive every window from this snapshot.
    Snapshot(Box<crate::driftwm::protocol::StateInfo>),
    /// The desktop directory changed on disk.
    FsChanged,
    /// The config file changed on disk.
    ConfigChanged,
    /// A D-Bus (or CLI-forwarded) command.
    Command(crate::ipc::command::Command),
    /// A child process we started has exited.
    #[allow(dead_code)]
    ChildExited { id: u32, ok: bool },
    /// Ctrl-C, `kill`, or a session going down: write the layout out and exit, on the UI
    /// thread, through the same path a menu item takes.
    Quit,
}

/// The handle worker threads hold. Cheap to clone; every method is non-blocking, and no
/// method ever touches a widget.
#[derive(Clone)]
pub struct Bridge {
    /// `Arc` around the `SyncSender`: `std::sync::mpsc::Sender` is `Send` but not `Sync`,
    /// and the zbus service holds a `Bridge` behind a shared reference.
    tx: Arc<SyncSender<UiInbound>>,
    /// The same receiver the UI loop drains, shared so a wake source added from a
    /// producer thread can empty the queue on the UI thread.
    rx: Arc<Mutex<mpsc::Receiver<UiInbound>>>,
    /// Count of inbound items the UI loop has not drained yet — for `status`, and so a
    /// flood coalesces into one wake instead of one wake each.
    queued: Arc<std::sync::atomic::AtomicU64>,
}

impl Bridge {
    /// Queue one item and wake the loop. A full queue (a UI not keeping up with snapshot
    /// wakes) is refused rather than blocked, because the caller is usually the D-Bus
    /// thread and must never sit inside another thread's event loop.
    pub fn send(&self, item: UiInbound) -> Result<()> {
        match self.tx.try_send(item) {
            Ok(()) => {
                self.queued
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.kick();
                Ok(())
            }
            Err(mpsc::TrySendError::Full(item)) => {
                tracing::warn!("UI queue full, dropping {item:?}");
                Err(Error::other("the desktop is busy; try again"))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                Err(Error::other("the desktop has shut down"))
            }
        }
    }

    /// Like [`Bridge::send`], but for events the stream may lose: a full queue means the
    /// newest snapshot replaces this one and nobody is told.
    pub fn try_send_lossy(&self, item: UiInbound) {
        match self.tx.try_send(item) {
            Ok(()) => {
                self.queued
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.kick();
            }
            Err(TrySendError::Full(dropped)) => {
                tracing::debug!("UI queue full; this {dropped:?} was dropped");
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Wake the main loop.
    ///
    /// `idle_add` is the wake: adding a source from another thread calls
    /// `g_main_context_wakeup`, so the loop returns from its `poll()` at once. The source
    /// drains the whole queue and then returns `Break`, so it removes itself — there is no
    /// timer anywhere in this program, and between events it sleeps in `poll()` with
    /// nothing scheduled (§D5, no polling).
    fn kick(&self) {
        let rx = Arc::clone(&self.rx);
        let queued = Arc::clone(&self.queued);
        let _ = gtk4::glib::idle_add(move || {
            let batch: Vec<UiInbound> = match rx.lock() {
                Ok(rx) => rx.try_iter().collect(),
                Err(_) => return gtk4::glib::ControlFlow::Break,
            };
            if batch.is_empty() {
                return gtk4::glib::ControlFlow::Break;
            }
            queued.fetch_sub(batch.len() as u64, std::sync::atomic::Ordering::SeqCst);
            // The handler is thread-local, and this closure runs on the thread that owns
            // the loop, so what it hands to the application may touch `Rc` state.
            if let Some(handler) = HANDLER.with(|h| h.borrow().clone()) {
                handler.borrow_mut()(batch);
            }
            gtk4::glib::ControlFlow::Break
        });
    }

    pub fn queued(&self) -> u64 {
        self.queued.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Build the pair. Called before any thread is started; the UI-thread half attaches to
    /// the main context through [`UiRunner::bridge`] and the handler installed by
    /// [`set_inbound_handler`].
    pub(crate) fn new_pair(capacity: usize) -> (Bridge, UiRunner) {
        let (tx, rx) = mpsc::sync_channel(capacity.max(1));
        let bridge = Bridge {
            tx: Arc::new(tx),
            rx: Arc::new(Mutex::new(rx)),
            queued: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };
        let runner = UiRunner {
            bridge: bridge.clone(),
        };
        (bridge, runner)
    }

    /// A bridge whose queue nothing drains, for tests that assert an event arrived.
    #[cfg(test)]
    pub fn for_test() -> (Bridge, Arc<Mutex<mpsc::Receiver<UiInbound>>>) {
        let (tx, rx) = mpsc::sync_channel(64);
        let rx = Arc::new(Mutex::new(rx));
        (
            Bridge {
                tx: Arc::new(tx),
                rx: Arc::clone(&rx),
                queued: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            },
            rx,
        )
    }
}

/// The UI-thread half of the bridge. Cheap: it exists so `run()` can hand copies of the
/// [`Bridge`] to the subscriber, the watcher and the bus thread.
pub struct UiRunner {
    bridge: Bridge,
}

impl UiRunner {
    /// The pair every worker thread is started from. No main context is needed yet, so it
    /// is built before `gtk::init` and stays valid across the whole run.
    pub fn new(capacity: usize) -> Result<(Bridge, Self)> {
        let (bridge, runner) = Bridge::new_pair(capacity);
        Ok((bridge, runner))
    }

    /// Another handle on the same queue.
    pub fn bridge(&self) -> Bridge {
        self.bridge.clone()
    }
}

type InboundHandler = Rc<RefCell<dyn FnMut(Vec<UiInbound>)>>;

thread_local! {
    /// The application's UI-thread handler, installed once by `app::Core::run`. The fd
    /// source above is the only caller, so the handler only ever runs on the UI thread
    /// and may touch `Rc` state freely.
    static HANDLER: std::cell::RefCell<Option<InboundHandler>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Install the UI-thread handler for bridge traffic (§D5: one direction only).
pub fn set_inbound_handler(f: impl FnMut(Vec<UiInbound>) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Rc::new(RefCell::new(f))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_are_the_three_we_document() {
        let ids: Vec<&str> = AppId::all().iter().map(|a| a.id()).collect();
        assert_eq!(
            ids,
            vec![
                "driftwm.desktop",
                "driftwm.desktop.dialog",
                "driftwm.desktop.menu"
            ],
            "a rule in someone's driftwm.toml is written against these exact strings"
        );
        // Distinct, because a sticky-on rule cannot be undone by a second rule.
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 3);
        // The process default is the icon id, so a window realized outside any guard is
        // still ours rather than the name of the binary.
        assert_eq!(APP_ID, AppId::ICON);
    }

    #[test]
    fn the_guard_names_the_process_only_for_the_call() {
        gtk4::glib::set_prgname(Some("original"));
        {
            let _g = AppIdGuard::new(AppId::Dialog.id());
            assert_eq!(
                gtk4::glib::prgname().as_deref(),
                Some("driftwm.desktop.dialog")
            );
        }
        assert_eq!(gtk4::glib::prgname().as_deref(), Some("original"));

        gtk4::glib::set_prgname(Some("original"));
        let seen = AppIdGuard::with(AppId::Menu.id(), gtk4::glib::prgname);
        assert_eq!(seen.as_deref(), Some("driftwm.desktop.menu"));
        assert_eq!(gtk4::glib::prgname().as_deref(), Some("original"));
    }

    #[test]
    fn an_icon_title_round_trips_to_the_item_and_back() {
        let title = icon_title("notes.txt");
        assert_eq!(title, "driftwm-desktop-icon-notes.txt");
        assert_eq!(icon_name_of(&title), Some("notes.txt"));
        assert_eq!(
            icon_name_of("driftwm-desktop-icon-My Folder/report.pdf"),
            Some("My Folder/report.pdf"),
            "the name is whatever follows the prefix, separators and all"
        );
    }

    #[test]
    fn what_is_not_an_icon_is_not_read_as_one() {
        // The rule makes icons widgets by matching this prefix, so a menu or a dialog must
        // never match it — that is the whole reason a dialog can hold a keyboard.
        for title in [
            "driftwm-desktop-menu-4",
            "Rename",
            "New Folder",
            "About driftwm-desktop",
            ICON_TITLE_PREFIX,
            "notes.txt",
            "",
        ] {
            assert_eq!(icon_name_of(title), None, "{title:?} is not an icon");
        }
    }

    #[test]
    fn a_full_queue_refuses_a_command_and_drops_a_snapshot() {
        // The two send paths differ on purpose: losing a snapshot is fine, losing a
        // command is not, so only one of them reports an error.
        let (bridge, _runner) = UiRunner::new(1).unwrap();
        let snapshot = |z: f64| {
            UiInbound::Snapshot(Box::new(crate::driftwm::protocol::StateInfo {
                camera: (0.0, 0.0),
                zoom: z,
                layout: String::new(),
                layout_short: String::new(),
                windows: vec![],
                fullscreen: vec![],
                pinned: vec![],
                layers: vec![],
                canvas_layers: vec![],
                outputs: vec![],
                active_bookmark: None,
            }))
        };
        assert!(bridge.send(snapshot(1.0)).is_ok());
        assert!(
            bridge.send(snapshot(2.0)).is_err(),
            "a command-shaped send reports"
        );
        bridge.try_send_lossy(snapshot(3.0)); // silent
        assert_eq!(bridge.queued(), 1);
    }
}
