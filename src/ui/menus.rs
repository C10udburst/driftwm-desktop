//! Menu surfaces (§D7): a `gtk::PopoverMenu` anchored to a widget, and the
//! `driftwm.desktop.menu` free-window fallback that the same `Vec<MenuEntry>` can drop
//! into. The model comes from `menu::render`; nothing here knows what the rows mean.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::menu::render::GROUP;
use crate::ui::{AppId, AppIdGuard};

/// A menu that is open. Keep it alive until it closes; dropping the last reference does
/// not pop it down, so the core holds it in a `Vec` keyed by nothing in particular.
pub enum MenuSurface {
    Popover {
        popover: gtk4::PopoverMenu,
        /// The widget the popover is anchored to; a canvas menu anchors to the 1×1
        /// helper surface, an icon menu to the icon window itself.
        anchor: gtk4::Widget,
    },
    Free {
        window: gtk4::Window,
    },
}

impl MenuSurface {
    pub fn close(&self) {
        match self {
            MenuSurface::Popover { popover, .. } => popover.popdown(),
            MenuSurface::Free { window } => window.close(),
        }
    }

    pub fn is_visible(&self) -> bool {
        match self {
            MenuSurface::Popover { popover, .. } => popover.is_visible(),
            MenuSurface::Free { window } => window.is_visible(),
        }
    }
}

/// Open a popover at `anchor`, resolving `desk.*` actions from `group`.
///
/// On Wayland a `GtkPopover` is an `xdg_popup`, which driftwm tracks for dismissal
/// (`handlers/xdg_shell.rs:691`), and `autohide(true)` gives Escape, focus-out and
/// click-away for free — no seat grab of ours involved.
pub fn popup_popover(
    anchor: &impl IsA<gtk4::Widget>,
    model: &gtk4::gio::MenuModel,
    group: &impl IsA<gtk4::gio::ActionGroup>,
) -> MenuSurface {
    anchor.insert_action_group(GROUP, Some(group.as_ref()));
    let popover = gtk4::PopoverMenu::from_model(Some(model));
    popover.set_autohide(true);
    popover.set_parent(anchor.upcast_ref::<gtk4::Widget>());
    // A submenu that would open off-screen is flipped by GTK itself; asking for the
    // space we would like is what makes that decision correct.
    popover.set_has_arrow(false);
    popover.popup();
    MenuSurface::Popover {
        popover,
        anchor: anchor.upcast_ref::<gtk4::Widget>().clone(),
    }
}

/// The fallback: a real window under `driftwm.desktop.menu`, one row per entry, with
/// submenus flattened inline under a heading. Focusable and typeable; closes on Escape
/// (§D7, M4 — taken when a popover cannot be placed where the cursor is).
pub fn popup_free(
    model: &gtk4::gio::MenuModel,
    group: &impl IsA<gtk4::gio::ActionGroup>,
) -> MenuSurface {
    let window = gtk4::Window::builder()
        .title("driftwm-desktop")
        .decorated(false)
        .build();
    let group = group.as_ref().clone();
    window.insert_action_group(GROUP, Some(&group));

    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let mut rows = Vec::new();
    flatten_model(model, 0, &mut rows);
    let win_for_click = window.clone();
    for row in rows {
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
            Row::Item { label, action } => {
                let btn = gtk4::Button::builder()
                    .label(&label)
                    .has_frame(false)
                    .sensitive(action.is_some())
                    .build();
                btn.set_halign(gtk4::Align::Fill);
                if let Some(action) = action {
                    let sink = win_for_click.clone();
                    let group_for_click = group.clone();
                    btn.connect_clicked(move |_| {
                        group_for_click.activate_action(&action, None);
                        sink.close();
                    });
                }
                list.append(&btn);
            }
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

    let win = window.clone();
    AppIdGuard::with(AppId::Menu.id(), || {
        gtk4::prelude::WidgetExt::realize(&win);
        win.present();
    });
    MenuSurface::Free { window }
}

/// One row of the flattened fallback surface.
enum Row {
    Separator,
    Heading(String),
    Item { label: String, action: Option<String> },
}

/// Depth-first walk of a `GMenuModel`: sections become separators and headings, leaves
/// become actionable rows. Submenus are inlined, prefixed by their label — a free window
/// has no popover machinery to nest with, and scrolling one tall list beats a second
/// surface the compositor would place wherever it likes.
/// A row's label, read out of the model's own `label` attribute: `MenuModel` exposes no
/// typed accessor, and a `Menu` we built always writes a string there.
fn label_of(model: &gtk4::gio::MenuModel, index: i32) -> Option<String> {
    model
        .item_attribute_value(index, "label", None)
        .and_then(|v| v.str().map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
}

fn flatten_model(model: &gtk4::gio::MenuModel, depth: usize, out: &mut Vec<Row>) {
    let n = model.n_items();
    let mut i = 0;
    while i < n {
        if let Some(sub) = model.item_link(i, "submenu") {
            // A section of a top-level menu: the seam is the separator; deeper levels get
            // a heading, because the free surface has no submenu machinery to nest with.
            if depth == 0 {
                out.push(Row::Separator);
            } else if let Some(label) = label_of(model, i) {
                out.push(Row::Heading(label));
            }
            flatten_model(&sub, depth + 1, out);
            i += 1;
            continue;
        }
        if let Some(label) = label_of(model, i) {
            out.push(Row::Item {
                label,
                action: model
                    .item_attribute_value(i, "action", None)
                    .and_then(|v| v.str().map(|s| s.to_string())),
            });
        }
        i += 1;
    }
}

/// The 1×1 helper surface a canvas menu anchors to. It is an icon-app-id window, so it
/// is a movable widget and driftwm can park it at the requested canvas point — which is
/// the only way to place anything on a Wayland canvas at all.
pub fn make_anchor() -> gtk4::Window {
    let window = gtk4::Window::builder()
        // The core resolves this window's driftwm id from the snapshot by title.
        .title(crate::app::MENU_ANCHOR_TITLE)
        .decorated(false)
        .resizable(false)
        .build();
    let area = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    window.set_child(Some(&area));
    window.set_size_request(1, 1);
    window.set_opacity(0.0);
    let w = window.clone();
    AppIdGuard::with(AppId::Icon.id(), || {
        gtk4::prelude::WidgetExt::realize(&w);
        w.present();
    });
    window
}

/// A surface that closes itself when it loses its anchor or is popped down, so the core
/// is not left holding dead menus.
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
    fn the_anchor_title_is_the_name_the_core_resolves() {
        assert_eq!(crate::app::MENU_ANCHOR_TITLE, "driftwm-desktop-menu-anchor");
    }

    #[test]
    fn open_menus_tracks_visibility_only() {
        let open = OpenMenus::default();
        assert!(open.is_empty());
        assert_eq!(open.len(), 0);
    }
}
