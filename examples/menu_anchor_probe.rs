//! The anchor window's death, on every path a menu can end by.
//!
//! A canvas menu is a popover hung off a 1×1 window this app owns. Ending a menu on a row
//! destroyed it; a click *outside* the menu — autohide — never called the code that did, so
//! the window outlived the menu and sat in the taskbar's window list until the next menu
//! happened to take it down. This probe ends a menu each way and reports whether the anchor
//! went with it. Any display will do — the lifecycle is widget logic, not compositor
//! policy — so this runs under `./debug.sh up` or under a bare `Xvfb :99`:
//!
//!   DISPLAY=:99 GDK_BACKEND=x11 cargo run --example menu_anchor_probe

use std::cell::Cell;
use std::time::Duration;

use gtk4::prelude::*;

use driftwm_desktop::config::menu_spec::{ConfigFile, Root};
use driftwm_desktop::menu::{self, BuildContext, Visibility};
use driftwm_desktop::model::size::IconSize;
use driftwm_desktop::ui::i18n::I18n;
use driftwm_desktop::ui::menus;

fn pump(ms: u64) {
    let loop_ = gtk4::glib::MainLoop::new(None, false);
    let quit = loop_.clone();
    gtk4::glib::timeout_add_local_once(Duration::from_millis(ms), move || quit.quit());
    loop_.run();
}

fn rendered() -> menu::render::Rendered {
    let cfg = ConfigFile::from_toml_str(
        driftwm_desktop::config::default::MENU_DEFAULT,
        std::path::Path::new("<shipped>"),
    )
    .expect("the shipped menus parse");
    let mut i18n = I18n::load(None);
    i18n.set_lang("en");
    let ctx = BuildContext {
        spec: &cfg,
        i18n: &i18n,
        visibility: Visibility::default(),
        item: None,
        current_size: Some(IconSize::Md),
        default_size: IconSize::Md,
        show_hidden: true,
        client: None,
        desktop_dir: std::path::Path::new("/tmp"),
    };
    let (entries, _) = menu::build(Root::Desktop, &ctx);
    menu::render::render(&entries, |_| {})
}

/// One menu, opened and then ended by `end`. Returns whether the anchor left the
/// compositor's view — hidden, which is what `gtk_window_destroy` does to a window and
/// what makes the taskbar forget it. A window still visible after its menu ended is the
/// bug this probe exists for.
fn menu_that(owns_anchor: bool, end: impl Fn(&menus::MenuSurface)) -> bool {
    let anchor = menus::anchor_window();
    let rendered = rendered();
    let mut i18n = I18n::load(None);
    i18n.set_lang("en");
    let surface = menus::popup_on(&rendered, &i18n, &anchor, owns_anchor, 600);
    menus::present_anchor(&anchor);
    surface.show_popup();
    pump(80);
    assert!(anchor.is_visible(), "the menu opened on an anchor nobody sees");
    end(&surface);
    // The destroy waits for the idle, the way a menu's close has always waited: long
    // enough for the click that ended the menu to finish walking its own path.
    pump(120);
    let gone = !anchor.is_visible();
    drop(surface);
    gone
}

/// One menu, opened, then ended the way a person ends it on a row: the `clicked` signal
/// GTK's own click gesture emits, walked up from the button inside the popover.
fn menu_that_clicks_a_row() -> bool {
    let anchor = menus::anchor_window();
    let rendered = rendered();
    let mut i18n = I18n::load(None);
    i18n.set_lang("en");
    let surface = menus::popup_on(&rendered, &i18n, &anchor, true, 600);
    menus::present_anchor(&anchor);
    surface.show_popup();
    pump(80);
    let popover = match &surface {
        menus::MenuSurface::Popup { popover, .. } => popover.clone(),
        _ => unreachable!("popup_on always builds a popup"),
    };
    let clicked = Cell::new(false);
    if let Some(child) = popover.child() {
        click_first(&child, &clicked);
    }
    pump(120);
    assert!(clicked.get(), "the menu held no button to click");
    let gone = !anchor.is_visible();
    drop(surface);
    gone
}

/// The first button under `w`, clicked the way a pointer's click arrives: the `clicked`
/// signal itself, not `activate()`.
fn click_first(w: &gtk4::Widget, clicked: &Cell<bool>) {
    if clicked.get() {
        return;
    }
    if let Some(btn) = w.downcast_ref::<gtk4::Button>() {
        btn.emit_by_name::<()>("clicked", &[]);
        clicked.set(true);
        return;
    }
    if let Some(child) = w.first_child() {
        click_first(&child, clicked);
    }
    if let Some(sibling) = w.next_sibling() {
        click_first(&sibling, clicked);
    }
}

fn main() {
    if gtk4::init().is_err() {
        eprintln!("no display: run this inside `./debug.sh up`");
        std::process::exit(2);
    }

    let failed = Cell::new(false);
    let report = |name: &str, ok: bool| {
        println!("  {:<44} {}", name, if ok { "ok" } else { "FAIL" });
        failed.set(failed.get() || !ok);
    };

    // The click outside: the popover pops itself down and nobody calls `close`. This is
    // the path that used to leave the anchor in the taskbar.
    let died = menu_that(true, |surface| {
        if let menus::MenuSurface::Popup { popover, .. } = surface {
            popover.popdown();
        }
    });
    report("a click outside takes the owned anchor down", died);

    // Ending a menu on a row: the old path, still working, and only one destroy.
    let died = menu_that(true, |surface| surface.close());
    report("close() takes the owned anchor down", died);

    // A menu hung off an icon's own window must leave that window standing.
    let died = menu_that(false, |surface| surface.close());
    report("an unowned anchor survives its menu", !died);

    // A row click closes the menu and takes the anchor with it.
    let died = menu_that_clicks_a_row();
    report("a row click takes the owned anchor down", died);

    if failed.get() {
        eprintln!("the anchor outlived a menu, or died with one it did not own");
        std::process::exit(1);
    }
    println!("every way a menu ends takes its anchor with it, and only its anchor");
}