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
use crate::ui::i18n::I18n;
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

/// A menu that is open, in one of two shapes.
///
/// `Popup` is the ordinary one. A `GtkPopover` is a real `xdg_popup` surface: driftwm gives it
/// no frame and no title bar, it stays out of the window list, and it goes away when the person
/// clicks anywhere else — the behaviour a menu is supposed to have and a toplevel window cannot
/// manage. A popup needs a parent surface, and there is always one available: the icon's own
/// window for a menu opened on an icon, or a 1×1 window this module asks the compositor to
/// place at the canvas point for a menu opened on empty canvas.
///
/// `Window` is what is left when there is nothing to anchor to and nothing to place — no
/// compositor, and therefore no honest position for either surface.
pub enum MenuSurface {
    Window {
        window: gtk4::Window,
        title: String,
    },
    Popup {
        popover: gtk4::Popover,
        /// The surface this popup hangs off. Owned anchors are destroyed with the menu; a
        /// popup hung off somebody's icon window has to leave that window standing.
        anchor: gtk4::Window,
        owns_anchor: bool,
        /// False once the anchor has left the compositor's window list. A surface that
        /// is already out of sight is skipped rather than touched: there is nothing left
        /// to pop down, nothing to raise, and tracking it again would only resurrect a
        /// window the taskbar has forgotten.
        alive: Rc<Cell<bool>>,
        /// Takes an owned anchor down exactly once, whichever way the menu ends.
        kill_anchor: Rc<dyn Fn()>,
        title: String,
    },
}

impl MenuSurface {
    pub fn close(&self) {
        match self {
            MenuSurface::Window { window, .. } => window.close(),
            MenuSurface::Popup {
                popover,
                owns_anchor,
                alive,
                kill_anchor,
                ..
            } => {
                if !alive.get() {
                    return;
                }
                // `popdown` releases the grab, which is the part that has to happen now.
                // The anchor's destruction — when this menu owns it — waits for the idle,
                // because destroying a widget inside a click on one of its descendants
                // would be destroying the widget the signal is still walking up from.
                popover.popdown();
                if *owns_anchor {
                    kill_anchor();
                }
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        match self {
            MenuSurface::Window { window, .. } => window.is_visible(),
            MenuSurface::Popup {
                popover, alive, ..
            } => alive.get() && popover.is_visible(),
        }
    }

    /// The compositor's handle for finding this menu in a snapshot. For a popup that is the
    /// anchor's title, because a popup has no window id of its own to search for.
    pub fn title(&self) -> &str {
        match self {
            MenuSurface::Window { title, .. } | MenuSurface::Popup { title, .. } => title,
        }
    }

    /// Our own anchor, when there is one — the window the core must place before the popup is
    /// raised, so that the menu opens where the person clicked rather than where a fresh
    /// window happened to land.
    pub fn placeable(&self) -> Option<&gtk4::Window> {
        match self {
            MenuSurface::Popup {
                owns_anchor: true,
                anchor,
                ..
            } => Some(anchor),
            _ => None,
        }
    }

    /// How big the menu wants to be, in pixels. Asked before the popup is raised, because it
    /// is what decides how close to an edge the anchor can safely sit: GTK measures a widget
    /// that has never been mapped, so this costs nothing and waits on no frame.
    pub fn natural_size(&self) -> (i32, i32) {
        let child = match self {
            MenuSurface::Window { window, .. } => window.child(),
            MenuSurface::Popup { popover, .. } => popover.child(),
        };
        let Some(child) = child else {
            return (320, 400);
        };
        // The *minimum*, not the natural size: a page that scrolls reports a huge natural
        // height on purpose, and what the clamp needs is the height the popup will actually
        // occupy — which is what the viewport promises never to exceed.
        let (w, _, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
        let (h, _, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
        (w.max(1), h.max(1))
    }

    /// Raise the popup, once the anchor is where the menu was asked to open.
    pub fn show_popup(&self) {
        if let MenuSurface::Popup {
            popover, alive, ..
        } = self
        {
            // A surface that died to an outside click has no popup left to raise.
            if alive.get() {
                popover.popup();
            }
        }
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

/// The page a submenu row opens, given the page the row lives on and its index there.
/// [`pages`] names pages with this and [`popup_free`] asks for them with this; if the two
/// ever disagreed a submenu row would switch to a page that does not exist and the menu
/// would appear to do nothing, which is exactly the bug this function exists to prevent.
fn child_page_name(page: &str, index: usize) -> String {
    if page == ROOT {
        index.to_string()
    } else {
        format!("{page}.{index}")
    }
}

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
                let name = child_page_name(path, index);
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

/// The menu as a toplevel window: the shape used when there is no surface to anchor a popup
/// to and no compositor to place one. One page per submenu, focusable, closed by Escape or by
/// losing focus.
///
/// The rows come from `Rendered::rows`, never from the `gio::Menu`: GLib will not hand back
/// what a section holds (`get_item_link` answers a submenu and answers NULL for a section), so
/// a surface laying its own rows out must be fed the row tree `render` built while it still had
/// the entries in hand.
pub fn popup_free(rendered: &Rendered, i18n: &I18n, max_height: i32) -> MenuSurface {
    let title = menu_title();
    let window = gtk4::Window::builder()
        .title(&title)
        .decorated(false)
        .resizable(false)
        .build();
    window.insert_action_group(GROUP, Some(&rendered.actions));
    let close = {
        let win = window.clone();
        Rc::new(move || win.close()) as Rc<dyn Fn()>
    };
    let stack = page_stack(rendered, i18n, &close, max_height);
    stack.set_visible_child_name(ROOT);
    window.set_child(Some(&stack));

    let key = gtk4::EventControllerKey::new();
    {
        let close = Rc::clone(&close);
        key.connect_key_pressed(move |_c, keyval, _code, _state| {
            if keyval == gtk4::gdk::Key::Escape {
                close();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    window.add_controller(key);

    // A menu the person has walked away from is a menu that should be gone. GTK4 has no blur
    // event on Wayland, but `is-active` flips when the compositor moves focus, which is the
    // same fact — trusted only after the window has been active once, so a compositor that
    // maps the menu without focusing it does not close it instantly.
    let was_active = Rc::new(Cell::new(false));
    let close_on_blur = Rc::clone(&close);
    window.connect_is_active_notify(move |w| {
        if w.is_active() {
            was_active.set(true);
        } else if was_active.get() {
            close_on_blur();
        }
    });

    AppIdGuard::with(AppId::Menu.id(), || {
        gtk4::prelude::WidgetExt::realize(&window);
        window.present();
    });
    MenuSurface::Window { window, title }
}

/// The menu as a real popup surface, hung off `anchor`.
///
/// This is what a menu should be: an `xdg_popup`, so the compositor draws no frame, the window
/// list never hears about it, and a click anywhere outside closes it (`autohide`). The earlier
/// attempt at this failed with `surface missing from known popups` because the anchor was a
/// helper window mapped at `0x0` — no surface, and nothing for a positioner to hang a popup
/// off. A mapped 1×1 window is enough: measured against driftwm, the popup appears, points at
/// its parent, and follows it when the compositor moves it, which is how the canvas menu gets
/// placed — anchor to the canvas point, then raise.
///
/// `owns_anchor` says whether this menu also owns the anchor window and should destroy it on
/// close. A menu opened on an icon anchors to the icon's own window and must not take it down.
pub fn popup_on(
    rendered: &Rendered,
    i18n: &I18n,
    anchor: &gtk4::Window,
    owns_anchor: bool,
    max_height: i32,
) -> MenuSurface {
    let title = anchor.title().unwrap_or_default().to_string();
    let popover = gtk4::Popover::builder().has_arrow(false).build();
    popover.set_has_arrow(!owns_anchor);
    popover.set_autohide(true);
    popover.insert_action_group(GROUP, Some(&rendered.actions));
    // One guard owns an owned anchor's death: Escape, a row click, `close_all`, and the
    // click-outside that autohide turns into a bare popdown all funnel through it, and
    // the flag makes the destroy happen exactly once.
    let alive = Rc::new(Cell::new(true));
    let kill_anchor: Rc<dyn Fn()> = {
        let anchor = anchor.clone();
        let alive = Rc::clone(&alive);
        Rc::new(move || {
            if !alive.replace(false) {
                return;
            }
            // Out of sight immediately — the taskbar hears about the window leaving the
            // compositor right here — and destroyed once the click that ended the menu
            // has finished walking, which is destroying a widget from inside a signal
            // walk and takes the signal's own path down with it.
            anchor.set_visible(false);
            let anchor = anchor.clone();
            gtk4::glib::idle_add_local_once(move || anchor.destroy());
        })
    };
    // `autohide` is the person clicking outside: the popover pops itself down without
    // anybody calling `dismiss`, so the anchor would otherwise outlive the menu and sit
    // in the taskbar's window list until the next row happened to destroy it. `closed`
    // is the one signal every way out fires.
    if owns_anchor {
        let kill = Rc::clone(&kill_anchor);
        popover.connect_closed(move |_| kill());
    }
    let dismiss = {
        let popover = popover.clone();
        let kill = Rc::clone(&kill_anchor);
        Rc::new(move || {
            popover.popdown();
            if owns_anchor {
                kill();
            }
        }) as Rc<dyn Fn()>
    };
    let stack = page_stack(rendered, i18n, &dismiss, max_height);
    stack.set_visible_child_name(ROOT);
    popover.set_child(Some(&stack));
    popover.set_parent(anchor);

    // Escape closes a menu. `autohide` covers a click outside; it does not cover the keyboard.
    let keys = gtk4::EventControllerKey::new();
    {
        let dismiss = Rc::clone(&dismiss);
        keys.connect_key_pressed(move |_c, key, _code, _state| {
            if key == gtk4::gdk::Key::Escape {
                dismiss();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    anchor.add_controller(keys);

    MenuSurface::Popup {
        popover,
        anchor: anchor.clone(),
        owns_anchor,
        alive,
        kill_anchor,
        title,
    }
}

/// The 1×1 window a canvas menu hangs from. There is no surface under a right-click on empty
/// canvas — the canvas belongs to the compositor — so the desktop supplies one, has the
/// compositor put it at the requested canvas point, and pops the menu off it.
///
/// It is titled like a menu so the existing snapshot lookup finds it, and it is realised under
/// the menu app id so a rule can strip it, hide it, or keep it out of the window list.
pub fn anchor_window() -> gtk4::Window {
    let title = menu_title();
    gtk4::Window::builder()
        .title(&title)
        .decorated(false)
        .resizable(false)
        .default_width(1)
        .default_height(1)
        .build()
}

/// Show an anchor: mapped, focused, and ready to have a popup raised from it. Keys go to the
/// anchor window and GTK routes them into its popover, so typing and Escape work exactly as
/// they do for a menu window.
pub fn present_anchor(window: &gtk4::Window) {
    let win = window.clone();
    AppIdGuard::with(AppId::Menu.id(), || {
        gtk4::prelude::WidgetExt::realize(&win);
        win.present();
    });
}

/// One menu's pages, in a stack, wired to `close` for the rows that end the menu. Shared by
/// both surfaces so a popup and a window can never disagree about what a row does.
fn page_stack(
    rendered: &Rendered,
    i18n: &I18n,
    close: &Rc<dyn Fn()>,
    max_height: i32,
) -> gtk4::Stack {
    let all = pages(rendered.rows());
    let stack = gtk4::Stack::builder()
        // Pages are not related in size — `Apps` is wide and crowded, `Views` is four rows —
        // and a surface that resize-jumps to its widest page looks broken on every page.
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    for page in &all {
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        if let Some(parent) = page.parent.clone() {
            // The way out, named for where it leads. A bare arrow is not a label: it is a
            // guess the person has to make in whatever language the compositor is set to.
            let where_to = all
                .iter()
                .find(|p| p.name == parent)
                .map(|p| p.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| i18n.tr("back", &[]));
            list.append(&nav_row(&stack, &parent, &format!("← {where_to}"), None));
        }
        for (index, row) in page.rows.iter().enumerate() {
            match row {
                Row::Separator => {
                    list.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
                }
                Row::Heading(text) => list.append(&heading_label(text)),
                Row::Item {
                    label,
                    icon,
                    checked,
                    action,
                    ..
                } => list.append(&item_row(
                    close,
                    &rendered.actions,
                    label,
                    icon.as_deref(),
                    *checked,
                    action,
                )),
                // The page this row walks to, already built above: `pages` named it with the
                // same function, so the name cannot point at a page that is not there.
                Row::Submenu { label, icon, .. } => list.append(&nav_row(
                    &stack,
                    &child_page_name(&page.name, index),
                    label,
                    icon.as_deref(),
                )),
            }
        }
        stack.add_named(&scrolled(&list, max_height), Some(&page.name));
    }
    stack
}

/// A label that truncates rather than widening the menu. The whole string stays reachable as
/// a tooltip, so a long entry costs a hover instead of a horizontal scrollbar.
///
/// `width_chars` is the part that matters as much as `max_width_chars`: an ellipsising label
/// will ask for as little as one character if it is allowed to, and a menu whose window
/// collapses to icon-plus-ellipsis shows nothing but "O…" and "b…". Twenty-four characters is
/// the width a menu can be read at; forty-six is where it stops growing.
fn row_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .width_chars(24)
        .max_width_chars(46)
        .build();
    label.set_tooltip_text(Some(text));
    label.set_hexpand(true);
    label
}

/// A section title: reads as a heading, is not clickable.
fn heading_label(text: &str) -> gtk4::Label {
    let label = row_label(text);
    label.add_css_class("heading");
    label.add_css_class("pinned");
    label.set_margin_start(10);
    label.set_margin_top(6);
    label
}

/// A row's icon: an absolute path is painted from the file, a name from the theme —
/// the same split the icon windows use, because a generated webapp's `Icon=` is a
/// path into the store and a themed name is not.
fn row_icon(icon: &str) -> gtk4::Image {
    let image = gtk4::Image::new();
    if icon.contains('/') || icon.ends_with(".svg") || icon.ends_with(".png") {
        image.set_from_file(Some(icon));
    } else {
        image.set_icon_name(Some(icon));
    }
    image
}

/// A row that does something, and then gets out of the way.
fn item_row(
    close: &Rc<dyn Fn()>,
    group: &gtk4::gio::SimpleActionGroup,
    label: &str,
    icon: Option<&str>,
    checked: bool,
    action: &str,
) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    if let Some(icon) = icon {
        row.append(&row_icon(icon));
    }
    // The tick is text, not an icon: a theme that does not ship `object-checked` would
    // otherwise leave a hole where the state a person just set is supposed to show.
    let text = if checked {
        format!("✓  {label}")
    } else {
        label.to_string()
    };
    row.append(&row_label(&text));
    let btn = gtk4::Button::builder().child(&row).has_frame(false).build();
    btn.set_halign(gtk4::Align::Fill);
    let close = Rc::clone(close);
    let group = group.clone();
    let action = action.to_string();
    btn.connect_clicked(move |_| {
        // Dismiss first, then act — and the order is not cosmetic. An autohide popover holds a
        // pointer grab, and a modal dialog that opens inside that grab cannot take focus, so
        // `Rename`, `Open With` and `New launcher` appeared on screen deaf to the keyboard and
        // uncloseable, which is precisely what the user reported. Letting go of the menu first
        // hands the seat to whatever the row opens.
        close();
        // The row's name carries its scope (`desk.a12`) and, for a radio row, its detail
        // (`desk.radio::2`). Splitting those is not a nicety: looking up `radio::2` finds no
        // action, and every icon-size row in the menu was silently dead until this was a
        // surface that draws its own rows instead of a `MenuButton` doing the parsing.
        crate::menu::render::activate(&group, &action);
    });
    btn
}

/// A row that changes page — into a submenu, or back out of one. Changing page is not an
/// answer, so this one does not close the window.
fn nav_row(stack: &gtk4::Stack, page: &str, label: &str, icon: Option<&str>) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    if let Some(icon) = icon {
        row.append(&row_icon(icon));
    }
    row.append(&row_label(label));
    if !label.starts_with('←') {
        // Something behind this row. The Back row already points where it goes.
        let deeper = gtk4::Label::builder().label("›").xalign(1.0).build();
        deeper.add_css_class("dim-label");
        row.append(&deeper);
    }
    let btn = gtk4::Button::builder().child(&row).has_frame(false).build();
    btn.set_halign(gtk4::Align::Fill);
    let stack = stack.clone();
    let page = page.to_string();
    btn.connect_clicked(move |_| stack.set_visible_child_name(&page));
    btn
}

/// The viewport around one page. Never sideways: a menu that scrolls horizontally makes the
/// reader hunt for the right-hand end of a label, which is the opposite of what a menu is
/// for. Height is the axis genuinely worth scrolling — a submenu with ninety entries is a
/// real thing an installed system produces.
/// A page in a viewport: never scrolling sideways, sometimes vertically, and never taller
/// than `max_height` pixels — which the caller derives from the output it is on, because a
/// menu is a fixed-height thing and the screen is not.
fn scrolled(
    child: &impl gtk4::prelude::IsA<gtk4::Widget>,
    max_height: i32,
) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(220)
        .max_content_width(460)
        .max_content_height(max_height.max(160))
        .propagate_natural_height(true)
        .build()
}

/// What a menu is allowed to be, tall, when nothing better is known: the height of the output
/// it will land on, minus room for the panel and for the gap the popup keeps from its anchor.
///
/// A constant is the wrong answer here. The shipped desktop menu is ~36 rows — some 700px —
/// and a 768px output cannot show that *and* leave the menu where the person clicked: the
/// popup grows upward from its anchor, driftwm places a popup by the positioner and never
/// re-clamps it to the output, so a menu asked for near the top edge renders with its first
/// rows off screen and unreachable. Capping to the output turns the overflow into the
/// scrollbar, which is what a scrollbar is for.
pub fn fit_height(output_px: i32) -> i32 {
    if output_px <= 0 {
        return 560;
    }
    // Sixty-two percent: enough that a menu still shows its own context — the icon or the
    // point it was opened at — and enough rows to be worth scrolling.
    (output_px as f64 * 0.62).round() as i32
}

#[cfg(test)]
mod naming {
    use super::*;
    use crate::menu::render::Row;

    fn item(label: &str) -> Row {
        Row::Item {
            label: label.into(),
            icon: None,
            checked: false,
            action: format!("desk.{label}"),
        }
    }

    fn submenu(label: &str, rows: Vec<Row>) -> Row {
        Row::Submenu {
            label: label.into(),
            icon: None,
            rows,
        }
    }

    /// The invariant that makes a submenu row work: the surface asks for the page named by
    /// `child_page_name(page, index)`, and `pages` is what names them. If the two ever
    /// disagree, the row switches to a page that is not there and the menu looks dead —
    /// which is a bug no screenshot of the root page can show.
    #[test]
    fn every_submenu_row_names_a_page_that_exists() {
        let tree = vec![
            item("new_folder"),
            submenu(
                "Apps",
                vec![submenu("Office", vec![item("writer")]), item("files")],
            ),
            submenu("Views", vec![item("zoom")]),
            item("quit"),
        ];
        let all = pages(&tree);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["root", "1", "1.0", "2"],
            "the whole tree, at depth"
        );

        for page in &all {
            for (index, row) in page.rows.iter().enumerate() {
                if let Row::Submenu { label, .. } = row {
                    let want = child_page_name(&page.name, index);
                    assert!(
                        names.contains(&want.as_str()),
                        "the `{label}` row on page {} asks for {want:?}, which was never built",
                        page.name
                    );
                    let child = all.iter().find(|p| p.name == want).unwrap();
                    assert_eq!(
                        child.parent.as_deref(),
                        Some(page.name.as_str()),
                        "Back from {want} must lead here"
                    );
                    assert_eq!(child.title, *label);
                }
            }
        }
    }

    #[test]
    fn a_tree_without_submenus_is_one_page_and_no_back_row() {
        let all = pages(&[item("a"), item("b")]);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, ROOT);
        assert_eq!(all[0].parent, None);
    }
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

    /// Raise the popup of the menu titled `title`, once its anchor has been placed. Done here
    /// rather than by handing a surface out, because a surface is not `Clone` and the caller
    /// only wants this one thing done to it.
    pub fn raise_popup(&self, title: &str) {
        for surface in self.0.borrow().iter() {
            if surface.title() == title {
                surface.show_popup();
            }
        }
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
