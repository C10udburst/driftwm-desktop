//! File and application actions: launch, open, trash, delete, rename, create, reveal,
//! properties, terminal. The Python `actions.py` ladder, with the subprocesses removed
//! except where a portal does not exist.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use gtk4::gio::prelude::*;

use crate::model::item::DesktopItem;

/// Double-click protection: the second activation of the same path inside the window is
/// ignored, which is what keeps a double click from starting two instances when the app
/// is slow to map.
#[derive(Default)]
pub struct Latches {
    last: HashMap<PathBuf, Instant>,
}

impl Latches {
    /// `true` when this path may be launched now; `false` when it is still latched.
    pub fn allow(&mut self, path: &Path, window: Duration) -> bool {
        let now = Instant::now();
        match self.last.get(path) {
            Some(at) if now.duration_since(*at) < window => false,
            _ => {
                self.last.insert(path.to_path_buf(), now);
                true
            }
        }
    }

    pub fn forget(&mut self, path: &Path) {
        self.last.remove(path);
    }

    /// Drop latches older than the window, so a long-running session does not accumulate
    /// paths that no longer exist.
    pub fn prune(&mut self, window: Duration) {
        let now = Instant::now();
        self.last
            .retain(|_, at| now.duration_since(*at) < window * 4);
    }
}

/// Launch or open an item: a launcher runs its `Exec=`, everything else goes to the
/// default handler. Returns `false` when the activation was inside the debounce window.
pub fn launch(item: &DesktopItem, latches: &mut Latches, debounce: Duration) -> Result<bool> {
    if !latches.allow(&item.path, debounce) {
        tracing::debug!("{} launched twice inside the debounce window", item.name);
        return Ok(false);
    }
    if let Some(launcher) = item.launcher.as_ref() {
        if !launcher.argv.is_empty() {
            return spawn_detached(&launcher.argv, item.path.parent()).map(|()| true);
        }
        if let Some(url) = launcher.url.as_deref() {
            return open_uri(url).map(|()| true);
        }
    }
    open_path(&item.path).map(|()| true)
}

/// Run one `.desktop` action (`[Desktop Action Issues] Exec=`).
pub fn launch_action(
    item: &DesktopItem,
    action_id: &str,
    latches: &mut Latches,
    debounce: Duration,
) -> Result<bool> {
    let Some(launcher) = item.launcher.as_ref() else {
        return Err(Error::other(format!("{} is not a launcher", item.name)));
    };
    let Some(action) = launcher.actions.iter().find(|a| a.id == action_id) else {
        return Err(Error::other(format!(
            "no action {action_id} in {}",
            item.name
        )));
    };
    if action.argv.is_empty() {
        return Err(Error::other(format!("action {action_id} has no command")));
    }
    if !latches.allow(&item.path, debounce) {
        return Ok(false);
    }
    spawn_detached(&action.argv, item.path.parent()).map(|()| true)
}

/// Open a path with the default handler (GIO's own association database, so the user's
/// `mimeapps.list` is honoured).
pub fn open_path(path: &Path) -> Result<()> {
    let file = gtk4::gio::File::for_path(path);
    gtk4::gio::AppInfo::launch_default_for_uri(&file.uri(), None::<&gtk4::gio::AppLaunchContext>)
        .map_err(|e| Error::other(format!("cannot open {}: {e}", path.display())))
}

/// Open a URI with the default handler.
pub fn open_uri(uri: &str) -> Result<()> {
    gtk4::gio::AppInfo::launch_default_for_uri(uri, None::<&gtk4::gio::AppLaunchContext>)
        .map_err(|e| Error::other(format!("cannot open {uri}: {e}")))
}

/// Open a path with one specific application, by `.desktop` id.
pub fn open_with_app(path: &Path, app_id: &str) -> Result<()> {
    let app = app_by_id(app_id)
        .ok_or_else(|| Error::other(format!("application {app_id} is not installed")))?;
    let file = gtk4::gio::File::for_path(path);
    app.launch_uris(&[&file.uri()], None::<&gtk4::gio::AppLaunchContext>)
        .map_err(|e| Error::other(format!("cannot open {} with {app_id}: {e}", path.display())))
}

/// Find an installed application by id. `gtk4::gio::AppInfo::id` is a full path on newer GLib
/// and a basename on older ones, so both spellings are accepted.
pub fn app_by_id(app_id: &str) -> Option<gtk4::gio::AppInfo> {
    let base = Path::new(app_id)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| app_id.to_string());
    gtk4::gio::AppInfo::all().into_iter().find(|a| {
        a.id()
            .map(|id| {
                let id = id.to_string();
                id == app_id
                    || id == base
                    || Path::new(&id)
                        .file_name()
                        .map(|f| f.to_string_lossy() == base)
                        .unwrap_or(false)
            })
            .unwrap_or(false)
    })
}

/// What the portal made of an "Open With…".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Portal {
    /// The portal took the question and will show its own chooser — including when the
    /// person then cancels. A decision was made; opening a second dialog that asks the
    /// same thing is not what they answered.
    Handled,
    /// Nothing was asked. The caller falls back to the built-in chooser, and the string is
    /// the reason for the log, not something to show the person.
    Unavailable(String),
}

/// Ask the desktop portal to pick an application for a file, with `ask = true`.
///
/// `OpenURI` does not accept `file:` URIs, so a local file goes to `OpenFile`, which is
/// handed the *descriptor*: open the file, pass it over, ask. Portal methods answer with a
/// request object rather than with the outcome — the outcome arrives later, on that
/// object's `Response` signal — and the only thing this caller branches on is whether a
/// dialog is now on screen, which the successful reply already says. Waiting for the
/// signal would need a timer this dependency set has no timer for, and a thread parked on
/// a person's pace to sit through it, to learn something we do not act on. So we do not
/// wait, and cancelling the portal's dialog means nothing opens, which is what cancelling
/// means everywhere else.
///
/// Runs on a worker thread: `zbus::block_on` parks the calling thread, and the calling
/// thread is the one that draws the desktop.
pub fn open_with_portal(
    path: &Path,
    on_done: impl FnOnce(Portal) + Send + 'static,
) -> std::result::Result<(), String> {
    if !path.is_file() {
        return Err("the portal opens files, and this is not one".into());
    }
    let path = path.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("portal-open-with".into())
        .spawn(move || {
            let answer = match zbus::block_on(open_file_ask(&path)) {
                Ok(()) => Portal::Handled,
                Err(reason) => {
                    tracing::debug!("falling back to the built-in chooser: {reason}");
                    Portal::Unavailable(reason)
                }
            };
            on_done(answer);
        });
    spawned.map_err(|e| format!("cannot start the portal round trip: {e}"))?;
    Ok(())
}

async fn open_file_ask(path: &Path) -> std::result::Result<(), String> {
    // The aliases under `zvariant::` are deprecated in favour of the ones `zbus` re-exports.
    use zbus::{Fd, OwnedObjectPath, OwnedVariant};

    let file = std::fs::File::open(path)
        .map_err(|e| format!("cannot open the file for the portal: {e}"))?;
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    let portal = zbus::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.OpenURI",
    )
    .await
    .map_err(|e| format!("no OpenURI portal: {e}"))?;

    let mut options: HashMap<&str, OwnedVariant> = HashMap::new();
    options.insert("ask", OwnedVariant::from(true));
    let _request: OwnedObjectPath = portal
        .call("OpenFile", &(String::new(), Fd::from(&file), &options))
        .await
        .map_err(|e| format!("OpenFile: {e}"))?;
    Ok(())
}

/// Move to trash (FDO trash spec, via the `trash` crate — no `gio`/`kioclient` ladder).
pub fn trash(path: &Path) -> Result<()> {
    trash::delete(path).map_err(|e| Error::other(format!("cannot trash {}: {e}", path.display())))
}

/// Remove for good; directories recursively.
pub fn delete_permanently(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| Error::io("stat for delete", e))?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| Error::io("delete directory", e))?;
    } else {
        std::fs::remove_file(path).map_err(|e| Error::io("delete file", e))?;
    }
    Ok(())
}

/// Rename inside the desktop dir; the caller re-scans, so the window follows the name.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf> {
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name.contains('/') || new_name == "." || new_name == ".." {
        return Err(Error::other(format!(
            "not a usable file name: {new_name:?}"
        )));
    }
    let target = path.with_file_name(new_name);
    if target.exists() {
        return Err(Error::other(format!("{} already exists", target.display())));
    }
    std::fs::rename(path, &target).map_err(|e| Error::io("rename", e))?;
    Ok(target)
}

/// `New Folder`, `New Folder (2)`, … — the collision rule §6.1 shares with paste.
pub fn unique_name(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let suffix = if extension.is_empty() {
        String::new()
    } else {
        format!(".{}", extension.trim_start_matches('.'))
    };
    let candidate = |n: u32| match n {
        0 => format!("{stem}{suffix}"),
        n => format!("{stem} ({n}){suffix}"),
    };
    let mut n: u32 = 0;
    loop {
        let name = candidate(n);
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
        // `(1)` is never used: with `name` taken, the copy is `name (2)` and the next is
        // `name (3)` — the numbering every other file manager settled on.
        n = if n == 0 { 2 } else { n + 1 };
        if n > 10_000 {
            // A desktop with ten thousand collisions is not our problem to solve here.
            return dir.join(format!("{stem}-{}{suffix}", std::process::id()));
        }
    }
}

/// Create a folder on the desktop.
pub fn new_folder(desktop: &Path, named: Option<&str>) -> Result<PathBuf> {
    let stem = named
        .map(sanitize_name)
        .unwrap_or_else(|| "New Folder".to_string());
    let target = unique_name(desktop, &stem, "");
    std::fs::create_dir(&target).map_err(|e| Error::io("create folder", e))?;
    Ok(target)
}

/// Create an empty text file on the desktop, named by the person if they typed one. A name
/// with no dot gets `.txt`; a name with one is kept exactly, because typing `notes.md` and
/// getting `notes.md.txt` is the classic way to make a file nobody can open.
pub fn new_file(desktop: &Path, named: Option<&str>) -> Result<PathBuf> {
    let typed = named
        .map(sanitize_name)
        .unwrap_or_else(|| "Untitled".to_string());
    let (stem, ext) = match typed.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < typed.len() => {
            (typed[..dot].to_string(), typed[dot + 1..].to_string())
        }
        _ => (typed, "txt".to_string()),
    };
    let target = unique_name(desktop, &stem, &ext);
    std::fs::write(&target, b"").map_err(|e| Error::io("create file", e))?;
    Ok(target)
}

/// A launcher written by hand: the three fields a launcher actually needs.
///
/// `Exec=` is stored as typed. Rewriting it into desktop-entry field codes would be us
/// deciding that the command line someone typed means something else, and a hand-made
/// launcher with `%U` in it opens an application that expects a URL and gets nothing.
pub fn write_launcher(desktop: &Path, name: &str, exec: &str, icon: &str) -> Result<PathBuf> {
    let exec = exec.trim();
    if exec.is_empty() {
        return Err(Error::other("a launcher needs a command to run"));
    }
    // An empty name is not a mistake worth a dialog round trip: the program they named is
    // the name, and it can be renamed like any other item afterwards.
    let name = {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            exec.split_whitespace()
                .next()
                .unwrap_or("Launcher")
                .to_string()
        } else {
            trimmed.to_string()
        }
    };
    let target = unique_name(desktop, &sanitize_name(&name), "desktop");
    let mut body =
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nTerminal=false\n");
    let icon = icon.trim();
    if !icon.is_empty() {
        body.push_str(&format!("Icon={icon}\n"));
    }
    std::fs::write(&target, body).map_err(|e| Error::io("write launcher", e))?;
    Ok(target)
}

/// A name the filesystem will accept. Slashes and control characters cannot appear in one;
/// a name that is only dots is not a name; a leading dot *is* kept — someone who types
/// `.profile` means a hidden file, and the desktop shows dotfiles on request.
fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| *c != '/' && !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "Untitled".to_string()
    } else {
        cleaned
    }
}

/// A `.desktop` link file for a URL, which is what a paste of a single `http(s)` URI
/// writes (§6.1).
pub fn write_link(desktop: &Path, name: &str, url: &str) -> Result<PathBuf> {
    let target = unique_name(desktop, name.trim_end_matches(".desktop"), "desktop");
    let body = format!(
        "[Desktop Entry]\nType=Link\nName={}\nURL={}\nIcon=text-html\n",
        strip_desktop(name),
        url
    );
    std::fs::write(&target, body).map_err(|e| Error::io("write link", e))?;
    Ok(target)
}

fn strip_desktop(name: &str) -> String {
    name.trim_end_matches(".desktop").to_string()
}

/// Reveal the item in a file manager (`org.freedesktop.FileManager1.ShowItems`), falling
/// back to opening its parent directory.
pub fn reveal(path: &Path) -> Result<()> {
    let uri = gtk4::gio::File::for_path(path).uri().to_string();
    if zbus::block_on(show_in_manager("ShowItems", vec![uri.clone()])).is_ok() {
        return Ok(());
    }
    // No file manager answering the portal, so open the folder it lives in. A directory is its
    // own containing folder: "Open in Files" on a folder that lands one level up is the opposite
    // of the sentence on the row.
    let folder = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    open_folder(folder)
}

/// The file managers we know by name, for a session that registers none with GIO or the portal.
const FILE_MANAGERS: &[&str] = &[
    "xdg-open",
    "gio",
    "nautilus",
    "dolphin",
    "org.kde.dolphin",
    "thunar",
    "nemo",
    "caja",
    "pcmanfm-qt",
    "pcmanfm",
    "loupe",
    "deepin-file-manager",
];

/// Open a directory in a file manager: the registered default handler, then `xdg-open`, then
/// every manager we can name.
///
/// The order is the usual one and the failure message is the point: `launch_default_for_uri` is
/// how GTK opens a folder, and on a session with no default set for `inode/directory` it answers
/// "no application is registered as suitable" — true, useless, and the reason a row that says
/// "Open in Files" appears to do nothing.
pub fn open_folder(dir: &Path) -> Result<()> {
    let uri = gtk4::gio::File::for_path(dir).uri().to_string();
    if gtk4::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk4::gio::AppLaunchContext>)
        .is_ok()
    {
        return Ok(());
    }
    let mut missing: Vec<&str> = Vec::new();
    for program in FILE_MANAGERS {
        if !installed(program) {
            missing.push(program);
            continue;
        }
        let argv: Vec<String> = if *program == "gio" {
            vec!["gio".into(), "open".into(), uri.clone()]
        } else {
            vec![(*program).into(), dir.to_string_lossy().into_owned()]
        };
        if spawn_detached(&argv, Some(dir)).is_ok() {
            return Ok(());
        }
    }
    Err(Error::other(format!(
        "no file manager to open {}: nothing among {} is installed",
        dir.display(),
        missing.join(", ")
    )))
}

/// The native properties dialog, via `ShowItemProperties`, else reveal.
pub fn properties(path: &Path) -> Result<()> {
    let uri = gtk4::gio::File::for_path(path).uri().to_string();
    if zbus::block_on(show_in_manager("ShowItemProperties", vec![uri])).is_ok() {
        return Ok(());
    }
    reveal(path)
}

async fn show_in_manager(method: &str, uris: Vec<String>) -> std::result::Result<(), zbus::Error> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
    )
    .await?;
    let _: () = proxy.call(method, &(uris, String::new())).await?;
    Ok(())
}

/// A terminal in a directory: the portal-free ladder is `$TERMINAL`, then
/// `[desktop] terminal`, then the usual suspects (§9.3).
/// Is `program` something we could run? A name on `$PATH`, or an absolute path that exists.
///
/// Worth asking before spawning: a configured terminal that is not installed is the commonest
/// way this fails, and the honest answer is to try the next candidate rather than to hand back
/// `No such file or directory` and call the row broken.
pub fn installed(program: &str) -> bool {
    if program.contains('/') {
        return std::path::Path::new(program).exists();
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
            && std::fs::metadata(&candidate)
                .map(|m| {
                    use std::os::unix::fs::PermissionsExt;
                    m.permissions().mode() & 0o111 != 0
                })
                .unwrap_or(false)
    })
}

/// Terminals we know how to ask for a working directory. `None` means the program takes none and
/// is started *in* the directory instead, which most of them honour.
const TERMINALS: &[(&str, Option<&str>)] = &[
    ("foot", Some("--working-directory")),
    ("alacritty", Some("--working-directory")),
    ("kitty", Some("--directory")),
    ("konsole", Some("--workdir")),
    ("gnome-terminal", Some("--working-directory")),
    ("xfce4-terminal", Some("--working-directory")),
    ("mate-terminal", Some("--working-directory")),
    ("tilix", Some("--working-directory")),
    ("terminator", Some("--working-directory")),
    ("ghostty", Some("--working-dir")),
    ("terminology", None),
    ("weston-terminal", None),
    ("xterm", None),
];

/// Every way we know of opening a terminal in `dir`, best guess first.
///
/// Pure, because "which terminal, in what order" is the whole behaviour of the row and nobody
/// should have to install fourteen terminals to find out what it decided.
pub fn terminal_candidates(configured: &str, env: Option<&str>, dir: &Path) -> Vec<Vec<String>> {
    let here = dir.to_string_lossy().into_owned();
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut push = |argv: Vec<String>| {
        if argv.first().is_some_and(|p| !p.is_empty()) && !out.contains(&argv) {
            out.push(argv);
        }
    };
    // Named first, exactly as typed — the person may have put the flags they need in the string,
    // and adding ours to a command line that does not expect them is how a terminal opens with an
    // argument error instead of opening. The directory still reaches it, because every candidate
    // is spawned with `dir` as its working directory.
    for spec in [configured.trim(), env.unwrap_or("").trim()] {
        if !spec.is_empty() {
            push(spec.split_whitespace().map(str::to_string).collect());
        }
    }
    push(vec!["xdg-terminal-exec".into(), here.clone()]);
    push(vec![
        "gio".into(),
        "open".into(),
        format!("x-scheme-handler/terminal:cwd={here}"),
    ]);
    // `wezterm` wants its directory before the subcommand, so it does not fit the table.
    push(vec![
        "wezterm".into(),
        "--cwd".into(),
        here.clone(),
        "start".into(),
    ]);
    for (program, flag) in TERMINALS {
        push(match flag {
            Some(flag) => vec![(*program).into(), format!("{flag}={here}")],
            None => vec![(*program).into()],
        });
    }
    out
}

/// The index of the first candidate whose program is installed. Selection is its own step so the
/// order can be tested without a machine that has every terminal on it.
pub fn first_installed(candidates: &[Vec<String>]) -> Option<usize> {
    candidates
        .iter()
        .position(|argv| argv.first().map(|p| installed(p)).unwrap_or(false))
}

/// Try the candidates in order, skipping what is not installed, and say what was found.
///
/// The two injections are the point: "konsole is missing, foot is installed" is a case that has
/// to be tested, and there is no machine with every terminal on it. Without the seam the only
/// assertion available is whatever this one box happens to have installed.
pub fn try_terminals(
    candidates: &[Vec<String>],
    dir: &Path,
    have: &dyn Fn(&str) -> bool,
    spawn: &dyn Fn(&[String]) -> Result<()>,
) -> Result<Vec<String>> {
    let mut absent: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for argv in candidates {
        let Some(program) = argv.first() else {
            continue;
        };
        if !have(program) {
            // Once each. The configured `konsole` and the known `konsole --workdir=…` are two
            // candidates and one name, and a message that says konsole twice reads like the
            // search stopped early.
            if !absent.iter().any(|seen| seen == program) {
                absent.push(program.clone());
            }
            continue;
        }
        match spawn(argv) {
            Ok(()) => return Ok(argv.clone()),
            Err(e) => failed.push(format!("{} ({e})", argv.join(" "))),
        }
    }
    if failed.is_empty() {
        Err(Error::other(format!(
            "no terminal to open {}: none of {} is installed. Name one with [desktop] terminal, or set $TERMINAL",
            dir.display(),
            absent.join(", ")
        )))
    } else {
        Err(Error::other(format!(
            "no terminal would start in {}: {}",
            dir.display(),
            failed.join("; ")
        )))
    }
}

/// Open a terminal in `dir`.
///
/// The configured terminal is tried first and, when it is missing, the search continues instead
/// of stopping: `terminal = "konsole"` on a machine without konsole used to be the end of the
/// row — one line in the log, nothing on the canvas. A terminal that is installed but refuses to
/// start moves on to the next candidate too, and a walk through the whole list reports what it
/// looked for rather than the first `No such file or directory`.
pub fn open_terminal(dir: &Path, configured: &str) -> Result<()> {
    let env = std::env::var_os("TERMINAL")
        .map(|t| t.to_string_lossy().into_owned())
        .unwrap_or_default();
    let candidates = terminal_candidates(configured, Some(&env), dir);
    try_terminals(&candidates, dir, &|program| installed(program), &|argv| {
        spawn_detached(argv, Some(dir))
    })
    .map(|_| ())
}

/// Spawn detached, unawaited, with the child's stdio dropped.
pub fn spawn_detached(argv: &[String], cwd: Option<&Path>) -> Result<()> {
    let Some((program, args)) = argv.split_first() else {
        return Err(Error::other("nothing to spawn"));
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.spawn()
        .map_err(|e| Error::other(format!("cannot run {program}: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dw-actions-{}-{tag}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_launch_latch_opens_once_per_window() {
        let mut l = Latches::default();
        let p = Path::new("/tmp/x");
        let window = Duration::from_millis(50);
        assert!(l.allow(p, window), "first activation always passes");
        assert!(!l.allow(p, window), "the second double click is swallowed");
        std::thread::sleep(Duration::from_millis(60));
        assert!(l.allow(p, window), "and it reopens after the window");
        l.forget(p);
        assert!(l.allow(p, Duration::from_secs(3600)));
    }

    #[test]
    fn pruning_keeps_recent_latches_only() {
        let mut l = Latches::default();
        l.allow(Path::new("/a"), Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(6));
        l.allow(Path::new("/b"), Duration::from_millis(100));
        l.prune(Duration::from_millis(1));
        assert!(l.allow(Path::new("/a"), Duration::from_secs(100)));
    }

    #[test]
    fn collisions_get_numbered_names() {
        let dir = sandbox("unique");
        assert_eq!(
            unique_name(&dir, "New Folder", "").file_name().unwrap(),
            "New Folder"
        );
        std::fs::create_dir(dir.join("New Folder")).unwrap();
        assert_eq!(
            unique_name(&dir, "New Folder", "").file_name().unwrap(),
            "New Folder (2)"
        );
        std::fs::write(dir.join("New Folder (2)"), "").unwrap();
        assert_eq!(
            unique_name(&dir, "New Folder", "").file_name().unwrap(),
            "New Folder (3)"
        );
        assert_eq!(
            unique_name(&dir, "Image", "png").file_name().unwrap(),
            "Image.png"
        );
        std::fs::write(dir.join("Image.png"), "").unwrap();
        assert_eq!(
            unique_name(&dir, "Image", ".png").file_name().unwrap(),
            "Image (2).png"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_refuses_names_that_escape_the_desktop() {
        let dir = sandbox("rename");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        for bad in ["", "  ", "../evil", "a/b", ".", ".."] {
            assert!(rename(&file, bad).is_err(), "{bad:?} must be refused");
        }
        assert!(rename(&file, "taken.txt").is_ok());
        let taken = dir.join("taken.txt");
        std::fs::write(dir.join("other.txt"), "").unwrap();
        assert!(rename(&taken, "other.txt").is_err(), "no silent overwrite");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_folder_and_file_land_on_the_desktop() {
        let dir = sandbox("create");
        let f = new_folder(&dir, None).unwrap();
        let t = new_file(&dir, None).unwrap();
        assert_eq!(f.parent().unwrap(), dir);
        assert_eq!(t.parent().unwrap(), dir);
        assert!(f.is_dir());
        assert!(t.to_string_lossy().ends_with(".txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_file_is_a_valid_desktop_entry() {
        let dir = sandbox("link");
        let p = write_link(&dir, "DriftWM.desktop", "https://example.org").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("Type=Link"), "{text}");
        assert!(text.contains("URL=https://example.org"));
        let parsed = crate::model::entry::load(&p, "en").unwrap();
        assert_eq!(parsed.url.as_deref(), Some("https://example.org"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn delete_permanently_removes_directories_too() {
        let dir = sandbox("delete");
        let sub = dir.join("gone");
        std::fs::create_dir_all(sub.join("inner")).unwrap();
        std::fs::write(sub.join("inner/f.txt"), "x").unwrap();
        delete_permanently(&sub).unwrap();
        assert!(!sub.exists());
        assert!(delete_permanently(&sub).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_configured_terminal_is_used_verbatim() {
        let dir = sandbox("term");
        // `true` cannot open a terminal, but it proves the configured form wins and that the
        // argv is passed through with the directory as the child's working directory.
        assert!(open_terminal(&dir, "true").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_terminal_is_a_reason_to_keep_looking() {
        // The bug this holds: `terminal = "konsole"` on a machine with no konsole returned
        // `cannot run konsole: No such file or directory` and stopped, so the row looked broken
        // and no second candidate was ever tried.
        let dir = sandbox("term-fall");
        let candidates = terminal_candidates("konsole", Some("foot"), &dir);
        let have = |p: &str| p != "konsole" && p != "foot" && p != "wezterm" && p != "gio";
        let asked = std::cell::RefCell::new(Vec::new());
        let spawn = |argv: &[String]| {
            asked.borrow_mut().push(argv[0].clone());
            if argv[0] == "alacritty" {
                Ok(())
            } else {
                Err(Error::other("cannot run"))
            }
        };
        let won = try_terminals(&candidates, &dir, &have, &spawn).expect("a terminal is found");
        assert_eq!(won[0], "alacritty");
        let asked = asked.borrow();
        assert!(
            !asked.contains(&"konsole".to_string()),
            "not installed, not spawned"
        );
        assert!(!asked.contains(&"foot".to_string()), "same for $TERMINAL");
        assert!(asked.len() > 1, "the search went past the first guess");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_terminal_order_puts_the_named_one_first_and_the_directory_everywhere() {
        let dir = Path::new("/tmp/somewhere odd");
        let cands = terminal_candidates("tilix -e fish", Some("kitty"), dir);
        assert_eq!(
            cands[0],
            vec!["tilix", "-e", "fish"],
            "as typed, not rewritten"
        );
        assert_eq!(cands[1][0], "kitty");
        assert!(cands.iter().any(|a| a[0] == "xdg-terminal-exec"));
        assert!(cands
            .iter()
            .any(|a| a.join(" ").contains("x-scheme-handler/terminal")));
        // Every candidate that takes a directory at all carries it, quoting and all.
        let with_dir = cands
            .iter()
            .filter(|a| a.iter().any(|arg| arg.contains("somewhere odd")))
            .count();
        assert!(with_dir >= 10, "{with_dir} candidates carry the directory");
    }

    #[test]
    fn nothing_installed_says_so_with_the_names() {
        let dir = sandbox("term-none");
        let candidates = terminal_candidates("", None, &dir);
        let err = try_terminals(&candidates, &dir, &|_| false, &|_| Err(Error::other("no")))
            .expect_err("nothing is installed");
        let text = err.to_string();
        assert!(
            text.contains("xterm") && text.contains("installed"),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
