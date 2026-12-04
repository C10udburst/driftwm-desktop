//! The menu part of the config file: entries, the `when` grammar, the
//! `exec`/`argv` command forms, and the strict-but-local validation.
//!
//! Validation never aborts startup: an unknown action id, a submenu cycle, a submenu
//! deeper than `max_depth`, or an unknown `%`-code drops *that one entry* and reports
//! an error naming its index and path (`desktop_menu[7].menu = "nope": unknown menu`).
//! `driftwm-desktop config check` prints every one of them and exits non-zero.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{DesktopSettings, GridSettings, MenuSettings};
use crate::error::{Error, Result};
use crate::menu::builtin::{dynamic_of, Builtin};

/// A label, either a plain string or a table of per-language strings:
/// `label = "Nowy folder"` / `label = { en = "New Folder", pl = "Nowy folder" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Label {
    Plain(String),
    Localised(BTreeMap<String, String>),
}

impl Label {
    /// Pick `lang`, then its base tag (`pl` from `pl-PL`), then English, then anything.
    pub fn resolve(&self, lang: &str) -> Option<&str> {
        match self {
            Label::Plain(s) => Some(s.as_str()),
            Label::Localised(map) => {
                let base = lang.split(['-', '_']).next().unwrap_or(lang);
                map.get(lang)
                    .or_else(|| map.get(base))
                    .or_else(|| map.get("en"))
                    .or_else(|| map.values().next())
                    .map(String::as_str)
            }
        }
    }
}

/// The conditions a row's `when` is tested against. A condition that does not hold means the
/// row is not drawn at all — there is no insensitive-row state in this desktop, and `when =
/// "clip"` is how "Paste, when there is something to paste" is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Always,
    /// Target is a file.
    File,
    /// Target is a directory.
    Dir,
    /// Menu was opened on the desktop, i.e. with no target item.
    Desktop,
    /// The clipboard holds something we can paste.
    Clip,
    /// A desktop item is selected/focused.
    Selected,
    /// Never — the way to keep a config row around but switched off.
    Never,
}

impl Condition {
    pub fn parse(s: &str) -> Option<Condition> {
        Some(match s {
            "always" => Condition::Always,
            "file" => Condition::File,
            "dir" => Condition::Dir,
            "desktop" => Condition::Desktop,
            "clip" => Condition::Clip,
            "selected" => Condition::Selected,
            "never" => Condition::Never,
            _ => return None,
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            Condition::Always => "always",
            Condition::File => "file",
            Condition::Dir => "dir",
            Condition::Desktop => "desktop",
            Condition::Clip => "clip",
            Condition::Selected => "selected",
            Condition::Never => "never",
        }
    }
}

/// One `[[desktop_menu]]` / `[[icon_menu]]` / `[[menus.<name>]]` table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Entry {
    pub action: Option<String>,
    pub label: Option<Label>,
    /// freedesktop icon name (or an absolute path, resolved by `IconTheme`).
    pub icon: Option<String>,
    /// The one condition a row answers to: false and the row is *not drawn*.
    ///
    /// There is no insensitive-row state in this desktop, and there used to be a key for it.
    /// A row that cannot be used should not be in the way: "Paste" sitting there greyed out
    /// over an empty clipboard is a line the person reads and dismisses on every open, and
    /// `when = "clip"` says the same thing by not being there.
    #[serde(rename = "when")]
    pub when: Option<String>,
    /// Run through `sh -c`, detached and unawaited (§9.4).
    pub exec: Option<String>,
    /// Shell-free form.
    pub argv: Option<Vec<String>>,
    /// Working directory for `exec`/`argv`; defaults to the desktop dir.
    pub cwd: Option<String>,
    /// Bounds the *logging* of the child, never the UI.
    pub timeout_sec: Option<u64>,
    /// A dynamic submenu name or a `[menus.<name>]` key.
    pub menu: Option<String>,
    pub separator: bool,
}

impl Entry {
    /// True for a row that draws nothing: no action, no command, no submenu, no header,
    /// not even a separator. Such an entry is a typo, and says so at load.
    fn is_blank(&self) -> bool {
        !self.separator
            && self.action.is_none()
            && self.exec.is_none()
            && self.argv.is_none()
            && self.menu.is_none()
            && self.label.is_none()
    }

    fn content_keys(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.action.is_some() {
            v.push("action");
        }
        if self.exec.is_some() {
            v.push("exec");
        }
        if self.argv.is_some() {
            v.push("argv");
        }
        if self.menu.is_some() {
            v.push("menu");
        }
        if self.separator {
            v.push("separator");
        }
        v
    }
}

/// Which tree a build starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    Desktop,
    Icon,
}

impl Root {
    pub fn key(self) -> &'static str {
        match self {
            Root::Desktop => "desktop_menu",
            Root::Icon => "icon_menu",
        }
    }
}

/// The whole config file: the three settings tables and the menu trees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[derive(Default)]
pub struct ConfigFile {
    #[serde(default)]
    pub desktop: DesktopSettings,
    #[serde(default)]
    pub grid: GridSettings,
    #[serde(default)]
    pub menu: MenuSettings,
    #[serde(default)]
    pub desktop_menu: Vec<Entry>,
    #[serde(default)]
    pub icon_menu: Vec<Entry>,
    /// Named submenus: `[[menus.views]]` is reached with `menu = "views"`.
    #[serde(default)]
    pub menus: BTreeMap<String, Vec<Entry>>,
}

/// One dropped entry, with the path the user can grep for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

/// The `%`-codes expanded before a command is spawned.
pub const PLACEHOLDERS: &[&str] = &[
    "path", "file", "name", "dir", "desktop", "canvas_x", "canvas_y", "screen_x", "screen_y",
    "output", "zoom", "uri",
];

impl ConfigFile {
    /// Read the config file, or the compiled-in default when it does not exist.
    ///
    /// The second value is whether the file was there — a caller that *creates* it (the daemon,
    /// `config-init`) wants to know it would have overwritten a person's work.
    pub fn load(path: &Path) -> Result<(ConfigFile, bool)> {
        if !path.exists() {
            let f = Self::from_toml_str(super::default::MENU_DEFAULT, Path::new("<default>"))?;
            return Ok((f, false));
        }
        let text = std::fs::read_to_string(path).map_err(|e| Error::io("read config", e))?;
        Ok((Self::from_toml_str(&text, path)?, true))
    }

    /// Write the compiled-in defaults, atomically, and say whether this call created the file.
    ///
    /// Temp file in the same directory then `rename`, so a crash mid-write cannot leave a half
    /// config that the next run refuses to parse.
    pub fn write_default(path: &Path) -> Result<bool> {
        if path.exists() {
            return Ok(false);
        }
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(dir) = dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| Error::io("create the config directory", e))?;
        }
        let tmp = path.with_extension("toml.new");
        std::fs::write(&tmp, super::default::MENU_DEFAULT)
            .map_err(|e| Error::io("write the config", e))?;
        std::fs::rename(&tmp, path).map_err(|e| Error::io("move the new config into place", e))?;
        Ok(true)
    }

    /// The config the desktop runs on: read from the file, having first written the defaults
    /// into it if nothing was there.
    ///
    /// There are two reasons to create rather than silently assume. A person looking for the
    /// file at the moment they first meet the desktop finds it, and the watched path is a real
    /// path — so the file the watcher reloads, the file `config-check` validates, and the file
    /// the menus came from are one and the same thing. A directory that will not take the file
    /// is not fatal: the defaults stay in memory and the log says so once, because a read-only
    /// `/etc`-style config is a legitimate way to run and not a reason to refuse to draw.
    pub fn load_creating(path: &Path) -> Result<(ConfigFile, bool)> {
        if !path.exists() {
            match Self::write_default(path) {
                Ok(true) => tracing::info!(
                    "wrote the built-in menus to {}; edit it to change them",
                    path.display()
                ),
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    "{} could not be created ({e}); running on the built-in defaults, \
                     which no file will override",
                    path.display()
                ),
            }
        }
        Self::load(path)
    }

    pub fn from_toml_str(text: &str, path: &Path) -> Result<ConfigFile> {
        toml::from_str::<ConfigFile>(text).map_err(|source| Error::Toml {
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn entries(&self, root: Root) -> &[Entry] {
        match root {
            Root::Desktop => &self.desktop_menu,
            Root::Icon => &self.icon_menu,
        }
    }

    /// Every problem in the file, from both roots and from every named submenu.
    pub fn validate(&self) -> Vec<ValidationError> {
        let mut errs = Vec::new();
        for root in [Root::Desktop, Root::Icon] {
            self.walk(
                root.key(),
                self.entries(root),
                1,
                &mut vec![root.key().to_string()],
                &mut errs,
            );
        }
        // Named menus are checked too, so an orphaned table's typo still surfaces.
        for (name, entries) in &self.menus {
            self.walk(
                &format!("menus.{name}"),
                entries,
                1,
                &mut vec![format!("menus.{name}")],
                &mut errs,
            );
        }
        errs
    }

    fn walk(
        &self,
        path: &str,
        entries: &[Entry],
        depth: usize,
        stack: &mut Vec<String>,
        errs: &mut Vec<ValidationError>,
    ) {
        for (i, e) in entries.iter().enumerate() {
            let at = format!("{path}[{i}]");
            self.check_entry(e, &at, errs);
            let Some(target) = e.menu.as_deref() else {
                continue;
            };
            if dynamic_of(target).is_some() {
                continue;
            }
            if target == Root::Desktop.key() || target == Root::Icon.key() {
                errs.push(ValidationError {
                    path: at,
                    message: format!("menu = \"{target}\" is a root menu, not a submenu"),
                });
                continue;
            }
            let Some(child) = self.menus.get(target) else {
                errs.push(ValidationError {
                    path: at.clone(),
                    message: format!("menu = \"{target}\": unknown menu"),
                });
                continue;
            };
            let child_path = format!("menus.{target}");
            if stack.contains(&child_path) {
                errs.push(ValidationError {
                    path: at,
                    message: format!(
                        "menu = \"{target}\": submenu cycle ({} -> {target})",
                        stack.join(" -> ")
                    ),
                });
                continue;
            }
            if depth + 1 > self.menu.max_depth {
                errs.push(ValidationError {
                    path: at,
                    message: format!(
                        "submenu depth {} exceeds [menu] max_depth {}",
                        depth + 1,
                        self.menu.max_depth
                    ),
                });
                continue;
            }
            stack.push(child_path);
            self.walk(&format!("{at}.menu"), child, depth + 1, stack, errs);
            stack.pop();
        }
    }

    fn check_entry(&self, e: &Entry, at: &str, errs: &mut Vec<ValidationError>) {
        if e.is_blank() {
            errs.push(ValidationError {
                path: at.to_string(),
                message: "empty entry: needs one of action, exec, argv, menu, separator, label"
                    .into(),
            });
            return;
        }
        let keys = e.content_keys();
        if keys.len() > 1 {
            errs.push(ValidationError {
                path: at.to_string(),
                message: format!("takes one of {} at a time", keys.join(", ")),
            });
        }
        if let Some(a) = e.action.as_deref() {
            if Builtin::parse(a).is_none() {
                errs.push(ValidationError {
                    path: at.to_string(),
                    message: format!("action = \"{a}\": unknown built-in id"),
                });
            }
        }
        for (key, raw) in [("when", e.when.as_deref())] {
            if let Some(v) = raw {
                if Condition::parse(v).is_none() {
                    errs.push(ValidationError {
                        path: at.to_string(),
                        message: format!(
                            "{key} = \"{v}\": expected always|file|dir|desktop|clip|selected|never"
                        ),
                    });
                }
            }
        }
        if let Some(x) = e.exec.as_deref() {
            unknown_placeholders(x, at, "exec", errs);
        }
        for a in e.argv.iter().flatten() {
            unknown_placeholders(a, at, "argv", errs);
        }
        if let Some(c) = e.cwd.as_deref() {
            unknown_placeholders(c, at, "cwd", errs);
        }
        if e.exec.is_some() && e.argv.is_some() {
            // Reported above as "takes one of exec, argv"; both set is a config bug.
        }
    }
}

/// Flag `%typo` while the message can still name the row that holds it. `%%` is a
/// literal percent; anything else after `%` must be a known code.
fn unknown_placeholders(text: &str, at: &str, key: &str, errs: &mut Vec<ValidationError>) {
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != '%' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&'%') {
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == '_') {
            j += 1;
        }
        let name: String = bytes[i + 1..j].iter().collect();
        if name.is_empty() {
            // A trailing `%` or `% `: not a code, leave it to the shell.
            i += 1;
            continue;
        }
        if !PLACEHOLDERS.contains(&name.as_str()) {
            errs.push(ValidationError {
                path: at.to_string(),
                message: format!("{key}: unknown %-code %{name}"),
            });
        }
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_run_writes_the_file_it_then_reads() {
        // The daemon creates the config, so the watched path, the path `config-check` validates
        // and the path the menus came from are one thing rather than three. And it must not do
        // it twice: a person's edited menus are not ours to overwrite on the next start.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("dw-cfg-{nonce}"));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("driftwm-desktop").join("config.toml");

        let (cfg, from_user) = ConfigFile::load_creating(&path).expect("the first run");
        assert!(path.exists(), "the file is created, not assumed");
        assert!(from_user, "and it is read back off the disk");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            crate::config::default::MENU_DEFAULT
        );
        assert!(!cfg.desktop_menu.is_empty(), "the defaults have rows");

        // Second run, with their own edit in place: the file wins, as it always did.
        std::fs::write(&path, "[desktop]\nlang = \"pl\"\n").unwrap();
        let (cfg, from_user) = ConfigFile::load_creating(&path).expect("the second run");
        assert!(from_user);
        assert_eq!(cfg.desktop.lang, "pl");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_will_not_take_the_file_is_not_fatal() {
        // A read-only config location is a legitimate way to run. The defaults stay in memory
        // and the run continues; refusing to draw would be the bug.
        use std::os::unix::fs::PermissionsExt;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() + 1)
            .unwrap_or(1);
        let dir = std::env::temp_dir().join(format!("dw-cfg-ro-{nonce}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let path = dir.join("driftwm-desktop").join("config.toml");

        let (cfg, from_user) = ConfigFile::load_creating(&path)
            .expect("an unwritable config directory does not stop the desktop");
        assert!(!from_user);
        assert!(!cfg.desktop_menu.is_empty());

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn parse(text: &str) -> ConfigFile {
        ConfigFile::from_toml_str(text, Path::new("<test>")).unwrap()
    }

    #[test]
    fn default_asset_is_valid_and_drives_both_menus() {
        let (cfg, _) = ConfigFile::load(Path::new("/nonexistent/config.toml")).unwrap();
        assert!(!cfg.desktop_menu.is_empty(), "desktop menu from the asset");
        assert!(!cfg.icon_menu.is_empty(), "icon menu from the asset");
        let errs = cfg.validate();
        assert!(
            errs.is_empty(),
            "shipped default must validate clean: {errs:#?}"
        );
    }

    /// Two guarantees, because the catalogue is now two things: the English string that
    /// is linked in and must never be short a key, and whatever `assets/locales/*.json`
    /// ships beside it, which is data and rots quietly if nobody checks.
    #[test]
    fn every_builtin_id_has_a_label_in_english_and_in_every_shipped_file() {
        let keys: Vec<&str> = crate::menu::builtin::ALL
            .iter()
            .map(|b| b.label_key())
            .collect();
        let english: BTreeMap<String, String> =
            serde_json::from_str(crate::config::default::LOCALES[0].1).unwrap();
        for key in &keys {
            assert!(english.contains_key(*key), "English is missing {key}");
        }
        assert_eq!(
            crate::config::default::LOCALES
                .iter()
                .map(|(l, _)| *l)
                .collect::<Vec<_>>(),
            vec!["en"],
            "only the fallback language is compiled in"
        );

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/locales");
        let mut shipped = 0;
        for entry in std::fs::read_dir(&dir).expect("assets/locales") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            shipped += 1;
            let body = std::fs::read_to_string(&path).unwrap();
            let map: BTreeMap<String, String> = serde_json::from_str(&body)
                .unwrap_or_else(|e| panic!("{} is not valid JSON: {e}", path.display()));
            for key in &keys {
                assert!(
                    map.contains_key(*key),
                    "{} is missing {key}",
                    path.file_name().unwrap().to_string_lossy()
                );
            }
        }
        assert!(shipped >= 1, "the English file ships beside the binary too");
    }

    #[test]
    fn unknown_action_reports_its_index() {
        let cfg = parse(
            r#"
[[desktop_menu]]
action = "refresh"
[[desktop_menu]]
action = "nope"
"#,
        );
        let errs = cfg.validate();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].path, "desktop_menu[1]");
        assert!(errs[0].message.contains("unknown built-in id"));
    }

    #[test]
    fn unknown_menu_and_cycle_and_depth() {
        let cfg = parse(
            r#"
[[desktop_menu]]
menu = "nope"
[[menus.a]]
menu = "b"
[[menus.b]]
menu = "a"
"#,
        );
        let errs = cfg.validate();
        assert!(
            errs.iter().any(|e| e.message.contains("unknown menu")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.message.contains("submenu cycle")),
            "{errs:?}"
        );
    }

    #[test]
    fn depth_is_measured_from_the_root() {
        let cfg = parse(
            r#"
[menu]
max_depth = 2
[[desktop_menu]]
menu = "one"
[[menus.one]]
menu = "two"
[[menus.two]]
action = "refresh"
"#,
        );
        let errs = cfg.validate();
        assert!(
            errs.iter().any(|e| e.message.contains("max_depth")),
            "{errs:?}"
        );
    }

    #[test]
    fn placeholders_are_checked_before_any_shell_sees_them() {
        let cfg = parse(
            r#"
[[desktop_menu]]
label = "Bad"
exec = "driftwm msg move %cannvas_x %pat"
[[desktop_menu]]
label = "Good"
exec = "printf '100%% done %path'"
[[desktop_menu]]
label = "AlsoGood"
argv = ["alacritty", "--working-directory", "%desktop"]
cwd = "%dir"
"#,
        );
        let errs = cfg.validate();
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(errs.iter().all(|e| e.path == "desktop_menu[0]"), "{errs:?}");
        assert!(errs.iter().any(|e| e.message.contains("%cannvas_x")));
        assert!(errs.iter().any(|e| e.message.contains("%pat")));
    }

    #[test]
    fn when_takes_the_condition_words_and_nothing_else() {
        let cfg = parse(
            r#"
[[desktop_menu]]
action = "paste"
when = "clip"
[[desktop_menu]]
action = "paste"
when = "whenever"
"#,
        );
        assert_eq!(cfg.desktop_menu[0].when.as_deref(), Some("clip"));
        let errs = cfg.validate();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].path, "desktop_menu[1]");
    }

    #[test]
    fn labels_resolve_by_language() {
        let cfg = parse(
            r#"
[[desktop_menu]]
label = { en = "New Folder", pl = "Nowy folder" }
exec = "true"
[[desktop_menu]]
label = "Plain"
exec = "true"
"#,
        );
        let l = cfg.desktop_menu[0].label.clone().unwrap();
        assert_eq!(l.resolve("pl"), Some("Nowy folder"));
        assert_eq!(l.resolve("pl-PL"), Some("Nowy folder"));
        assert_eq!(l.resolve("de"), Some("New Folder"), "falls back to English");
        assert_eq!(
            cfg.desktop_menu[1].label.clone().unwrap().resolve("zz"),
            Some("Plain")
        );
    }

    #[test]
    fn separator_and_header_entries_are_valid() {
        let cfg = parse(
            r#"
[[desktop_menu]]
separator = true
[[desktop_menu]]
label = "Section header"
"#,
        );
        assert!(cfg.validate().is_empty());
    }

    #[test]
    fn two_content_keys_in_one_row_is_an_error() {
        let cfg = parse(
            r#"
[[desktop_menu]]
action = "refresh"
exec = "true"
"#,
        );
        let errs = cfg.validate();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].message.contains("action"));
    }

    #[test]
    fn a_stray_key_is_refused_at_parse_time() {
        let err = ConfigFile::from_toml_str(
            "[[desktop_menu]]\nacton = \"refresh\"\n",
            Path::new("<test>"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Toml { .. }));
    }
}
