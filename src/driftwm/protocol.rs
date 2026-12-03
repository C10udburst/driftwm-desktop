// SPDX-License-Identifier: GPL-3.0-only
//
// Vendored from driftwm `src/ipc/protocol.rs` at 4db7d636de39090b02367f787f15247533811a2e
// (driftwm 0.21.1+). driftwm is GPL-3.0-only, the same licence as this program, so the
// wire types travel with their headers intact. Trimmed to the requests this client
// sends and the replies it can receive; every `#[serde(default)]` and unknown-field
// tolerance upstream ships is kept, because IPC drift must degrade loudly, not fatally.
//
// Refresh this file whenever driftwm's protocol changes, and re-run the fixtures in
// tests/fixtures/ against the new compositor.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Selects a window: by stable id (JSON number) or case-insensitive `app_id`
/// substring (JSON string). Untagged, so the wire form is just `5` or `"term"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WindowSelector {
    Id(u64),
    AppId(String),
}

impl WindowSelector {
    pub fn id(id: u64) -> Self {
        WindowSelector::Id(id)
    }
}

/// A command from a client to the compositor. Variants carrying `Option<_>` read when
/// `None` and write when `Some`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// Coordinates are the viewport center, Y-up.
    Camera(Option<(f64, f64)>),
    /// Set value is clamped to the supported range.
    Zoom(Option<f64>),
    /// The pointer in the global output layout (screen space, not canvas), plus the
    /// output it is on and, unless the session is locked, its canvas point.
    Cursor,
    State,
    /// Switches the connection to push mode: after the `Ok` reply the server writes one
    /// [`Event`] line immediately and another on every rendered frame while state keeps
    /// changing.
    Subscribe,
    /// Focus a window when `Some`; read the focused window's `app_id` when `None`.
    Focus(Option<WindowSelector>),
    /// Move or query a window. `window` `None` targets the focused window; `to` `None`
    /// reads the position instead of setting it. Coordinates are visible-frame center,
    /// Y-up (the window-rule convention).
    Move {
        #[serde(default)]
        window: Option<WindowSelector>,
        #[serde(default)]
        to: Option<(i32, i32)>,
    },
    /// Resize or query a window. Dimensions are the window's visible frame in canvas
    /// units; a set is clamped to the client's declared minimum and maximum.
    Resize {
        #[serde(default)]
        window: Option<WindowSelector>,
        #[serde(default)]
        to: Option<(i32, i32)>,
    },
    /// Get or set whether a window is pinned to the screen.
    Pin {
        #[serde(default)]
        window: Option<WindowSelector>,
        #[serde(default)]
        value: Option<bool>,
    },
    /// Close a window (the focused one when `None`); errors when nothing matches.
    Close(Option<WindowSelector>),
    /// Run a config action by its config-grammar string, e.g. `"zoom-to-fit"`. Any
    /// keybindable action is reachable — which is exactly what menu `exec` lines use.
    Action(String),
    /// List, get, set, or delete bookmarks (name → canvas point, Y-up).
    Bookmark {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        to: Option<(f64, f64)>,
        #[serde(default)]
        delete: bool,
    },
}

/// A successful reply payload. Pairs with [`Request`] variants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Camera {
        x: f64,
        y: f64,
    },
    Zoom(f64),
    Cursor {
        x: f64,
        y: f64,
        output: String,
        /// Absent while the session is locked: the lock screen covers the canvas, so
        /// the pointer has no place on it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canvas: Option<CanvasPoint>,
    },
    /// Boxed so the whole-state snapshot doesn't bloat every other (tiny) reply variant.
    /// Serde-transparent, so the wire shape is unchanged.
    State(Box<StateInfo>),
    Focused(Option<FocusedWindow>),
    /// Visible-frame center, Y-up coordinates.
    Position {
        x: i32,
        y: i32,
    },
    /// A window's visible frame size — content plus title bar and border.
    Size {
        width: i32,
        height: i32,
    },
    /// Whether a window is pinned to the screen.
    Pin(bool),
    /// Every bookmark, name → [x, y] (Y-up), sorted by name.
    Bookmarks(BTreeMap<String, [f64; 2]>),
    /// One bookmark's canvas point (Y-up), echoed on get and set.
    Bookmark {
        x: f64,
        y: f64,
    },
    Ok,
}

/// The result of a request: `Ok(Response)` or a human-readable error string.
pub type Reply = Result<Response, String>;

/// A canvas point, Y-up: the convention `move`, `camera` and window rules take.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CanvasPoint {
    pub x: f64,
    pub y: f64,
}

/// The focused window in a [`Response::Focused`] reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FocusedWindow {
    pub id: u64,
    pub app_id: Option<String>,
}

/// The full compositor state snapshot: the payload of a [`Response::State`] reply and of
/// a subscription [`Event::State`]. Whole-state, so a subscriber can re-derive
/// everything from each snapshot without tracking granular events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateInfo {
    pub camera: (f64, f64),
    pub zoom: f64,
    /// Active keyboard layout, full XKB name (e.g. `English (US)`).
    #[serde(default)]
    pub layout: String,
    /// The configured layout code for the active group (e.g. `us`).
    #[serde(default)]
    pub layout_short: String,
    #[serde(default)]
    pub windows: Vec<WindowInfo>,
    /// Fullscreen + screen-pinned windows, which live in screen space and are therefore
    /// excluded from `windows` (canvas coords).
    #[serde(default)]
    pub fullscreen: Vec<OutputFullscreen>,
    #[serde(default)]
    pub pinned: Vec<OutputPinned>,
    /// Namespaces of screen-space layer-shell surfaces.
    #[serde(default)]
    pub layers: Vec<String>,
    #[serde(default)]
    pub canvas_layers: Vec<CanvasLayerInfo>,
    /// Per-output camera state.
    #[serde(default)]
    pub outputs: Vec<OutputInfo>,
    #[serde(default)]
    pub active_bookmark: Option<String>,
}

/// One output's viewport in the `state` reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputInfo {
    pub name: String,
    pub camera: (f64, f64),
    pub zoom: f64,
    pub size: [i32; 2],
    pub active: bool,
    #[serde(default)]
    pub active_bookmark: Option<String>,
}

/// A line pushed to a subscribed connection. Not wrapped in a `Reply` — events are
/// one-way and can't fail per-request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    State(StateInfo),
}

/// Which compositor-side size mode a canvas window is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WindowMode {
    #[default]
    Normal,
    /// `fit-window` or `fit-window-snapped`.
    Fit,
    /// `fill-window`.
    Fill,
}

/// One window in the canvas inventory. `position` and `size` describe the window's
/// **visible frame** — content plus any compositor-drawn title bar and border — with
/// `position` its center, Y-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub position: [i32; 2],
    pub size: [i32; 2],
    pub is_focused: bool,
    pub is_widget: bool,
    /// A compositor-drawn stand-in for a suspended window (no live client).
    #[serde(default)]
    pub suspended: bool,
    #[serde(default)]
    pub mode: WindowMode,
    /// The PID of the process that opened the window's Wayland connection, from the
    /// socket's credentials. Absent with no client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// A fullscreen window in the IPC `state` reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputFullscreen {
    pub id: u64,
    pub output: String,
    pub app_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// A screen-pinned window in the IPC `state` reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputPinned {
    pub id: u64,
    pub output: String,
    pub app_id: String,
    pub title: String,
    pub position: [i32; 2],
    pub size: [i32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// A canvas-positioned layer surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasLayerInfo {
    pub app_id: String,
    pub position: [i32; 2],
    pub size: [i32; 2],
}

/// Path to the IPC socket for a given `WAYLAND_DISPLAY` name:
/// `$XDG_RUNTIME_DIR/driftwm/ipc-<wayland_display>.sock`.
pub fn socket_path(wayland_display: &str) -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .ok_or("XDG_RUNTIME_DIR is not set, so there is no IPC socket directory")?;
    Ok(socket_path_in(Path::new(&dir), wayland_display))
}

/// [`socket_path`] under an explicit runtime directory.
pub fn socket_path_in(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    runtime_dir
        .join("driftwm")
        .join(format!("ipc-{wayland_display}.sock"))
}

/// The cursor reply, named so callers stop destructuring an enum variant.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorInfo {
    pub x: f64,
    pub y: f64,
    pub output: String,
    pub canvas: Option<(f64, f64)>,
}

/// The three answers a compositor refusal can mean, each with its own remedy (§5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The window exists but driftwm has no geometry for it yet: retry on the next
    /// snapshot, not on a timer.
    NotOnScreenYet,
    /// An interactive move/resize, or a settle still running: back off and try again.
    Interactive,
    /// Pinned, fullscreen, gone, never there — one `WARN`, no retry.
    Permanent,
}

/// Classify a refusal so a losing write logs once instead of per frame.
pub fn classify_refusal(message: &str) -> Refusal {
    let m = message.to_ascii_lowercase();
    if m.contains("not on screen") {
        Refusal::NotOnScreenYet
    } else if m.contains("interactive") || m.contains("settling") {
        Refusal::Interactive
    } else {
        Refusal::Permanent
    }
}
