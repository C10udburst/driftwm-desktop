//! Modal-ish dialogs: rename, save-as, confirm, application chooser, information.
//!
//! Every one of them is a `driftwm.desktop.dialog` window (D4) — an ordinary, decorated,
//! focusable window, never canvas furniture — which is what makes a paste started from a
//! keybinding with no pointer grab still typeable (acceptance criterion 12).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::ui::{AppId, AppIdGuard, I18n};

/// A one-shot answer channel. The window can be answered by a button, by Enter, by
/// Escape or by the compositor closing it; whichever comes first delivers, the rest are
/// no-ops — so a dialog can never paste the same file twice.
type Reply<T> = Rc<RefCell<Option<Box<dyn FnOnce(T)>>>>;

/// `which` names the dialog in the log. A button that is clicked and does nothing is
/// indistinguishable from a click that never reached the window, and the journal is the
/// only place that difference is visible on a machine where the pointer is the problem.
fn reply<T>(which: &str, f: impl FnOnce(T) + 'static) -> Reply<T> {
    let which = which.to_string();
    Rc::new(RefCell::new(Some(Box::new(move |v: T| {
        tracing::debug!(dialog = which, "answered");
        f(v);
    }))))
}

fn answer<T>(slot: &Reply<T>, value: T) {
    if let Some(f) = slot.borrow_mut().take() {
        f(value);
    }
}

/// A text prompt: rename, and the KDE-style "save the clipboard under this name" dialog
/// of §6.1. `initial` is the suggested name; Enter accepts, Escape cancels.
pub fn ask_text(
    title: &str,
    prompt: &str,
    initial: &str,
    i18n: &I18n,
    on_answer: impl FnOnce(Option<String>) + 'static,
) {
    let slot = reply("text prompt", on_answer);
    let window = dialog_window(title);
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    box_.set_margin_start(14);
    box_.set_margin_end(14);
    box_.set_margin_top(14);
    box_.set_margin_bottom(14);
    box_.append(
        &gtk4::Label::builder()
            .label(prompt)
            .xalign(0.0)
            .wrap(true)
            .build(),
    );

    let entry = gtk4::Entry::builder().text(initial).build();
    // Select the stem, not the extension: a rename usually changes the first part.
    entry.grab_focus();
    match initial.rfind('.') {
        Some(dot) if dot > 0 => {
            entry.set_position(0);
            entry.select_region(0, dot as i32);
        }
        _ => entry.select_region(0, -1),
    }
    box_.append(&entry);

    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    buttons.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::builder()
        .label(i18n.tr("cancel", &[]))
        .build();
    let ok = gtk4::Button::builder()
        .label(i18n.tr("ok", &[]))
        .css_classes(["suggested-action"])
        .build();
    ok.set_can_shrink(false);
    buttons.append(&cancel);
    buttons.append(&ok);
    box_.append(&buttons);
    window.set_child(Some(&box_));
    window.set_default_widget(Some(&ok));

    {
        let slot = slot.clone();
        let entry = entry.clone();
        let win = window.clone();
        ok.connect_clicked(move |_| {
            answer(&slot, Some(entry.text().to_string()));
            win.close();
        });
    }
    {
        let slot = slot.clone();
        let entry2 = entry.clone();
        let win = window.clone();
        entry.connect_activate(move |_| {
            answer(&slot, Some(entry2.text().to_string()));
            win.close();
        });
    }
    {
        let win = window.clone();
        cancel.connect_clicked(move |_| win.close());
    }
    // Escape or a compositor close means "no answer", never an empty name.
    {
        let slot = slot.clone();
        window.connect_close_request(move |_| {
            answer(&slot, None);
            gtk4::glib::Propagation::Proceed
        });
    }
    present(&window);
}

/// The three fields a hand-made launcher needs (§9.2 `new_launcher`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LauncherFields {
    pub name: String,
    pub exec: String,
    pub icon: String,
}

impl LauncherFields {
    /// Trimmed, with the name falling back to the program the command names.
    ///
    /// `None` only when there is no command: a launcher that runs nothing is not a launcher,
    /// and an empty command is the one mistake the form cannot fix by guessing.
    pub fn resolve(&self) -> Option<LauncherFields> {
        let exec = self.exec.trim().to_string();
        if exec.is_empty() {
            return None;
        }
        let name = {
            let n = self.name.trim();
            if n.is_empty() {
                exec.split_whitespace()
                    .next()
                    .unwrap_or("Launcher")
                    .to_string()
            } else {
                n.to_string()
            }
        };
        Some(LauncherFields {
            name,
            exec,
            icon: self.icon.trim().to_string(),
        })
    }
}

/// The New Launcher form: name, command, icon.
///
/// Focus starts in the command field, because that is the field a launcher is made of and
/// the one nobody can leave blank. Enter in any field accepts, Escape cancels, and closing
/// the window is a cancel rather than a half-filled launcher — a file named "" on the
/// desktop is worse than no file.
pub fn new_launcher(i18n: &I18n, on_answer: impl FnOnce(Option<LauncherFields>) + 'static) {
    let slot = reply("new launcher", on_answer);
    let window = dialog_window(&i18n.tr("new_launcher", &[]));
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    box_.set_margin_start(14);
    box_.set_margin_end(14);
    box_.set_margin_top(14);
    box_.set_margin_bottom(14);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(6)
        .build();
    let field = |row: u32, label: &str, placeholder: &str| {
        let entry = gtk4::Entry::builder()
            .placeholder_text(placeholder)
            .hexpand(true)
            .build();
        grid.attach(
            &gtk4::Label::builder().label(label).xalign(0.0).build(),
            0,
            row as i32,
            1,
            1,
        );
        grid.attach(&entry, 1, row as i32, 1, 1);
        entry
    };
    let name = field(0, &i18n.tr("launcher_name", &[]), "");
    let exec = field(1, &i18n.tr("launcher_command", &[]), "foot --title notes");
    let icon = field(2, &i18n.tr("launcher_icon", &[]), "utilities-terminal");
    box_.append(&grid);

    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    buttons.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::builder()
        .label(i18n.tr("cancel", &[]))
        .build();
    let create = gtk4::Button::builder()
        .label(i18n.tr("create", &[]))
        .css_classes(["suggested-action"])
        .build();
    buttons.append(&cancel);
    buttons.append(&create);
    box_.append(&buttons);
    window.set_child(Some(&box_));
    window.set_default_widget(Some(&create));

    let grab = exec.clone();
    grab.grab_focus();

    let collect = {
        let name = name.clone();
        let exec = exec.clone();
        let icon = icon.clone();
        move || LauncherFields {
            name: name.text().to_string(),
            exec: exec.text().to_string(),
            icon: icon.text().to_string(),
        }
    };

    {
        let slot = slot.clone();
        let win = window.clone();
        let collect = collect.clone();
        create.connect_clicked(move |_| {
            answer(&slot, Some(collect()));
            win.close();
        });
    }
    {
        let slot = slot.clone();
        let win = window.clone();
        let collect = collect.clone();
        for entry in [&name, &exec, &icon] {
            let slot = slot.clone();
            let win = win.clone();
            let collect = collect.clone();
            entry.connect_activate(move |_| {
                answer(&slot, Some(collect()));
                win.close();
            });
        }
    }
    {
        let win = window.clone();
        cancel.connect_clicked(move |_| win.close());
    }
    {
        let slot = slot.clone();
        window.connect_close_request(move |_| {
            answer(&slot, None);
            gtk4::glib::Propagation::Proceed
        });
    }
    present(&window);
}

/// A yes/no question — the permanent-delete confirmation (§9.7).
pub fn confirm(title: &str, message: &str, i18n: &I18n, on_answer: impl FnOnce(bool) + 'static) {
    let slot = reply("confirm", on_answer);
    let window = dialog_window(title);
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    box_.set_margin_start(14);
    box_.set_margin_end(14);
    box_.set_margin_top(14);
    box_.set_margin_bottom(14);
    box_.append(
        &gtk4::Label::builder()
            .label(message)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(52)
            .build(),
    );
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    buttons.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::builder()
        .label(i18n.tr("cancel", &[]))
        .build();
    let yes = gtk4::Button::builder()
        .label(i18n.tr("ok", &[]))
        .css_classes(["destructive-action"])
        .build();
    yes.set_can_shrink(false);
    buttons.append(&cancel);
    buttons.append(&yes);
    box_.append(&buttons);
    window.set_child(Some(&box_));
    window.set_default_widget(Some(&yes));

    {
        let slot = slot.clone();
        let win = window.clone();
        yes.connect_clicked(move |_| {
            answer(&slot, true);
            win.close();
        });
    }
    {
        let win = window.clone();
        cancel.connect_clicked(move |_| win.close());
    }
    {
        let slot = slot.clone();
        window.connect_close_request(move |_| {
            answer(&slot, false);
            gtk4::glib::Propagation::Proceed
        });
    }
    present(&window);
}

/// One line of information: paste refused, trash failed, nothing else.
pub fn info(title: &str, message: &str, i18n: &I18n) {
    let window = dialog_window(title);
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    box_.set_margin_start(14);
    box_.set_margin_end(14);
    box_.set_margin_top(14);
    box_.set_margin_bottom(14);
    box_.append(
        &gtk4::Label::builder()
            .label(message)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(56)
            .build(),
    );
    let ok = gtk4::Button::builder()
        .label(i18n.tr("ok", &[]))
        .halign(gtk4::Align::End)
        .build();
    ok.set_can_shrink(false);
    box_.append(&ok);
    window.set_child(Some(&box_));
    window.set_default_widget(Some(&ok));
    {
        let win = window.clone();
        ok.connect_clicked(move |_| win.close());
    }
    present(&window);
}

/// One row of the application chooser.
pub struct AppChoice {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

/// The built-in chooser behind the portal: type to filter, click to pick. Reached when
/// `org.freedesktop.portal.Desktop` offers no `OpenURI(ask = true)` (§12).
///
/// Rows are buttons in a box, deliberately not a `GtkListBox`. The list box kept its rows in
/// a `GListStore`, and filtering them by visibility made GTK mutate that store from inside a
/// notify handler, which is where the `g_list_store_remove: assertion
/// '!g_sequence_iter_is_end (it)' failed` spam came from; and its rows only activate on click
/// through the list box's own gesture, which under a compositor that decorates and focuses on
/// click swallows the press that was just used to focus the window. A button answers a click
/// by itself, which is what the menu rows have been doing all along.
pub fn choose_app(
    title: &str,
    choices: Vec<AppChoice>,
    i18n: &I18n,
    on_answer: impl FnOnce(Option<String>) + 'static,
) {
    let slot = reply("open with", on_answer);
    let window = dialog_window(title);
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_.set_margin_start(10);
    box_.set_margin_end(10);
    box_.set_margin_top(10);
    box_.set_margin_bottom(10);

    let search = gtk4::Entry::builder()
        .placeholder_text(i18n.tr("search_apps", &[]))
        .build();
    box_.append(&search);

    // The searchable text lives beside the button, not inside it: GTK's own filter would
    // want a `GtkListBox` to filter, and matching is a `str::contains` on a lowercased name.
    // `(button, id, searchable name)`. The id and the name are both kept because Enter answers
    // with one and the filter matches on the other, and the two are not interchangeable: the
    // answer is handed to `gio` as an application id.
    let rows: Rc<RefCell<Vec<(gtk4::Button, String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    for choice in choices {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let image = match choice.icon.as_deref() {
            Some(icon) if icon.contains('/') => gtk4::Image::from_file(icon),
            Some(name) => gtk4::Image::from_icon_name(name),
            None => gtk4::Image::from_icon_name("application-x-executable"),
        };
        image.set_pixel_size(20);
        row.append(&image);
        let label = gtk4::Label::builder()
            .label(&choice.name)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .width_chars(24)
            .max_width_chars(46)
            .build();
        label.set_tooltip_text(Some(&choice.name));
        label.set_hexpand(true);
        row.append(&label);
        let btn = gtk4::Button::builder().child(&row).has_frame(false).build();
        btn.set_halign(gtk4::Align::Fill);
        rows.borrow_mut()
            .push((btn.clone(), choice.id.clone(), choice.name.to_lowercase()));
        {
            let slot = slot.clone();
            let win = window.clone();
            let id = choice.id.clone();
            btn.connect_clicked(move |_| {
                answer(&slot, Some(id.clone()));
                win.close();
            });
        }
        list.append(&btn);
    }
    let scroller = gtk4::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_width(260)
        .min_content_height(240)
        .max_content_height(420)
        .build();
    box_.append(&scroller);

    {
        let rows = Rc::clone(&rows);
        search.connect_changed(move |s| {
            let needle = s.text().to_lowercase();
            for (btn, _, name) in rows.borrow().iter() {
                btn.set_visible(needle.is_empty() || name.contains(&needle));
            }
        });
    }
    {
        // Enter finishes the search rather than beeping in a text field: the top visible row
        // is the best match by construction, since the default handler sorts first.
        let slot = slot.clone();
        let win = window.clone();
        let rows = Rc::clone(&rows);
        search.connect_activate(move |_| {
            let first = rows
                .borrow()
                .iter()
                .find(|(btn, _, _)| btn.is_visible())
                .map(|(_, id, name)| (id.clone(), name.clone()));
            if let Some((id, name)) = first {
                tracing::debug!(app = %name, id = %id, "open with: Enter on the search field");
                // The id, not the label: whatever the label says, `gio` launches by id, and a
                // lowercased display name is not one.
                answer(&slot, Some(id));
                win.close();
            }
        });
    }
    {
        // Up and Down walk the results. The list box used to do this by itself, and a dialog
        // where the arrows go nowhere is a dialog the person has to reach for the mouse for.
        let rows = Rc::clone(&rows);
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(move |_c, key, _code, _state| {
            if !matches!(key, gtk4::gdk::Key::Down | gtk4::gdk::Key::Up) {
                return gtk4::glib::Propagation::Proceed;
            }
            let list = visible_rows(&rows.borrow());
            if list.is_empty() {
                return gtk4::glib::Propagation::Proceed;
            }
            let here = list.iter().position(|b| b.has_focus());
            let next = match (key, here) {
                (gtk4::gdk::Key::Down, None) => 0,
                (gtk4::gdk::Key::Up, None) => list.len() - 1,
                (gtk4::gdk::Key::Down, Some(i)) => (i + 1) % list.len(),
                (gtk4::gdk::Key::Up, Some(i)) => (i + list.len() - 1) % list.len(),
                _ => 0,
            };
            list[next].grab_focus();
            gtk4::glib::Propagation::Stop
        });
        window.add_controller(keys);
    }

    let cancel = gtk4::Button::builder()
        .label(i18n.tr("cancel", &[]))
        .build();
    {
        let win = window.clone();
        cancel.connect_clicked(move |_| win.close());
    }
    box_.append(&cancel);
    window.set_child(Some(&box_));
    present(&window);
    search.grab_focus();
}

/// The rows a person can currently see, in order — the ones hidden by the search field are
/// not part of the tab order and not what an arrow key should land on.
fn visible_rows(rows: &[(gtk4::Button, String, String)]) -> Vec<gtk4::Button> {
    rows.iter()
        .filter(|(btn, _, _)| btn.is_visible())
        .map(|(btn, _, _)| btn.clone())
        .collect()
}

/// A dialog window: mapped under the dialog app id so driftwm decorates it, lets it take
/// focus and lists it in Alt-Tab (D4), and always dismissable.
///
/// Escape is bound explicitly: `gtk::Window` has no Escape binding of its own (only
/// `GtkDialog` does), and a compositor that hands out no server-side close button would
/// otherwise leave the window permanently on screen.
fn dialog_window(title: &str) -> gtk4::Window {
    let window = gtk4::Window::builder()
        .title(title)
        .decorated(true)
        .resizable(false)
        .build();
    let keys = gtk4::EventControllerKey::new();
    {
        let title = title.to_string();
        let win = window.clone();
        keys.connect_key_pressed(move |_ctrl, key, _code, _state| {
            if key == gtk4::gdk::Key::Escape {
                tracing::debug!(dialog = title, "Escape");
                win.close();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    window.add_controller(keys);
    window
}

fn present(window: &gtk4::Window) {
    let w = window.clone();
    AppIdGuard::with(AppId::Dialog.id(), || {
        gtk4::prelude::WidgetExt::realize(&w);
        w.present();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_without_a_command_is_no_launcher() {
        let blank = LauncherFields {
            name: "Terminal".into(),
            exec: "   ".into(),
            icon: String::new(),
        };
        assert_eq!(blank.resolve(), None);

        // The name is the forgiving part: the program they typed to run is the name.
        let unnamed = LauncherFields {
            name: "  ".into(),
            exec: "  foot --title notes ".into(),
            icon: "  utilities-terminal  ".into(),
        };
        assert_eq!(
            unnamed.resolve(),
            Some(LauncherFields {
                name: "foot".into(),
                exec: "foot --title notes".into(),
                icon: "utilities-terminal".into(),
            })
        );
    }

    #[test]
    fn a_reply_delivers_exactly_once() {
        let hits = Rc::new(std::cell::Cell::new(0));
        let slot = {
            let hits = Rc::clone(&hits);
            reply("test", move |_: bool| hits.set(hits.get() + 1))
        };
        answer(&slot, true);
        answer(&slot, false);
        answer(&slot, true);
        assert_eq!(hits.get(), 1, "a second answer would paste a second file");
    }
}
