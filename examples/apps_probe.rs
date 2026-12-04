//! What the application database actually contains, in this exact environment.
//!
//! Run it inside the debug session:
//!
//! ```sh
//! source debug/run/env
//! cargo run --example apps_probe -- debug/run/desktop/notes.txt
//! ```
//!
//! `Open With` answers "no application can open this" in some sandboxes, and two very different
//! causes look identical from the outside: either `gio` sees no `.desktop` files at all — an
//! `XDG_DATA_HOME`/`XDG_DATA_DIRS` fact about the harness — or it sees them and none claims the
//! file's MIME type, which is a fact about those files. This prints the numbers that tell them
//! apart. The third possibility is the nastiest: with no shared MIME database, `content_type_guess`
//! answers `application/octet-stream` for everything, so a perfectly good `.desktop` file declaring
//! `MimeType=text/plain;` can never be found. The mime-database lines above are what to look at
//! first when the count of known applications is right and `all_for_type` is still zero.
use gtk4::gio::prelude::*;

fn main() {
    gtk4::init().ok();
    println!(
        "XDG_DATA_HOME = {}",
        std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| "(unset)".into())
    );
    println!(
        "XDG_DATA_DIRS = {}",
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "(unset)".into())
    );
    for d in std::env::var("XDG_DATA_DIRS")
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
    {
        let p = std::path::Path::new(d).join("mime/packages/freedesktop.org.xml");
        println!(
            "  mime db {:<70} {}",
            p.display(),
            if p.exists() { "found" } else { "MISSING" }
        );
    }
    let home = std::env::var("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join("applications");
    println!(
        "  {} ({})",
        home.display(),
        std::fs::read_dir(&home).map(|r| r.count()).unwrap_or(0)
    );

    let all = gtk4::gio::AppInfo::all();
    println!("\n{} applications known to gio", all.len());
    for a in all.iter().take(15) {
        // `MimeType=` is not bound on `AppInfo`; the id is enough to see which entry this is,
        // and the file itself is one `cat` away.
        println!(
            "  {:<34} {}",
            a.display_name(),
            a.id().map(|i| i.to_string()).unwrap_or_default()
        );
    }

    let target = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "debug/run/desktop/notes.txt".into());
    let path = std::path::Path::new(&target);
    let is_dir = path.is_dir();
    // The very function the desktop uses, so the type printed here is the type the item carries.
    let mime = driftwm_desktop::model::mime::mime_of(path, is_dir);
    println!("\n{target}: mime_of -> {mime:?} (is_dir {is_dir})");
    let matches = gtk4::gio::AppInfo::all_for_type(&mime);
    println!("all_for_type({mime:?}) -> {} applications", matches.len());
    for a in matches.iter().take(8) {
        println!("  {}", a.display_name());
    }
    println!(
        "default_for_type -> {:?}",
        gtk4::gio::AppInfo::default_for_type(&mime, false).map(|a| a.display_name().to_string())
    );
}
