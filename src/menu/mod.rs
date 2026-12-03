//! The menu engine: the config spec flattened into a `Vec<MenuEntry>` for one context.
//!
//! Pure Rust, no widget types — the same tree feeds `PopoverMenu` today and the
//! `driftwm.desktop.menu` free-window fallback tomorrow, which is the whole point of
//! keeping "what the menu holds" apart from "how it is painted" (§D7).

pub mod builtin;
pub mod dynamic;
pub mod exec;
pub mod render;

use std::path::{Path, PathBuf};

use crate::config::menu_spec::{Condition, ConfigFile, Entry, Label, Root, ValidationError};
use crate::menu::builtin::Builtin;
use crate::model::size::IconSize;
use crate::ui::i18n::I18n;

/// What a leaf does. Everything beyond `Builtin` is a payload the built-in handler
/// needs, so the vocabulary of ids stays closed while the content stays open.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    Builtin(Builtin),
    /// A `exec` / `argv` line from the config, run detached (§9.4).
    Command(exec::CommandSpec),
    /// Launch an installed `.desktop` entry by its id.
    LaunchApp {
        id: String,
    },
    /// Open the target item with one specific application.
    OpenWith {
        id: String,
    },
    /// Move the camera to a driftwm bookmark.
    GoToBookmark {
        name: String,
    },
    /// Open a folder (desktop subdirs, `open_in`).
    OpenPath {
        path: PathBuf,
    },
    /// One `[Desktop Action <id>]` of the launcher the menu was opened on, by its index in
    /// `Actions=` — an index rather than the id, because the entry was already parsed to
    /// draw the row and the two must not disagree about which action is which.
    LauncherAction {
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuKind {
    Leaf(ActionKind),
    Submenu(Vec<MenuEntry>),
    Separator,
    /// A label with nothing behind it: `PopoverMenu` renders it as a section heading.
    Header,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuEntry {
    /// Where this came from, for error messages and for tests: `desktop_menu[3]`.
    pub path: String,
    pub label: String,
    pub icon: Option<String>,
    pub kind: MenuKind,
    pub enabled: bool,
    /// The check mark for radio rows, `None` for ordinary rows.
    pub checked: Option<bool>,
}

impl MenuEntry {
    pub fn is_separator(&self) -> bool {
        matches!(self.kind, MenuKind::Separator)
    }
}

/// The facts a `when` / `enabled` expression is evaluated against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Visibility {
    /// The menu was opened on an item (per-icon menu).
    pub has_item: bool,
    pub is_dir: bool,
    pub is_file: bool,
    /// The clipboard offers something the desktop can take (§6.1).
    pub clip: bool,
    /// An item has the selection/focus.
    pub selected: bool,
}

impl Visibility {
    pub fn holds(self, c: Condition) -> bool {
        match c {
            Condition::Always => true,
            Condition::File => self.is_file,
            Condition::Dir => self.is_dir,
            Condition::Desktop => !self.has_item,
            Condition::Clip => self.clip,
            Condition::Selected => self.selected,
            Condition::Never => false,
        }
    }

    /// The conditions a per-icon menu has available.
    pub fn for_item(is_dir: bool) -> Self {
        Self {
            has_item: true,
            is_dir,
            is_file: !is_dir,
            clip: false,
            selected: false,
        }
    }
}

/// Evaluate a `when`/`enabled` string; an unparsable value never reaches here
/// (`ConfigFile::validate` drops the entry first), so the fallback is permissive.
pub fn eval_condition(raw: Option<&str>, v: Visibility, default: bool) -> bool {
    match raw.and_then(Condition::parse) {
        Some(c) => v.holds(c),
        None => default,
    }
}

/// Everything the dynamic submenus need. Kept as a plain struct so a test can build one
/// with a temp directory and no compositor.
pub struct BuildContext<'a> {
    pub spec: &'a ConfigFile,
    pub i18n: &'a I18n,
    pub visibility: Visibility,
    /// The item a per-icon menu was opened on.
    pub item: Option<&'a crate::model::item::DesktopItem>,
    /// The preset this menu's scope shows as checked.
    pub current_size: IconSize,
    /// Live sources for `bookmarks` and the launch counters; `None` when the compositor
    /// is unreachable, which yields an empty submenu rather than a failed one.
    pub client: Option<&'a crate::driftwm::client::Client>,
    /// The desktop directory, for `desktop_subdirs`, `open_in` and `%desktop`.
    pub desktop_dir: &'a Path,
}

/// Build one root menu. Entries that fail validation are dropped and reported; the rest
/// of the menu survives, which is what "strict and local" means (§9.1).
pub fn build(root: Root, ctx: &BuildContext<'_>) -> (Vec<MenuEntry>, Vec<ValidationError>) {
    let mut errs = Vec::new();
    let mut entries = build_level(
        root.key(),
        ctx.spec.entries(root),
        1,
        &mut vec![root.key().to_string()],
        ctx,
        &mut errs,
    );
    if root == Root::Icon {
        if let Some(item) = ctx.item {
            let actions = launcher_action_rows(item);
            if !actions.is_empty() {
                // One seam between what the person configured and what the launcher offers.
                entries.push(MenuEntry {
                    path: format!("launcher.{}.action-sep", item.name),
                    label: String::new(),
                    icon: None,
                    kind: MenuKind::Separator,
                    enabled: true,
                    checked: None,
                });
                entries.extend(actions);
            }
        }
    }
    (entries, errs)
}

/// The rows of one named submenu, opened as a root of its own.
///
/// `driftwm-desktop menu apps` is the reason this exists: a launcher keybinding should not
/// have to walk the desktop menu to reach the applications. Both spellings work — a
/// `[[menus.foo]]` table from the config, or one of the built-in dynamic lists — so the
/// name a person types is the name the same menu has inside the tree.
///
/// `None` when nothing answers to the name, which is the caller's message to show, not a
/// silent empty menu.
pub fn build_named(name: &str, ctx: &BuildContext<'_>) -> Option<Vec<MenuEntry>> {
    if let Some(rows) = ctx.spec.menus.get(name) {
        let mut errs = Vec::new();
        let entries = build_level(name, rows, 1, &mut vec![name.to_string()], ctx, &mut errs);
        for e in errs {
            tracing::warn!("{}: {}", e.path, e.message);
        }
        return Some(entries);
    }
    builtin::dynamic_by_name(name).map(|which| dynamic::submenu(which, ctx))
}

/// The launcher's own actions, as rows.
///
/// A `.desktop` file can advertise `Actions=NewWindow;Compose;` with a
/// `[Desktop Action …]` group behind each, and a desktop that hides those is a desktop
/// where half the applications on it are less capable than they are. They come after the
/// configured rows, because the configuration is what the person asked for and these are
/// what the application offered.
pub fn launcher_action_rows(item: &crate::model::item::DesktopItem) -> Vec<MenuEntry> {
    let Some(launcher) = item.launcher.as_ref() else {
        return Vec::new();
    };
    launcher
        .actions
        .iter()
        .enumerate()
        .map(|(index, action)| MenuEntry {
            path: format!("launcher.{}.action[{index}]", item.name),
            label: action.name.clone(),
            icon: action.icon.clone(),
            kind: MenuKind::Leaf(ActionKind::LauncherAction { index }),
            enabled: true,
            checked: None,
        })
        .collect()
}

fn build_level(
    path: &str,
    entries: &[Entry],
    depth: usize,
    stack: &mut Vec<String>,
    ctx: &BuildContext<'_>,
    errs: &mut Vec<ValidationError>,
) -> Vec<MenuEntry> {
    let mut out: Vec<MenuEntry> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let at = format!("{path}[{i}]");
        if let Some(entry) = build_entry(&at, e, depth, stack, ctx, errs) {
            let is_launch_row = matches!(
                &entry.kind,
                MenuKind::Leaf(ActionKind::Builtin(Builtin::Launch | Builtin::Open))
            );
            let insert_actions_after = is_launch_row && ctx.visibility.has_item;
            out.push(entry);
            if insert_actions_after {
                // A launcher's own [Desktop Action …] rows, unconfigured (§9.7).
                out.extend(launcher_actions(&at, ctx));
            }
        }
    }
    collapse_separators(&mut out);
    out
}

/// Drop separators that lead, trail, or double up, so a user deleting one row cannot
/// leave two lines behind.
fn collapse_separators(entries: &mut Vec<MenuEntry>) {
    let mut i = 0;
    while i < entries.len() {
        let sep = entries[i].is_separator();
        let next_sep = entries
            .get(i + 1)
            .map(|e| e.is_separator())
            .unwrap_or(false);
        if sep && (i == 0 || next_sep) {
            entries.remove(i);
            continue;
        }
        i += 1;
    }
    while entries.last().map(|e| e.is_separator()).unwrap_or(false) {
        entries.pop();
    }
}

fn build_entry(
    at: &str,
    e: &Entry,
    depth: usize,
    stack: &mut Vec<String>,
    ctx: &BuildContext<'_>,
    errs: &mut Vec<ValidationError>,
) -> Option<MenuEntry> {
    if depth > ctx.spec.menu.max_depth {
        errs.push(ValidationError {
            path: at.into(),
            message: format!(
                "depth {depth} exceeds [menu] max_depth {}",
                ctx.spec.menu.max_depth
            ),
        });
        return None;
    }
    if !eval_condition(e.when.as_deref(), ctx.visibility, true) {
        return None;
    }
    let enabled = eval_condition(e.enabled.as_deref(), ctx.visibility, true);
    let label = resolve_label(
        e.label.as_ref(),
        ctx.i18n,
        e.action.as_deref(),
        e.menu.as_deref(),
    );
    let icon = e.icon.clone().or_else(|| {
        e.action
            .as_deref()
            .and_then(Builtin::parse)
            .map(|b| Builtin::icon(b).to_string())
    });

    let kind = if e.separator {
        MenuKind::Separator
    } else if let Some(a) = e.action.as_deref() {
        match Builtin::parse(a) {
            Some(b) => MenuKind::Leaf(ActionKind::Builtin(b)),
            None => {
                errs.push(ValidationError {
                    path: at.into(),
                    message: format!("action = \"{a}\": unknown built-in id"),
                });
                return None;
            }
        }
    } else if let Some(target) = e.menu.as_deref() {
        match expand_submenu(target, at, depth, stack, ctx, errs) {
            Some(children) => MenuKind::Submenu(children),
            None => return None,
        }
    } else if e.exec.is_some() || e.argv.is_some() {
        let spec = exec::CommandSpec {
            exec: e.exec.clone(),
            argv: e.argv.clone(),
            cwd: e.cwd.clone(),
            timeout_sec: e.timeout_sec.unwrap_or(10),
        };
        MenuKind::Leaf(ActionKind::Command(spec))
    } else if e.label.is_some() {
        MenuKind::Header
    } else {
        errs.push(ValidationError {
            path: at.into(),
            message: "empty entry".into(),
        });
        return None;
    };

    // Size rows are radio items: the checked one follows the scope's current preset.
    let checked = match e.action.as_deref().and_then(Builtin::parse) {
        Some(b) if b.is_size_radio() => {
            let wanted = size_of_action(b)?;
            let applies_all = b.id().contains("_all_");
            Some(if applies_all {
                true
            } else {
                wanted == ctx.current_size
            })
        }
        _ => None,
    };

    Some(MenuEntry {
        path: at.into(),
        label,
        icon: if ctx.spec.menu.show_icons { icon } else { None },
        kind,
        enabled,
        checked,
    })
}

fn size_of_action(b: Builtin) -> Option<IconSize> {
    Some(match b {
        Builtin::IconSizeSm | Builtin::IconSizeAllSm => IconSize::Sm,
        Builtin::IconSizeMd | Builtin::IconSizeAllMd => IconSize::Md,
        Builtin::IconSizeLg | Builtin::IconSizeAllLg => IconSize::Lg,
        Builtin::IconSizeXl | Builtin::IconSizeAllXl => IconSize::Xl,
        _ => return None,
    })
}

/// Resolve a submenu name: one of the six dynamic ones, or a `[menus.<name>]` table.
fn expand_submenu(
    target: &str,
    at: &str,
    depth: usize,
    stack: &mut Vec<String>,
    ctx: &BuildContext<'_>,
    errs: &mut Vec<ValidationError>,
) -> Option<Vec<MenuEntry>> {
    if let Some(which) = builtin::dynamic_of(target) {
        let mut children = dynamic::submenu(which, ctx);
        collapse_separators(&mut children);
        return Some(children);
    }
    if target == Root::Desktop.key() || target == Root::Icon.key() {
        errs.push(ValidationError {
            path: at.into(),
            message: format!("menu = \"{target}\" is a root menu, not a submenu"),
        });
        return None;
    }
    let Some(children) = ctx.spec.menus.get(target) else {
        errs.push(ValidationError {
            path: at.into(),
            message: format!("menu = \"{target}\": unknown menu"),
        });
        return None;
    };
    let child_path = format!("menus.{target}");
    if stack.contains(&child_path) {
        errs.push(ValidationError {
            path: at.into(),
            message: format!("menu = \"{target}\": submenu cycle"),
        });
        return None;
    }
    stack.push(child_path.clone());
    let built = build_level(&format!("{at}.menu"), children, depth + 1, stack, ctx, errs);
    stack.pop();
    Some(built)
}

/// Label precedence: the config's own `label`, then the locale string for the action id
/// or submenu name, then the raw id.
fn resolve_label(
    label: Option<&Label>,
    i18n: &I18n,
    action: Option<&str>,
    menu: Option<&str>,
) -> String {
    if let Some(l) = label.and_then(|l| l.resolve(i18n.lang())) {
        return l.to_string();
    }
    if let Some(a) = action {
        return i18n.tr(a, &[]);
    }
    if let Some(m) = menu {
        let key = format!("submenu_{m}");
        let text = i18n.tr(&key, &[]);
        if text != key {
            return text;
        }
        return m.to_string();
    }
    String::new()
}

/// The `<.desktop Actions>` rows of the icon menu: one leaf per action the entry
/// declares, in the entry's own order.
fn launcher_actions(at: &str, ctx: &BuildContext<'_>) -> Vec<MenuEntry> {
    let Some(item) = ctx.item else {
        return Vec::new();
    };
    let Some(launcher) = item.launcher.as_ref() else {
        return Vec::new();
    };
    if launcher.actions.is_empty() {
        return Vec::new();
    }
    let mut out = vec![MenuEntry {
        path: format!("{at}.actions"),
        label: String::new(),
        icon: None,
        kind: MenuKind::Separator,
        enabled: true,
        checked: None,
    }];
    for a in &launcher.actions {
        let spec = exec::CommandSpec {
            exec: a.exec.clone(),
            argv: if a.argv.is_empty() {
                None
            } else {
                Some(a.argv.clone())
            },
            cwd: None,
            timeout_sec: 10,
        };
        out.push(MenuEntry {
            path: format!("{at}.actions.{}", a.id),
            label: a.name.clone(),
            icon: a
                .icon
                .clone()
                .or_else(|| Some(item.icon_candidates[0].clone())),
            kind: MenuKind::Leaf(ActionKind::Command(spec)),
            enabled: true,
            checked: None,
        });
    }
    out
}

/// The desktop dir as a string, for `%desktop`-style expansion in tests and callers.
pub fn dir_text(dir: &Path) -> String {
    dir.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default::MENU_DEFAULT;
    use crate::config::menu_spec::ConfigFile;
    use std::path::Path;

    /// A launcher that advertises two actions, and a plain file that advertises none.
    fn launcher_item() -> crate::model::item::DesktopItem {
        use crate::model::entry::{DesktopAction, Launcher};
        use crate::model::item::{DesktopItem, ItemKind};
        DesktopItem {
            name: "browser.desktop".into(),
            path: Path::new("/desktop/browser.desktop").to_path_buf(),
            kind: ItemKind::Launcher,
            display_name: "Browser".into(),
            mime: "application/x-desktop".into(),
            icon_candidates: vec!["web-browser".into()],
            launcher: Some(Launcher {
                actions: vec![
                    DesktopAction {
                        id: "NewWindow".into(),
                        name: "New Window".into(),
                        exec: Some("browser --new-window".into()),
                        argv: vec!["browser".into(), "--new-window".into()],
                        icon: Some("browser".into()),
                    },
                    DesktopAction {
                        id: "Compose".into(),
                        name: "Compose Mail".into(),
                        exec: Some("browser --compose".into()),
                        argv: vec!["browser".into(), "--compose".into()],
                        icon: None,
                    },
                ],
                ..Default::default()
            }),
            mtime: None,
        }
    }

    #[test]
    fn a_launcher_offers_its_own_actions() {
        let rows = launcher_action_rows(&launcher_item());
        assert_eq!(
            rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            vec!["New Window", "Compose Mail"],
            "the actions a .desktop file advertises belong on the menu"
        );
        let indices: Vec<usize> = rows
            .iter()
            .map(|r| match &r.kind {
                MenuKind::Leaf(ActionKind::LauncherAction { index }) => *index,
                other => panic!("an action row held {other:?}"),
            })
            .collect();
        assert_eq!(indices, vec![0, 1], "in the order Actions= listed them");

        let mut plain = launcher_item();
        plain.launcher = None;
        assert!(
            launcher_action_rows(&plain).is_empty(),
            "a text file has no actions to offer"
        );
    }

    /// The machine's locale is not part of any assertion here: these tests read English,
    /// so they ask for English.
    fn english() -> I18n {
        let mut i = I18n::load(None);
        i.set_lang("en");
        i
    }

    fn spec(text: &str) -> ConfigFile {
        ConfigFile::from_toml_str(text, Path::new("<test>")).unwrap()
    }

    fn ctx<'a>(spec: &'a ConfigFile, i18n: &'a I18n, v: Visibility) -> BuildContext<'a> {
        BuildContext {
            spec,
            i18n,
            visibility: v,
            item: None,
            current_size: IconSize::Md,
            client: None,
            desktop_dir: Path::new("/tmp"),
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| {
                if e.is_separator() {
                    "─".to_string()
                } else {
                    e.label.clone()
                }
            })
            .collect()
    }

    #[test]
    fn the_default_desktop_menu_builds_without_errors() {
        let i18n = english();
        let cfg = spec(MENU_DEFAULT);
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert!(errs.is_empty(), "default asset must build clean: {errs:#?}");
        let l = labels(&entries);
        assert_eq!(l[0], "New Folder");
        assert!(l.contains(&"Refresh".to_string()));
        assert!(l.contains(&"Views".to_string()));
        assert!(l.contains(&"Quit".to_string()));
        // No leading, trailing or doubled separators.
        assert!(!entries.first().unwrap().is_separator());
        assert!(!entries.last().unwrap().is_separator());
        for w in entries.windows(2) {
            assert!(
                !(w[0].is_separator() && w[1].is_separator()),
                "double separator"
            );
        }
    }

    #[test]
    fn labels_follow_the_locale() {
        let mut i18n = english();
        i18n.set_lang("pl");
        let cfg = spec(MENU_DEFAULT);
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, _) = build(Root::Desktop, &c);
        assert!(labels(&entries).contains(&"Nowy folder".to_string()));
    }

    #[test]
    fn an_unknown_action_drops_only_itself() {
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
action = "refresh"
[[desktop_menu]]
action = "nope"
[[desktop_menu]]
action = "quit"
"#,
        );
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert_eq!(labels(&entries), vec!["Refresh", "Quit"]);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].path, "desktop_menu[1]");
    }

    #[test]
    fn when_hides_a_row_and_enabled_greys_it_out() {
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
action = "paste"
enabled = "clip"
[[desktop_menu]]
action = "rename"
when = "file"
[[desktop_menu]]
action = "open"
when = "dir"
"#,
        );
        // Desktop scope, nothing on the clipboard.
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert!(errs.is_empty());
        assert_eq!(labels(&entries), vec!["Paste"], "{entries:?}");
        assert!(!entries[0].enabled, "paste is greyed, not hidden");

        // Item scope with a clipboard full of URIs.
        let v = Visibility {
            clip: true,
            is_file: true,
            has_item: true,
            ..Default::default()
        };
        let c = ctx(&cfg, &i18n, v);
        let (entries, _) = build(Root::Desktop, &c);
        // `Rename…` with the ellipsis, as the shipped English catalogue spells it: the row
        // opens a dialog, and PLAN §12 writes it the same way.
        assert_eq!(labels(&entries), vec!["Paste", "Rename…"]);
        assert!(entries[0].enabled);
    }

    #[test]
    fn separators_collapse_around_a_dropped_row() {
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
action = "refresh"
[[desktop_menu]]
separator = true
[[desktop_menu]]
action = "nope"
[[desktop_menu]]
separator = true
[[desktop_menu]]
action = "quit"
"#,
        );
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, _) = build(Root::Desktop, &c);
        assert_eq!(labels(&entries), vec!["Refresh", "─", "Quit"]);
    }

    #[test]
    fn size_rows_are_checked_against_the_scope_size() {
        let i18n = english();
        let cfg = spec(
            r#"
[[icon_menu]]
action = "icon_size_sm"
[[icon_menu]]
action = "icon_size_md"
[[icon_menu]]
action = "icon_size_lg"
[[icon_menu]]
action = "icon_size_all_md"
"#,
        );
        let mut c = ctx(&cfg, &i18n, Visibility::for_item(false));
        c.current_size = IconSize::Lg;
        let (entries, errs) = build(Root::Icon, &c);
        assert!(errs.is_empty());
        assert_eq!(
            entries.iter().map(|e| e.checked).collect::<Vec<_>>(),
            vec![Some(false), Some(false), Some(true), Some(true)],
            "the all-icons row has no per-item state to check"
        );
    }

    #[test]
    fn a_named_submenu_recurses_and_a_cycle_stops() {
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
label = "Outer"
menu = "one"
[[menus.one]]
action = "refresh"
[[menus.one]]
menu = "one"
"#,
        );
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert_eq!(entries.len(), 1);
        match &entries[0].kind {
            MenuKind::Submenu(children) => {
                assert_eq!(labels(children), vec!["Refresh"]);
            }
            other => panic!("expected a submenu, got {other:?}"),
        }
        assert!(errs.iter().any(|e| e.message.contains("cycle")), "{errs:?}");
    }

    #[test]
    fn a_header_entry_has_no_action() {
        let i18n = english();
        let cfg = spec("[[desktop_menu]]\nlabel = \"Section header\"\n");
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert!(errs.is_empty());
        assert_eq!(entries[0].kind, MenuKind::Header);
        assert_eq!(entries[0].label, "Section header");
    }

    #[test]
    fn condition_grammar_evaluates_every_documented_word() {
        // `dir` and `desktop` cannot both hold of one menu, so each word is tried against
        // the scope it means.
        let on_canvas = Visibility::default();
        let on_dir = Visibility {
            has_item: true,
            is_dir: true,
            is_file: false,
            clip: true,
            selected: true,
        };
        let on_file = Visibility {
            has_item: true,
            is_dir: false,
            is_file: true,
            clip: false,
            selected: false,
        };
        assert!(eval_condition(Some("always"), on_canvas, false));
        assert!(
            eval_condition(Some("desktop"), on_canvas, false),
            "no item is the canvas"
        );
        assert!(eval_condition(Some("dir"), on_dir, false));
        assert!(eval_condition(Some("file"), on_file, false));
        assert!(eval_condition(Some("clip"), on_dir, false));
        assert!(eval_condition(Some("selected"), on_dir, false));

        assert!(
            !eval_condition(Some("desktop"), on_file, true),
            "an item is not the canvas"
        );
        assert!(!eval_condition(Some("file"), on_dir, true));
        assert!(!eval_condition(Some("dir"), on_file, true));
        assert!(!eval_condition(Some("clip"), on_file, true));
        assert!(
            !eval_condition(Some("never"), on_dir, true),
            "never overrides the default"
        );

        assert!(
            eval_condition(None, on_canvas, true),
            "no condition keeps the default"
        );
        assert!(!eval_condition(None, on_canvas, false));
        // An unknown word is a config error caught at load; evaluated, it is the default.
        assert!(eval_condition(Some("gibberish"), on_canvas, true));
        assert!(!eval_condition(Some("gibberish"), on_canvas, false));
    }
}
