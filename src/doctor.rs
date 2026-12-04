//! `driftwm-desktop doctor` (§10): assert the things the desktop depends on, in the order a
//! person could act on them, and name the remedy instead of only the symptom.
//!
//! What makes this more than `cat` on five files is the compositor check. Everything else —
//! the directory, the config, the state file, the bus — can be read by hand given a minute.
//! Whether driftwm actually treated `driftwm.desktop` windows as desktop widgets is a fact
//! about the running session that nothing else will tell you, and it is the fact that decides
//! whether icons sit on the canvas or float in the window list.
//!
//! Every question asked outside this process goes through [`crate::probe`], so a deaf bus
//! costs a doctor run 1.2 seconds and not a Ctrl-C.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::menu_spec::ConfigFile;
use crate::config::Paths;
use crate::driftwm::Client;
use crate::ipc::service;
use crate::model::position::PositionStore;
use crate::probe;
use crate::ui::i18n::I18n;

/// How long any one question may take. Everything here is local — a socket, a bus, a stat —
/// and the two calls that could stall have both been given longer than they need.
const BUDGET: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Worth saying, not worth failing a session over: an optional binary, a portal nobody
    /// uses, a desktop with nothing on it.
    Warn,
    /// The desktop cannot do the thing this check is about.
    Fail,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Ok => "ok  ",
            Verdict::Warn => "warn",
            Verdict::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub what: &'static str,
    pub verdict: Verdict,
    pub detail: String,
}

impl Check {
    pub fn new(what: &'static str, verdict: Verdict, detail: impl Into<String>) -> Self {
        Self {
            what,
            verdict,
            detail: detail.into(),
        }
    }
    pub fn ok(what: &'static str, detail: impl Into<String>) -> Self {
        Self::new(what, Verdict::Ok, detail)
    }
    pub fn warn(what: &'static str, detail: impl Into<String>) -> Self {
        Self::new(what, Verdict::Warn, detail)
    }
    pub fn fail(what: &'static str, detail: impl Into<String>) -> Self {
        Self::new(what, Verdict::Fail, detail)
    }
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    pub fn add(&mut self, check: Check) {
        self.checks.push(check);
    }

    /// Failures only: a warning is information, and `doctor` exiting 1 because a terminal
    /// is not installed would make it useless in a session starter.
    pub fn failures(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.verdict == Verdict::Fail)
            .count()
    }

    pub fn warnings(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.verdict == Verdict::Warn)
            .count()
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for c in &self.checks {
            out.push_str(&format!(
                "{}  {:<14} {}\n",
                c.verdict.label(),
                c.what,
                c.detail
            ));
        }
        out.push_str(&format!(
            "\n{} check(s), {} warning(s), {} failure(s)\n",
            self.checks.len(),
            self.warnings(),
            self.failures()
        ));
        out
    }

    pub fn json(&self) -> Value {
        json!({
            "checks": self.checks.iter().map(|c| json!({
                "what": c.what,
                "verdict": match c.verdict {
                    Verdict::Ok => "ok",
                    Verdict::Warn => "warn",
                    Verdict::Fail => "fail",
                },
                "detail": c.detail,
            })).collect::<Vec<_>>(),
            "warnings": self.warnings(),
            "failures": self.failures(),
        })
    }
}

/// Ask everything. Never fails to return: a check that cannot be performed is itself a
/// line in the report, because "the socket is not there" is exactly what someone needs to
/// be told.
pub fn run(paths: &Paths) -> Report {
    let mut report = Report::default();
    let cfg = ConfigFile::load(&paths.config).ok().map(|(c, _)| c);
    report.add(desktop_dir(&paths.desktop_dir));
    report.add(state_file(&paths.state));
    report.add(config_file(paths, cfg.as_ref()));
    report.add(compositor());
    report.add(widget_rule());
    report.add(running());
    report.add(bus_services());
    report.add(terminal(
        cfg.as_ref()
            .map(|c| c.desktop.terminal.clone())
            .unwrap_or_default(),
    ));
    report.add(language());
    report
}

fn desktop_dir(dir: &Path) -> Check {
    match std::fs::read_dir(dir) {
        Ok(entries) => {
            let visible = entries
                .flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .count();
            if visible == 0 {
                Check::warn(
                    "desktop-dir",
                    format!("{} exists and holds nothing", dir.display()),
                )
            } else {
                Check::ok(
                    "desktop-dir",
                    format!("{} — {visible} visible item(s)", dir.display()),
                )
            }
        }
        Err(e) => Check::fail(
            "desktop-dir",
            format!(
                "{} cannot be read ({e}) — create it, or point --desktop-dir and \
                 XDG_DESKTOP_DIR at the directory that is your desktop",
                dir.display()
            ),
        ),
    }
}

fn state_file(path: &Path) -> Check {
    match PositionStore::try_load(path) {
        Ok(None) => Check::ok(
            "state",
            format!("no state file at {}; the grid decides", path.display()),
        ),
        Ok(Some(store)) => Check::ok(
            "state",
            format!(
                "{} — {} placed, {} hidden, default size {}",
                path.display(),
                store.items.len(),
                store.hidden_items.len(),
                store.default_size.id()
            ),
        ),
        Err(e) => Check::fail(
            "state",
            format!(
                "{} is unreadable ({e}) — the desktop starts from the grid and will \
                 overwrite it; move it aside if you want the positions back: mv {} {}.bak",
                path.display(),
                path.display(),
                path.display()
            ),
        ),
    }
}

fn config_file(paths: &Paths, cfg: Option<&ConfigFile>) -> Check {
    if !paths.config.exists() {
        return Check::ok(
            "config",
            format!(
                "{} does not exist yet; the desktop writes the defaults there on its first run",
                paths.config.display()
            ),
        );
    }
    match cfg {
        None => Check::fail(
            "config",
            format!(
                "{} does not parse — run `driftwm-desktop config-check` for the line",
                paths.config.display()
            ),
        ),
        Some(cfg) => {
            let problems = cfg.validate();
            if problems.is_empty() {
                Check::ok(
                    "config",
                    format!(
                        "{} — {} desktop row(s), {} icon row(s)",
                        paths.config.display(),
                        cfg.desktop_menu.len(),
                        cfg.icon_menu.len()
                    ),
                )
            } else {
                Check::warn(
                    "config",
                    format!(
                        "{} problem(s); each costs one row and nothing else — \
                         `driftwm-desktop config-check` lists them",
                        problems.len()
                    ),
                )
            }
        }
    }
}

/// Is there a compositor to talk to, and does it answer?
fn compositor() -> Check {
    match Client::from_env() {
        Err(e) => Check::warn(
            "compositor",
            format!(
                "{e} — the desktop will show icons on no canvas at all; this needs a \
                 driftwm session, with $DRIFTWM_SOCKET or \
                 $XDG_RUNTIME_DIR/driftwm/ipc-$WAYLAND_DISPLAY.sock"
            ),
        ),
        Ok(client) => match probe::within(BUDGET, move || client.state()) {
            None => Check::fail(
                "compositor",
                "asked for `state` and got nothing within 1.2s — driftwm is running but not \
                 answering its IPC socket",
            ),
            Some(Err(e)) => Check::fail("compositor", format!("`state` failed: {e}")),
            Some(Ok(state)) => Check::ok(
                "compositor",
                format!(
                    "{} window(s), camera ({:.0}, {:.0}), zoom {:.2}",
                    state.windows.len(),
                    state.camera.0,
                    state.camera.1,
                    state.zoom
                ),
            ),
        },
    }
}

/// Did the widget rule fire — and did it fire narrowly enough?
///
/// One Wayland app id covers the whole process, because GTK4 fixes it from the process
/// name and there is no per-window override. So a session's rule has to pick icons out by
/// title, and both ways of getting that wrong are invisible until someone complains:
///
/// * matched too narrowly, or missing, and icons are ordinary floating windows — a desktop
///   that is a pile of frames, in Alt-Tab, above the wallpaper;
/// * matched too broadly — `app_id` alone matches the menus and the rename dialog too —
///   and those become desktop furniture: no decorations, no keyboard focus, no close
///   button. That is the report "the dialog cannot be closed, and its buttons do nothing".
///
/// Both are checked here, in the only place they can be: the compositor's own opinion of
/// each window. Windows of our app id from any pid are considered, because `doctor` is a
/// different process from the daemon.
fn widget_rule() -> Check {
    let client = match Client::from_env() {
        Ok(c) => c,
        Err(_) => return Check::warn("widget-rule", "no compositor socket to ask"),
    };
    let state = match probe::within(BUDGET, move || client.state()) {
        Some(Ok(s)) => s,
        Some(Err(e)) => return Check::fail("widget-rule", format!("cannot read state: {e}")),
        None => return Check::warn("widget-rule", "the compositor did not answer"),
    };
    let ours: Vec<&_> = state
        .windows
        .iter()
        .filter(|w| crate::ui::AppId::all().iter().any(|a| w.app_id == a.id()))
        .collect();
    if ours.is_empty() {
        return Check::warn(
            "widget-rule",
            format!(
                "no window with our app ids ({} …) in this session — start the desktop to \
                 check the rule",
                crate::ui::AppId::ICON
            ),
        );
    }
    let icons: Vec<&_> = ours
        .iter()
        .filter(|w| crate::ui::icon_name_of(&w.title).is_some())
        .copied()
        .collect();
    let others: Vec<&_> = ours
        .iter()
        .filter(|w| crate::ui::icon_name_of(&w.title).is_none())
        .copied()
        .collect();

    let mut wrong: Vec<String> = Vec::new();
    for w in icons.iter().filter(|w| !w.is_widget) {
        wrong.push(format!("#{} icon `{}` is not a widget", w.id, w.title));
    }
    for w in others.iter().filter(|w| w.is_widget) {
        wrong.push(format!(
            "#{} `{}` is a widget and must not be",
            w.id, w.title
        ));
    }

    let rule = format!(
        r#"[[window_rules]]
app_id = "{}"
title  = "{}*"
widget = "movable"
decoration = "none""#,
        crate::ui::APP_ID,
        crate::ui::ICON_TITLE_PREFIX
    );
    if wrong.is_empty() {
        // A collapsed set of ids is not a failure today — the title rule can still be right
        // — but it is the thing that turns dialogs into furniture tomorrow, so it is said
        // out loud while it is still only a warning.
        let distinct: BTreeSet<&str> = ours.iter().map(|w| w.app_id.as_str()).collect();
        if distinct.len() == 1 && ours.len() > 1 {
            return Check::warn(
                "widget-rule",
                format!(
                    "{} window(s), all under {} — the per-window app ids are not arriving, so \
                     a rule on app_id alone cannot tell an icon from a dialog; narrow it with \
                     `title = \"{}*\"`.",
                    ours.len(),
                    distinct.iter().next().unwrap_or(&""),
                    crate::ui::ICON_TITLE_PREFIX
                ),
            );
        }
        Check::ok(
            "widget-rule",
            format!(
                "{} icon(s) widget, {} other window(s) not, which is the arrangement the \
                 desktop needs",
                icons.len(),
                others.len()
            ),
        )
    } else {
        Check::fail(
            "widget-rule",
            format!(
                "{} — driftwm was not told which of our windows are furniture. In \
                 ~/.config/driftwm/config.toml:\n{}",
                wrong.join("; "),
                rule
            ),
        )
    }
}

/// Is a desktop running, and what does it say about itself?
fn running() -> Check {
    if !probe::yes_within(BUDGET, service::instance_up) {
        return Check::warn(
            "instance",
            format!(
                "nothing owns {} — start it with a bare `driftwm-desktop`",
                service::BUS_NAME
            ),
        );
    }
    match probe::within(BUDGET, service::remote_status) {
        None => Check::warn(
            "instance",
            "the name is owned but `Status` did not answer; the desktop may be busy in a \
             dialog or wedged",
        ),
        Some(Err(e)) => Check::fail("instance", format!("`Status` failed: {e}")),
        Some(Ok(status)) => Check::ok(
            "instance",
            format!(
                "{} item(s), {} selected, {} snapshot(s) dropped, camera ({:.0}, {:.0})",
                status["items"].as_u64().unwrap_or(0),
                status["selected"].as_u64().unwrap_or(0),
                status["dropped_snapshots"].as_u64().unwrap_or(0),
                status["camera"][0].as_f64().unwrap_or(0.0),
                status["camera"][1].as_f64().unwrap_or(0.0),
            ),
        ),
    }
}

/// The two bus services the desktop borrows. Neither is required — both have a fallback
/// that works — but when one is missing the fallback is what you get, and that difference
/// is invisible without asking.
fn bus_services() -> Check {
    let portal = probe::yes_within(BUDGET, || {
        service::bus_name_taken("org.freedesktop.portal.Desktop")
    });
    let files = probe::yes_within(BUDGET, || {
        service::bus_name_taken("org.freedesktop.FileManager1")
    });
    match (portal, files) {
        (true, true) => Check::ok(
            "bus-services",
            "the OpenURI portal and a file manager are both on the bus",
        ),
        (false, false) => Check::warn(
            "bus-services",
            "no portal and no FileManager1: Open With uses the built-in chooser and \
             Reveal opens the parent directory itself",
        ),
        (portal, files) => Check::ok(
            "bus-services",
            format!(
                "portal {}, file manager {}",
                if portal { "yes" } else { "no" },
                if files { "yes" } else { "no" }
            ),
        ),
    }
}

/// A terminal for "Open Terminal Here": `$TERMINAL`, `[desktop] terminal`, then the
/// usual suspects. None of them found is a warning, not a failure — one menu row is out.
fn terminal(configured: String) -> Check {
    let configured_prog = configured
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let mut candidates: Vec<String> = Vec::new();
    if let Some(v) = std::env::var_os("TERMINAL") {
        candidates.push(v.to_string_lossy().into_owned());
    }
    if !configured_prog.is_empty() {
        candidates.push(configured_prog);
    }
    candidates.push("xdg-terminal-exec".into());
    candidates.push("foot".into());
    let found: Vec<String> = candidates
        .iter()
        .filter(|c| on_path(c).is_some())
        .cloned()
        .collect();
    if found.is_empty() {
        Check::warn(
            "terminal",
            format!(
                "none of {} is on PATH — set `[desktop] terminal` in {}",
                candidates.join(", "),
                "config.toml"
            ),
        )
    } else {
        Check::ok("terminal", found.join(", "))
    }
}

/// The language, and whether it came from a file or from the compiled-in English.
fn language() -> Check {
    let i18n = I18n::load(None);
    let requested = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(std::env::var_os)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    let langs = i18n.languages();
    if langs.len() > 1 || i18n.lang() == "en" {
        Check::ok(
            "language",
            format!(
                "{requested:?} → speaking {} ({})",
                i18n.lang(),
                langs.join(", ")
            ),
        )
    } else {
        Check::warn(
            "language",
            format!(
                "{requested:?} asked for something else and English is all that was found \
                 — put a JSON file at \
                 $XDG_DATA_DIRS/driftwm-desktop/locales/<lang>.json"
            ),
        )
    }
}

/// `PATH` lookup, without a `Command` spawn: this runs on a diagnostic path and a spawned
/// `--version` on a FUSE-backed PATH is a way to make a doctor run take minutes.
pub fn on_path(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let p = PathBuf::from(program);
        return is_executable(&p).then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        let candidate = dir.join(program);
        is_executable(&candidate).then_some(candidate)
    })
}

fn is_executable(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.is_file() && m.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                m.is_file()
            }
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failure_makes_the_exit_non_zero() {
        let mut report = Report::default();
        report.add(Check::ok("a", "fine"));
        report.add(Check::warn("b", "worth saying"));
        assert_eq!(report.failures(), 0);
        assert_eq!(report.warnings(), 1);
        report.add(Check::fail("c", "broken"));
        assert_eq!(report.failures(), 1);
        let text = report.text();
        assert!(text.contains("FAIL") && text.contains("broken"), "{text}");
        assert!(text.contains("1 failure(s)"), "{text}");
        let json = report.json();
        assert_eq!(json["failures"], 1);
        assert_eq!(json["checks"][2]["verdict"], "fail");
    }

    #[test]
    fn a_directory_that_cannot_be_read_is_a_failure_with_a_remedy() {
        let missing = std::env::temp_dir().join("driftwm-doctor-not-here");
        let _ = std::fs::remove_dir(&missing);
        let check = desktop_dir(&missing);
        assert_eq!(check.verdict, Verdict::Fail);
        assert!(
            check.detail.contains("XDG_DESKTOP_DIR"),
            "the line has to say what to do: {}",
            check.detail
        );
    }

    #[test]
    fn an_empty_desktop_is_worth_mentioning_but_not_a_failure() {
        let dir = std::env::temp_dir().join(format!(
            "driftwm-doctor-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(desktop_dir(&dir).verdict, Verdict::Warn);
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(desktop_dir(&dir).verdict, Verdict::Ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_state_file_that_does_not_parse_is_named_and_fixable() {
        let path =
            std::env::temp_dir().join(format!("driftwm-doctor-state-{}.json", std::process::id()));
        std::fs::write(&path, "{ not json").unwrap();
        let check = state_file(&path);
        assert_eq!(check.verdict, Verdict::Fail);
        assert!(check.detail.contains(".bak"), "{}", check.detail);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_program_with_a_slash_is_the_path_it_named() {
        assert_eq!(
            on_path("/definitely/not/here"),
            None,
            "an absolute path either exists or does not"
        );
        assert!(on_path("sh").is_some(), "`sh` is on PATH in any test env");
    }
}
