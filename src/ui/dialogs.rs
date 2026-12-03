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

fn reply<T>(f: impl FnOnce(T) + 'static) -> Reply<T> {
    Rc::new(RefCell::new(Some(Box::new(f))))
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
    let slot = reply(on_answer);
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

/// A yes/no question — the permanent-delete confirmation (§9.7).
pub fn confirm(title: &str, message: &str, i18n: &I18n, on_answer: impl FnOnce(bool) + 'static) {
    let slot = reply(on_answer);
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
pub fn choose_app(
    title: &str,
    choices: Vec<AppChoice>,
    i18n: &I18n,
    on_answer: impl FnOnce(Option<String>) + 'static,
) {
    let slot = reply(on_answer);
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

    // Rows keep their searchable text beside them: `ListBox`'s own filter needs a
    // `ListBoxFilterStringFunc`, which is a C callback we would rather not reach for.
    let rows: Rc<RefCell<Vec<(gtk4::ListBoxRow, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let list = gtk4::ListBox::new();
    for choice in choices {
        let row = gtk4::ListBoxRow::builder().build();
        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let image = match choice.icon.as_deref() {
            Some(icon) if icon.contains('/') => gtk4::Image::from_file(icon),
            Some(name) => gtk4::Image::from_icon_name(name),
            None => gtk4::Image::from_icon_name("application-x-executable"),
        };
        image.set_pixel_size(20);
        row_box.append(&image);
        row_box.append(
            &gtk4::Label::builder()
                .label(&choice.name)
                .xalign(0.0)
                .build(),
        );
        row.set_child(Some(&row_box));
        rows.borrow_mut()
            .push((row.clone(), choice.name.to_lowercase()));
        {
            let slot = slot.clone();
            let win = window.clone();
            let id = choice.id.clone();
            row.connect_activate(move |_| {
                answer(&slot, Some(id.clone()));
                win.close();
            });
        }
        list.append(&row);
    }
    let scroller = gtk4::ScrolledWindow::builder()
        .child(&list)
        .min_content_height(240)
        .max_content_height(420)
        .build();
    box_.append(&scroller);

    {
        let rows = Rc::clone(&rows);
        search.connect_changed(move |s| {
            let needle = s.text().to_lowercase();
            for (row, name) in rows.borrow().iter() {
                row.set_visible(needle.is_empty() || name.contains(&needle));
            }
        });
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
}

/// A dialog window, mapped under the dialog app id so driftwm decorates it, lets it take
/// focus and lists it in Alt-Tab (D4).
fn dialog_window(title: &str) -> gtk4::Window {
    gtk4::Window::builder()
        .title(title)
        .decorated(true)
        .resizable(false)
        .build()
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
    fn a_reply_delivers_exactly_once() {
        let hits = Rc::new(std::cell::Cell::new(0));
        let slot = {
            let hits = Rc::clone(&hits);
            reply(move |_: bool| hits.set(hits.get() + 1))
        };
        answer(&slot, true);
        answer(&slot, false);
        answer(&slot, true);
        assert_eq!(hits.get(), 1, "a second answer would paste a second file");
    }
}
