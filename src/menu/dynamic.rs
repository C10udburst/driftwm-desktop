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
    /// `Categories=` from the entry, used only to decide which submenu it belongs to.
    pub categories: Vec<String>,
}

/// The freedesktop main categories, in the order the specification lists them. A submenu
/// per category is what turns a two-hundred-row list into one you can walk:
/// `Desktop Menu > Apps > Office`.
pub const MAIN_CATEGORIES: &[&str] = &[
    "AudioVideo",
    "Audio",
    "Video",
    "Development",
    "Education",
    "Game",
    "Graphics",
    "Network",
    "Office",
    "Settings",
    "System",
    "Utility",
];

/// The submenu an application belongs to.
///
/// One category per application — the first main one it claims, taken in the
/// specification's order rather than the entry's, so an update to one `.desktop` file does
/// not move an application between menus — because an application that appears in three
/// submenus reads as three applications. Everything that claims no main category lands in
/// `Other`, which is where an application with `Categories=` missing belongs rather than
/// nowhere.
pub fn primary_category(categories: &[String]) -> String {
    MAIN_CATEGORIES
        .iter()
        .find(|want| categories.iter().any(|c| c == *want))
        .map(|c| (*c).to_string())
        .unwrap_or_else(|| "Other".to_string())
}

/// Applications grouped by `primary_category`, in specification order with `Other` last,
/// empty groups dropped and the incoming order kept inside each group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryGroup {
    pub category: String,
    pub rows: Vec<AppRow>,
}

pub fn group_by_category(rows: &[AppRow]) -> Vec<CategoryGroup> {
    let mut order: Vec<String> = MAIN_CATEGORIES.iter().map(|c| c.to_string()).collect();
    order.push("Other".to_string());
    order
        .iter()
        .map(|category| CategoryGroup {
            category: category.clone(),
            rows: rows
                .iter()
                .filter(|r| primary_category(&r.categories) == *category)
                .cloned()
                .collect(),
        })
        .filter(|g| !g.rows.is_empty())
        .collect()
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
            icon: app_icon(&app),
            categories: categories_of(&app),
        });
    }
    // `limit` caps a submenu, not the whole applications list: twenty rows under Office and
    // twenty under Development is browsable, while the twenty applications that happen to
    // sort first alphabetically are not a menu, they are a lottery.
    let ranked = rank_rows(rows, usize::MAX);
    let leaf = |r: AppRow| MenuEntry {
        path: format!("dynamic.apps.{}", r.id),
        label: r.name,
        icon: if settings.show_icon {
            r.icon.clone()
        } else {
            None
        },
        kind: MenuKind::Leaf(ActionKind::LaunchApp { id: r.id }),
        checked: None,
    };

    // One category is not a hierarchy: a filtered list that is all Office belongs directly
    // under Apps, not under Apps twice.
    let mut groups = group_by_category(&ranked);
    for group in groups.iter_mut() {
        group.rows.truncate(settings.limit.max(1));
    }
    if groups.len() < 2 {
        let mut flat = ranked;
        flat.truncate(settings.limit.max(1));
        return flat.into_iter().map(leaf).collect();
    }
    groups
        .into_iter()
        .map(|g| MenuEntry {
            path: format!("dynamic.apps.category.{}", g.category),
            label: category_label(ctx.i18n, &g.category),
            icon: settings.show_icon.then(|| category_icon(&g.category)).flatten(),
            kind: MenuKind::Submenu(g.rows.into_iter().map(leaf).collect()),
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
    let leaf = |r: AppRow, source: &str| MenuEntry {
        path: format!("dynamic.{source}.{}", r.id),
        label: r.name,
        icon: r.icon,
        kind: MenuKind::Leaf(ActionKind::OpenWith { id: r.id }),
        checked: None,
    };

    // Everything that can be launched, not only what advertises this MIME type.
    //
    // `MimeType=` is a claim, and plenty of perfectly good applications never made it: a
    // text editor that does not list `application/pdf` still opens a PDF the moment you hand
    // it one. Leaving those out of the list is information nobody can act on, so the
    // candidates that do claim the type lead — the default first — and every other
    // application follows, under its category so that a list of three hundred is still
    // something you can walk to.
    let mut rows: Vec<AppRow> = Vec::new();
    let mut push = |app: &gtk4::gio::AppInfo| {
        let id = app.id().map(|i| i.to_string()).unwrap_or_default();
        if id.is_empty() || rows.iter().any(|r| r.id == id) {
            return;
        }
        rows.push(AppRow {
            id,
            name: app.display_name().to_string(),
            icon: app_icon(app),
            categories: categories_of(app),
        });
    };
    if let Some(default) = gtk4::gio::AppInfo::default_for_type(mime, false) {
        push(&default);
    }
    for app in gtk4::gio::AppInfo::all_for_type(mime) {
        push(&app);
    }
    let claimed: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let limit = ctx.spec.menu.apps.limit.max(1);
    let mut entries: Vec<MenuEntry> = rank_rows(rows, limit)
        .into_iter()
        .map(|r| leaf(r, "open_with"))
        .collect();

    let mut rest: Vec<AppRow> = Vec::new();
    for app in gtk4::gio::AppInfo::all() {
        if !app.should_show() {
            continue;
        }
        if app
            .id()
            .map(|i| claimed.contains(&i.to_string()))
            .unwrap_or(false)
        {
            continue;
        }
        let id = app.id().map(|i| i.to_string()).unwrap_or_default();
        if id.is_empty() || rest.iter().any(|r| r.id == id) {
            continue;
        }
        rest.push(AppRow {
            id,
            name: app.display_name().to_string(),
            icon: app_icon(&app),
            categories: categories_of(&app),
        });
    }
    let mut groups = group_by_category(&rank_rows(rest, usize::MAX));
    for group in groups.iter_mut() {
        group.rows.truncate(limit);
    }
    if groups.len() < 2 {
        entries.extend(
            groups
                .into_iter()
                .flat_map(|g| g.rows.into_iter().map(|r| leaf(r, "open_with"))),
        );
        return entries;
    }

    entries.extend(groups.into_iter().map(|g| MenuEntry {
        path: format!("dynamic.open_with.category.{}", g.category),
        label: category_label(ctx.i18n, &g.category),
        icon: category_icon(&g.category),
        kind: MenuKind::Submenu(g.rows.into_iter().map(|r| leaf(r, "open_with")).collect()),
        checked: None,
    }));
    entries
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
            checked: Some(ctx.current_size == Some(size)),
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
            checked: None,
        })
        .collect()
}

/// An app's icon: a themed name, or — for `Icon=/abs/path.png`, which GLib hands back
/// as a `FileIcon` — the path itself. The menu surface paints a path with
/// `Image::set_from_file`, exactly as the icon windows do, so a webapp generated with
/// a packaged icon file shows its icon in the Apps menu instead of a blank slot.
fn app_icon(app: &gtk4::gio::AppInfo) -> Option<String> {
    let icon = app.icon()?;
    if let Some(t) = icon.downcast_ref::<gtk4::gio::ThemedIcon>() {
        return t.names().first().map(|n| n.to_string());
    }
    icon.downcast_ref::<gtk4::gio::FileIcon>()
        .and_then(|f| f.file().path())
        .map(|p| p.to_string_lossy().into_owned())
}

/// The i18n key a category's menu label is translated through: `AudioVideo` →
/// `category_audio_video`, `Game` → `category_game`. A category nobody translated
/// keeps its raw name — see [`category_label`].
fn category_label_key(category: &str) -> String {
    let mut out = String::from("category_");
    for (i, c) in category.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// A category's menu label, translated when the catalogue answers and the raw
/// freedesktop name otherwise, so a missing translation is the current behaviour
/// rather than a key printed on screen.
fn category_label(i18n: &crate::ui::i18n::I18n, category: &str) -> String {
    let key = category_label_key(category);
    if i18n.has(&key) {
        i18n.tr(&key, &[])
    } else {
        category.to_string()
    }
}

/// Icon candidates for a category, best first: the names the Breeze theme — and most
/// others — carry, then the symbolic variants Adwaita ships, then a generic that
/// every theme has. Resolution against the live theme happens here, the same walk
/// the desktop icons do (D8).
fn category_icon_candidates(category: &str) -> &'static [&'static str] {
    match category {
        "AudioVideo" | "Audio" => {
            &["applications-multimedia", "applications-multimedia-symbolic", "audio-x-generic"]
        }
        "Video" => {
            &["applications-multimedia", "applications-multimedia-symbolic", "video-x-generic"]
        }
        "Development" => {
            &["applications-development", "applications-engineering-symbolic", "text-x-generic"]
        }
        "Education" => {
            &["applications-education", "applications-science", "applications-science-symbolic"]
        }
        "Game" => &["applications-games", "applications-games-symbolic"],
        "Graphics" => &["applications-graphics", "applications-graphics-symbolic"],
        "Network" => &["applications-internet", "applications-network", "network-workgroup"],
        "Office" => &["applications-office", "libreoffice-startcenter"],
        "Settings" => &["preferences-system", "preferences-desktop"],
        "System" => &["applications-system", "applications-system-symbolic", "computer"],
        "Utility" => &["applications-utilities", "applications-utilities-symbolic"],
        "Other" => &["applications-other", "application-x-executable"],
        _ => &["application-x-executable"],
    }
}

/// The category's icon, resolved against the theme in force: the first candidate the
/// theme has, else the first candidate, else nothing. Without a display there is no
/// theme to ask, and a menu built in that state is a test's, not a person's.
fn category_icon(category: &str) -> Option<String> {
    let candidates = category_icon_candidates(category);
    let display = gtk4::gdk::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    candidates
        .iter()
        .find(|name| theme.has_icon(name))
        .or_else(|| candidates.first())
        .map(|s| (*s).to_string())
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
            categories: Vec::new(),
        }
    }

    fn categorised(id: &str, name: &str, cats: &[&str]) -> AppRow {
        AppRow {
            id: id.into(),
            name: name.into(),
            icon: None,
            categories: cats.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn every_category_label_translates_and_every_icon_chain_has_a_first_choice() {
        let h = harness();
        for category in MAIN_CATEGORIES.iter().copied().chain(["Other"]) {
            let key = category_label_key(category);
            assert!(
                h.i18n.has(&key),
                "{category}: the label key {key} has no English entry, so the menu would print the key"
            );
            let label = category_label(&h.i18n, category);
            assert_ne!(label, key, "{category}: untranslated");
            assert!(!label.is_empty(), "{category}: empty label");
            assert!(
                !category_icon_candidates(category).is_empty(),
                "{category}: no icon candidates"
            );
        }
        // The key is the raw name lowercased with words split: what a catalogue author
        // would guess before opening the file.
        assert_eq!(category_label_key("AudioVideo"), "category_audio_video");
        assert_eq!(category_label_key("Game"), "category_game");
        assert_eq!(category_label_key("Other"), "category_other");
    }

    #[test]
    fn every_shipped_catalogue_answers_every_category() {
        // English is compiled in and Polish ships in `assets/locales`; a category key
        // missing from either prints its own name in that language, so both are checked.
        for lang in ["en", "pl"] {
            let mut c = I18n::load(None);
            c.set_lang(lang);
            assert_eq!(c.lang(), lang, "{lang} did not resolve");
            for category in MAIN_CATEGORIES.iter().copied().chain(["Other"]) {
                let key = category_label_key(category);
                assert!(c.has(&key), "{lang}:{key} is missing, so {category} prints untranslated");
            }
        }
    }

    #[test]
    fn an_application_belongs_to_one_category_in_the_specifications_order() {
        // Claimed order in the file does not decide the submenu; the specification's does,
        // and it lists Development before Utility.
        assert_eq!(
            primary_category(&["Utility".into(), "Development".into()]),
            "Development"
        );
        assert_eq!(
            primary_category(&["Office".into(), "Network".into()]),
            "Network",
            "so an office suite that also claims the network belongs to one and only one \
             submenu"
        );
        assert_eq!(primary_category(&[]), "Other");
        assert_eq!(primary_category(&["Monodevelopment".into()]), "Other");
    }

    #[test]
    fn the_apps_list_groups_by_category_instead_of_running_down_one_column() {
        let rows = vec![
            categorised("a", "Abiword", &["Office"]),
            categorised("b", "Builder", &["Development"]),
            categorised("c", "Calc", &["Office"]),
            categorised("d", "Mystery", &[]),
        ];
        let groups = group_by_category(&rows);
        assert_eq!(
            groups
                .iter()
                .map(|g| g.category.as_str())
                .collect::<Vec<_>>(),
            vec!["Development", "Office", "Other"],
            "specification order, and the uncategorized go last rather than vanish"
        );
        assert_eq!(
            groups[1]
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Abiword", "Calc"],
            "and inside a group the ranking still holds"
        );
        assert!(
            group_by_category(&[]).is_empty(),
            "an empty list stays empty instead of offering twelve empty submenus"
        );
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
                current_size: Some(IconSize::Md),
                default_size: IconSize::Md,
                show_hidden: false,
                client: None,
                desktop_dir: &self.dir,
            }
        }
    }

    #[test]
    fn a_submenu_with_nothing_to_say_marks_nothing() {
        // An icon with no override and no desktop default is not a reason to guess. A marked row
        // is a claim about the item under the pointer, and a wrong claim reads as a click that
        // did nothing.
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        let mut c = h.ctx();
        c.current_size = None;
        assert!(
            submenu(Dynamic::IconSize, &c)
                .iter()
                .all(|e| e.checked == Some(false)),
            "radio rows still, marks none"
        );
    }

    #[test]
    fn the_size_submenu_checks_the_current_preset() {
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        let mut c = h.ctx();
        c.current_size = Some(IconSize::Xl);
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

    /// Every application id under a (possibly nested) apps submenu, plus the longest single
    /// level, which is what `limit` caps.
    fn collect_app_rows(entries: &[MenuEntry], ids: &mut Vec<String>, widest: &mut usize) {
        *widest = (*widest).max(entries.len());
        for entry in entries {
            match &entry.kind {
                MenuKind::Leaf(ActionKind::LaunchApp { id }) => ids.push(id.clone()),
                MenuKind::Submenu(children) => collect_app_rows(children, ids, widest),
                other => panic!("apps submenu held {other:?}"),
            }
        }
    }

    #[test]
    fn submenus_without_a_source_come_back_empty_instead_of_failing() {
        let h = harness();
        std::fs::create_dir_all(&h.dir).ok();
        // No compositor, no target item.
        let c = h.ctx();
        assert!(submenu(Dynamic::Bookmarks, &c).is_empty());
        assert!(submenu(Dynamic::OpenWith, &c).is_empty());
        // apps depends on the host's application database. Whatever it holds, the shape is
        // leaves or category submenus of leaves, no application appears twice, and no one
        // list runs longer than the configured cap.
        let apps = submenu(Dynamic::Apps, &c);
        let mut ids: Vec<String> = Vec::new();
        let mut widest = 0;
        collect_app_rows(&apps, &mut ids, &mut widest);
        assert!(
            widest <= h.cfg.menu.apps.limit.max(1),
            "a submenu offered {widest} rows against a limit of {}",
            h.cfg.menu.apps.limit
        );
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n, "one application, one row");
        std::fs::remove_dir_all(&h.dir).ok();
    }
}
