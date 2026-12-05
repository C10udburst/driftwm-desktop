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
use crate::ui::{icon_title, AppId, AppIdGuard};

/// What the window should look like, worked out by the core: the icon is already
/// resolved, the label already measured.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    pub label: String,
    /// A themed icon name, or an absolute path from the item's candidate chain.
    pub icon: Option<String>,
    pub size: IconSize,
    pub hovered: bool,
    /// Selected with Ctrl/Shift or a plain click; what Ctrl+C will copy.
    pub selected: bool,
    /// Drag threshold in px, from `[desktop] drag_threshold_px`.
    pub drag_threshold_px: i32,
}

/// What the widgets tell the core. All of these arrive on the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum WidgetEvent {
    /// Left click. `double` is the second press of a double click; the modifiers say
    /// whether this click replaces the selection, joins it, or extends it.
    Activated {
        name: String,
        double: bool,
        ctrl: bool,
        shift: bool,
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
    /// The widget is gone — "Close widget" on its own menu, or a compositor keybinding. The file
    /// it stood for is untouched, and nothing else in the program notices a window dying, so
    /// without this event a closed widget is an icon lost for the rest of the session.
    Closed {
        name: String,
    },
    /// A keyboard shortcut pressed while one of our windows held focus. The action belongs
    /// to the *selection*, not to the window that happened to be focused.
    Shortcut {
        name: String,
        what: Shortcut,
    },
}

/// The keys an icon window claims for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Cut,
    Paste,
    Trash,
    Rename,
    Deselect,
    SelectAll,
}

/// Which shortcut a key press is, if any.
///
/// Letters go through `to_unicode` rather than a keyval table: Ctrl+c arrives lowercase and
/// Ctrl+Shift+c arrives uppercase, and both mean copy. The bare keys are Delete, F2 and
/// Escape on purpose — none of them is a letter, so claiming them costs an application
/// nothing it wanted.
pub fn shortcut_for(keyval: &gtk4::gdk::Key, state: gtk4::gdk::ModifierType) -> Option<Shortcut> {
    use gtk4::gdk::{Key, ModifierType as M};
    if state.contains(M::CONTROL_MASK) {
        return match keyval.to_unicode().map(|c| c.to_ascii_lowercase()) {
            Some('c') => Some(Shortcut::Copy),
            Some('x') => Some(Shortcut::Cut),
            Some('v') => Some(Shortcut::Paste),
            Some('a') => Some(Shortcut::SelectAll),
            _ => None,
        };
    }
    if keyval == &Key::Delete {
        Some(Shortcut::Trash)
    } else if keyval == &Key::F2 {
        Some(Shortcut::Rename)
    } else if keyval == &Key::Escape {
        Some(Shortcut::Deselect)
    } else {
        None
    }
}

/// Marks the window as one of ours, so the transparency rule matches only icon surfaces
/// and never a dialog or the menu window.
pub const WINDOW_CLASS: &str = "desktop-icon-window";
const HOVER_CLASS: &str = "desktop-icon-hover";
const SELECTED_CLASS: &str = "desktop-icon-selected";

/// An icon window is an RGBA surface with nothing painted behind the glyph and its label:
/// a desktop icon that carries its own rectangle is a hole cut in the wallpaper. GTK draws
/// a window's background from CSS, so the rule that removes it has to outrank the theme's
/// own opaque `window { background: … }`, hence `USER` priority.
///
/// Hover and selection live in this same rule set for a reason. They used to sit in a
/// second provider at `FALLBACK` priority while the transparency rule above them matched
/// `> *` unconditionally — so the rule that paints *nothing* was the higher-priority one,
/// and no icon ever lit up under the pointer. Excluding the two classes is what lets them
/// paint at all.
///
/// The colours are `alpha(currentColor, …)`, so a light or dark palette is followed without
/// us shipping a colour of our own.
const CSS: &str = r#"
window.desktop-icon-window,
window.desktop-icon-window > *:not(.desktop-icon):not(.desktop-icon-hover):not(.desktop-icon-selected) {
  background: none;
  background-color: transparent;
}
.desktop-icon { padding: 2px 4px; border-radius: 8px; }
.desktop-icon:hover,
.desktop-icon-hover { background-color: alpha(currentColor, 0.16); }
.desktop-icon-selected { background-color: alpha(currentColor, 0.3); }
.desktop-icon-selected:hover { background-color: alpha(currentColor, 0.36); }
.desktop-icon-label { color: inherit; }
.desktop-icon-window.size-sm .desktop-icon-label { font-size: 85%; }
.desktop-icon-window.size-md .desktop-icon-label { font-size: 100%; }
.desktop-icon-window.size-lg .desktop-icon-label { font-size: 115%; }
.desktop-icon-window.size-xl .desktop-icon-label { font-size: 130%; }
"#;

/// The stylesheet for one `[desktop] icon_backing` value.
///
/// The plate is `alpha(@theme_bg_color, a)`: the theme token the menu popovers are painted
/// with, so the plate reads as the same surface the right-click menus sit on rather than a
/// tint of the selection colour. The highlights stay foreground-based and lifted above it, so
/// a backing that the pointer highlight cannot be seen against has not eaten the feedback that
/// says "this icon is the one you are on".
///
/// `a = 0.0` reproduces what the desktop has always done: nothing behind an icon at all.
fn backing_css(opacity: f64) -> String {
    let a = opacity.clamp(0.0, 1.0);
    let lift = |extra: f64| (a + extra).min(1.0);
    format!(
        r#".desktop-icon {{
  background-color: alpha(@theme_bg_color, {a:.3});
  background-image: none;
}}
.desktop-icon:hover,
.desktop-icon-hover {{ background-color: alpha(currentColor, {h:.3}); }}
.desktop-icon-selected {{ background-color: alpha(currentColor, {s:.3}); }}
.desktop-icon-selected:hover {{ background-color: alpha(currentColor, {sh:.3}); }}
"#,
        h = lift(0.16),
        s = lift(0.30),
        sh = lift(0.36)
    )
}

thread_local! {
    /// One provider, reloaded in place. `install_css` runs once by design, and a setting that
    /// can be changed while the desktop runs cannot.
    static BACKING: RefCell<Option<gtk4::CssProvider>> = const { RefCell::new(None) };
}

/// Paint, or stop painting, the plate behind every icon. Called on start and on every config
/// reload, so editing the number and saving is enough to see it.
pub fn set_icon_backing(opacity: f64) {
    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    BACKING.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk4::CssProvider::new();
            // Same priority as the structural set, added after it: equal-specificity rules
            // from the later provider win, which is what lets a backing sit under the
            // highlights without editing them.
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_USER,
            );
            provider
        });
        provider.load_from_string(&backing_css(opacity));
    });
}

/// Install our CSS once per process, at `USER` priority: the structural rules and the two
/// highlights have to live in one ordered set, or rank alone decides between them and the
/// highlight loses.
pub fn install_css() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let Some(display) = gtk4::gdk::Display::default() else {
            return;
        };
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER,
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

        // The title is the join key between an item and the compositor's `WindowInfo`, and
        // a rule the person writes to tell icons from menus. It is set once, here, prefixed,
        // and nothing else in this file touches it: a bare `set_title` somewhere downstream
        // silently detaches every window from the join and from the widget rule.
        let window = gtk4::Window::builder()
            .title(icon_title(item.title()))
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
        me.attach_motion(on_event.clone());
        // Say so when the widget is closed. `false` lets GTK finish the job: the core decides
        // whether the icon is ever drawn again, and it decides that on the next layout pass.
        {
            let on_close = Rc::clone(&on_event);
            let name = item.name.clone();
            window.connect_close_request(move |_| {
                on_close(WidgetEvent::Closed { name: name.clone() });
                // Proceed, not Stop: GTK is to finish closing it. Whether the icon is ever drawn
                // again is the core's decision, taken on the next layout pass.
                gtk4::glib::Propagation::Proceed
            });
        }
        me.attach_keys(on_event);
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
                    let mods = held_modifiers(&g.current_event_state());
                    cb(WidgetEvent::Activated {
                        name: name.clone(),
                        double: n_press >= 2,
                        ctrl: mods.iter().any(|m| m == "ctrl"),
                        shift: mods.iter().any(|m| m == "shift"),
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

    /// The shortcuts, on the icon window itself. Whether an icon window can hold focus at
    /// all is the compositor's decision — a desktop widget may be left unfocused forever —
    /// which is why the same three verbs are also reachable as `driftwm-desktop copy
    /// --selected` and friends, for a binding in the compositor's own config.
    fn attach_keys(&self, on_event: Rc<dyn Fn(WidgetEvent)>) {
        let keys = gtk4::EventControllerKey::new();
        {
            let name = self.name.clone();
            let cb = on_event.clone();
            keys.connect_key_pressed(move |_c, keyval, _code, state| {
                match shortcut_for(&keyval, state) {
                    Some(what) => {
                        cb(WidgetEvent::Shortcut {
                            name: name.clone(),
                            what,
                        });
                        gtk4::glib::Propagation::Stop
                    }
                    None => gtk4::glib::Propagation::Proceed,
                }
            });
        }
        self.window.add_controller(keys);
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
        self.set_selected(view.selected);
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

    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.box_.add_css_class(SELECTED_CLASS);
        } else {
            self.box_.remove_css_class(SELECTED_CLASS);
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

    /// Realize + map under the icon app id (D4: `realize` creates the `wl_surface`,
    /// `present` maps it, and GTK reads the app id from the process name at both).
    pub fn show(&self) {
        let w = self.window.clone();
        AppIdGuard::with(AppId::Icon.id(), || {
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
    fn a_backing_of_zero_paints_nothing_and_a_big_one_is_clamped() {
        // 0.0 is the historic look, so the rule it compiles to must be transparent rather
        // than merely faint — and out-of-range values must not produce `alpha(…, 14)`.
        let none = backing_css(0.0);
        assert!(
            none.contains("background-color: alpha(@theme_bg_color, 0.000)"),
            "{none}"
        );
        let absurd = backing_css(14.0);
        assert!(absurd.contains("alpha(@theme_bg_color, 1.000)"), "{absurd}");
        assert!(!absurd.contains("14"), "{absurd}");
        let light = backing_css(-3.0);
        assert!(
            light.contains("alpha(@theme_bg_color, 0.000)"),
            "{light}"
        );
    }

    #[test]
    fn a_plate_leaves_the_highlights_above_it() {
        // Selection at 0.20 backing must still be darker than the plate, or the pointer and
        // the selection disappear into the plate they are supposed to sit on.
        let css = backing_css(0.2);
        let plate = css
            .split_once("background-color: alpha(@theme_bg_color, ")
            .unwrap()
            .1
            .split(')')
            .next()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        let selected = css
            .split(".desktop-icon-selected { background-color: alpha(currentColor, ")
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert_eq!(plate, 0.2);
        assert!(selected > plate, "{selected} must sit above {plate}");
    }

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
    fn the_clipboard_pair_needs_ctrl_and_the_rest_are_bare_keys() {
        use gtk4::gdk::{Key, ModifierType as M};
        let press = |name: &str, m: M| shortcut_for(&Key::from_name(name).expect("a key name"), m);
        assert_eq!(press("c", M::CONTROL_MASK), Some(Shortcut::Copy));
        assert_eq!(press("C", M::CONTROL_MASK), Some(Shortcut::Copy));
        assert_eq!(press("x", M::CONTROL_MASK), Some(Shortcut::Cut));
        assert_eq!(press("v", M::CONTROL_MASK), Some(Shortcut::Paste));
        assert_eq!(press("a", M::CONTROL_MASK), Some(Shortcut::SelectAll));
        assert_eq!(press("Delete", M::empty()), Some(Shortcut::Trash));
        assert_eq!(press("F2", M::empty()), Some(Shortcut::Rename));
        assert_eq!(press("Escape", M::empty()), Some(Shortcut::Deselect));
        // Unmodified letters are typing, and Return is nobody's shortcut.
        assert_eq!(press("c", M::empty()), None);
        assert_eq!(press("Return", M::empty()), None);
        assert_eq!(press("Tab", M::empty()), None);
    }

    #[test]
    fn modifiers_read_empty_outside_an_event() {
        // Unit tests run with no GTK event in flight; the contract is that nothing
        // panics and the answer is "no modifiers".
        assert!(held_modifiers(&gtk4::gdk::ModifierType::empty()).is_empty());
    }
}
