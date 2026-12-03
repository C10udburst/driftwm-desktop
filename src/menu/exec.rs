//! Menu commands: placeholder expansion and the detached spawn (§9.4).
//!
//! Anything driftwm-related in a menu is a command string, so the menu can reach every
//! current and future `driftwm msg` subcommand without an app release. `exec` runs
//! through `sh -c`; `argv` is the shell-free form. Children are detached and unawaited —
//! a menu item must never hold the UI — and `timeout_sec` bounds only how long we are
//! willing to wait before logging "still running".

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandSpec {
    pub exec: Option<String>,
    pub argv: Option<Vec<String>>,
    pub cwd: Option<String>,
    /// Bounds the *logging* of the child, never the UI.
    pub timeout_sec: u64,
}

impl CommandSpec {
    /// A one-line description for logs and for `doctor`.
    pub fn describe(&self) -> String {
        match (&self.exec, &self.argv) {
            (Some(e), _) => e.clone(),
            (_, Some(a)) => a.join(" "),
            _ => String::new(),
        }
    }
}

/// The values behind the `%`-codes. Everything the menu knows when the row was clicked:
/// the target item and the menu invocation context from `Request::Cursor`.
#[derive(Debug, Clone, Default)]
pub struct Placeholders {
    /// Absolute path of the target item.
    pub path: Option<String>,
    /// File name of the target item.
    pub file: Option<String>,
    /// The target's display name (launcher `Name=`, else the file name).
    pub name: Option<String>,
    /// The directory containing the target.
    pub dir: Option<String>,
    /// The desktop directory.
    pub desktop: String,
    /// Canvas point under the cursor, Y-up.
    pub canvas: Option<(f64, f64)>,
    /// Screen point of the cursor.
    pub screen: Option<(f64, f64)>,
    /// Output the cursor is on.
    pub output: Option<String>,
    /// Canvas zoom at invocation.
    pub zoom: Option<f64>,
    /// The clipboard's first URI, when it holds a URI list.
    pub uri: Option<String>,
}

/// Every placeholder this program expands. Anything else is the user's text.
pub const CODES: &[&str] = &[
    "path", "file", "name", "dir", "desktop", "canvas_x", "canvas_y", "screen_x", "screen_y",
    "output", "zoom", "uri",
];

impl Placeholders {
    /// `%code` → value. `%%` is a literal percent; an unknown code is left exactly as
    /// written (it should have been rejected by `config check`) and logged once.
    pub fn expand(&self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '%' {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            if chars.get(i + 1) == Some(&'%') {
                out.push('%');
                i += 2;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_lowercase() || chars[j] == '_') {
                j += 1;
            }
            let code: String = chars[i + 1..j].iter().collect();
            if code.is_empty() {
                // A lone `%` at the end, or one before a non-name character.
                out.push('%');
                i += 1;
                continue;
            }
            match self.value_of(&code) {
                Some(v) => {
                    out.push_str(&v);
                    i = j;
                }
                // A code we know with nothing behind it — `%uri` on a folder — is simply
                // no text. A code we have never heard of is the user's own argument and
                // is passed through untouched, with one warning.
                None if CODES.contains(&code.as_str()) => i = j,
                None => {
                    tracing::warn!("%{code} is not a placeholder; passed through");
                    out.push('%');
                    out.push_str(&code);
                    i = j;
                }
            }
        }
        out
    }

    fn value_of(&self, code: &str) -> Option<String> {
        let num = |v: Option<f64>| v.map(|v| format!("{v:.3}"));
        match code {
            "path" => self.path.clone(),
            "file" => self.file.clone(),
            "name" => self.name.clone(),
            "dir" => self.dir.clone(),
            "desktop" => Some(self.desktop.clone()),
            "canvas_x" => self.canvas.map(|c| c.0.to_string()),
            "canvas_y" => self.canvas.map(|c| c.1.to_string()),
            "screen_x" => self.screen.map(|c| c.0.trunc().to_string()),
            "screen_y" => self.screen.map(|c| c.1.trunc().to_string()),
            "output" => self.output.clone(),
            "zoom" => num(self.zoom),
            "uri" => self.uri.clone(),
            _ => None,
        }
    }

    pub fn expand_argv(&self, argv: &[String]) -> Vec<String> {
        argv.iter().map(|a| self.expand(a)).collect()
    }

    /// `(program, args)` after expansion — split out so tests can check the shape
    /// without starting a process.
    pub fn resolve(&self, spec: &CommandSpec) -> Option<(String, Vec<String>)> {
        if let Some(argv) = spec.argv.as_ref().filter(|a| !a.is_empty()) {
            let mut it = self.expand_argv(argv).into_iter();
            let program = it.next()?;
            return Some((program, it.collect()));
        }
        let exec = spec.exec.as_ref().filter(|e| !e.trim().is_empty())?;
        Some(("sh".to_string(), vec!["-c".to_string(), self.expand(exec)]))
    }

    pub fn cwd_of(&self, spec: &CommandSpec) -> Option<String> {
        match spec.cwd.as_deref() {
            Some(c) => Some(self.expand(c)),
            None => Some(self.desktop.clone()).filter(|d| !d.is_empty()),
        }
    }
}

/// Run a menu command detached from the UI. The child outlives this call; its exit
/// status and trailing stderr are logged when they arrive, or "still running" is logged
/// after `timeout_sec`.
pub fn spawn(spec: &CommandSpec, ph: &Placeholders) -> Result<()> {
    let (program, args) = ph
        .resolve(spec)
        .ok_or_else(|| Error::other("menu command has nothing to run"))?;
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(cwd) = ph.cwd_of(spec).filter(|c| !c.is_empty()) {
        if !std::path::Path::new(&cwd).is_dir() {
            return Err(Error::other(format!(
                "working directory {cwd} does not exist (menu command `{}`)",
                spec.describe()
            )));
        }
        cmd.current_dir(cwd);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::other(format!("cannot run `{}`: {e}", spec.describe())))?;

    let description = spec.describe();
    let logged = description.clone();
    let timeout = Duration::from_secs(spec.timeout_sec.max(1));
    let (tx, rx) = mpsc::channel::<ChildOutcome>();
    std::thread::Builder::new()
        .name("menu-exec".into())
        .spawn(move || {
            let mut tail = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let mut chunk = [0u8; 1024];
                loop {
                    match stderr.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
                            if tail.len() > 8192 {
                                // Keep the tail; nobody needs a megabyte of a menu item's log.
                                let cut = tail.len() - 4096;
                                tail.drain(..cut);
                            }
                        }
                    }
                }
            }
            let status = child.wait().ok();
            let message = match status {
                Some(s) if s.success() => None,
                Some(s) => Some(format!("`{logged}` exited with {s}")),
                None => Some(format!("`{logged}` status unknown")),
            };
            let _ = tx.send(ChildOutcome { message, tail });
        })
        .map_err(|e| Error::io("spawn menu command watcher", e))?;

    // Nothing on the UI thread waits for this: a second thread logs the outcome, and on
    // a timeout it logs that and stops watching while the child carries on.
    std::thread::Builder::new()
        .name("menu-exec-log".into())
        .spawn(move || match rx.recv_timeout(timeout) {
            Ok(ChildOutcome {
                message: Some(m),
                tail,
            }) => {
                let tail = tail.trim();
                if tail.is_empty() {
                    tracing::warn!("{m}");
                } else {
                    tracing::warn!("{m}; stderr: {tail}");
                }
            }
            Ok(_) => {}
            Err(_) => tracing::warn!("`{description}` still running after {}s", timeout.as_secs()),
        })
        .ok();
    Ok(())
}

/// What the watcher thread learned: an exit status worth reporting, and the stderr tail.
struct ChildOutcome {
    message: Option<String>,
    tail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ph() -> Placeholders {
        Placeholders {
            path: Some("/home/me/Desktop/report.pdf".into()),
            file: Some("report.pdf".into()),
            name: Some("report.pdf".into()),
            dir: Some("/home/me/Desktop".into()),
            desktop: "/home/me/Desktop".into(),
            canvas: Some((-40.5, 310.0)),
            screen: Some((2600.5, 12.0)),
            output: Some("DP-1".into()),
            zoom: Some(1.25),
            uri: Some("file:///home/me/Desktop/report.pdf".into()),
        }
    }

    #[test]
    fn every_documented_code_expands() {
        let p = ph();
        assert_eq!(p.expand("%path"), "/home/me/Desktop/report.pdf");
        assert_eq!(p.expand("%file"), "report.pdf");
        assert_eq!(p.expand("%name"), "report.pdf");
        assert_eq!(p.expand("%dir"), "/home/me/Desktop");
        assert_eq!(p.expand("%desktop"), "/home/me/Desktop");
        assert_eq!(p.expand("%canvas_x %canvas_y"), "-40.5 310");
        assert_eq!(p.expand("%screen_x %screen_y"), "2600 12");
        assert_eq!(p.expand("%output"), "DP-1");
        assert_eq!(p.expand("%zoom"), "1.250");
        assert_eq!(p.expand("%uri"), "file:///home/me/Desktop/report.pdf");
    }

    #[test]
    fn a_double_percent_is_one_percent() {
        let p = ph();
        assert_eq!(
            p.expand("printf '100%% of %file'"),
            "printf '100% of report.pdf'"
        );
    }

    #[test]
    fn codes_without_a_value_expand_to_nothing_and_unknown_codes_stay_visible() {
        let mut p = ph();
        p.uri = None;
        assert_eq!(
            p.expand("open %uri"),
            "open ",
            "a known code with no value is no text"
        );
        assert_eq!(
            p.expand("open %canvas"),
            "open %canvas",
            "not a code we know"
        );
        assert_eq!(p.expand("50% done"), "50% done");
        assert_eq!(p.expand("tail -f %"), "tail -f %");
    }

    #[test]
    fn exec_goes_through_sh_and_argv_does_not() {
        let p = ph();
        let exec = CommandSpec {
            exec: Some("echo %file > /dev/null".into()),
            ..Default::default()
        };
        assert_eq!(
            p.resolve(&exec),
            Some((
                "sh".into(),
                vec!["-c".into(), "echo report.pdf > /dev/null".into()]
            ))
        );
        let argv = CommandSpec {
            argv: Some(vec![
                "alacritty".into(),
                "--working-directory".into(),
                "%desktop".into(),
            ]),
            ..Default::default()
        };
        assert_eq!(
            p.resolve(&argv),
            Some((
                "alacritty".into(),
                vec!["--working-directory".into(), "/home/me/Desktop".into()]
            ))
        );
    }

    #[test]
    fn cwd_defaults_to_the_desktop_dir() {
        let p = ph();
        let spec = CommandSpec::default();
        assert_eq!(p.cwd_of(&spec).as_deref(), Some("/home/me/Desktop"));
        let spec = CommandSpec {
            cwd: Some("%dir/sub".into()),
            ..Default::default()
        };
        assert_eq!(p.cwd_of(&spec).as_deref(), Some("/home/me/Desktop/sub"));
    }

    #[test]
    fn a_spawned_command_runs_and_a_missing_one_reports_the_command() {
        // `cwd` defaults to the desktop dir, and a spawn into a directory that is not
        // there fails — so this test runs in one that exists.
        let dir = std::env::temp_dir();
        let mut p = ph();
        p.desktop = dir.display().to_string();
        p.dir = Some(dir.display().to_string());
        let ok = CommandSpec {
            exec: Some("true".into()),
            timeout_sec: 5,
            ..Default::default()
        };
        assert!(spawn(&ok, &p).is_ok());

        let missing = CommandSpec {
            argv: Some(vec!["definitely-not-a-real-binary".into()]),
            ..Default::default()
        };
        let err = spawn(&missing, &p).unwrap_err();
        assert!(
            err.to_string().contains("definitely-not-a-real-binary"),
            "{err}"
        );

        let empty = CommandSpec::default();
        assert!(spawn(&empty, &p).is_err());
    }
}
