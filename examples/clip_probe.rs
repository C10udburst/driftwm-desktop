//! Put a clipboard offer up and read it back, printing everything the desktop would see.
//!
//! ```sh
//! source debug/run/env
//! cargo run --example clip_probe -- debug/desktop/notes.txt
//! ```
//!
//! A paste that does nothing has four possible causes and the desktop cannot tell them apart
//! from the inside: the offer never went up, the compositor hid it (Wayland shows a clipboard's
//! contents to the focused client only), it was shown but under formats we do not read, or it
//! came back and the classification dropped it. This prints each stage as a separate line, so
//! the answer is the last line that made sense:
//!
//! * `offered` — the value we handed GTK, both formats;
//! * `visible to us` — what `ClipState` reports, i.e. the mime types the compositor named;
//! * `read back` — what actually came out of `read_async`, classified the way the desktop would
//!   classify it.
//!
//! An offer set by this process and read back by this process is the easiest case and the one a
//! person hits first — `Ctrl+C` on an icon, then Paste — so that is what the probe does.

use std::path::PathBuf;

use driftwm_desktop::fs::clip;
use gtk4::prelude::*;

fn main() {
    gtk4::init().expect("no display for the clipboard probe");
    let loop_ = gtk4::glib::MainLoop::new(None, false);
    let target = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("debug/desktop/notes.txt"));
    println!("asking about {}", target.display());
    if !target.exists() {
        println!("  that path does not exist — pointing at something that does changes nothing");
    }

    let display = gtk4::gdk::Display::default().expect("gtk has no display");
    let clipboard = gtk4::gdk::Display::clipboard(&display);

    let paths = vec![target.clone()];
    match clip::offer(&clipboard, &paths, false) {
        Ok(()) => println!(
            "offered            {}  (uri {} ; gnome-copied-files copy,{})",
            paths.len(),
            clip::file_uri(&target),
            clip::file_uri(&target)
        ),
        Err(e) => {
            println!("OFFER FAILED       {e}");
            std::process::exit(1);
        }
    }

    let state = clip::ClipState::of(&clipboard);
    println!(
        "visible to us      files={} text={} image={} uri={}",
        state.files, state.text, state.image, state.uri
    );
    println!("pasteable          {}", state.pasteable());
    if !state.pasteable() {
        println!(
            "\nThe compositor named none of the formats we read. On Wayland that is what\n\
             an unfocused client gets — this process is not holding the keyboard. Focus the\n\
             desktop (or run this from a window the compositor has focused) and the offer\n\
             becomes visible; it was never absent."
        );
        return;
    }

    let loop2 = loop_.clone();
    clip::read(&clipboard, move |content| {
        match content {
            clip::ClipContent::Nothing => println!(
                "read back          NOTHING — the formats were named but no bytes came.\n\
                 That is the compositor refusing the read, not the desktop dropping it."
            ),
            clip::ClipContent::Files { paths, cut } => {
                println!("read back          {} file(s), cut={cut}", paths.len());
                for p in &paths {
                    println!("                     {}", p.display());
                }
                if paths
                    .iter()
                    .any(|p| p == &PathBuf::from(std::env::args().nth(1).unwrap_or_default()))
                {
                    println!("                     ^ the same file that went in — round trip OK");
                } else {
                    println!("                     ! not the file that went in");
                }
            }
            clip::ClipContent::Image { bytes, mime } => {
                println!("read back          image {mime}, {} bytes", bytes.len());
            }
            clip::ClipContent::Text(t) => println!("read back          text {t:?}"),
            clip::ClipContent::Url(u) => println!("read back          url {u}"),
        }
        loop2.quit();
    });

    // A read that never calls back is itself the finding, and a probe that hangs is a probe
    // nobody runs twice.
    {
        let loop_ = loop_.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_secs(5), move || {
            println!("read back          TIMED OUT — no callback in five seconds");
            loop_.quit();
            gtk4::glib::ControlFlow::Break
        });
    }
    loop_.run();
}
