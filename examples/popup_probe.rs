// Does driftwm accept an `xdg_popup` surface at all, and does it draw it?
//
// The desktop's menus are toplevel windows today because a client cannot place a surface at a
// canvas point and because an earlier attempt at a popover — anchored to an invisible 1x1
// helper window — was answered by smithay with `surface missing from known popups` and drew
// nothing. Neither of those facts is about *icon* menus, which have a real mapped surface
// under them. This probe answers the question with a screenshot instead of an argument:
//
//   WAYLAND_DISPLAY=wayland-1 cargo run --example popup_probe
//
// It maps one undecorated window (the shape an icon window has), pops a `GtkPopover` from it,
// and reports what GTK and the compositor make of it.
use gtk4::prelude::*;

fn main() {
    tracing_subscriber::fmt().with_env_filter("debug").init();
    gtk4::init().expect("gtk init");

    // The hard case, and the one the desktop menu needs: there is no icon window under the
    // cursor when a person right-clicks empty canvas, so the anchor is a 1x1 window that has
    // to be moved to the canvas point by the compositor first. Invisible parent, real popup.
    let anchor = gtk4::Window::builder()
        .title("driftwm-desktop-menu-anchor")
        .decorated(false)
        .default_width(1)
        .default_height(1)
        .build();
    anchor.present();

    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(false)
        .build();
    let contents = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    for row in ["New folder", "Open in files ›", "Icon size ›"] {
        contents.append(
            &gtk4::Button::builder()
                .label(row)
                .has_frame(false)
                .halign(gtk4::Align::Fill)
                .build(),
        );
    }
    popover.set_child(Some(&contents));
    popover.set_parent(&anchor);
    popover.popup();

    let loop_ = gtk4::glib::MainLoop::new(None, false);
    let report = loop_.clone();
    // Long enough for the harness to move the anchor from outside and take a screenshot:
    // the question is whether the popup follows its parent across a compositor move.
    gtk4::glib::timeout_add_local(std::time::Duration::from_millis(60_000), move || {
        tracing::info!(
            visible = popover.is_visible(),
            mapped = popover.is_mapped(),
            realized = popover.is_realized(),
            child_width = popover.child().map(|w| w.width()).unwrap_or(-1),
            child_height = popover.child().map(|w| w.height()).unwrap_or(-1),
            "popover state"
        );
        report.quit();
        gtk4::glib::ControlFlow::Break
    });
    loop_.run();
}
