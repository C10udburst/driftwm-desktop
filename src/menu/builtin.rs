//! The fixed vocabulary of built-in menu actions.
//!
//! These ids are the only menu content the program knows about; labels, icons, order
//! and presence all come from config (`assets/menu.default.toml` ships the defaults).
//! Anything driftwm-related is *not* here — it is an `exec` command string (§9.4), so a
//! new `driftwm msg` subcommand needs no release of this app.

use serde::{Deserialize, Serialize};

/// One built-in handler. `#[serde(rename_all = "snake_case")]` keeps the wire/config
/// spelling identical to [`Builtin::id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    // Create
    NewFolder,
    NewFile,
    NewLauncher,
    Paste,
    // Desktop-wide
    Refresh,
    RearrangeIcons,
    SortByName,
    SortByType,
    SortBySize,
    SortByDate,
    ResetGrid,
    RestorePositions,
    ToggleIcons,
    ShowAll,
    ToggleHidden,
    ReloadConfig,
    // Icon sizes: this item…
    IconSizeSm,
    IconSizeMd,
    IconSizeLg,
    IconSizeXl,
    // …and every item.
    IconSizeAllSm,
    IconSizeAllMd,
    IconSizeAllLg,
    IconSizeAllXl,
    // Open
    Launch,
    Open,
    OpenWith,
    OpenInFiles,
    Reveal,
    OpenTerminalHere,
    // Edit
    Copy,
    Cut,
    Rename,
    Trash,
    DeletePermanently,
    Properties,
    /// Re-parse one item's metadata (`.desktop`, MIME, label) and re-resolve its icon.
    ReloadWindow,
    // Window
    CloseWidget,
    Minimize,
    Focus,
    // App
    About,
    Quit,
}

/// Every id, in the order the reference table in the plan lists them. `config check`
/// and the completion output walk this list.
pub const ALL: &[Builtin] = &[
    Builtin::NewFolder,
    Builtin::NewFile,
    Builtin::NewLauncher,
    Builtin::Paste,
    Builtin::Refresh,
    Builtin::RearrangeIcons,
    Builtin::SortByName,
    Builtin::SortByType,
    Builtin::SortBySize,
    Builtin::SortByDate,
    Builtin::ResetGrid,
    Builtin::RestorePositions,
    Builtin::ToggleIcons,
    Builtin::ShowAll,
    Builtin::ToggleHidden,
    Builtin::ReloadConfig,
    Builtin::IconSizeSm,
    Builtin::IconSizeMd,
    Builtin::IconSizeLg,
    Builtin::IconSizeXl,
    Builtin::IconSizeAllSm,
    Builtin::IconSizeAllMd,
    Builtin::IconSizeAllLg,
    Builtin::IconSizeAllXl,
    Builtin::Launch,
    Builtin::Open,
    Builtin::OpenWith,
    Builtin::OpenInFiles,
    Builtin::Reveal,
    Builtin::OpenTerminalHere,
    Builtin::Copy,
    Builtin::Cut,
    Builtin::Rename,
    Builtin::Trash,
    Builtin::DeletePermanently,
    Builtin::Properties,
    Builtin::ReloadWindow,
    Builtin::CloseWidget,
    Builtin::Minimize,
    Builtin::Focus,
    Builtin::About,
    Builtin::Quit,
];

impl Builtin {
    /// The config spelling, e.g. `open_in_files`.
    pub fn id(self) -> &'static str {
        // Written out rather than derived so a rename here is a deliberate act: the ids
        // are the only part of the menu system that is not user-editable.
        match self {
            Builtin::NewFolder => "new_folder",
            Builtin::NewFile => "new_file",
            Builtin::NewLauncher => "new_launcher",
            Builtin::Paste => "paste",
            Builtin::Refresh => "refresh",
            Builtin::RearrangeIcons => "rearrange_icons",
            Builtin::SortByName => "sort_by_name",
            Builtin::SortByType => "sort_by_type",
            Builtin::SortBySize => "sort_by_size",
            Builtin::SortByDate => "sort_by_date",
            Builtin::ResetGrid => "reset_grid",
            Builtin::RestorePositions => "restore_positions",
            Builtin::ToggleIcons => "toggle_icons",
            Builtin::ShowAll => "show_all",
            Builtin::ToggleHidden => "toggle_hidden",
            Builtin::ReloadConfig => "reload_config",
            Builtin::IconSizeSm => "icon_size_sm",
            Builtin::IconSizeMd => "icon_size_md",
            Builtin::IconSizeLg => "icon_size_lg",
            Builtin::IconSizeXl => "icon_size_xl",
            Builtin::IconSizeAllSm => "icon_size_all_sm",
            Builtin::IconSizeAllMd => "icon_size_all_md",
            Builtin::IconSizeAllLg => "icon_size_all_lg",
            Builtin::IconSizeAllXl => "icon_size_all_xl",
            Builtin::Launch => "launch",
            Builtin::Open => "open",
            Builtin::OpenWith => "open_with",
            Builtin::OpenInFiles => "open_in_files",
            Builtin::Reveal => "reveal",
            Builtin::OpenTerminalHere => "open_terminal_here",
            Builtin::Copy => "copy",
            Builtin::Cut => "cut",
            Builtin::Rename => "rename",
            Builtin::Trash => "trash",
            Builtin::DeletePermanently => "delete_permanently",
            Builtin::Properties => "properties",
            Builtin::ReloadWindow => "reload_window",
            Builtin::CloseWidget => "close_widget",
            Builtin::Minimize => "minimize",
            Builtin::Focus => "focus",
            Builtin::About => "about",
            Builtin::Quit => "quit",
        }
    }

    pub fn parse(s: &str) -> Option<Builtin> {
        ALL.iter().copied().find(|b| b.id() == s)
    }

    /// Default themed icon name when the entry does not set `icon`.
    pub fn icon(self) -> &'static str {
        match self {
            Builtin::NewFolder => "folder-new",
            Builtin::NewFile => "text-x-generic",
            Builtin::NewLauncher => "application-x-executable",
            Builtin::Paste => "edit-paste",
            Builtin::Refresh | Builtin::ReloadConfig | Builtin::ReloadWindow => "view-refresh",
            Builtin::RearrangeIcons | Builtin::ResetGrid => "view-grid",
            Builtin::SortByName => "view-sort-name",
            Builtin::SortByType | Builtin::SortBySize | Builtin::SortByDate => "view-sort-name",
            Builtin::RestorePositions => "go-jump",
            Builtin::ToggleIcons => "user-desktop",
            Builtin::ShowAll => "folder-open",
            Builtin::ToggleHidden => "view-reveal",
            Builtin::IconSizeSm => "zoom-out",
            Builtin::IconSizeMd => "zoom-original",
            Builtin::IconSizeLg | Builtin::IconSizeXl => "zoom-in",
            Builtin::IconSizeAllSm
            | Builtin::IconSizeAllMd
            | Builtin::IconSizeAllLg
            | Builtin::IconSizeAllXl => "zoom-fit-best",
            Builtin::Launch | Builtin::OpenWith => "system-run",
            Builtin::Open => "document-open",
            Builtin::OpenInFiles => "system-file-manager",
            Builtin::Reveal => "folder",
            Builtin::OpenTerminalHere => "utilities-terminal",
            Builtin::Copy => "edit-copy",
            Builtin::Cut => "edit-cut",
            Builtin::Rename => "edit-rename",
            Builtin::Trash => "user-trash",
            Builtin::DeletePermanently => "edit-delete",
            Builtin::Properties => "document-properties",
            Builtin::CloseWidget => "window-close",
            Builtin::Minimize => "window-minimize",
            Builtin::Focus => "preferences-system-windows",
            Builtin::About => "help-about",
            Builtin::Quit => "application-exit",
        }
    }

    /// The locale key for the default label — the id itself, so a translation PR adds
    /// one JSON string per action.
    pub fn label_key(self) -> &'static str {
        self.id()
    }

    /// Size presets are rendered as radio items with the current size checked.
    /// Rows that flip a setting of the desktop and can therefore show which way it is set.
    /// These are drawn with a tick of their own, never as a member of a radio group.
    pub fn is_toggle(self) -> bool {
        matches!(self, Builtin::ToggleHidden)
    }

    pub fn is_size_radio(self) -> bool {
        matches!(
            self,
            Builtin::IconSizeSm
                | Builtin::IconSizeMd
                | Builtin::IconSizeLg
                | Builtin::IconSizeXl
                | Builtin::IconSizeAllSm
                | Builtin::IconSizeAllMd
                | Builtin::IconSizeAllLg
                | Builtin::IconSizeAllXl
        )
    }

    /// True when the action needs a target item (and is therefore inert in desktop scope).
    pub fn needs_item(self) -> bool {
        matches!(
            self,
            Builtin::Launch
                | Builtin::Open
                | Builtin::OpenWith
                | Builtin::OpenInFiles
                | Builtin::Reveal
                | Builtin::Copy
                | Builtin::Cut
                | Builtin::Rename
                | Builtin::Trash
                | Builtin::DeletePermanently
                | Builtin::Properties
                | Builtin::ReloadWindow
                | Builtin::CloseWidget
                | Builtin::Minimize
                | Builtin::Focus
                | Builtin::IconSizeSm
                | Builtin::IconSizeMd
                | Builtin::IconSizeLg
                | Builtin::IconSizeXl
        )
    }
}

/// The submenu names `menu = "…"` may name, besides the user's own `[menus.*]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dynamic {
    /// Installed `.desktop` entries.
    Apps,
    /// Apps for the target item's MIME type.
    OpenWith,
    /// The `Open in <folder>` list.
    OpenIn,
    /// The size radio submenu.
    IconSize,
    /// driftwm bookmarks, read over our own IPC.
    Bookmarks,
    /// The desktop's subfolders.
    DesktopSubdirs,
}

/// The dynamic submenu a name refers to, for `driftwm-desktop menu apps`.
pub fn dynamic_by_name(name: &str) -> Option<Dynamic> {
    DYNAMIC
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, which)| *which)
}

pub const DYNAMIC: &[(&str, Dynamic)] = &[
    ("apps", Dynamic::Apps),
    ("open_with", Dynamic::OpenWith),
    ("open_in", Dynamic::OpenIn),
    ("icon_size", Dynamic::IconSize),
    ("bookmarks", Dynamic::Bookmarks),
    ("desktop_subdirs", Dynamic::DesktopSubdirs),
];

pub fn dynamic_of(name: &str) -> Option<Dynamic> {
    DYNAMIC.iter().find(|(k, _)| *k == name).map(|(_, d)| *d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_id_parses_back_to_itself() {
        for b in ALL {
            assert_eq!(Builtin::parse(b.id()), Some(*b), "id round-trip");
            // ids are lowercase snake_case, which is what the config file spells.
            assert!(
                b.id()
                    .chars()
                    .all(|c| c.is_lowercase() || c.is_ascii_digit() || c == '_'),
                "{} is not snake_case",
                b.id()
            );
        }
    }

    #[test]
    fn ids_are_unique() {
        let mut seen: Vec<&str> = ALL.iter().map(|b| b.id()).collect();
        let n = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), n);
    }

    #[test]
    fn dynamic_names_are_not_action_ids() {
        for (name, _) in DYNAMIC {
            // `menu = "apps"` is a submenu, never `action = "apps"`; open_with is both,
            // as a leaf action and as a submenu.
            if *name != "open_with" {
                assert!(
                    Builtin::parse(name).is_none(),
                    "{name} must not be an action id"
                );
            }
        }
    }
}
