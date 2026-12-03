//! Menu surfaces (§D7): one real window under `driftwm.desktop.menu`, one row per entry.
//!
//! There was a second surface here, a `gtk::PopoverMenu` anchored to a 1×1 helper window,
//! and the plan made the choice between them a spike: *"confirm the anchored popover is
//! placed where the cursor was (not at 0,0)"*. It is not, and worse than not-placed — on
//! driftwm a GTK popover is an `xdg_popup` whose parent is a widget surface, and the
//! compositor's response to our popups was
//!
//! ```text
//! INFO  driftwm::handlers::xdg_shell: New popup surface
//! INFO  driftwm::handlers::xdg_shell: Popup grab requested
//! ERROR smithay::wayland::shell::xdg: surface missing from known popups
//! ```
//!
//! for every attempt, with nothing ever drawn. The helper window mapped at `0x0` — the
//! `state` reply said so while the menu command reported `sent: menu` — so there was no
//! surface for a popover to hang off of, and no position to hang it at either: a Wayland
//! client cannot place a popup at a canvas point, only relative to its own surface.
//!
//! Which leaves the shell the plan already specified as the fallback: a window under its
//! own app id, placed by the *compositor* where the core asks. The model is unchanged —
//! `menu::render` still builds it, and nothing here knows what the rows mean.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk4::prelude::*;

use crate::menu::render::{Rendered, Row, GROUP};
use crate::ui::{AppId, AppIdGuard};

/// Menu windows are titled `driftwm-desktop-menu-N` so the core can find *this* menu in a
/// snapshot — window ids are not durable and two opens must not be confused for each other.
pub const MENU_TITLE_PREFIX: &str = "driftwm-desktop-menu";
static MENU_NONCE: AtomicU64 = AtomicU64::new(1);

/// A title no previous menu used.
pub fn menu_title() -> String {
    format!(
        "{MENU_TITLE_PREFIX}-{}",
        MENU_NONCE.fetch_add(1, Ordering::SeqCst)
    )
}

/// A menu that is open: one window, kept alive until it closes.
pub struct MenuSurface {
    window: gtk4::Window,
    title: String,
}

impl MenuSurface {
    pub fn close(&self) {
        self.window.close();
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    /// The compositor's handle for finding this menu in a snapshot.
    pub fn title(&self) -> &str {
        &self.title
    }
}

/// One screen of a menu: the rows of one level, and how to get back out of it.
///
/// The surface cannot nest popups — a `gtk::Popover` inside a menu window is another
/// `xdg_popup`, and driftwm answers those with `surface missing from known popups` — so a
/// submenu is not a second window but a second page of the one window. Depth is then free:
/// `Apps > Office > Anything` costs nothing but a page, and every page is reachable with
/// one click and one Back row away, which is what a menu that has to live on a canvas can
/// actually offer.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// Stable name for the stack, derived from the path down the tree: `"2.0"`.
    pub name: String,
    /// The page that opened this one, so Back has somewhere to go.
    pub parent: Option<String>,
    /// The submenu's own label, shown as the page heading.
    pub title: String,
    pub rows: Vec<Row>,
}

/// Flatten the *pages*, not the rows: every submenu in the tree becomes a page, at any
/// depth, and its parent keeps a row that walks to it.
/// The root page's name. Not the empty string: GTK reads a missing name as "no name", and
/// a menu that opens on no page opens nowhere.
pub const ROOT: &str = "root";

pub fn pages(rows: &[Row]) -> Vec<Page> {
    let mut out = vec![Page {
        name: ROOT.to_string(),
        parent: None,
        title: String::new(),
        rows: rows.to_vec(),
    }];
    fn walk(out: &mut Vec<Page>, rows: &[Row], path: &str) {
        for (index, row) in rows.iter().enumerate() {
            if let Row::Submenu { label, rows, .. } = row {
                // A bare `ROOT` in a pattern position would bind a name rather than compare
                // the constant, so the comparison is spelled out.
                let name = if path == ROOT {
                    index.to_string()
                } else {
                    format!("{path}.{index}")
                };
                out.push(Page {
                    name: name.clone(),
                    parent: Some(path.to_string()),
                    title: label.clone(),
                    rows: rows.clone(),
                });
                walk(out, rows, &name);
            }
        }
    }
    walk(&mut out, rows, ROOT);
    out
}

/// The fallback: a real window under `driftwm.desktop.menu`, one row per entry, with/// The fallback: a real window under `driftwm.desktop.menu`, one row per entry, with
/// submenus flattened inline. Focusable and typeable; closes on Escape (§D7, M4 — taken
/// when a popover cannot be placed where the cursor is).
///
/// It draws from `Rendered::flattened`, never from the `gio::Menu`: GLib will not hand
/// back what a section holds (`get_item_link` answers a submenu and answers NULL for a
/// section), so a surface laying its own rows out must be fed the row tree `render`
/// built while it still had the entries in hand.
pub fn popup_free(rendered: &Rendered) -> MenuSurface {
    let title = menu_title();
    let window = gtk4::Window::builder()
        .title(&title)
        .decorated(false)
        .resizable(false)
        .build();
    let group = rendered.actions.clone();
    window.insert_action_group(GROUP, Some(&group));

    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let win_for_click = window.clone();
    for row in rendered.flattened() {
        match row {
            Row::Separator => list.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal)),
            Row::Heading(text) => list.append(
                &gtk4::Label::builder()
                    .label(&text)
                    .xalign(0.0)
                    .css_classes(["heading", "pinned"])
                    .margin_start(10)
                    .margin_top(6)
                    .build(),
            ),
            Row::Item {
                label,
                icon,
                enabled,
                action,
                ..
            } => {
                let box_ = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                if let Some(icon) = icon {
                    box_.append(&gtk4::Image::from_icon_name(&icon));
                }
                box_.append(&gtk4::Label::builder().label(&label).xalign(0.0).build());
                let btn = gtk4::Button::builder()
                    .child(&box_)
                    .has_frame(false)
                    .build();
                btn.set_halign(gtk4::Align::Fill);
                btn.set_sensitive(enabled);
                let sink = win_for_click.clone();
                let group_for_click = group.clone();
                btn.connect_clicked(move |_| {
                    // The row's name carries the group (`desk.a12`); the group the widget
                    // holds is that same group, so the bare name is what activates.
                    let bare = action.split_once('.').map(|(_, n)| n).unwrap_or(&action);
                    group_for_click.activate_action(bare, None);
                    sink.close();
                });
                list.append(&btn);
            }
            // `flattened` has already inlined them.
            Row::Submenu { .. } => {}
        }
    }

    let scroller = gtk4::ScrolledWindow::builder()
        .child(&list)
        .min_content_width(220)
        .max_content_width(460)
        .propagate_natural_height(true)
        .build();
    window.set_child(Some(&scroller));

    let key = gtk4::EventControllerKey::new();
    {
        let win = window.clone();
        key.connect_key_pressed(move |_c, keyval, _code, _state| {
            if keyval == gtk4::gdk::Key::Escape {
                win.close();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    window.add_controller(key);

    // A menu the person has walked away from is a menu that should be gone. GTK4 has no
    // blur event on Wayland, but `is-active` flips when the compositor moves focus, which
    // is the same fact — and it is only trusted after the window has been active once, so
    // a compositor that maps the menu without focusing it does not close it instantly.
    let was_active = Rc::new(Cell::new(false));
    window.connect_is_active_notify(move |w| {
        if w.is_active() {
            was_active.set(true);
        } else if was_active.get() {
            w.close();
        }
    });

    let win = window.clone();
    AppIdGuard::with(AppId::Menu.id(), || {
        gtk4::prelude::WidgetExt::realize(&win);
        win.present();
    });
    MenuSurface { window, title }
}

/// The menus the core has opened, so they can be popped down together and dead ones
/// forgotten.
#[derive(Default)]
pub struct OpenMenus(Rc<RefCell<Vec<MenuSurface>>>);

impl OpenMenus {
    pub fn push(&self, surface: MenuSurface) {
        let mut open = self.0.borrow_mut();
        open.retain(|s| s.is_visible());
        open.push(surface);
    }

    pub fn close_all(&self) {
        let open = self.0.borrow();
        for surface in open.iter() {
            surface.close();
        }
    }

    pub fn len(&self) -> usize {
        self.0.borrow().iter().filter(|s| s.is_visible()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_submenu_becomes_a_page_rather_than_a_second_window() {
        let tree = vec![
            Row::Item {
                label: "Open".into(),
                icon: None,
                enabled: true,
                checked: false,
                action: "desk.a0".into(),
            },
            Row::Submenu {
                label: "Apps".into(),
                icon: None,
                rows: vec![
                    Row::Item {
                        label: "Files".into(),
                        icon: None,
                        enabled: true,
                        checked: false,
                        action: "desk.a1".into(),
                    },
                    Row::Submenu {
                        label: "Office".into(),
                        icon: None,
                        rows: vec![Row::Heading("three levels deep".into())],
                    },
                ],
            },
        ];
        let pages = pages(&tree);
        assert_eq!(
            pages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["root", "1", "1.1"],
            "the tree's shape becomes the page names, at any depth"
        );
        assert_eq!(pages[0].parent, None);
        assert_eq!(pages[1].parent.as_deref(), Some("root"));
        assert_eq!(
            pages[2].parent.as_deref(),
            Some("1"),
            "and the way back from Office is Apps, not the root"
        );
        assert_eq!(pages[2].title, "Office");
        assert_eq!(pages[1].title, "Apps");
    }

    #[test]
    fn every_menu_window_gets_a_title_of_its_own() {
        // Placement looks the menu up by title, so two opens must not answer to the same
        // name — the second menu would otherwise be placed at the first one's point.
        assert_ne!(menu_title(), menu_title());
        assert!(menu_title().starts_with(MENU_TITLE_PREFIX));
    }

    #[test]
    fn open_menus_tracks_visibility_only() {
        let open = OpenMenus::default();
        assert!(open.is_empty());
        assert_eq!(open.len(), 0);
    }
}
