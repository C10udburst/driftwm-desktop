//! Configuration: where the files live, and the `[desktop] [grid] [menu]` settings
//! that live beside the menu definitions (`menu_spec`).
//!
//! The one TOML file is both: menus and settings. A missing file is not an error —
//! the compiled-in default asset (`assets/menu.default.toml`) drives everything, so
//! a fresh install works with no setup step.

pub mod default;
pub mod menu_spec;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::size::IconSize;

/// Where our files are. Resolved once per process from the environment plus the
/// `--config` / `--desktop-dir` overrides; nothing else recomputes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The user's config file (may not exist; the default asset is then used).
    pub config: PathBuf,
    /// schema v2 position/size store.
    pub state: PathBuf,
    /// The desktop directory whose contents become icons.
    pub desktop_dir: PathBuf,
}

impl Paths {
    pub fn resolve(config: Option<&Path>, desktop_dir: Option<&Path>) -> Result<Self> {
        let config = match config {
            Some(p) => p.to_path_buf(),
            None => default_config_file().ok_or_else(|| {
                Error::Config("no $XDG_CONFIG_HOME and no $HOME to put config.toml in".into())
            })?,
        };
        let state = state_file()?;
        let desktop_dir = match desktop_dir {
            Some(p) => p.to_path_buf(),
            None => xdg_desktop_dir(),
        };
        Ok(Self {
            config,
            state,
            desktop_dir,
        })
    }
}

/// `$XDG_CONFIG_HOME/driftwm-desktop/config.toml`, else the first hit in
/// `$XDG_CONFIG_DIRS`, else `$HOME/.config/...`.
pub fn default_config_file() -> Option<PathBuf> {
    let home = dirs::home_dir();
    let primary = dirs::config_dir().map(|d| d.join("driftwm-desktop").join("config.toml"));
    if let Some(p) = &primary {
        if p.exists() {
            return Some(p.clone());
        }
    }
    if let Some(dirs) = std::env::var_os("XDG_CONFIG_DIRS") {
        for dir in std::env::split_paths(&dirs) {
            let cand = dir.join("driftwm-desktop").join("config.toml");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    primary.or_else(|| {
        home.map(|h| {
            h.join(".config")
                .join("driftwm-desktop")
                .join("config.toml")
        })
    })
}

/// The file that would be written by `config init`, i.e. the XDG_CONFIG_HOME one even
/// when the user is currently served by an XDG_CONFIG_DIRS drop-in.
pub fn user_config_file() -> Option<PathBuf> {
    dirs::config_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
        .map(|d| d.join("driftwm-desktop").join("config.toml"))
}

/// Where the state file lives. This only *names* the directory — resolving a path must
/// not have side effects, or `config check` and `--dry-run` cannot run anywhere the home
/// directory is read-only. The writers (`PositionStore::save`, the launch counters) create
/// it when they have something to put there.
fn state_home() -> Result<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("state")))
        .ok_or_else(|| Error::Config("no $XDG_STATE_HOME and no $HOME".into()))
}

pub fn state_file() -> Result<PathBuf> {
    Ok(state_home()?.join("driftwm-desktop.json"))
}

/// `$XDG_DESKTOP_DIR`, else `~/.config/user-dirs.dirs`, else `~/Desktop`.
pub fn xdg_desktop_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("XDG_DESKTOP_DIR").filter(|s| !s.is_empty()) {
        return expand_home(&v.to_string_lossy());
    }
    if let Some(cfg) = dirs::config_dir() {
        if let Ok(text) = std::fs::read_to_string(cfg.join("user-dirs.dirs")) {
            if let Some(p) = parse_user_dirs_desktop(&text) {
                return expand_home(&p);
            }
        }
    }
    dirs::home_dir()
        .map(|h| h.join("Desktop"))
        .unwrap_or_else(|| PathBuf::from("/Desktop"))
}

/// Pull `XDG_DESKTOP_DIR="..."` out of a `user-dirs.dirs` document.
fn parse_user_dirs_desktop(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("XDG_DESKTOP_DIR=") {
            let v = rest.trim().trim_matches('"').trim_matches('\'');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Expand the two ways a user directory gets written. `user-dirs.dirs` spells it
/// `XDG_DESKTOP_DIR="$HOME/Pulpit"` — a literal `$HOME`, not a tilde — and `~` is what
/// people type into a config file. Neither is a directory name, and taking either of them
/// literally means the desktop is "empty" on every machine that renamed its Desktop folder.
fn expand_home(raw: &str) -> PathBuf {
    let s = raw.trim();
    let rest = s
        .strip_prefix("~/")
        .or_else(|| s.strip_prefix("$HOME/"))
        .or_else(|| s.strip_prefix("${HOME}/"));
    if let Some(rest) = rest {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    if s == "~" || s == "$HOME" || s == "${HOME}" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    PathBuf::from(s)
}

/// `[desktop]` — behaviour knobs, not state. Anything per-item lives in the state file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DesktopSettings {
    /// `"auto"` or any locale code; `--lang` wins over this.
    pub lang: String,
    /// Preset for items with no per-item override.
    pub icon_size: IconSize,
    /// GTK's own drag threshold is tuned by this (D9 step 2).
    pub drag_threshold_px: i32,
    /// A tracked window quiet for this long has finished moving (§5.2).
    pub commit_idle_ms: u64,
    /// Write the state file after this much quiet, at most.
    pub save_debounce_ms: u64,
    /// Second launch of the same item inside this window is suppressed.
    pub launch_debounce_ms: u64,
    /// Dotfiles on the desktop: skipped by default, like every other desktop.
    pub show_hidden: bool,
    /// Last resort for `open_terminal_here` after the portal and `$TERMINAL`.
    pub terminal: String,
    /// `[desktop] icon_theme` overrides the system theme for icon lookup. Empty follows
    /// the system — and `ui::theme` is what reads the system, since GTK 4 cannot.
    pub icon_theme: String,
    /// Widget theme to name to GTK. Must ship `gtk-4.0/gtk.css` to be used at all.
    pub gtk_theme: String,
    /// Force the dark variant. `None` follows the system, which means the GTK settings
    /// file, KDE's colour scheme and finally the desktop portal.
    pub prefer_dark: Option<bool>,
    /// How much of a backing plate to paint behind every icon, 0.0 to 1.0. Zero is the
    /// default and the historic behaviour: an icon is text and a picture floating on the
    /// canvas, with nothing behind it. Some wallpapers make a label unreadable, and the fix
    /// is a plate at low alpha — which is why this is an alpha of `@theme_bg_color`, the
    /// colour the theme gives right-click menu popovers, rather than a colour of our own: a
    /// light palette gets a pale plate, a dark one a dark plate, and neither needs a theme.
    pub icon_backing: f64,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            lang: "auto".into(),
            icon_size: IconSize::Md,
            drag_threshold_px: 4,
            commit_idle_ms: 200,
            save_debounce_ms: 300,
            launch_debounce_ms: 800,
            show_hidden: false,
            terminal: String::new(),
            icon_theme: String::new(),
            gtk_theme: String::new(),
            prefer_dark: None,
            icon_backing: 0.0,
        }
    }
}

/// `[grid]` — the camera-anchored grid. Canvas units are zoom-invariant, so there is
/// no scale factor anywhere near these numbers (§5.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GridSettings {
    pub columns: usize,
    /// `[x, y]` between slots, canvas units.
    pub spacing: [i32; 2],
    /// Top-left slot's offset from the camera centre, Y-up.
    pub origin: [i32; 2],
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            columns: 8,
            spacing: [140, 100],
            origin: [-350, 250],
        }
    }
}

/// `[menu]` — how far the menu engine may recurse and what it renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MenuSettings {
    pub max_depth: usize,
    pub show_icons: bool,
    #[serde(default)]
    pub apps: AppsSettings,
}

impl Default for MenuSettings {
    fn default() -> Self {
        Self {
            max_depth: 4,
            show_icons: true,
            apps: AppsSettings::default(),
        }
    }
}

/// `[menu.apps]` — the dynamic `apps` submenu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AppsSettings {
    /// Empty means every category.
    pub categories: Vec<String>,
    pub limit: usize,
    pub show_icon: bool,
    /// `PopoverMenu`'s type-ahead entry, when the surface supports one.
    pub filter_key: bool,
}

impl Default for AppsSettings {
    fn default() -> Self {
        Self {
            categories: Vec::new(),
            limit: 25,
            show_icon: true,
            filter_key: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_dirs_desktop_parsing() {
        let text = r#"
# comment
XDG_DOCUMENTS_DIR="$HOME/Documents"
XDG_DESKTOP_DIR="$HOME/Pulpit"
"#;
        assert_eq!(
            parse_user_dirs_desktop(text).as_deref(),
            Some("$HOME/Pulpit")
        );
        assert_eq!(parse_user_dirs_desktop("XDG_DESKTOP_DIR=").as_deref(), None);
        assert_eq!(parse_user_dirs_desktop(""), None);
    }

    #[test]
    fn a_user_directory_spelled_with_home_reaches_the_home_directory() {
        // The shape `~/.config/user-dirs.dirs` actually contains, from `xdg-user-dir
        // DESKTOP` on a Polish desktop: the value is the literal text "$HOME/Pulpit".
        let home = dirs::home_dir().expect("a home directory in order to test this");
        assert_eq!(expand_home("$HOME/Pulpit"), home.join("Pulpit"));
        assert_eq!(expand_home("${HOME}/Pulpit"), home.join("Pulpit"));
        assert_eq!(expand_home("~/Pulpit"), home.join("Pulpit"));
        assert_eq!(expand_home("$HOME"), home);
        // Something already absolute, or something relative on purpose, is left alone.
        assert_eq!(
            expand_home("/home/other/Desktop"),
            PathBuf::from("/home/other/Desktop")
        );
        assert_eq!(expand_home("./somewhere"), PathBuf::from("./somewhere"));
    }

    #[test]
    fn settings_defaults_match_the_plan() {
        let d = DesktopSettings::default();
        assert_eq!(d.icon_size, IconSize::Md);
        assert_eq!(d.commit_idle_ms, 200);
        assert_eq!(d.save_debounce_ms, 300);
        assert_eq!(d.launch_debounce_ms, 800);
        assert!(!d.show_hidden);
        let g = GridSettings::default();
        assert_eq!(
            (g.columns, g.spacing, g.origin),
            (8, [140, 100], [-350, 250])
        );
        assert_eq!(MenuSettings::default().max_depth, 4);
    }

    #[test]
    fn unknown_setting_keys_are_rejected() {
        let err = toml::from_str::<DesktopSettings>("[desktop]\nicon_sizes = \"lg\"\n")
            .or_else(|_| toml::from_str::<DesktopSettings>("icon_sizes = \"lg\""))
            .unwrap_err();
        assert!(err.message().contains("icon_sizes"), "{err}");
    }
}
