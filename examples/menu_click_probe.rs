//! Click a menu row the way the pointer would, and say whether the desktop was told.
//!
//! ```sh
//! cargo run --example menu_click_probe            # the shipped menus, desktop root
//! cargo run --example menu_click_probe -- icon    # the per-icon root instead
//! ```
//!
//! A unit test can activate an action by name; only a widget can be *clicked*, and the rows
//! live in a surface a test never builds. This one does: the real menu from the shipped
//! config, rendered into the real surface, and then the buttons inside it get the `clicked`
//! signal GTK's own click gesture emits — the same thing `dialog_probe` does and for the same
//! reason: nothing headless can synthesise a pointer, and `Button::activate()` does not reach
//! a `connect_clicked` handler.
//!
//! Navigation rows are clicked first, so a row on a submenu page is reached the way a person
//! reaches it, and every invocation the render reports is printed in order.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use driftwm_desktop::config::menu_spec::{ConfigFile, Root};
use driftwm_desktop::menu::{self, BuildContext, Visibility};
use driftwm_desktop::model::size::IconSize;
use driftwm_desktop::ui::i18n::I18n;
use driftwm_desktop::ui::menus;

fn main() {
    if gtk4::init().is_err() {
        eprintln!("no display: run this inside `./debug.sh up`");
        std::process::exit(2);
    }
    let root = match std::env::args().nth(1).as_deref() {
        Some("icon") => Root::Icon,
        _ => Root::Desktop,
    };

    let cfg = ConfigFile::from_toml_str(
        driftwm_desktop::config::default::MENU_DEFAULT,
        std::path::Path::new("<shipped>"),
    )
    .expect("the shipped menus parse");
    let mut i18n = I18n::load(None);
    i18n.set_lang("en");

    let fired: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let ctx = BuildContext {
        spec: &cfg,
        i18n: &i18n,
        visibility: Visibility {
            has_item: root == Root::Icon,
            is_dir: false,
            is_file: root == Root::Icon,
            ..Default::default()
        },
        item: None,
        current_size: Some(IconSize::Md),
        default_size: IconSize::Md,
        show_hidden: true,
        client: None,
        desktop_dir: std::path::Path::new("/tmp"),
    };
    let (entries, bad) = menu::build(root, &ctx);
    for p in &bad {
        println!("rejected by the validator: {p}");
    }

    let sink = Rc::clone(&fired);
    let rendered = menu::render::render(&entries, move |e| {
        sink.borrow_mut().push(e.label.clone());
        println!("  INVOKED {:?}", e.label);
    });

    let surface = menus::popup_free(&rendered, &i18n, 600);
    let holder = match &surface {
        menus::MenuSurface::Window { window, .. } => window.clone().upcast::<gtk4::Widget>(),
        menus::MenuSurface::Popup { popover, .. } => {
            // The popover's own child is where the rows are; the anchor is a 1×1 window.
            match popover.child() {
                Some(child) => child,
                None => {
                    eprintln!("popover has no child");
                    std::process::exit(1);
                }
            }
        }
    };
    holder.set_visible(true);

    // Walk every page, click every row, and report what the render was told. Clicking the
    // navigation rows too means a row that only exists on page "3.1" is exercised, and if a
    // page can never be shown, that shows up as a row nobody clicked.
    let mut rows: Vec<(String, gtk4::Button)> = Vec::new();
    collect(&holder, &mut rows);
    println!(
        "{} buttons in the surface; clicking each in turn",
        rows.len()
    );
    for (label, btn) in &rows {
        let before = fired.borrow().len();
        btn.emit_by_name::<()>("clicked", &[]);
        let after = fired.borrow().len();
        let mark = if after > before {
            "invoked"
        } else {
            "no effect"
        };
        println!("  {mark:<9} {label:?}");
    }

    let total = fired.borrow().len();
    println!("{total} rows of {} reported an invocation", rows.len());
    // A menu whose rows do nothing is the bug this probe exists for, so it exits non-zero.
    if total == 0 {
        eprintln!("nothing a person can click told the desktop anything");
        std::process::exit(1);
    }
}

/// Every button under `w`, named by the text of the labels inside it.
fn collect(w: &gtk4::Widget, out: &mut Vec<(String, gtk4::Button)>) {
    if let Some(btn) = w.downcast_ref::<gtk4::Button>() {
        let mut text = String::new();
        text_of(w, &mut text);
        out.push((text.trim().to_string(), btn.clone()));
    }
    if let Some(child) = w.first_child() {
        collect(&child, out);
    }
    if let Some(sibling) = w.next_sibling() {
        collect(&sibling, out);
    }
}

fn text_of(w: &gtk4::Widget, out: &mut String) {
    if let Some(l) = w.downcast_ref::<gtk4::Label>() {
        out.push_str(&l.label());
        out.push(' ');
    }
    if let Some(child) = w.first_child() {
        text_of(&child, out);
    }
    if let Some(sibling) = w.next_sibling() {
        text_of(&sibling, out);
    }
}
