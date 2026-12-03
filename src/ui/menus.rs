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

/// The fallback: a real window under `driftwm.desktop.menu`, one row per entry, with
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
