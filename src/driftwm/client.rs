//! The driftwm IPC client: NDJSON over a unix socket, one `Request` per line, one
//! `Reply` per line. Raw because it is hot (subscribe, restore) and needs typed replies.
//!
//! `driftwm msg` stays available for *user-configured* menu commands; this app never
//! shells out to it (§8).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::driftwm::protocol::{
    classify_refusal, socket_path, CanvasPoint, CursorInfo, FocusedWindow, Refusal, Reply, Request,
    Response, StateInfo, WindowInfo, WindowSelector,
};
use crate::error::{Error, Result};

/// How long one request may take before we call the compositor dead. A compositor is a
/// local process: anything past this is a hang, not load.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
    timeout: Duration,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            timeout: CALL_TIMEOUT,
        }
    }

    /// `$DRIFTWM_SOCKET`, else `$XDG_RUNTIME_DIR/driftwm/ipc-$WAYLAND_DISPLAY.sock`,
    /// with a message that names what is missing instead of blaming the app.
    pub fn from_env() -> Result<Client> {
        if let Some(p) = std::env::var_os("DRIFTWM_SOCKET").filter(|s| !s.is_empty()) {
            return Ok(Client::new(PathBuf::from(p)));
        }
        let display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .filter(|d| !d.is_empty())
            .ok_or_else(|| {
                Error::NoSession(
                    "WAYLAND_DISPLAY is not set and DRIFTWM_SOCKET overrides nothing".into(),
                )
            })?;
        let path = socket_path(&display).map_err(Error::NoSession)?;
        Ok(Client::new(path))
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub fn exists(&self) -> bool {
        self.socket.exists()
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub(crate) fn connect(&self) -> Result<UnixStream> {
        UnixStream::connect(&self.socket).map_err(|e| {
            Error::NoSession(format!("cannot connect to {}: {e}", self.socket.display()))
        })
    }

    /// Send one request, read one reply. Each call takes its own connection: the socket
    /// is a local accept(), cheaper than holding a descriptor and its lifecycle for the
    /// few requests a second an icon manager makes.
    pub fn call(&self, req: &Request) -> Result<Response> {
        let stream = self.connect()?;
        let _ = stream.set_write_timeout(Some(self.timeout));
        let _ = stream.set_read_timeout(Some(self.timeout));
        let payload = serde_json::to_vec(req).map_err(|e| Error::other(e.to_string()))?;
        let mut reader = {
            let mut s = stream
                .try_clone()
                .map_err(|e| Error::io("clone socket", e))?;
            s.write_all(&payload)
                .and_then(|()| s.write_all(b"\n"))
                .map_err(|e| Error::io("send driftwm request", e))?;
            s.flush().ok();
            BufReader::new(s)
        };
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| Error::io("read driftwm reply", e))?;
        if read == 0 || line.trim().is_empty() {
            return Err(Error::Driftwm("no response from compositor".into()));
        }
        parse_reply(line.trim_end()).map_err(|e| {
            warn_once(&e.to_string());
            Error::Driftwm(format!("unparseable reply: {e}"))
        })
    }

    fn expect_ok(&self, req: &Request) -> Result<()> {
        self.call(req)?;
        Ok(())
    }

    pub fn state(&self) -> Result<StateInfo> {
        match self.call(&Request::State)? {
            Response::State(info) => Ok(*info),
            other => Err(Error::Driftwm(format!(
                "expected a State reply, got {other:?}"
            ))),
        }
    }

    pub fn cursor(&self) -> Result<CursorInfo> {
        match self.call(&Request::Cursor)? {
            Response::Cursor {
                x,
                y,
                output,
                canvas,
            } => Ok(CursorInfo {
                x,
                y,
                output,
                canvas: canvas.map(|CanvasPoint { x, y }| (x, y)),
            }),
            other => Err(Error::Driftwm(format!(
                "expected a Cursor reply, got {other:?}"
            ))),
        }
    }

    /// Place a window at a frame centre (Y-up). Refusals come back as
    /// [`Error::Driftwm`]; classify them with [`Refusal::of`] before retrying.
    pub fn move_to(&self, window: u64, x: i32, y: i32) -> Result<()> {
        self.expect_ok(&Request::Move {
            window: Some(WindowSelector::Id(window)),
            to: Some((x, y)),
        })
    }

    pub fn move_by_selector(&self, window: WindowSelector, x: i32, y: i32) -> Result<()> {
        self.expect_ok(&Request::Move {
            window: Some(window),
            to: Some((x, y)),
        })
    }

    /// Read one window's frame centre — the "quiet for `commit_idle_ms`" read of §5.2.
    pub fn read_pos(&self, window: u64) -> Result<(i32, i32)> {
        match self.call(&Request::Move {
            window: Some(WindowSelector::Id(window)),
            to: None,
        })? {
            Response::Position { x, y } => Ok((x, y)),
            other => Err(Error::Driftwm(format!(
                "expected a Position reply, got {other:?}"
            ))),
        }
    }

    /// Size the visible frame. Refused loudly while a grab is live (§5.3).
    pub fn resize(&self, window: u64, w: i32, h: i32) -> Result<()> {
        self.expect_ok(&Request::Resize {
            window: Some(WindowSelector::Id(window)),
            to: Some((w, h)),
        })
    }

    pub fn read_size(&self, window: u64) -> Result<(i32, i32)> {
        match self.call(&Request::Resize {
            window: Some(WindowSelector::Id(window)),
            to: None,
        })? {
            Response::Size { width, height } => Ok((width, height)),
            other => Err(Error::Driftwm(format!(
                "expected a Size reply, got {other:?}"
            ))),
        }
    }

    pub fn focus(&self, window: u64) -> Result<()> {
        self.expect_ok(&Request::Focus(Some(WindowSelector::Id(window))))
    }

    pub fn focused(&self) -> Result<Option<FocusedWindow>> {
        match self.call(&Request::Focus(None))? {
            Response::Focused(w) => Ok(w),
            other => Err(Error::Driftwm(format!(
                "expected a Focused reply, got {other:?}"
            ))),
        }
    }

    pub fn close(&self, window: u64) -> Result<()> {
        self.expect_ok(&Request::Close(Some(WindowSelector::Id(window))))
    }

    pub fn set_pin(&self, window: u64, pinned: bool) -> Result<()> {
        self.expect_ok(&Request::Pin {
            window: Some(WindowSelector::Id(window)),
            value: Some(pinned),
        })
    }

    /// Run any `[keybindings]` action (`zoom-to-fit`, `go-to-bookmark work`, …).
    pub fn action(&self, grammar: &str) -> Result<()> {
        self.expect_ok(&Request::Action(grammar.to_string()))
    }

    pub fn camera(&self) -> Result<(f64, f64)> {
        match self.call(&Request::Camera(None))? {
            Response::Camera { x, y } => Ok((x, y)),
            other => Err(Error::Driftwm(format!(
                "expected a Camera reply, got {other:?}"
            ))),
        }
    }

    pub fn zoom(&self) -> Result<f64> {
        match self.call(&Request::Zoom(None))? {
            Response::Zoom(z) => Ok(z),
            other => Err(Error::Driftwm(format!(
                "expected a Zoom reply, got {other:?}"
            ))),
        }
    }

    pub fn bookmarks(&self) -> Result<BTreeMap<String, [f64; 2]>> {
        match self.call(&Request::Bookmark {
            name: None,
            to: None,
            delete: false,
        })? {
            Response::Bookmarks(map) => Ok(map),
            other => Err(Error::Driftwm(format!(
                "expected a Bookmarks reply, got {other:?}"
            ))),
        }
    }

    /// One bookmark's canvas point, for the `bookmarks` submenu's "go to" rows.
    pub fn bookmark(&self, name: &str) -> Result<(f64, f64)> {
        match self.call(&Request::Bookmark {
            name: Some(name.to_string()),
            to: None,
            delete: false,
        })? {
            Response::Bookmark { x, y } => Ok((x, y)),
            other => Err(Error::Driftwm(format!(
                "expected a Bookmark reply, got {other:?}"
            ))),
        }
    }

    /// Our own windows: `driftwm.desktop`, is_widget, and ours by PID — never a
    /// `starts_with` match, which would swallow `driftwm.desktop.dialog` (§D4).
    ///
    /// Deliberately not filtered on `is_widget`: one process has one app id, so this is the
    /// only question the compositor can answer about ownership, and asking it also about
    /// widgets means a session with no window rule reports no windows at all — the icons
    /// then go unplaced and the reason is invisible. Whether a window is an icon, a menu or
    /// a dialog is read from its title by the caller.
    /// The same, for any of the ids this process uses.
    ///
    /// A menu is looked up this way because its id is the one thing that depends on a
    /// library behaviour rather than on us: if GTK ever stops honouring a per-window id, the
    /// menu window arrives under the process default and a strict single-id match finds
    /// nothing — the menu would then open wherever the compositor felt like putting it, with
    /// nothing in the log to say why.
    pub fn our_windows_any(state: &StateInfo, app_ids: &[&str], pid: u32) -> Vec<WindowInfo> {
        state
            .windows
            .iter()
            .filter(|w| app_ids.contains(&w.app_id.as_str()) && w.pid == Some(pid))
            .cloned()
            .collect()
    }

    pub fn our_windows(state: &StateInfo, app_id: &str, pid: u32) -> Vec<WindowInfo> {
        state
            .windows
            .iter()
            .filter(|w| w.app_id == app_id && w.pid == Some(pid))
            .cloned()
            .collect()
    }
}

/// Parse one NDJSON reply line. Unknown *fields* are tolerated by the vendored types;
/// an unknown shape is the loud, once-only warning the plan asks for.
pub fn parse_reply(line: &str) -> std::result::Result<Response, serde_json::Error> {
    let reply: Reply = serde_json::from_str(line)?;
    match reply {
        Ok(response) => Ok(response),
        Err(message) => Err(serde_json::Error::io(std::io::Error::other(format!(
            "compositor refused: {message}"
        )))),
    }
}

/// One `WARN` per process about a shape we could not read — the rest of the log should
/// be about the user's files, and `doctor` re-reports it on demand.
fn warn_once(detail: &str) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "driftwm sent a reply this build cannot parse ({detail}); the IPC protocol may \
             have drifted — `driftwm-desktop status` shows what this process sees"
        );
    }
}

impl Refusal {
    /// Classify an error we got back from a write.
    pub fn of(err: &Error) -> Refusal {
        match err {
            Error::Driftwm(m) => classify_refusal(m),
            _ => Refusal::Permanent,
        }
    }

    /// The backoff ladder for a refusal that time can fix: three tries.
    pub fn backoff(self) -> &'static [Duration] {
        // Named constants so the slices are `'static` rather than temporaries.
        const RETRY: [Duration; 3] = [
            Duration::from_millis(150),
            Duration::from_millis(300),
            Duration::from_millis(600),
        ];
        const NEVER: [Duration; 0] = [];
        match self {
            Refusal::Interactive => &RETRY,
            // "not on screen yet" is answered by the next snapshot, not by sleeping;
            // anything else is answered by never.
            Refusal::NotOnScreenYet | Refusal::Permanent => &NEVER,
        }
    }

    /// Whether the caller should wait for a snapshot instead of retrying.
    pub fn waits_for_snapshot(self) -> bool {
        self == Refusal::NotOnScreenYet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_classification_matches_upstream_wording() {
        assert_eq!(
            classify_refusal("window is not on screen yet"),
            Refusal::NotOnScreenYet
        );
        assert_eq!(
            classify_refusal("cannot resize: window is under an interactive move or resize"),
            Refusal::Interactive
        );
        assert_eq!(
            classify_refusal("window is still settling one"),
            Refusal::Interactive
        );
        assert_eq!(classify_refusal("window is pinned"), Refusal::Permanent);
        assert_eq!(classify_refusal("no such window"), Refusal::Permanent);
        assert_eq!(Refusal::Interactive.backoff().len(), 3);
        assert!(Refusal::NotOnScreenYet.backoff().is_empty());
        assert!(Refusal::NotOnScreenYet.waits_for_snapshot());
    }

    #[test]
    fn a_refusal_arrives_as_a_driftwm_error() {
        let err = parse_reply(r#"{"Err":"window is not on screen yet"}"#).unwrap_err();
        assert_eq!(
            Refusal::of(&Error::Driftwm(err.to_string())),
            Refusal::NotOnScreenYet
        );
    }

    #[test]
    fn our_window_filter_is_exact_and_pid_bound() {
        let mk = |app_id: &str, widget: bool, pid: Option<u32>| WindowInfo {
            id: 1,
            app_id: app_id.into(),
            title: "notes.txt".into(),
            position: [0, 0],
            size: [10, 10],
            is_focused: false,
            is_widget: widget,
            suspended: false,
            mode: crate::driftwm::protocol::WindowMode::Normal,
            pid,
        };
        let state = StateInfo {
            camera: (0.0, 0.0),
            zoom: 1.0,
            layout: String::new(),
            layout_short: String::new(),
            windows: vec![
                mk("driftwm.desktop", true, Some(42)),
                // A `starts_with` filter would wrongly take this too: one app id covers the
                // process, and no other process claims a name under our dot.
                mk("driftwm.desktop.dialog", true, Some(42)),
                // Someone else's widget with our app_id is not ours either — the pid is the
                // only ownership the compositor can be asked about.
                mk("driftwm.desktop", true, Some(7)),
                // Ours, and *not* a widget: whether a window is furniture is not this
                // filter's business, because a session with no window rule would then
                // report no windows and the icons would go unplaced for an invisible
                // reason. The title says what a window is; see `ui::icon_name_of`.
                mk("driftwm.desktop", false, Some(42)),
            ],
            fullscreen: vec![],
            pinned: vec![],
            layers: vec![],
            canvas_layers: vec![],
            outputs: vec![],
            active_bookmark: None,
        };
        let ours = Client::our_windows(&state, "driftwm.desktop", 42);
        assert_eq!(ours.len(), 2, "our pid, exact app id, widget or not");
        assert!(ours.iter().all(|w| w.app_id == "driftwm.desktop"));
    }

    #[test]
    fn connecting_to_a_missing_socket_says_which_one() {
        let c = Client::new("/run/user/0/driftwm/ipc-wayland-9.sock");
        let err = c.call(&Request::State).unwrap_err();
        assert!(err.is_no_session(), "{err}");
        assert!(err.to_string().contains("ipc-wayland-9.sock"), "{err}");
    }
}
