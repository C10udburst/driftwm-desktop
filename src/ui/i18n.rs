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
    /// The built-in catalogues, then `<datadir>/locales/*.json` overriding and adding —
    /// so the packaged tree stays editable without a rebuild.
    pub fn load(datadir: Option<&Path>) -> Self {
        let mut maps: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (lang, body) in crate::config::default::LOCALES {
            merge(&mut maps, lang, body);
        }
        if let Some(dir) = datadir {
            let dir = dir.join("locales");
            if let Ok(entries) = std::fs::read_dir(&dir) {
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
                            if !merge(&mut maps, &stem, &text) {
                                tracing::warn!(path = %path.display(), "unreadable locale catalogue");
                            }
                        }
                        Err(err) => tracing::warn!(path = %path.display(), "locale file: {err}"),
                    }
                }
            }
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
    fn built_in_catalogues_cover_both_languages() {
        let c = i18n();
        let langs = c.languages();
        assert!(langs.contains(&"en".to_string()) && langs.contains(&"pl".to_string()));
        assert_eq!(c.tr("trash", &[]), "Move to Trash");
        let mut pl = i18n();
        pl.set_lang("pl");
        assert_eq!(pl.tr("trash", &[]), "Przenieś do kosza");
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
