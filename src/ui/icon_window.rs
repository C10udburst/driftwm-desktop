//! The per-icon `gtk::Window` (D3). One window per desktop item: no decorations, no
//! resize grips, a vertical box of themed icon + label, sized from Pango so the label
//! never ellipsises, and three input controllers — click/double-click/right-click, the
//! drag threshold that hands the pointer to the compositor, and hover.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use std::path::Path;

use gtk4::prelude::*;

use crate::model::item::DesktopItem;
use crate::model::size::IconSize;
use crate::ui::AppIdGuard;

/// What the window should look like, worked out by the core: the icon is already
/// resolved, the label already measured.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    pub label: String,
    /// A themed icon name, or an absolute path from the item's candidate chain.
    pub icon: Option<String>,
    pub size: IconSize,
    pub hovered: bool,
    /// Drag threshold in px, from `[desktop] drag_threshold_px`.
    pub drag_threshold_px: i32,
}

/// What the widgets tell the core. All of these arrive on the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum WidgetEvent {
    /// Left click, `double` = the second press of a double click.
    Activated {
        name: String,
        double: bool,
    },
    /// Right click, with the pointer's screen position.
    ContextMenu {
        name: String,
        screen: (i32, i32),
    },
    /// Motion past the drag threshold: the core asks for the compositor move grab.
    DragBegin {
        name: String,
    },
    Hover {
        name: String,
        hovered: bool,
    },
    /// Ctrl/Shift drag started: the item's URI is offered to whatever is under us.
    DragExport {
        name: String,
    },
}

const HOVER_CLASS: &str = "desktop-icon-hover";
/// Marks the window as one of ours, so the transparency rule matches only icon surfaces
/// and never a dialog or the menu window.
pub const WINDOW_CLASS: &str = "desktop-icon-window";

/// The hover highlight, from the theme's own colours: `alpha(currentColor, …)` follows
/// light and dark palettes without us shipping a colour.
/// An icon window is an RGBA surface with nothing painted behind the glyph and its label:
/// a desktop icon that carries its own rectangle is a hole cut in the wallpaper. GTK draws
/// a window's background from CSS, so the rule that removes it has to outrank the theme's
/// own opaque `window { background: … }` — which is why the transparency half is installed
/// at `USER` priority while the hover tint stays a `FALLBACK` the theme may overrule.
const CSS_TRANSPARENT: &str = r#"
window.desktop-icon-window,
window.desktop-icon-window > * {
  background: none;
  background-color: transparent;
}
"#;

const CSS: &str = r#"
.desktop-icon { padding: 2px 4px; border-radius: 8px; }
.desktop-icon-hover { background: alpha(currentColor, 0.14); }
.desktop-icon-label { color: inherit; }
.desktop-icon-window.size-sm .desktop-icon-label { font-size: 85%; }
.desktop-icon-window.size-md .desktop-icon-label { font-size: 100%; }
.desktop-icon-window.size-lg .desktop-icon-label { font-size: 115%; }
.desktop-icon-window.size-xl .desktop-icon-label { font-size: 130%; }
"#;

/// Install our CSS once per process: transparency at `USER` priority because it is
/// structural, the hover highlight at `FALLBACK` so the user's theme still wins on colour.
pub fn install_css() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let Some(display) = gtk4::gdk::Display::default() else {
            return;
        };
        let structure = gtk4::CssProvider::new();
        structure.load_from_string(CSS_TRANSPARENT);
        gtk4::style_context_add_provider_for_display(
            &display,
            &structure,
            gtk4::STYLE_PROVIDER_PRIORITY_USER,
        );
        let ornament = gtk4::CssProvider::new();
        ornament.load_from_string(CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &ornament,
            gtk4::STYLE_PROVIDER_PRIORITY_FALLBACK,
        );
    });
}

/// One icon window. The core holds these by item name and never touches the widgets
/// inside — every operation is a method here.
pub struct IconWindow {
    window: gtk4::Window,
    box_: gtk4::Box,
    image: gtk4::Image,
    label: gtk4::Label,
    name: String,
    /// The item's absolute path, for the URI we offer to other applications. Kept on the
    /// window as well as in the store: a drag can start on a window whose item has just
    /// been re-scanned, and the surface is the thing the user is actually holding.
    path: std::path::PathBuf,
    view: RefCell<ItemView>,
}

impl IconWindow {
    /// Create and show one icon window. `on_event` receives everything the user does to
    /// it, on the UI thread.
    pub fn new(item: &DesktopItem, view: &ItemView, on_event: Rc<dyn Fn(WidgetEvent)>) -> Self {
        install_css();

        let window = gtk4::Window::builder()
            .title(item.title())
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class(WINDOW_CLASS);

        let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        box_.set_css_classes(&["desktop-icon"]);
        box_.set_halign(gtk4::Align::Center);
        box_.set_valign(gtk4::Align::Center);

        let image = gtk4::Image::new();
        image.set_pixel_size(view.size.px());
        image.set_halign(gtk4::Align::Center);

        let label = gtk4::Label::builder()
            .justify(gtk4::Justification::Center)
            // No ellipsising, ever: the window grows to fit the text (§6).
            .ellipsize(gtk4::pango::EllipsizeMode::None)
            .max_width_chars(-1)
            .wrap(false)
            .selectable(false)
            .build();
        label.set_text(&view.label);
        label.set_halign(gtk4::Align::Center);

        label.add_css_class("desktop-icon-label");

        box_.append(&image);
        box_.append(&label);
        window.set_child(Some(&box_));
        window.set_size_request(1, 1); // the label defines the width; see `apply_size`

        let me = Self {
            window: window.clone(),
            box_,
            image,
            label,
            name: item.name.clone(),
            path: item.path.clone(),
            view: RefCell::new(view.clone()),
        };
        me.attach_gestures(on_event.clone(), &item.path);
        me.attach_motion(on_event);
        me.set_icon(view.icon.as_deref());
        me
    }

    fn attach_gestures(&self, on_event: Rc<dyn Fn(WidgetEvent)>, path: &Path) {
        // Click / double click / right click. GestureClick owns press and release, so a
        // drag that never crosses the threshold still reads as a click, and `n_press`
        // tells a double click from two singles.
        let click = gtk4::GestureClick::new();
        click.set_button(0); // any button; the handler branches on `current_button`
        {
            let name = self.name.clone();
            let cb = on_event.clone();
            click.connect_released(move |g, n_press, x, y| {
                let button = g.current_button();
                let (ox, oy) = surface_offset(g.widget().as_ref());
                if button == 3 {
                    cb(WidgetEvent::ContextMenu {
                        name: name.clone(),
                        screen: (ox + x as i32, oy + y as i32),
                    });
                } else if button == 1 {
                    cb(WidgetEvent::Activated {
                        name: name.clone(),
                        double: n_press >= 2,
                    });
                }
            });
        }
        self.window.add_controller(click);

        // The move grab, with our own threshold (§D9): GTK has no per-gesture threshold
        // knob, so the distance from the press point is compared against
        // `[desktop] drag_threshold_px` and the compositor is handed the pointer exactly
        // once per drag. Below the threshold the press belongs to GestureClick.
        let drag = gtk4::GestureDrag::new();
        let grabbed = Rc::new(Cell::new(false));
        {
            let name = self.name.clone();
            let cb = on_event.clone();
            let grabbed2 = grabbed.clone();
            let threshold = self.view.borrow().drag_threshold_px as f64;
            drag.connect_drag_update(move |g, x, y| {
                if grabbed2.get() {
                    return;
                }
                let Some((sx, sy)) = g.start_point() else {
                    return;
                };
                if (x - sx).hypot(y - sy) < threshold {
                    return;
                }
                grabbed2.set(true);
                // Ctrl or Shift means "export this URI", not "move this icon": the
                // DragSource below takes that case, so we stay out of it.
                if held_modifiers(&g.current_event_state())
                    .iter()
                    .any(|m| m == "ctrl" || m == "shift")
                {
                    cb(WidgetEvent::DragExport { name: name.clone() });
                } else {
                    cb(WidgetEvent::DragBegin { name: name.clone() });
                }
            });
        }
        {
            let grabbed2 = grabbed;
            drag.connect_drag_end(move |_g, _x, _y| grabbed2.set(false));
        }
        self.window.add_controller(drag);

        // Ctrl/Shift + drag exports `text/uri-list` to another application (§D6). The
        // provider is offered only while a modifier is held, which is exactly what keeps
        // a plain drag a compositor move.
        let source = gtk4::DragSource::builder()
            .actions(gtk4::gdk::DragAction::COPY | gtk4::gdk::DragAction::LINK)
            .build();
        {
            let name = self.name.clone();
            let uri = path_to_uri(path);
            let cb = on_event.clone();
            source.connect_prepare(move |s, _x, _y| {
                let mods = held_modifiers(&s.current_event_state());
                if !(mods.iter().any(|m| m == "ctrl") || mods.iter().any(|m| m == "shift")) {
                    return None;
                }
                cb(WidgetEvent::DragExport { name: name.clone() });
                Some(gtk4::gdk::ContentProvider::for_value(
                    &vec![uri.clone()].to_value(),
                ))
            });
        }
        self.window.add_controller(source);
    }

    fn attach_motion(&self, on_event: Rc<dyn Fn(WidgetEvent)>) {
        let motion = gtk4::EventControllerMotion::new();
        {
            let name = self.name.clone();
            let cb = on_event.clone();
            motion.connect_enter(move |_g, _x, _y| {
                cb(WidgetEvent::Hover {
                    name: name.clone(),
                    hovered: true,
                });
            });
        }
        {
            let name = self.name.clone();
            let cb = on_event.clone();
            motion.connect_leave(move |_g| {
                cb(WidgetEvent::Hover {
                    name: name.clone(),
                    hovered: false,
                });
            });
        }
        self.window.add_controller(motion);
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn window(&self) -> &gtk4::Window {
        &self.window
    }

    /// What a drag of this window exports, and what a copy puts on the clipboard.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Update what is shown. Cheap: only the parts that changed are touched.
    pub fn update(&self, view: &ItemView) {
        if self.label.text().as_str() != view.label {
            self.label.set_text(&view.label);
        }
        if self.view.borrow().size != view.size {
            self.image.set_pixel_size(view.size.px());
            // The font scale is a class, not a per-widget provider: GTK 4.10 deprecated
            // `Widget::style_context`, and four presets are four rules anyway.
            for size in IconSize::ALL {
                self.window.remove_css_class(&format!("size-{}", size.id()));
            }
            self.window
                .add_css_class(&format!("size-{}", view.size.id()));
        }
        if self.view.borrow().icon != view.icon {
            self.set_icon(view.icon.as_deref());
        }
        self.set_hovered(view.hovered);
        *self.view.borrow_mut() = view.clone();
        self.queue_resize();
    }

    pub fn set_icon(&self, icon: Option<&str>) {
        match icon {
            Some(path) if path.contains('/') => {
                self.image.set_from_file(Some(path));
            }
            Some(name) => self.image.set_icon_name(Some(name)),
            None => {
                self.image.set_icon_name(Some("text-x-generic"));
            }
        }
    }

    pub fn set_hovered(&self, hovered: bool) {
        if hovered {
            self.box_.add_css_class(HOVER_CLASS);
        } else {
            self.box_.remove_css_class(HOVER_CLASS);
        }
    }

    /// Size the window from the label's own Pango metrics (D8): the label defines the
    /// width, so nothing ellipsises and rows align on their top edges.
    pub fn measure(&self) -> (i32, i32) {
        let layout = self
            .label
            .create_pango_layout(Some(self.label.text().as_str()));
        let (text_w, text_h) = layout.pixel_size();
        let icon = self.view.borrow().size.px();
        let w = text_w.max(icon) + 16;
        let h = icon + 20 + text_h + 8;
        (w, h)
    }

    pub fn apply_size(&self, w: i32, h: i32) {
        self.window.set_size_request(w.max(1), h.max(1));
        self.queue_resize();
    }

    pub fn queue_resize(&self) {
        self.window.queue_resize();
    }

    /// Realize + map under the icon app id (D4: order matters — `realize` creates the
    /// `wl_surface`, `present` maps it, and GTK reads the app id from prgname at both).
    pub fn show(&self) {
        let w = self.window.clone();
        AppIdGuard::with(crate::ui::AppId::Icon.id(), || {
            gtk4::prelude::WidgetExt::realize(&w);
            w.present();
        });
    }

    /// Hand the pointer to the compositor: `xdg_toplevel::move` (§5.2). After this call
    /// the client receives no motion events at all; driftwm owns the gesture, the zoom
    /// mapping, the snapping and the settle animation.
    pub fn begin_move(&self) {
        let display = match gtk4::gdk::Display::default() {
            Some(d) => d,
            None => return,
        };
        let seat = match display.default_seat() {
            Some(s) => s,
            None => {
                tracing::warn!("no default seat: cannot start a move");
                return;
            }
        };
        let pointer = match seat.pointer() {
            Some(p) => p,
            None => {
                tracing::warn!("the seat has no pointer: cannot start a move");
                return;
            }
        };
        let surface = match self.window.surface() {
            Some(s) => s,
            None => {
                tracing::warn!("the icon has no surface yet: cannot start a move");
                return;
            }
        };
        let Ok(toplevel) = surface.downcast::<gtk4::gdk::Toplevel>() else {
            tracing::warn!("the icon surface is not a toplevel: cannot start a move");
            return;
        };
        toplevel.begin_move(&pointer, 1, 0.0, 0.0, gtk4::gdk::CURRENT_TIME);
    }

    pub fn destroy(&self) {
        self.window.destroy();
    }

    /// Close the surface without destroying the widget tree, which is what the window
    /// manager's own close does too.
    pub fn close(&self) {
        self.window.close();
    }

    pub fn set_title(&self, title: &str) {
        self.window.set_title(Some(title));
    }
}

/// Where the surface sits, as far as the client knows. The core replaces this with
/// `Request::Cursor` (the authoritative screen and canvas point) before it matters; a
/// Wayland client cannot read its own position, which is precisely why driftwm owns it.
fn surface_offset(_widget: Option<&gtk4::Widget>) -> (i32, i32) {
    // A Wayland client cannot ask where its own surface is; the core replaces these
    // coordinates with the compositor's cursor position before they matter.
    (0, 0)
}

/// Modifier names held by the event being processed (`ctrl`, `shift`, `alt`, `super`).
pub fn held_modifiers(state: &gtk4::gdk::ModifierType) -> Vec<String> {
    let mut out = Vec::new();
    if state.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
        out.push("ctrl".into());
    }
    if state.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
        out.push("shift".into());
    }
    if state.contains(gtk4::gdk::ModifierType::ALT_MASK) {
        out.push("alt".into());
    }
    if state.contains(gtk4::gdk::ModifierType::SUPER_MASK) {
        out.push("super".into());
    }
    out
}

/// `file://` URI for a path, percent-encoded the way `text/uri-list` wants.
pub fn path_to_uri(path: impl AsRef<std::path::Path>) -> String {
    gtk4::gio::File::for_path(path.as_ref()).uri().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_becomes_a_file_uri() {
        let uri = path_to_uri("/tmp/a b.txt");
        assert!(uri.starts_with("file://"), "{uri}");
        assert!(
            uri.contains("a%20b.txt") || uri.contains("a b.txt"),
            "{uri}"
        );
    }

    #[test]
    fn modifiers_read_empty_outside_an_event() {
        // Unit tests run with no GTK event in flight; the contract is that nothing
        // panics and the answer is "no modifiers".
        assert!(held_modifiers(&gtk4::gdk::ModifierType::empty()).is_empty());
    }
}
