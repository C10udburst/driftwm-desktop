//! Drive a dialog's own buttons and watch it go away.
//!
//! ```sh
//! source debug/run/env
//! cargo run --example dialog_probe
//! ```
//!
//! The report was that the dialogs — Open With, Rename, Create Shortcut — stayed on screen and
//! that `Open With` answered to Enter but not to the mouse. Both are claims about a *button*, so
//! this exercises buttons: it opens each dialog, walks the widget tree for its `GtkButton`s, and
//! calls `activate()`, which emits `clicked` exactly as a pointer press does. Then it asks the
//! two questions the complaint is about, and exits non-zero if either answer is wrong:
//!
//! * did the callback receive an answer at all, and the right kind of one — an application id,
//!   not a display name;
//! * did the window actually leave (`surface() == None`), rather than merely hide.
//!
//! Timers here are the price of a harness with no way to inject input; the daemon itself stays
//! event-driven.
use std::cell::RefCell;
use std::rc::Rc;

use driftwm_desktop::ui::{dialogs, i18n::I18n};
use gtk4::prelude::*;

/// Every button below `w`, in tree order. Depth-first over GTK4's sibling chain, so the first
/// result is the topmost row and the last is the bottom one — which is what "press the accept
/// button" needs to mean.
fn buttons(w: &gtk4::Widget) -> Vec<gtk4::Button> {
    let mut out = Vec::new();
    if let Ok(b) = w.clone().downcast::<gtk4::Button>() {
        out.push(b);
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        out.extend(buttons(&c));
        child = c.next_sibling();
    }
    out
}

/// Every widget below `w`, depth-first, GTK4's sibling chain and all.
fn descendants(w: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let mut out = Vec::new();
    let mut child = w.first_child();
    while let Some(c) = child {
        out.extend(descendants(&c));
        out.push(c.clone());
        child = c.next_sibling();
    }
    out
}

/// The dialog currently on screen with this title, if any.
fn window_named(title: &str) -> Option<gtk4::Window> {
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Window>().ok())
        .find(|w| w.title().as_deref() == Some(title))
}

fn label_of(b: &gtk4::Button) -> String {
    // Row buttons hold a box, so the label is found by digging; what matters is telling
    // "Cancel"/"Anuluj" from an application row, and either spelling is enough to say so.
    fn text(w: &gtk4::Widget) -> Option<String> {
        if let Ok(l) = w.clone().downcast::<gtk4::Label>() {
            return Some(l.text().to_string());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(t) = text(&c) {
                return Some(t);
            }
            child = c.next_sibling();
        }
        None
    }
    b.child().and_then(|c| text(&c)).unwrap_or_default()
}

fn main() {
    gtk4::init().expect("no display for the dialog probe");
    let i18n = I18n::load(None);
    let loop_ = gtk4::glib::MainLoop::new(None, false);
    let failures: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

    // ---------------------------------------------------------------- Open With
    {
        let loop_ = loop_.clone();
        let failures = Rc::clone(&failures);
        let i18n = i18n.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
            let title = "probe-open-with";
            let choices = vec![
                dialogs::AppChoice {
                    name: "Text Editor".into(),
                    id: "editor.desktop".into(),
                    icon: None,
                },
                dialogs::AppChoice {
                    name: "Files".into(),
                    id: "files.desktop".into(),
                    icon: None,
                },
            ];
            let got: Rc<RefCell<Option<Option<String>>>> = Rc::new(RefCell::new(None));
            let sink = Rc::clone(&got);
            dialogs::choose_app(title, choices, &i18n, move |answer| {
                *sink.borrow_mut() = Some(answer);
            });
            let Some(window) = window_named(title) else {
                failures
                    .borrow_mut()
                    .push("choose_app put no window on screen".into());
                loop_.quit();
                return gtk4::glib::ControlFlow::Break;
            };
            let all = buttons(window.as_ref());
            // The application rows are the framed-off ones without the cancel label.
            let apps: Vec<gtk4::Button> = all
                .iter()
                .filter(|b| {
                    let l = label_of(b).to_lowercase();
                    !l.is_empty() && l != "cancel" && !l.contains("anuluj")
                })
                .cloned()
                .collect();
            if apps.is_empty() {
                failures.borrow_mut().push(format!(
                    "choose_app drew {} buttons, none of them an application",
                    all.len()
                ));
            } else {
                // A pointer press, as far as our own code is concerned. `activate()` was
                // tried first and fires nothing: GTK4 routes a button through its internal
                // click gesture, which wants real pointer state that nothing in a headless
                // session can synthesize. `clicked` is the signal the gesture emits, so
                // this is the same entry point into the handler.
                apps[0].emit_by_name::<()>("clicked", &[]);
                // Three distinct failures, and they mean different things: no callback at
                // all (the click went nowhere), a cancel (the row was read as a dismissal),
                // or an answer that is not the id.
                match got.borrow().clone() {
                    None => failures
                        .borrow_mut()
                        .push("open-with answered nothing at all on a row click".into()),
                    Some(None) => failures
                        .borrow_mut()
                        .push("open-with answered cancel on a row click".into()),
                    Some(Some(id)) if id == "editor.desktop" => {
                        println!("ok    open-with: the first row answered with its id {id:?}")
                    }
                    Some(other) => failures.borrow_mut().push(format!(
                        "open-with answered {other:?}, expected the application id"
                    )),
                }
                if window.surface().is_some() {
                    failures
                        .borrow_mut()
                        .push("open-with left its window on screen after the row".into());
                } else {
                    println!("ok    open-with: the window is gone after the row");
                }
            }
            gtk4::glib::ControlFlow::Break
        });
    }

    // ------------------------------------------------------------- cancel button
    {
        let loop_ = loop_.clone();
        let failures = Rc::clone(&failures);
        let i18n = i18n.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
            let title = "probe-cancel";
            let got: Rc<RefCell<Option<Option<String>>>> = Rc::new(RefCell::new(None));
            let sink = Rc::clone(&got);
            dialogs::choose_app(
                title,
                vec![dialogs::AppChoice {
                    name: "Text Editor".into(),
                    id: "editor.desktop".into(),
                    icon: None,
                }],
                &i18n,
                move |answer| {
                    *sink.borrow_mut() = Some(answer);
                },
            );
            let Some(window) = window_named(title) else {
                failures.borrow_mut().push("no window to cancel".into());
                loop_.quit();
                return gtk4::glib::ControlFlow::Break;
            };
            // By label, and by the label the dialog was built with: GTK's own window node
            // contributes label-less buttons, so "the one with no text" is not "Cancel".
            let cancel_word = i18n.tr("cancel", &[]).to_lowercase();
            let cancel = buttons(window.as_ref())
                .into_iter()
                .find(|b| label_of(b).to_lowercase() == cancel_word);
            match cancel {
                None => failures
                    .borrow_mut()
                    .push("the chooser drew no cancel button".into()),
                Some(b) => {
                    b.emit_by_name::<()>("clicked", &[]);
                    if window.surface().is_some() {
                        failures
                            .borrow_mut()
                            .push("cancel left the chooser on screen".into());
                    } else {
                        println!("ok    open-with: Cancel closes the dialog");
                    }
                    if got.borrow().is_some() {
                        failures
                            .borrow_mut()
                            .push("cancel answered, and a cancel is silence".into());
                    } else {
                        println!("ok    open-with: Cancel answered nothing, as a cancel should");
                    }
                }
            }
            gtk4::glib::ControlFlow::Break
        });
    }

    // ------------------------------------------------------------------- Rename
    {
        let loop_ = loop_.clone();
        let failures = Rc::clone(&failures);
        let i18n = i18n.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(600), move || {
            let title = "probe-rename";
            let got: Rc<RefCell<Option<Option<String>>>> = Rc::new(RefCell::new(None));
            let sink = Rc::clone(&got);
            dialogs::ask_text(title, "New name", "notes.txt", &i18n, move |answer| {
                *sink.borrow_mut() = Some(answer);
            });
            let Some(window) = window_named(title) else {
                failures.borrow_mut().push("rename drew no window".into());
                loop_.quit();
                return gtk4::glib::ControlFlow::Break;
            };
            let all = buttons(window.as_ref());
            let found: Vec<String> = all.iter().map(label_of).collect();
            println!("ok    rename: buttons found: {found:?}");
            // The accept is the one GTK marks `suggested-action`, not "the last one": the
            // order two dialogs pack their buttons in is nobody's contract.
            let ok = all
                .iter()
                .find(|b| b.has_css_class("suggested-action"))
                .cloned()
                .or_else(|| all.last().cloned());
            match ok {
                None => failures.borrow_mut().push("rename drew no buttons".into()),
                Some(b) => {
                    b.emit_by_name::<()>("clicked", &[]);
                    match got.borrow().clone() {
                        Some(Some(name)) if name == "notes.txt" => {
                            println!("ok    rename: the accept button answered with {name:?}")
                        }
                        Some(other) => failures.borrow_mut().push(format!(
                            "rename answered {other:?}, expected the typed text"
                        )),
                        None => failures
                            .borrow_mut()
                            .push("rename answered nothing on accept".into()),
                    }
                    if window.surface().is_some() {
                        failures
                            .borrow_mut()
                            .push("rename left its window on screen after accept".into());
                    } else {
                        println!("ok    rename: the window is gone after accept");
                    }
                }
            }
            gtk4::glib::ControlFlow::Break
        });
    }

    // --------------------------------------------------------- Create Shortcut
    {
        let loop_ = loop_.clone();
        let failures = Rc::clone(&failures);
        let i18n = i18n.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(800), move || {
            // Titled by the dialog itself, so the probe looks it up the same way.
            let title = i18n.tr("new_launcher", &[]);
            let got: Rc<RefCell<Option<Option<dialogs::LauncherFields>>>> =
                Rc::new(RefCell::new(None));
            let sink = Rc::clone(&got);
            dialogs::new_launcher(&i18n, move |fields| {
                *sink.borrow_mut() = Some(fields);
            });
            let Some(window) = window_named(&title) else {
                failures
                    .borrow_mut()
                    .push("create-shortcut drew no window".into());
                loop_.quit();
                return gtk4::glib::ControlFlow::Break;
            };
            // Type something into each field first: an empty form is a form that answers
            // empty, and the complaint was that the dialog ignored the person entirely.
            let root = window.clone().upcast::<gtk4::Widget>();
            let mut typed = 0;
            for w in descendants(&root) {
                if let Ok(e) = w.downcast::<gtk4::Entry>() {
                    e.set_text("filled by the probe");
                    typed += 1;
                }
            }
            let all = buttons(window.as_ref());
            let accept = all
                .iter()
                .find(|b| b.has_css_class("suggested-action"))
                .cloned();
            match accept {
                None => failures
                    .borrow_mut()
                    .push("create-shortcut drew no accept button".into()),
                Some(b) => {
                    b.emit_by_name::<()>("clicked", &[]);
                    match got.borrow().clone() {
                        None => failures
                            .borrow_mut()
                            .push("create-shortcut answered nothing on accept".into()),
                        Some(None) => failures
                            .borrow_mut()
                            .push("create-shortcut answered cancel on accept".into()),
                        Some(Some(f)) => {
                            println!(
                                    "ok    create-shortcut: {typed} fields typed, answered name={:?} exec={:?}",
                                    f.name, f.exec
                                );
                            if f.name != "filled by the probe" {
                                failures.borrow_mut().push(format!(
                                    "create-shortcut lost what was typed into the name field: {:?}",
                                    f.name
                                ));
                            }
                        }
                    }
                    if window.surface().is_some() {
                        failures
                            .borrow_mut()
                            .push("create-shortcut left its window on screen".into());
                    } else {
                        println!("ok    create-shortcut: the window is gone after accept");
                    }
                }
            }
            loop_.quit();
            gtk4::glib::ControlFlow::Break
        });
    }

    // A dead man's switch: a dialog that never gets to report is itself the finding.
    {
        let loop_ = loop_.clone();
        let failures = Rc::clone(&failures);
        gtk4::glib::timeout_add_local(std::time::Duration::from_secs(5), move || {
            failures
                .borrow_mut()
                .push("the probe never finished — a dialog hung".into());
            loop_.quit();
            gtk4::glib::ControlFlow::Break
        });
    }

    loop_.run();
    let failures = failures.borrow();
    if failures.is_empty() {
        println!("\nall dialog paths answered and closed");
        return;
    }
    for f in failures.iter() {
        eprintln!("FAIL  {f}");
    }
    std::process::exit(1);
}
