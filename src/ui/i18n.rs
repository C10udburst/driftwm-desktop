//! UI strings. JSON catalogues, kept as data: a translation PR adds one string per key
//! and needs no code change, and a missing key falls back to English rather than to a
//! blank menu (acceptance criterion 13).
//!
//! `{key}` placeholders are substituted from the caller, so one string serves every
//! filename it is printed with.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// Loaded catalogues: `lang → key → string`, with the compiled-in defaults already in.
#[derive(Debug, Clone, Default)]
pub struct I18n {
    lang: String,
    maps: BTreeMap<String, BTreeMap<String, String>>,
}

impl I18n {
    /// The built-in English, then every `locales/*.json` on disk overriding and adding:
    /// `datadir` if one was given, then the tree the package installed, then the user's
    /// own. A translation is a file, so a new language never needs a rebuild.
    pub fn load(datadir: Option<&Path>) -> Self {
        let mut maps: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (lang, body) in crate::config::default::LOCALES {
            merge(&mut maps, lang, body);
        }
        for dir in locale_dirs(datadir) {
            read_dir_locales(&mut maps, &dir);
        }
        if !maps.contains_key("en") {
            tracing::warn!("the English catalogue is missing; menus will show raw keys");
        }
        Self {
            lang: detect("auto"),
            maps,
        }
    }

    pub fn set_lang(&mut self, lang: &str) {
        self.lang = detect(lang);
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    /// Keys this catalogue answers, for `status`.
    pub fn languages(&self) -> Vec<String> {
        self.maps.keys().cloned().collect()
    }

    /// Translate `key`, substituting `{name}` from `args`; falls back to English, then
    /// to the key itself so a missing translation is visible instead of invisible.
    pub fn tr(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self
            .maps
            .get(&self.lang)
            .and_then(|m| m.get(key))
            .or_else(|| self.maps.get("en").and_then(|m| m.get(key)))
            .cloned()
            .unwrap_or_else(|| key.to_string());
        if args.is_empty() {
            template
        } else {
            substitute(&template, args)
        }
    }

    /// True when the active language has this key — used to decide whether to warn.
    pub fn has(&self, key: &str) -> bool {
        self.maps
            .get(&self.lang)
            .map(|m| m.contains_key(key))
            .unwrap_or(false)
    }
}

/// Where catalogues live: the explicit `datadir`, then the tree the package installed
/// (`$DRIFTWM_DESKTOP_DATADIR`, else `$XDG_DATA_HOME`, else each `$XDG_DATA_DIRS`), then
/// `$XDG_CONFIG_HOME/driftwm-desktop/locales`, which is where a translation sits while it
/// is being written. Every one that exists is read, later files winning over earlier.
fn locale_dirs(datadir: Option<&Path>) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    if let Some(d) = datadir {
        push_tree(&mut out, d);
    }
    if let Some(d) = std::env::var_os("DRIFTWM_DESKTOP_DATADIR").filter(|v| !v.is_empty()) {
        push_tree(&mut out, std::path::Path::new(&d));
    }
    if let Some(d) = dirs::data_dir() {
        push_data(&mut out, &d);
    }
    if let Some(list) = std::env::var_os("XDG_DATA_DIRS") {
        for entry in std::env::split_paths(&list).filter(|e| !e.as_os_str().is_empty()) {
            push_data(&mut out, &entry);
        }
    }
    if let Some(d) = dirs::config_dir() {
        push_data(&mut out, &d);
    }
    // A source tree is its own datadir: `cargo run` and the tests see `assets/locales`
    // without anybody installing anything.
    push_locales(
        &mut out,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"),
    );
    out.retain(|p| p.is_dir());
    out
}

/// `<tree>/locales`, for a tree that already is the program's data tree.
fn push_locales(out: &mut Vec<std::path::PathBuf>, tree: &Path) {
    let p = tree.join("locales");
    if !out.contains(&p) {
        out.push(p);
    }
}

fn push_tree(out: &mut Vec<std::path::PathBuf>, tree: &Path) {
    push_locales(out, tree);
}

/// `<root>/driftwm-desktop/locales`, for one entry of an XDG data-dirs list.
fn push_data(out: &mut Vec<std::path::PathBuf>, root: &Path) {
    push_tree(out, &root.join("driftwm-desktop"));
}

/// Merge every `*.json` in `dir`, each named by its stem: `de.json` is German.
fn read_dir_locales(maps: &mut BTreeMap<String, BTreeMap<String, String>>, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                if !merge(maps, &stem, &text) {
                    tracing::warn!(path = %path.display(), "unreadable locale catalogue");
                }
            }
            Err(err) => tracing::warn!(path = %path.display(), "locale file: {err}"),
        }
    }
}

fn merge(into: &mut BTreeMap<String, BTreeMap<String, String>>, lang: &str, body: &str) -> bool {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let Some(obj) = parsed.as_object() else {
        return false;
    };
    let lang = lang.to_ascii_lowercase();
    let target = into.entry(lang.clone()).or_default();
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            target.insert(k.clone(), s.to_string());
        }
    }
    true
}

/// `{name}` → value. Unknown placeholders stay as written, so a bad catalogue string is
/// obvious in the UI rather than silently empty.
pub fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let bytes: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != '{' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if let Some(end) = bytes[i + 1..].iter().position(|&c| c == '}') {
            let name: String = bytes[i + 1..i + 1 + end].iter().collect();
            if let Some((_, value)) = args.iter().find(|(k, _)| *k == name) {
                out.push_str(value);
                i += end + 2;
                continue;
            }
        }
        out.push('{');
        i += 1;
    }
    out
}

/// `[desktop] lang` (or `--lang`) resolved against the environment. `auto` reads
/// `APP_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG`; any other code is taken as written, so
/// `--lang de` works with a `de.json` someone dropped in.
pub fn detect(setting: &str) -> String {
    // An explicit code is what the user wrote: `pl` means Polish, not "Polish from the
    // region the C library happens to be in".
    let setting = setting.trim();
    if !setting.is_empty() && !setting.eq_ignore_ascii_case("auto") {
        return base_tag(setting);
    }
    for var in ["APP_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() && v != "C" && v != "POSIX" {
                let tag = base_tag(&v);
                if tag != "c" {
                    return tag;
                }
            }
        }
    }
    "en".into()
}

fn base_tag(v: &str) -> String {
    // `pl_PL.UTF-8@euro` is Polish. The language subtag is all a locale file is ever
    // named by, and a region we have no file for must not become a miss for the language.
    v.trim()
        .split(['_', '.', '@'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i18n() -> I18n {
        let mut c = I18n::load(None);
        c.set_lang("en");
        c
    }

    #[test]
    fn english_is_compiled_in_and_a_file_adds_a_language() {
        // The binary carries the fallback language and nothing else: a translation that
        // lives in the text segment can only be fixed by recompiling it.
        let c = i18n();
        assert_eq!(c.tr("trash", &[]), "Move to Trash");
        let built_in = crate::config::default::LOCALES;
        assert_eq!(
            built_in.iter().map(|(l, _)| *l).collect::<Vec<_>>(),
            vec!["en"],
            "English alone is linked in"
        );

        // Everything else arrives as data, and is honoured the moment it is on disk.
        let dir = std::env::temp_dir().join(format!("dw-i18n-add-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("locales")).unwrap();
        std::fs::write(
            dir.join("locales/pl.json"),
            r#"{"trash": "Przenieś do kosza"}"#,
        )
        .unwrap();
        let mut pl = I18n::load(Some(&dir));
        pl.set_lang("pl");
        assert_eq!(pl.tr("trash", &[]), "Przenieś do kosza");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_keys_fall_back_to_english_then_to_the_key() {
        // A drop-in locale dir with one translated key: everything else must come back
        // in English, and a key nobody translated must stay visible as its own name.
        let dir = std::env::temp_dir().join(format!("dw-i18n-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("locales")).unwrap();
        std::fs::write(dir.join("locales/xx.json"), r#"{"trash": "Rosz"}"#).unwrap();
        let mut c = I18n::load(Some(&dir));
        c.set_lang("xx");
        assert_eq!(c.tr("trash", &[]), "Rosz");
        assert_eq!(
            c.tr("copy", &[]),
            "Copy",
            "untranslated key falls back to English"
        );
        assert_eq!(c.tr("no_such_key_at_all", &[]), "no_such_key_at_all");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every label the code asks for must exist in the built-in English, or the desktop
    /// prints the key itself — a dialog reading `rename_prompt` where a sentence belongs.
    /// That is not a translation gap, it is a missing entry in `en.json`, and it is
    /// catchable without running the UI.
    #[test]
    fn every_label_the_code_asks_for_exists_in_english() {
        let english = crate::config::default::LOCALES
            .iter()
            .find(|(lang, _)| *lang == "en")
            .map(|(_, body)| {
                serde_json::from_str::<BTreeMap<String, Value>>(body)
                    .expect("the built-in English is valid JSON")
            })
            .expect("English is compiled in");
        let mut missing: Vec<String> = Vec::new();
        for file in source_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
            let text = std::fs::read_to_string(&file).unwrap();
            // Test code invents keys to prove the fallback works.
            let text = match text.find("#[cfg(test)]") {
                Some(at) => text[..at].to_string(),
                None => text,
            };
            for key in tr_calls(&text) {
                if !english.contains_key(&key) {
                    missing.push(format!("{}: {key}", file.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "keys with no English entry ({}):\n{}",
            missing.len(),
            missing.join("\n")
        );
    }

    /// Every string literal inside a `tr( … )` call, tracking nesting so the conditional
    /// forms — `tr(if folder { "a" } else { "b" }, &[])` — are covered too.
    fn tr_calls(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let needle: Vec<char> = "tr(".chars().collect();
        let mut found = Vec::new();
        let mut i = 0;
        while i + needle.len() <= chars.len() {
            if chars[i..i + needle.len()] != needle[..] {
                i += 1;
                continue;
            }
            let mut depth = 1;
            let mut j = i + needle.len();
            while j < chars.len() && depth > 0 {
                match chars[j] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    // The arguments slice. `[("name", …)]` names a `{name}` hole in the
                    // sentence, not a catalogue key, so the scan stops at it.
                    '[' if depth == 1 => break,
                    '"' => {
                        let mut word = String::new();
                        j += 1;
                        while j < chars.len() && chars[j] != '"' {
                            if chars[j] != '\\' {
                                word.push(chars[j]);
                            }
                            j += 1;
                        }
                        if !word.is_empty()
                            && word
                                .chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                        {
                            found.push(word);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            i = j;
        }
        found
    }

    #[test]
    fn no_template_asks_for_a_value_the_code_cannot_supply() {
        // The About dialog shipped literal `{desktop}` text on screen because the call passed
        // no arguments to a template that names four of them. A catalogue and its call sites
        // are both text, so the cheap check is the honest one: every substitution a built-in
        // template mentions has to appear as a substitution somewhere in this crate.
        let mut source = String::new();
        for file in source_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
            if let Ok(text) = std::fs::read_to_string(&file) {
                source.push_str(&text);
            }
        }
        for (lang, body) in crate::config::default::LOCALES.iter() {
            let map: BTreeMap<String, Value> =
                serde_json::from_str(body).expect("a built-in catalogue is valid JSON");
            for (key, value) in map {
                let Some(text) = value.as_str() else { continue };
                for name in substitutions(text) {
                    assert!(
                        source.contains(&format!(r#"("{name}""#)),
                        "{lang}:{key} substitutes {{{name}}}, which nothing ever passes"
                    );
                }
            }
        }
    }

    /// The `{name}` fields of a template, in order of appearance, deduplicated.
    fn substitutions(text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '{' {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < chars.len() && chars[j] == '}' && j > i + 1 {
                let name: String = chars[i + 1..j].iter().collect();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
            i = j.max(i + 1);
        }
        out
    }

    fn source_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    out.extend(source_files(&path));
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        out
    }

    #[test]
    fn placeholders_substitute_and_unknown_ones_stay_visible() {
        assert_eq!(
            substitute("a {x} b {y}", &[("x", "1"), ("y", "2")]),
            "a 1 b 2"
        );
        assert_eq!(substitute("keep {z}", &[("x", "1")]), "keep {z}");
        assert_eq!(substitute("brace {", &[]), "brace {");
        assert_eq!(substitute("naïve {w}", &[("w", "é")]), "naïve é");
    }

    #[test]
    fn language_detection_honours_an_explicit_code() {
        assert_eq!(detect("pl"), "pl");
        assert_eq!(detect("pl_PL.UTF-8"), "pl");
        assert_eq!(detect("de"), "de", "an open-ended code is allowed through");
    }

    #[test]
    fn auto_detection_reads_the_environment_and_never_returns_c() {
        // The sandbox's own locale answers; what matters is that `auto` yields a tag and
        // that the C locale falls through to English rather than to "c".
        unsafe {
            std::env::remove_var("APP_LANG");
        }
        let tag = detect("auto");
        assert!(!tag.is_empty() && tag != "c");
    }
}
