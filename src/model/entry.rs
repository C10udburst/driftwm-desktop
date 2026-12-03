//! `.desktop` launcher parsing (§12: `parser.py` → here).
//!
//! The format itself is read by GLib's `gtk4::glib::KeyFile` — the same parser GIO uses — so
//! grouped keys, escaping and `[Name[pl]]` localisation behave like everywhere else.
//! What we add is the `Actions=` walk and the `Exec=` field-code stripper, plus the
//! portal-free launch path (`gtk4::gio::AppInfo` when the file is installed, plain spawn when
//! it is a loose file on the desktop).

use std::path::Path;

use gtk4::glib::KeyFile;

use crate::error::{Error, Result};

/// One `[Desktop Action <id>]` group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    /// The raw `Exec=` line, kept for logging and for `%`-code-aware launches.
    pub exec: Option<String>,
    /// `exec` with quotes resolved and field codes (`%u`, `%F`, …) dropped.
    pub argv: Vec<String>,
    pub icon: Option<String>,
}

/// A parsed `[Desktop Entry]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Launcher {
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    /// `Icon=` — a themed name or an absolute path.
    pub icon: Option<String>,
    pub exec: Option<String>,
    pub argv: Vec<String>,
    pub actions: Vec<DesktopAction>,
    pub mime_types: Vec<String>,
    pub categories: Vec<String>,
    pub url: Option<String>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub type_: String,
}

const GROUP: &str = "Desktop Entry";

/// Read a `.desktop` file. `lang` picks the `[Name[lang]]` variant; a miss falls back
/// to the unlocalised key, like every other desktop.
pub fn load(path: &Path, lang: &str) -> Result<Launcher> {
    let kf = KeyFile::new();
    // `KEEP_TRANSLATIONS`, and not by preference: with `NONE`, GLib throws away every
    // `Name[xx]` whose locale the process is not already running in, so a Polish launcher
    // on an English machine has no translation left to find. Ask for them all and pick
    // the language ourselves.
    kf.load_from_file(path, gtk4::glib::KeyFileFlags::KEEP_TRANSLATIONS)
        .map_err(|e| Error::other(format!("parse {}: {e}", path.display())))?;
    Ok(from_keyfile(&kf, lang))
}

/// Split out from `load` so a test can hand it a `KeyFile` built from a string.
pub fn from_keyfile(kf: &KeyFile, lang: &str) -> Launcher {
    // `Name[<lang>]` first, asked for by name. GLib's own `locale_string` consults the
    // process's locale variants, so on a machine without the locale installed it answers
    // with the unlocalised value — and a `Name[pl]` sitting in the file is not something
    // to miss because the C library has never heard of Polish.
    let trimmed = |k: &str| {
        kf.string(GROUP, k)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let string = |key: &str| -> Option<String> {
        trimmed(&format!("{key}[{lang}]"))
            .or_else(|| {
                let base = lang.split(['.', '@', '_']).next().unwrap_or(lang);
                let prefixed = format!("{key}[{base}");
                let keys = kf.keys(GROUP).unwrap_or_default();
                keys.iter()
                    .filter(|k| k.starts_with(prefixed.as_str()))
                    .find_map(|k| trimmed(k))
            })
            .or_else(|| trimmed(key))
    };
    let flag = |key: &str| kf.boolean(GROUP, key).unwrap_or(false);
    let list = |key: &str| -> Vec<String> {
        kf.string_list(GROUP, key)
            .map(|v| v.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    };

    let exec = string("Exec");
    let mut out = Launcher {
        // No Name means the file's own name, which is what a desktop shows anyway.
        name: string("Name").unwrap_or_default(),
        generic_name: string("GenericName"),
        comment: string("Comment"),
        icon: string("Icon"),
        url: string("URL"),
        terminal: flag("Terminal"),
        no_display: flag("NoDisplay"),
        hidden: flag("Hidden"),
        type_: string("Type").unwrap_or_else(|| "Application".into()),
        mime_types: list("MimeType"),
        categories: list("Categories"),
        exec: exec.clone(),
        argv: exec.as_deref().map(exec_argv).unwrap_or_default(),
        ..Default::default()
    };

    let action_ids: Vec<String> = string("Actions")
        .map(|a| {
            a.split(';')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    for id in action_ids {
        let group = format!("Desktop Action {id}");
        if !kf.has_group(&group) {
            continue;
        }
        let name = kf
            .locale_string(&group, "Name", Some(lang))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| kf.string(&group, "Name").ok().map(|s| s.to_string()))
            .unwrap_or_else(|| id.clone());
        let exec = kf
            .string(&group, "Exec")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let icon = kf
            .string(&group, "Icon")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let argv = exec.as_deref().map(exec_argv).unwrap_or_default();
        out.actions.push(DesktopAction {
            id,
            name,
            exec,
            argv,
            icon,
        });
    }
    out
}

/// Tokenise an `Exec=` line the way the desktop-file spec asks: quoting, then the
/// `\s \n \t \\ \"` escapes inside and outside quotes.
pub fn tokenize_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                has = true;
                while let Some(c) = chars.next() {
                    if c == '"' {
                        break;
                    }
                    if c == '\\' {
                        match chars.next() {
                            Some('n') => cur.push('\n'),
                            Some('t') => cur.push('\t'),
                            Some('r') => cur.push('\r'),
                            Some('s') => cur.push(' '),
                            Some(other) => cur.push(other),
                            None => break,
                        }
                    } else {
                        cur.push(c);
                    }
                }
            }
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            '\\' => {
                has = true;
                match chars.next() {
                    Some('n') => cur.push('\n'),
                    Some('t') => cur.push('\t'),
                    Some('r') => cur.push('\r'),
                    Some('s') => cur.push(' '),
                    Some(other) => cur.push(other),
                    None => cur.push('\\'),
                }
            }
            c => {
                has = true;
                cur.push(c);
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// Drop the desktop field codes (`%u %U %f %F %d %D %n %N %i %c %k %v`) — a loose
/// launcher on a desktop has no URI to hand the app, and passing a literal `%u` through
/// is worse than passing nothing.
pub fn strip_field_codes(tokens: Vec<String>) -> Vec<String> {
    tokens
        .into_iter()
        .filter(|t| {
            !(t.starts_with('%')
                && t.len() == 2
                && matches!(t.chars().nth(1), Some(c) if "uUfFdDnNICKkv%".contains(c)))
        })
        .collect()
}

/// `Exec=` line → argv, ready to `spawn`.
pub fn exec_argv(exec: &str) -> Vec<String> {
    strip_field_codes(tokenize_exec(exec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kf(text: &str) -> KeyFile {
        let kf = KeyFile::new();
        // Same rule as `load`: locale variants survive only when asked for.
        kf.load_from_data(text, gtk4::glib::KeyFileFlags::KEEP_TRANSLATIONS)
            .unwrap();
        kf
    }

    const SAMPLE: &str = r#"
[Desktop Entry]
Type=Application
Name=DriftWM Docs
Name[pl]=Dokumentacja DriftWM
GenericName=Docs
Icon=text-html
Exec=xdg-open https://example.com %u
Terminal=false
MimeType=x-scheme-handler/https;
Actions=Issues;Discussions;

[Desktop Action Issues]
Name=Issues
Name[pl]=Problemy
Exec=xdg-open https://example.com/issues

[Desktop Action Discussions]
Name=Discussions
Exec=xdg-open https://example.com/discussions
"#;

    #[test]
    fn parses_names_icon_and_actions() {
        let l = from_keyfile(&kf(SAMPLE), "en");
        assert_eq!(l.name, "DriftWM Docs");
        assert_eq!(l.icon.as_deref(), Some("text-html"));
        assert_eq!(l.argv, vec!["xdg-open", "https://example.com"]);
        assert_eq!(l.actions.len(), 2);
        assert_eq!(l.actions[0].id, "Issues");
        assert_eq!(l.actions[0].argv[1], "https://example.com/issues");
        assert_eq!(l.mime_types, vec!["x-scheme-handler/https"]);
        assert!(!l.terminal);
    }

    #[test]
    fn localised_names_follow_the_language_and_fall_back() {
        let pl = from_keyfile(&kf(SAMPLE), "pl");
        assert_eq!(pl.name, "Dokumentacja DriftWM");
        assert_eq!(pl.actions[0].name, "Problemy");
        // The action without a Name[pl] keeps the English one, as every desktop does.
        assert_eq!(pl.actions[1].name, "Discussions");
        assert_eq!(from_keyfile(&kf(SAMPLE), "de").name, "DriftWM Docs");
    }

    #[test]
    fn a_launcher_without_a_name_has_no_display_name() {
        let l = from_keyfile(&kf("[Desktop Entry]\nType=Application\nExec=true\n"), "en");
        assert_eq!(l.name, "");
    }

    #[test]
    fn tokenizer_handles_quotes_and_escapes() {
        assert_eq!(
            tokenize_exec(r#"sh -c "echo hello   world"  b"#),
            vec!["sh", "-c", "echo hello   world", "b"]
        );
        assert_eq!(
            tokenize_exec(r#"prog --fmt=a\sb --x="tab\there""#),
            vec!["prog", "--fmt=a b", "--x=tab\there"]
        );
        assert_eq!(tokenize_exec("   "), Vec::<String>::new());
    }

    #[test]
    fn field_codes_are_dropped_but_percent_in_an_argument_survives() {
        assert_eq!(
            strip_field_codes(vec!["nvim".into(), "%u".into(), "100%".into(), "%F".into()]),
            vec!["nvim", "100%"]
        );
        assert_eq!(exec_argv("fmt -c %s file"), vec!["fmt", "-c", "%s", "file"]);
    }

    #[test]
    fn missing_file_is_an_error_not_a_panic() {
        assert!(load(Path::new("/no/such/thing.desktop"), "en").is_err());
    }

    #[test]
    fn url_link_files_are_recognised() {
        let l = from_keyfile(
            &kf("[Desktop Entry]\nType=Link\nName=Home\nURL=https://example.org\n"),
            "en",
        );
        assert_eq!(l.type_, "Link");
        assert_eq!(l.url.as_deref(), Some("https://example.org"));
    }
}
