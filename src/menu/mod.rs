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
    /// The mark on this row: `Some(true)` draws one, `Some(false)` means the row belongs to a
    /// marked group and is not the marked one, `None` means the row shows no state at all.
    pub checked: Option<bool>,
}

/// How a row shows state. The difference matters to the drawer: radio rows share one action and
/// one mark between them, a check row owns its own and is marked on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Nothing to show.
    Plain,
    /// One of a group, of which exactly one is marked.
    Radio,
    /// A switch: on or off, independent of every other row.
    Check,
}

impl MenuEntry {
    pub fn is_separator(&self) -> bool {
        matches!(self.kind, MenuKind::Separator)
    }

    /// What kind of mark this row's action carries, decided by the action rather than by the
    /// caller remembering to say. A row that was asked to carry a mark it cannot show would
    /// otherwise join a radio group it does not belong to and steal its mark.
    pub fn mark(&self) -> Mark {
        let MenuKind::Leaf(ActionKind::Builtin(b)) = &self.kind else {
            return Mark::Plain;
        };
        if b.is_size_radio() {
            Mark::Radio
        } else if b.is_toggle() {
            Mark::Check
        } else {
            Mark::Plain
        }
    }
}

/// The facts a row's `when` is evaluated against.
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

/// Evaluate a `when` string; an unparsable value never reaches here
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
    /// The preset the *target* of this menu is at — the item's own override when it has one,
    /// the desktop default when it does not. `None` when there is nothing to say, and then no
    /// size row is marked: marking the desktop's preset while the item under the pointer is
    /// something else is worse than marking nothing, because it tells the person the click they
    /// just made did nothing.
    pub current_size: Option<IconSize>,
    /// The desktop-wide preset, which is what the `icon_size_all_*` rows compare themselves to.
    pub default_size: IconSize,
    /// Whether dotfiles are on the desktop right now. A row labelled "Show Hidden Files" that
    /// cannot say which of the two states it is in is a row that gets clicked twice.
    pub show_hidden: bool,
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
    let entries = build_level(
        root.key(),
        ctx.spec.entries(root),
        1,
        &mut vec![root.key().to_string()],
        ctx,
        &mut errs,
    );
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
    settle_size_marks(&mut out);
    out
}

/// Keep one size marked per level.
///
/// "This icon is Large and the desktop is Medium" is true, and both rows would mark themselves
/// honestly — but the surface marks rows, not groups, so two ticks in one list read as one thing
/// having two sizes. The narrower question wins where both are asked: a menu opened on an icon
/// answers about that icon.
fn settle_size_marks(rows: &mut [MenuEntry]) {
    let is_size = |e: &MenuEntry, all: bool| {
        matches!(&e.kind, MenuKind::Leaf(ActionKind::Builtin(b))
            if b.is_size_radio() && b.id().contains("_all_") == all)
    };
    if rows.iter().any(|e| is_size(e, false)) {
        for e in rows.iter_mut() {
            if is_size(e, true) {
                e.checked = None;
            }
        }
    }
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

    // Which row is marked, and against what. Two scopes and two kinds of state: the per-item
    // rows describe the thing under the pointer, the `_all_` rows describe the desktop-wide
    // preset, and `toggle_hidden` describes whether dotfiles are shown. Marking every `_all_`
    // row checked at once — which is what "this row is a radio row" was taken to mean — draws
    // four ticks where one state should be.
    let checked = match e.action.as_deref().and_then(Builtin::parse) {
        Some(b) if b.is_size_radio() => {
            let wanted = size_of_action(b)?;
            Some(if b.id().contains("_all_") {
                wanted == ctx.default_size
            } else {
                ctx.current_size == Some(wanted)
            })
        }
        Some(Builtin::ToggleHidden) => Some(ctx.show_hidden),
        _ => None,
    };

    Some(MenuEntry {
        path: at.into(),
        label,
        icon: if ctx.spec.menu.show_icons { icon } else { None },
        kind,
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
        settle_size_marks(&mut children);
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
            current_size: Some(IconSize::Md),
            default_size: IconSize::Md,
            show_hidden: false,
            client: None,
            desktop_dir: Path::new("/tmp"),
        }
    }

    /// The end of the line that "menus are data, not code" has to survive: the shipped
    /// menus, built for real, must still *have* submenus. A surface that flattened them is
    /// indistinguishable from a config that never nested anything, and the person sees one
    /// long column and calls the desktop broken.
    #[test]
    fn the_shipped_menus_still_nest() {
        let i18n = english();
        let cfg = spec(MENU_DEFAULT);
        for root in [Root::Desktop, Root::Icon] {
            let c = ctx(&cfg, &i18n, Visibility::default());
            let (entries, problems) = build(root, &c);
            assert!(problems.is_empty(), "{}: {problems:?}", root.key());
            // The desktop menu nests three ways over (`Views > Bookmarks`, and `Apps` under
            // any host with two categories); the icon menu two (`Icon Size`), which is all
            // it asks for. Either collapsing to one column is the regression.
            let want = match root {
                Root::Desktop => 3,
                Root::Icon => 2,
            };
            assert_eq!(
                depth(&entries),
                want,
                "{} is {} deep instead of {} — a flat column is the bug this guards",
                root.key(),
                depth(&entries),
                want
            );
        }
    }

    /// How deep a tree goes: 1 is a flat list, 2 once anything nests.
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
    fn a_row_that_cannot_apply_is_absent_rather_than_insensitive() {
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
action = "paste"
when = "clip"
[[desktop_menu]]
action = "rename"
when = "file"
[[desktop_menu]]
action = "open"
when = "dir"
"#,
        );
        // Desktop scope, nothing on the clipboard: no row at all. A greyed "Paste" is a line
        // every person reads on the way to the rows they can use, on every open, forever.
        let c = ctx(&cfg, &i18n, Visibility::default());
        let (entries, errs) = build(Root::Desktop, &c);
        assert!(errs.is_empty());
        assert!(entries.is_empty(), "{entries:?}");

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
        // This icon is Large; the desktop as a whole is still Medium.
        c.current_size = Some(IconSize::Lg);
        c.default_size = IconSize::Md;
        let (entries, errs) = build(Root::Icon, &c);
        assert!(errs.is_empty());
        assert_eq!(
            entries.iter().map(|e| e.checked).collect::<Vec<_>>(),
            vec![Some(false), Some(false), Some(true), None],
            "the item's own size is marked, and the desktop-wide row forgoes its tick rather than              standing next to it as a second size for one thing"
        );
    }

    #[test]
    fn a_toggle_row_marks_the_state_it_reports() {
        // "Show Hidden Files" without a tick is a coin flip, so the row has to know. And it must
        // know as a *check*, not as a member of the size radio group: two kinds of state in one
        // group means one of them is wrong.
        let i18n = english();
        let cfg = spec(
            r#"
[[desktop_menu]]
action = "toggle_hidden"
[[desktop_menu]]
action = "icon_size_md"
"#,
        );
        let mut off = ctx(&cfg, &i18n, Visibility::default());
        off.show_hidden = false;
        let (entries, errs) = build(Root::Desktop, &off);
        assert!(errs.is_empty());
        assert_eq!(
            entries.iter().map(|e| e.checked).collect::<Vec<_>>(),
            vec![Some(false), Some(true)]
        );
        assert_eq!(
            entries.iter().map(|e| e.mark()).collect::<Vec<_>>(),
            vec![Mark::Check, Mark::Radio],
            "a tick and a radio group are not the same thing"
        );

        let mut on = ctx(&cfg, &i18n, Visibility::default());
        on.show_hidden = true;
        let (entries, _) = build(Root::Desktop, &on);
        assert_eq!(
            entries[0].checked,
            Some(true),
            "the tick follows the desktop"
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
