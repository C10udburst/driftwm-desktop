//! How the look of the desktop reaches GTK.
//!
//! GTK 4 has two live sources for `gtk-icon-theme-name`: GSettings (needs a compiled
//! `org.gnome.desktop.interface` schema, which a bare Wayland session does not have on
//! the PATH GTK searches) and XSettings (X11 only). It does *not* read
//! `~/.config/gtk-4.0/settings.ini` any more, and `xdg-desktop-portal` carries only the
//! colour scheme. What is left is GTK's compiled-in default icon theme — `gnome` on
//! 4.22 — which exists on nobody's disk. Every themed lookup then fails, and GTK paints
//! its internal `image-missing` for every icon in the process. Measured on GTK 4.22.5:
//! with the default theme unresolved, `has_icon()` is false for `folder`,
//! `text-x-generic` and every other name, and true only for `image-missing`.
//!
//! So the resolution happens here instead, out of the files a session really writes —
//! the GTK settings files, KDE's `kdeglobals` — and each answer is checked against the
//! icon and theme directories before it is applied, because a name that resolves to
//! nothing is what caused the mess. Writing the value through `GtkSettings` puts it in
//! the *custom* source, which outranks every backend GTK has.

use std::path::PathBuf;

use gtk4::prelude::*;

/// What the user forced, from `[desktop]` in the config file. Empty strings mean "no
/// opinion"; the system keeps its answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    /// `[desktop] icon_theme`.
    pub icon_theme: String,
    /// `[desktop] gtk_theme`.
    pub gtk_theme: String,
    /// `[desktop] prefer_dark`.
    pub prefer_dark: Option<bool>,
}

/// A value plus the place it was read from, so the log line can be checked by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice<T> {
    pub value: T,
    pub from: String,
}

impl<T> Choice<T> {
    fn new(value: T, from: impl Into<String>) -> Self {
        Self {
            value,
            from: from.into(),
        }
    }
}

/// Everything this program can decide about the look, `None` meaning "GTK's own answer
/// stands".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub icon_theme: Option<Choice<String>>,
    pub gtk_theme: Option<Choice<String>>,
    pub font: Option<Choice<String>>,
    pub prefer_dark: Option<Choice<bool>>,
}

impl Look {
    /// One line per decision, for `info` logging.
    pub fn describe(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(c) = &self.icon_theme {
            out.push(format!("icon theme {} ({})", c.value, c.from));
        }
        if let Some(c) = &self.gtk_theme {
            out.push(format!("gtk theme {} ({})", c.value, c.from));
        }
        if let Some(c) = &self.font {
            out.push(format!("font {} ({})", c.value, c.from));
        }
        if let Some(c) = &self.prefer_dark {
            out.push(format!(
                "dark theme {} ({})",
                if c.value { "on" } else { "off" },
                c.from
            ));
        }
        out
    }
}

// -------------------------------------------------------------------- discovery

/// `$XDG_CONFIG_HOME` (or `$HOME/.config`) first, then every `$XDG_CONFIG_DIRS` entry.
fn config_bases() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = dirs::config_dir() {
        out.push(d);
    }
    push_env_split(&mut out, "XDG_CONFIG_DIRS");
    if let Some(home) = dirs::home_dir() {
        out.push(home.join(".config"));
    }
    dedup(out)
}

/// `<base>/gtk-4.0/settings.ini` and `<base>/gtk-3.0/settings.ini`, GTK 4 first.
fn gtk_settings_inis() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in config_bases() {
        for gtk in ["gtk-4.0", "gtk-3.0"] {
            let f = base.join(gtk).join("settings.ini");
            if f.is_file() {
                out.push(f);
            }
        }
    }
    out
}

/// Every readable `<base>/kdeglobals` — the file a KDE or stylix session records in.
fn kde_globals() -> Vec<PathBuf> {
    config_bases()
        .into_iter()
        .map(|b| b.join("kdeglobals"))
        .filter(|f| f.is_file())
        .collect()
}

/// `<base>/icons` for `$XDG_DATA_HOME` and every `$XDG_DATA_DIRS`, the order GTK itself
/// uses for its icon search path.
fn icon_dirs() -> Vec<PathBuf> {
    sub_dirs_of_data("icons")
}

/// `<base>/themes`, the same walk for widget themes.
fn theme_dirs() -> Vec<PathBuf> {
    sub_dirs_of_data("themes")
}

fn sub_dirs_of_data(sub: &str) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(d) = dirs::data_dir() {
        bases.push(d);
    }
    push_env_split(&mut bases, "XDG_DATA_DIRS");
    let mut out: Vec<PathBuf> = bases.into_iter().map(|b| b.join(sub)).collect();
    if sub == "icons" {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join(".icons"));
        }
    }
    dedup(out)
}

fn push_env_split(out: &mut Vec<PathBuf>, var: &str) {
    if let Some(v) = std::env::var_os(var) {
        out.extend(std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()));
    }
}

fn dedup(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

/// `[Group]` `key = value` from INI text. Comments (`#`, `;`), quotes and `KDE`'s
/// locale-keyed groups are tolerated; the first match wins.
fn ini_value(text: &str, group: &str, key: &str) -> Option<String> {
    let want = group.to_ascii_lowercase();
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            section = rest
                .split(']')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            continue;
        }
        if section != want {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let v = v.trim().trim_matches('"').trim().to_string();
        if !v.is_empty() {
            return Some(v);
        }
    }
    None
}

/// The first file that names `key` in `group`, with the file as the provenance.
fn from_files(files: &[PathBuf], group: &str, key: &str) -> Option<Choice<String>> {
    files.iter().find_map(|f| {
        std::fs::read_to_string(f)
            .ok()
            .and_then(|t| ini_value(&t, group, key))
            .map(|v| Choice::new(v, f.display().to_string()))
    })
}

/// GTK's own settings object, when there is a GTK to ask: `Settings::default()` asserts
/// on an uninitialized library, and the unit tests run with no display at all.
fn settings() -> Option<gtk4::Settings> {
    gtk4::gdk::Display::default().and_then(|_| gtk4::Settings::default())
}

fn env_choice(var: &str) -> Option<Choice<String>> {
    std::env::var(var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|v| Choice::new(v, format!("${var}")))
}

/// The name a directory list actually holds, so `Breeze-Dark` matches `breeze-dark`.
/// A theme directory is one that holds `index.theme` (icons) or `gtk-4.0` (widgets).
fn resolve_dir(dirs: &[PathBuf], name: &str, marker: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let hit = dirs.iter().find_map(|base| {
        let exact = base.join(name);
        if exact.join(marker).exists() {
            return Some(exact);
        }
        std::fs::read_dir(base).ok()?.flatten().find_map(|e| {
            let p = e.path();
            p.file_name()
                .and_then(|n| n.to_str())
                .filter(|n| n.eq_ignore_ascii_case(name))
                .filter(|_| p.join(marker).exists())?;
            Some(p)
        })
    })?;
    Some(hit)
}

fn icon_theme_installed(name: &str) -> bool {
    resolve_dir(&icon_dirs(), name, "index.theme").is_some()
}

fn gtk_theme_installed(name: &str) -> bool {
    resolve_dir(&theme_dirs(), base_of_theme(name), "gtk-4.0").is_some()
}

/// `Adwaita:dark` is the GTK 3 spelling of "variant"; the name is what we look for.
fn base_of_theme(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

/// Every icon theme on the search path, in directory order, minus `hicolor`, which is
/// the spec's empty scaffold and paints nothing.
fn installed_icon_themes() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for base in icon_dirs() {
        let Ok(entries) = std::fs::read_dir(base) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if !p.join("index.theme").is_file() {
                continue;
            }
            if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                if !n.eq_ignore_ascii_case("hicolor") && !out.iter().any(|h| h == n) {
                    out.push(n.to_string());
                }
            }
        }
    }
    out
}

/// The case- and variant-folded spellings of a theme name, best guess first:
/// `breeze-dark` → `breeze-dark`, `Breeze-Dark`, `Breeze`, `breeze`.
fn theme_spellings(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |c: String| {
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    };
    let words: Vec<&str> = name
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .collect();
    let cap = |w: &str| {
        let mut c = w.to_string();
        if let Some(first) = c.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        c
    };
    for join in ["-", " "] {
        push(words.join(join));
        push(words.iter().map(|w| cap(w)).collect::<Vec<_>>().join(join));
    }
    // The last word is usually the variant; drop it to name the base theme.
    if words.len() > 1 {
        let base = &words[..words.len() - 1];
        push(base.join("-"));
        push(base.iter().map(|w| cap(w)).collect::<Vec<_>>().join("-"));
    }
    out
}

/// The first candidate that survives `installed`, keeping where it came from.
fn first_installed(
    candidates: impl IntoIterator<Item = Choice<String>>,
    installed: impl Fn(&str) -> bool,
) -> Option<Choice<String>> {
    candidates
        .into_iter()
        .find(|c| installed(base_of_theme(&c.value)))
}

/// `Adwaita:dark` / `breeze-dark` are dark; so is any name with `dark` in it.
fn name_says_dark(name: &str) -> bool {
    name.to_ascii_lowercase().contains("dark")
}

/// The INI spellings of a boolean; `None` means the value said neither.
fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// The dark variant, best source first: the overrides, the GTK settings file (the
/// explicit one), KDE's colour-scheme name, and last the icon theme's own name, because
/// `breeze-dark` is dark whatever the rest of the session says. `None` leaves the
/// portal's answer — the one thing GTK learns from Wayland on its own — in place.
fn dark_choice(
    ov: &Overrides,
    inis: &[PathBuf],
    kde: &[PathBuf],
    icon_theme: Option<&str>,
) -> Option<Choice<bool>> {
    if let Some(c) = env_choice("DRIFTWM_DARK") {
        if let Some(on) = parse_bool(&c.value) {
            return Some(Choice::new(on, c.from));
        }
    }
    if let Some(on) = ov.prefer_dark {
        return Some(Choice::new(on, "[desktop] prefer_dark"));
    }
    if let Some(c) = from_files(inis, "Settings", "gtk-application-prefer-dark-theme") {
        if let Some(on) = parse_bool(&c.value) {
            return Some(Choice::new(on, c.from));
        }
    }
    if let Some(c) =
        from_files(kde, "KDE", "ColorScheme").or_else(|| from_files(kde, "General", "ColorScheme"))
    {
        return Some(Choice::new(
            name_says_dark(&c.value),
            format!("{} (ColorScheme)", c.from),
        ));
    }
    icon_theme.map(|n| Choice::new(name_says_dark(n), "icon theme name"))
}

/// Work out the whole look. Never fails, never needs a display: what GTK already knows
/// is one source among several, and every name has to exist on disk to be used.
pub fn discover(ov: &Overrides) -> Look {
    let inis = gtk_settings_inis();
    let kde = kde_globals();
    let mut look = Look::default();

    // Icon theme: force, then GTK's own (only if it is real), then GTK's config files,
    // then KDE's, then anything that is installed at all.
    let mut candidates: Vec<Choice<String>> = Vec::new();
    if let Some(c) = env_choice("DRIFTWM_ICON_THEME") {
        candidates.push(c);
    }
    if !ov.icon_theme.trim().is_empty() {
        candidates.push(Choice::new(
            ov.icon_theme.trim().to_string(),
            "[desktop] icon_theme",
        ));
    }
    if let Some(settings) = settings() {
        let name: String = settings.property("gtk-icon-theme-name");
        if !name.trim().is_empty() {
            candidates.push(Choice::new(name, "GTK default"));
        }
    }
    if let Some(c) = from_files(&inis, "Settings", "gtk-icon-theme-name") {
        candidates.push(c);
    }
    if let Some(c) = from_files(&kde, "Icons", "Theme") {
        candidates.push(c);
    }
    look.icon_theme = first_installed(candidates, icon_theme_installed).or_else(|| {
        installed_icon_themes()
            .into_iter()
            .next()
            .map(|n| Choice::new(n, "first installed theme"))
    });

    // Widget theme: only a theme that ships GTK 4 CSS is worth naming, because naming a
    // GTK 3-only theme is how a GTK 4 app ends up with no colours at all.
    let mut gtk_candidates: Vec<Choice<String>> = Vec::new();
    if let Some(c) = env_choice("DRIFTWM_GTK_THEME") {
        gtk_candidates.push(c);
    }
    if !ov.gtk_theme.trim().is_empty() {
        gtk_candidates.push(Choice::new(
            ov.gtk_theme.trim().to_string(),
            "[desktop] gtk_theme",
        ));
    }
    if let Some(c) = from_files(&inis, "Settings", "gtk-theme-name") {
        gtk_candidates.push(c);
    }
    // A theme in the icon theme's own family is the closest thing to "the system theme"
    // a GTK 4 program can ask for on a KDE or stylix desktop.
    if let Some(icon) = &look.icon_theme {
        for s in theme_spellings(base_of_theme(&icon.value)) {
            gtk_candidates.push(Choice::new(s, "icon theme family"));
        }
    }
    look.gtk_theme = first_installed(gtk_candidates, gtk_theme_installed);

    // Colour scheme, then the font: the same two files answer both.
    let icon = look.icon_theme.as_ref().map(|c| c.value.clone());
    look.prefer_dark = dark_choice(ov, &inis, &kde, icon.as_deref());

    if let Some(c) = from_files(&inis, "Settings", "gtk-font-name")
        .or_else(|| from_files(&kde, "General", "Font"))
    {
        look.font = Some(c);
    }
    look
}

// ------------------------------------------------------------------------ apply

/// Push the discovery into `GtkSettings`. A property written here is the *custom* source
/// and outranks GSettings, XSettings and the compiled-in defaults at once.
pub fn apply(look: &Look) {
    let Some(settings) = settings() else {
        tracing::debug!("no GtkSettings: keeping GTK's built-in look");
        return;
    };
    if let Some(c) = &look.icon_theme {
        settings.set_property("gtk-icon-theme-name", &c.value);
    }
    if let Some(c) = &look.gtk_theme {
        settings.set_property("gtk-theme-name", &c.value);
    }
    if let Some(c) = &look.font {
        settings.set_property("gtk-font-name", &c.value);
    }
    if let Some(c) = &look.prefer_dark {
        settings.set_property("gtk-application-prefer-dark-theme", c.value);
    }
    for line in look.describe() {
        tracing::info!("{line}");
    }
}

/// The theme the display icon theme ended up on, for a warning that has to explain
/// itself in the user's own words.
pub fn resolved_icon_theme() -> Option<String> {
    let display = gtk4::gdk::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    let name = theme.theme_name().to_string();
    (!name.is_empty()).then_some(name)
}

/// `true` when the theme in force can paint *something*, i.e. when the look survived the
/// session. Used to explain placeholder icons instead of silently shipping them.
pub fn theme_paints() -> bool {
    let Some(display) = gtk4::gdk::Display::default() else {
        return false;
    };
    let theme = gtk4::IconTheme::for_display(&display);
    ["folder", "text-x-generic", "image-x-generic"]
        .iter()
        .any(|n| theme.has_icon(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    // The library itself only ever handles `PathBuf`; the helpers below name directories
    // without owning them.
    use std::path::Path;

    /// A theme directory is named for the file that marks it out from a plain folder.
    fn theme_dir(root: &Path, name: &str, marker: &str) {
        std::fs::create_dir_all(root.join(name).join(marker)).unwrap();
        std::fs::write(root.join(name).join(marker).join("stub"), b"").unwrap();
    }

    #[test]
    fn ini_reads_the_right_group_and_ignores_the_rest() {
        let text = r#"
# a comment
[General]
Font=Noto Sans 10
; another comment
[Icons]
Theme=breeze-dark
[Details]
Theme=nope
"#;
        assert_eq!(
            ini_value(text, "Icons", "Theme").as_deref(),
            Some("breeze-dark")
        );
        assert_eq!(
            ini_value(text, "General", "font").as_deref(),
            Some("Noto Sans 10")
        );
        assert_eq!(ini_value(text, "Details", "Theme").as_deref(), Some("nope"));
        assert_eq!(ini_value(text, "Icons", "Font"), None);
    }

    #[test]
    fn ini_tolerates_quotes_and_odd_spacing() {
        let text = "[Settings]\n gtk-icon-theme-name = \"Papirus-Dark\" \nempty=\n";
        assert_eq!(
            ini_value(text, "Settings", "gtk-icon-theme-name").as_deref(),
            Some("Papirus-Dark")
        );
        assert_eq!(ini_value(text, "Settings", "empty"), None);
    }

    #[test]
    fn a_theme_directory_needs_its_marker() {
        let root = std::env::temp_dir().join("driftwm-theme-probe");
        let _ = std::fs::remove_dir_all(&root);
        theme_dir(&root, "breeze-dark", "scalable/places");
        std::fs::write(root.join("breeze-dark/index.theme"), b"[Icon Theme]").unwrap();
        theme_dir(&root, "adwaita-ish", "gtk-4.0");

        assert!(resolve_dir(std::slice::from_ref(&root), "breeze-dark", "index.theme").is_some());
        // Same name, different case: KDE and GTK disagree about it constantly.
        assert!(resolve_dir(std::slice::from_ref(&root), "BREEZE-DARK", "index.theme").is_some());
        assert!(resolve_dir(std::slice::from_ref(&root), "nope", "index.theme").is_none());
        // A directory that exists but has no marker is not a theme.
        std::fs::create_dir_all(root.join("halfway")).unwrap();
        assert!(resolve_dir(&[root], "halfway", "index.theme").is_none());
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("driftwm-theme-probe"));
    }

    #[test]
    fn spellings_fold_case_and_drop_the_variant() {
        let s = theme_spellings("breeze-dark");
        assert_eq!(s[0], "breeze-dark");
        assert!(s.contains(&"Breeze-Dark".to_string()));
        assert!(s.contains(&"Breeze".to_string()));
        assert!(s.contains(&"breeze".to_string()));
        assert_eq!(theme_spellings("Adwaita")[0], "Adwaita");
    }

    #[test]
    fn first_candidate_that_exists_wins_and_keeps_its_provenance() {
        let cands = [
            Choice::new("ghost".to_string(), "config"),
            Choice::new("breeze".to_string(), "kdeglobals"),
        ];
        let hit = first_installed(cands, |n| n == "breeze").unwrap();
        assert_eq!(hit.value, "breeze");
        assert_eq!(hit.from, "kdeglobals");
        assert!(first_installed([Choice::new("ghost".to_string(), "config")], |_| false).is_none());
    }

    #[test]
    fn a_forced_dark_variant_beats_every_file() {
        let ov = Overrides {
            icon_theme: String::new(),
            gtk_theme: String::new(),
            prefer_dark: Some(true),
        };
        let c = dark_choice(&ov, &[], &[], Some("Breeze")).unwrap();
        assert!(c.value);
        assert_eq!(c.from, "[desktop] prefer_dark");
        // With no override, a `-dark` icon theme is the only evidence, and it is enough.
        let c = dark_choice(&Overrides::default(), &[], &[], Some("breeze-dark")).unwrap();
        assert!(c.value);
        assert_eq!(dark_choice(&Overrides::default(), &[], &[], None), None);
        assert_eq!(parse_bool("Yes"), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("maybe"), None);
    }

    #[test]
    fn the_variant_part_of_a_theme_name_is_a_variant() {
        assert_eq!(base_of_theme("Adwaita:dark"), "Adwaita");
        assert_eq!(base_of_theme("Breeze"), "Breeze");
        assert!(name_says_dark("breeze-dark") && name_says_dark("Adwaita:dark"));
        assert!(!name_says_dark("Breeze"));
    }

    #[test]
    fn discovery_never_panics_without_a_display() {
        // The unit tests run with no GdkDisplay; discovery must still answer, and it must
        // not invent a widget theme that has no GTK 4 CSS.
        let look = discover(&Overrides::default());
        if let Some(g) = &look.gtk_theme {
            assert!(gtk_theme_installed(&g.value), "{g:?}");
        }
        if let Some(i) = &look.icon_theme {
            assert!(!i.value.is_empty());
        }
    }

    #[test]
    fn an_override_is_only_used_when_it_is_installed() {
        let ov = Overrides {
            icon_theme: "definitely-not-installed-9f3a".into(),
            gtk_theme: "definitely-not-installed-9f3a".into(),
            prefer_dark: Some(true),
        };
        let look = discover(&ov);
        assert_eq!(look.prefer_dark.map(|c| c.value), Some(true));
        assert_eq!(look.gtk_theme, None);
        if let Some(i) = &look.icon_theme {
            assert_ne!(i.value, "definitely-not-installed-9f3a");
        }
    }
}
