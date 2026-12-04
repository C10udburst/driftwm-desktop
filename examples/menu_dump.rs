//! Print the menus the way the surface will show them, and complain about repetitions.
//!
//! ```sh
//! cargo run --example menu_dump                     # the shipped menus
//! cargo run --example menu_dump -- ~/.config/driftwm-desktop/config.toml
//! ```
//!
//! Two questions this answers that a screenshot answers badly. *Is anything actually nested?*
//! A menu that flattened its submenus looks fine until it is a screen tall, and the config file
//! says nothing about what the builder did with it — `when` drops rows, dynamic sources come
//! back empty, a submenu with one child left standing after filtering is a submenu that
//! vanished. *Does anything appear twice?* `[[menus.x]]` can name a row that a built-in already
//! provides, and nothing stops a config from asking for `open_terminal_here` under two headings.
//!
//! The tree is printed per visibility, because the same menu answers differently on a folder,
//! a file and empty canvas — and a row that is redundant on a file is fine on a folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use driftwm_desktop::config::menu_spec::ConfigFile;
use driftwm_desktop::config::menu_spec::Root;
use driftwm_desktop::menu::{self, BuildContext, MenuEntry, MenuKind, Visibility};
use driftwm_desktop::model::item::DesktopItem;
use driftwm_desktop::ui::i18n::I18n;

fn main() {
    let path = std::env::args().nth(1).map(PathBuf::from);
    let (text, from) = match &path {
        Some(p) => (
            std::fs::read_to_string(p)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display())),
            p.display().to_string(),
        ),
        None => (
            driftwm_desktop::config::default::MENU_DEFAULT.to_string(),
            "the shipped menus".into(),
        ),
    };
    let cfg = match ConfigFile::from_toml_str(&text, Path::new(&from)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("the config does not parse: {e}");
            std::process::exit(1);
        }
    };

    let mut i18n = I18n::load(None);
    i18n.set_lang("en");

    println!("=== {from} ===");
    let mut problems = 0;

    // (what the menu thinks it is looking at, root, item)
    let canvas = (
        "empty canvas".to_string(),
        Root::Desktop,
        Visibility {
            has_item: false,
            is_dir: false,
            ..Default::default()
        },
        None,
    );
    // A folder and a file, built the same way the desktop builds them: from the real thing on
    // disk when one exists, so MIME and launcher facts are the ones a live menu would have —
    // and with `Visibility` read off the item rather than typed in by hand, which is how this
    // example first reported "no Open row on a file": the flags said neither dir nor file.
    let probe_dir = dir_nearby();
    let probe_file = file_nearby();

    let (label, root, vis, item) = canvas;
    problems += one(&cfg, &i18n, &label, root, vis, item.as_ref());
    for (what, item) in [("on a folder", &probe_dir), ("on a file", &probe_file)] {
        let Some(item) = item else { continue };
        let is_dir = item.kind == driftwm_desktop::model::item::ItemKind::Directory;
        problems += one(
            &cfg,
            &i18n,
            what,
            Root::Icon,
            Visibility {
                has_item: true,
                is_dir,
                is_file: !is_dir,
                clip: false,
                selected: false,
            },
            Some(item),
        );
    }

    println!();
    if problems == 0 {
        println!("nothing repeated, nothing empty, submenus nested");
        return;
    }
    eprintln!("{problems} thing(s) worth a look above");
    std::process::exit(1);
}

/// Build one menu, print it, and report what is wrong with it.
fn one(
    cfg: &ConfigFile,
    i18n: &I18n,
    title: &str,
    root: Root,
    vis: Visibility,
    item: Option<&DesktopItem>,
) -> usize {
    let ctx = BuildContext {
        spec: cfg,
        i18n,
        visibility: vis,
        item,
        // What a desktop with this config and no per-item overrides would mark. The dump is the
        // audit, so it marks the same rows the running desktop would.
        current_size: Some(cfg.desktop.icon_size),
        default_size: cfg.desktop.icon_size,
        show_hidden: cfg.desktop.show_hidden,
        client: None,
        desktop_dir: Path::new("/tmp"),
    };
    let (entries, bad) = menu::build(root, &ctx);
    println!("\n--- {title} ({}) ---", root.key());
    for p in &bad {
        println!("  REJECTED BY VALIDATOR: {p}");
    }
    let mut problems = bad.len();
    // "nothing at all would be drawn" is the one menu that really is broken: a `when`
    // expression nobody satisfies, or a config whose every row was rejected.
    if !walk(&entries, 0) {
        println!("  NOTHING WOULD BE DRAWN — this menu is dead");
        problems += 1;
    }
    // Two rows with the same words at the same level are one row too many; the same words at
    // different levels are a menu that means the same thing twice, which is the report this
    // example was written for ("open terminal here" on a file, twice).
    let flat = collect(&entries, &mut Vec::new());
    let mut by_label: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, label) in &flat {
        if !label.is_empty() {
            by_label
                .entry(label.to_lowercase())
                .or_default()
                .push(path.clone());
        }
    }
    for (label, where_) in &by_label {
        if where_.len() > 1 {
            println!("  REPEATED {label:?} at: {}", where_.join(", "));
            problems += 1;
        }
    }
    let depth = depth(&entries);
    println!("  depth {depth}, {} rows", flat.len());
    problems
}

/// Print one level, and say whether anything at or below it would actually be drawn.
fn walk(entries: &[MenuEntry], indent: usize) -> bool {
    let mut drew_anything = false;
    for e in entries {
        let pad = "  ".repeat(indent + 1);
        if e.is_separator() {
            println!("{pad}─────────");
            continue;
        }
        match &e.kind {
            MenuKind::Submenu(children) => {
                let mark = if e.checked.unwrap_or(false) {
                    " ✓"
                } else {
                    " ›"
                };
                println!("{pad}{}{mark}", e.label);
                drew_anything = true;
                if children.is_empty() || !walk(children, indent + 1) {
                    // Not a fault: the surface drops a submenu with nothing drawable in it,
                    // which is the reason `bookmarks` on a host with no compositor is simply
                    // absent rather than a row that opens an empty page.
                    println!("{pad}  (empty here; the surface drops this row)");
                }
            }
            _ => {
                // No `[insensitive]` marker: a row that cannot apply is not drawn at all.
                let mut tail = String::new();
                if e.checked.unwrap_or(false) {
                    tail.push_str("   [checked]");
                }
                println!("{pad}{}{tail}", e.label);
                drew_anything = true;
            }
        }
    }
    drew_anything
}

/// `(path, label)` for every row, submenus included.
fn collect<'a>(entries: &'a [MenuEntry], path: &mut Vec<String>) -> Vec<(String, &'a str)> {
    let mut out = Vec::new();
    for e in entries {
        if e.is_separator() {
            continue;
        }
        let here = {
            path.push(e.label.clone());
            path.join(" > ")
        };
        match &e.kind {
            MenuKind::Submenu(children) => {
                out.push((here.clone(), e.label.as_str()));
                out.extend(collect(children, path));
            }
            _ => out.push((here, e.label.as_str())),
        }
        path.pop();
    }
    out
}

fn depth(entries: &[MenuEntry]) -> usize {
    1 + entries
        .iter()
        .map(|e| match &e.kind {
            MenuKind::Submenu(children) => depth(children),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// A real folder and a real file to build menus against, in the repo's own scratch fixture if
/// it is there and `/tmp` otherwise. A menu built over `None` has no MIME and no launcher, and
/// a `when = "dir"` row cannot be judged on an item that is nothing.
fn dir_nearby() -> Option<DesktopItem> {
    let cand = [
        PathBuf::from("debug/desktop/projects"),
        PathBuf::from("/tmp"),
    ];
    cand.into_iter()
        .find(|p| p.is_dir())
        .map(|p| DesktopItem::scan(&p, "en"))
}

fn file_nearby() -> Option<DesktopItem> {
    let cand = [
        PathBuf::from("debug/desktop/notes.txt"),
        PathBuf::from("/etc/hostname"),
    ];
    cand.into_iter()
        .find(|p| p.is_file())
        .map(|p| DesktopItem::scan(&p, "en"))
}
