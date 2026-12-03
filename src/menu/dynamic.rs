//! The dynamic submenus (`menu = "apps" | "open_with" | "open_in" | "icon_size" |
//! "bookmarks" | "desktop_subdirs"`), regenerated on every open (§9.5).
//!
//! They produce ordinary `MenuEntry` rows, so a dynamic submenu and a `[menus.…]` table
//! are indistinguishable to the renderer.

use gtk4::gio::prelude::*;

use crate::menu::builtin::Dynamic;
use crate::menu::{ActionKind, BuildContext, MenuEntry, MenuKind};
use crate::model::item::ItemKind;
use crate::model::size::IconSize;

/// Build one dynamic submenu. Never fails: a submenu with no sources is an empty one,
/// and an empty submenu simply does not open.
pub fn submenu(which: Dynamic, ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    match which {
        Dynamic::Apps => apps(ctx),
        Dynamic::OpenWith => open_with(ctx),
        Dynamic::OpenIn => open_in(ctx),
        Dynamic::IconSize => icon_size(ctx),
        Dynamic::Bookmarks => bookmarks(ctx),
        Dynamic::DesktopSubdirs => desktop_subdirs(ctx),
    }
}

/// One application row before it becomes a menu entry — a plain struct so the ranking
/// rules are unit-testable without an installed application database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

/// Alphabetical, case-insensitively, deduplicated by app id, truncated to `limit`.
///
/// There used to be a `recent = true` mode that put the most-launched application first,
/// which meant counting launches in the state file and rewriting that file on every
/// double-click. The ordering was not worth a write per activation, and an alphabetical
/// menu is findable by the one thing you already know about an application: its name.
pub fn rank_rows(rows: Vec<AppRow>, limit: usize) -> Vec<AppRow> {
    let mut rows = rows;
    rows.sort_by_key(|r| r.name.to_lowercase());
    rows.dedup_by(|a, b| a.id == b.id);
    rows.truncate(limit);
    rows
}

fn apps(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let settings = &ctx.spec.menu.apps;
    let mut rows: Vec<AppRow> = Vec::new();
    for app in gtk4::gio::AppInfo::all() {
        if !app.should_show() {
            continue;
        }
        if !settings.categories.is_empty() {
            let cats = categories_of(&app);
            if !cats
                .iter()
                .any(|c| settings.categories.iter().any(|w| w == c))
            {
                continue;
            }
        }
        let id = app.id().map(|i| i.to_string()).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let name = app.display_name().to_string();
        rows.push(AppRow {
            id: id.clone(),
            name,
            icon: themed_icon_name(&app),
        });
    }
    rank_rows(rows, settings.limit)
        .into_iter()
        .map(|r| MenuEntry {
            path: format!("dynamic.apps.{}", r.id),
            label: r.name,
            icon: if settings.show_icon { r.icon } else { None },
            kind: MenuKind::Leaf(ActionKind::LaunchApp { id: r.id }),
            enabled: true,
            checked: None,
        })
        .collect()
}

fn open_with(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let Some(item) = ctx.item else {
        return Vec::new();
    };
    let mime: &str = if item.kind == ItemKind::Directory {
        "inode/directory"
    } else {
        item.mime.as_str()
    };
    let mut rows: Vec<AppRow> = Vec::new();
    let mut push = |app: &gtk4::gio::AppInfo| {
        let id = app.id().map(|i| i.to_string()).unwrap_or_default();
        if id.is_empty() || rows.iter().any(|r| r.id == id) {
            return;
        }
        rows.push(AppRow {
            id,
            name: app.display_name().to_string(),
            icon: themed_icon_name(app),
        });
    };
    if let Some(default) = gtk4::gio::AppInfo::default_for_type(mime, false) {
        push(&default);
    }
    for app in gtk4::gio::AppInfo::all_for_type(mime) {
        push(&app);
    }
    let limit = ctx.spec.menu.apps.limit.max(1);
    rank_rows(rows, limit)
        .into_iter()
        .map(|r| MenuEntry {
            path: format!("dynamic.open_with.{}", r.id),
            label: r.name,
            icon: r.icon,
            kind: MenuKind::Leaf(ActionKind::OpenWith { id: r.id }),
            enabled: true,
            checked: None,
        })
        .collect()
}

/// The size radio rows, checked against the scope's current preset (§6).
fn icon_size(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    use crate::menu::builtin::Builtin;
    let rows = [
        (IconSize::Sm, Builtin::IconSizeSm),
        (IconSize::Md, Builtin::IconSizeMd),
        (IconSize::Lg, Builtin::IconSizeLg),
        (IconSize::Xl, Builtin::IconSizeXl),
    ];
    rows.into_iter()
        .map(|(size, b)| MenuEntry {
            path: format!("dynamic.icon_size.{}", size.id()),
            label: ctx.i18n.tr(b.label_key(), &[]),
            icon: ctx.spec.menu.show_icons.then(|| b.icon().to_string()),
            kind: MenuKind::Leaf(ActionKind::Builtin(b)),
            enabled: true,
            checked: Some(size == ctx.current_size),
        })
        .collect()
}

fn bookmarks(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let Some(client) = ctx.client else {
        return Vec::new();
    };
    match client.bookmarks() {
        Ok(map) => map
            .into_keys()
            .map(|name| MenuEntry {
                path: format!("dynamic.bookmarks.{name}"),
                label: name.clone(),
                icon: ctx
                    .spec
                    .menu
                    .show_icons
                    .then(|| "user-bookmarks".to_string()),
                kind: MenuKind::Leaf(ActionKind::GoToBookmark { name }),
                enabled: true,
                checked: None,
            })
            .collect(),
        Err(e) => {
            tracing::warn!("bookmarks submenu: {e}");
            Vec::new()
        }
    }
}

/// The desktop's subfolders, so a folder's contents can be launched from an icon menu.
fn desktop_subdirs(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let mut names: Vec<std::path::PathBuf> = std::fs::read_dir(ctx.desktop_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .filter(|p| {
                    ctx.spec.desktop.show_hidden
                        || !p
                            .file_name()
                            .map(|n| n.to_string_lossy().starts_with('.'))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
        .into_iter()
        .map(|p| MenuEntry {
            path: format!("dynamic.desktop_subdirs.{}", p.display()),
            label: p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            icon: ctx.spec.menu.show_icons.then(|| "folder".to_string()),
            kind: MenuKind::Leaf(ActionKind::OpenPath { path: p }),
            enabled: true,
            checked: None,
        })
        .collect()
}

/// Where "open in" points: the desktop, the item's own directory, and the home dir.
fn open_in(ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let mut dirs: Vec<std::path::PathBuf> = vec![ctx.desktop_dir.to_path_buf()];
    if let Some(item) = ctx.item {
        if let Some(parent) = item.path.parent() {
            if !dirs.iter().any(|d| d == parent) {
                dirs.push(parent.to_path_buf());
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        if !dirs.iter().any(|d| d == &home) {
            dirs.push(home);
        }
    }
    dirs.into_iter()
        .map(|p| MenuEntry {
            path: format!("dynamic.open_in.{}", p.display()),
            label: p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
            icon: ctx.spec.menu.show_icons.then(|| "folder".to_string()),
            kind: MenuKind::Leaf(ActionKind::OpenPath { path: p }),
            enabled: true,
            checked: None,
        })
        .collect()
}

/// An app's themed icon name, or `None` when it exposes a full path or nothing at all.
fn themed_icon_name(app: &gtk4::gio::AppInfo) -> Option<String> {
    let icon = app.icon()?;
    // Only a themed icon can be named; a `FileIcon` would need a path-to-icon loader in
    // the menu surface, which the popover does not offer.
    icon.downcast_ref::<gtk4::gio::ThemedIcon>()
        .and_then(|t| t.names().first().map(|n| n.to_string()))
}

/// An application's freedesktop categories.
///
/// `gtk4::gio::AppInfo` does not expose `Categories=` (that lives on `GDesktopAppInfo`, which
/// gio-rs does not bind), so it is read straight out of the entry GLib found — with
/// GLib's own key-file parser, from the app id's path or from `applications/<basename>`
/// in the XDG data dirs. No categories means "matches every category filter", so an
/// unreadable entry is never silently hidden.
pub fn categories_of(app: &gtk4::gio::AppInfo) -> Vec<String> {
    let Some(id) = app.id() else {
        return Vec::new();
    };
    let kf = gtk4::glib::KeyFile::new();
    let path = std::path::Path::new(id.as_str());
    let loaded = if path.is_absolute() {
        kf.load_from_file(path, gtk4::glib::KeyFileFlags::NONE)
    } else {
        let rel = format!(
            "applications/{}",
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        kf.load_from_data_dirs(rel, gtk4::glib::KeyFileFlags::NONE)
            .map(|_| ())
    };
    if loaded.is_err() {
        return Vec::new();
    }
    kf.string("Desktop Entry", "Categories")
        .map(|c| {
            c.split(';')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default::MENU_DEFAULT;
    use crate::config::menu_spec::ConfigFile;
    use crate::menu::Visibility;
    use crate::ui::i18n::I18n;
    use std::path::{Path, PathBuf};

    fn row(id: &str, name: &str) -> AppRow {
        AppRow {
            id: id.into(),
            name: name.into(),
            icon: None,
        }
    }

    #[test]
    fn ranking_is_case_insensitive_name_and_truncated() {
        let rows = vec![
            row("z.desktop", "Zedit"),
            row("f.desktop", "firefox"),
            row("a.desktop", "Alacritty"),
            row("dups.desktop", "Firefox"),
        ];
        let ranked: Vec<String> = rank_rows(rows.clone(), 3)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ranked, vec!["a.desktop", "f.desktop", "dups.desktop"]);
        assert_eq!(rank_rows(rows, 2).len(), 2, "the limit is honoured");
    }

    #[test]
    fn ranking_ties_break_on_name_so_the_menu_does_not_reshuffle() {
        let rows = vec![row("b", "Bravo"), row("a", "Alpha")];
        for _ in 0..5 {
            let ranked = rank_rows(rows.clone(), 10);
            assert_eq!(ranked[0].name, "Alpha");
        }
    }

    struct Harness {
        cfg: ConfigFile,
        i18n: I18n,
        dir: PathBuf,
    }

    /// Every test gets its own desktop directory. They run in parallel and share one
    /// process, so a per-process scratch dir has them deleting each other's folders
    /// mid-assertion.
    fn harness() -> Harness {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Harness {
            cfg: ConfigFile::from_toml_str(MENU_DEFAULT, Path::new("<test>")).unwrap(),
            i18n: {
                // Assertions below are in English; the machine's locale is not theirs.
                let mut i = I18n::load(None);
                i.set_lang("en");
                i
            },
            dir: std::env::temp_dir().join(format!(
                "dw-dyn-{}-{n}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )),
        }
    }

    impl Harness {
        fn ctx(&self) -> BuildContext<'_> {
            BuildContext {
                spec: &self.cfg,
                i18n: &self.i18n,
                visibility: Visibility::default(),
                item: None,
                current_size: IconSize::Md,
                client: None,
                desktop_dir: &self.dir,
            }
        }
    }

    #[test]
    fn the_size_submenu_checks_the_current_preset() {
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        let mut c = h.ctx();
        c.current_size = IconSize::Xl;
        let entries = submenu(Dynamic::IconSize, &c);
        let checked: Vec<(&str, Option<bool>)> = entries
            .iter()
            .map(|e| (e.label.as_str(), e.checked))
            .collect();
        assert_eq!(
            checked,
            vec![
                ("Small", Some(false)),
                ("Medium", Some(false)),
                ("Large", Some(false)),
                ("Extra Large", Some(true))
            ]
        );
    }

    #[test]
    fn desktop_subdirs_lists_folders_only_and_respects_show_hidden() {
        let h = harness();
        std::fs::create_dir_all(h.dir.join("projects")).unwrap();
        std::fs::create_dir_all(h.dir.join(".secret")).unwrap();
        std::fs::write(h.dir.join("notes.txt"), "x").unwrap();
        let entries = submenu(Dynamic::DesktopSubdirs, &h.ctx());
        let names: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(names, vec!["projects"]);

        let mut cfg = h.cfg.clone();
        cfg.desktop.show_hidden = true;
        let c = BuildContext {
            spec: &cfg,
            ..h.ctx()
        };
        let entries = submenu(Dynamic::DesktopSubdirs, &c);
        let names: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(names, vec![".secret", "projects"]);
        std::fs::remove_dir_all(&h.dir).ok();
    }

    #[test]
    fn open_in_always_offers_the_desktop() {
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        let entries = submenu(Dynamic::OpenIn, &h.ctx());
        assert!(entries.iter().any(|e| matches!(
            &e.kind,
            MenuKind::Leaf(ActionKind::OpenPath { path }) if path == &h.dir
        )));
        std::fs::remove_dir_all(&h.dir).ok();
    }

    #[test]
    fn submenus_without_a_source_come_back_empty_instead_of_failing() {
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        // No compositor, no target item.
        let c = h.ctx();
        assert!(submenu(Dynamic::Bookmarks, &c).is_empty());
        assert!(submenu(Dynamic::OpenWith, &c).is_empty());
        // apps depends on the host's application database; whatever it holds, ids are
        // unique and the limit is honoured.
        let apps = submenu(Dynamic::Apps, &c);
        assert!(apps.len() <= h.cfg.menu.apps.limit);
        let mut ids: Vec<&str> = apps
            .iter()
            .map(|e| match &e.kind {
                MenuKind::Leaf(ActionKind::LaunchApp { id }) => id.as_str(),
                other => panic!("apps submenu held {other:?}"),
            })
            .collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        std::fs::remove_dir_all(&h.dir).ok();
    }
}
