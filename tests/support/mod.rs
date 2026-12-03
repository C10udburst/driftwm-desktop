//! A scripted compositor: a real Unix socket server speaking the vendored driftwm
//! protocol, so the client, the subscriber and the position store can be tested against a
//! compositor without a display, a GPU, or a monitor (§14.2).
//!
//! This is not a mock. `Client::new(fake.socket())` is the same code path that talks to
//! driftwm — same framing, same `{"Ok":…}`/`{"Err":…}` replies, same `Event::State` push
//! lines after a `Subscribe` — which is what makes the interesting failures reachable: a
//! reply shape we misread, a refusal we classify as permanent when the compositor means
//! "ask again", a snapshot storm a slow UI thread cannot drain.
//!
//! Upstream honours `$DRIFTWM_SOCKET`, so a *running* desktop can be pointed at this
//! server too; the integration tests set it explicitly rather than through the
//! environment, because tests that mutate the process environment race each other.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use driftwm_desktop::driftwm::protocol::{
    CanvasPoint, Event, OutputInfo, Reply, Request, Response, StateInfo, WindowInfo, WindowMode,
    WindowSelector,
};

/// How long a connection waits for the next request line, and how often the accept loop
/// notices it has been told to stop. Small numbers, because a test teardown should not
/// have a second of anything in it.
const POLL: Duration = Duration::from_millis(20);

/// A desktop with four icons on it, in the shape driftwm sends: the icon app id, widget
/// windows, positions in canvas units, and Pango-sized frames.
pub fn fixture_state() -> StateInfo {
    let window = |id: u64, title: &str, x: i32, y: i32, w: i32, h: i32| WindowInfo {
        id,
        app_id: "driftwm.desktop".into(),
        title: title.into(),
        position: [x, y],
        size: [w, h],
        is_focused: false,
        is_widget: true,
        suspended: false,
        mode: WindowMode::Normal,
        pid: Some(std::process::id()),
    };
    StateInfo {
        camera: (1_000.0, 2_000.0),
        zoom: 1.0,
        layout: "English (US)".into(),
        layout_short: "us".into(),
        windows: vec![
            window(10, "notes.txt", 900, 2_050, 120, 80),
            window(11, "todo.md", 1_040, 2_050, 110, 80),
            window(12, "photo.jpg", 1_180, 2_050, 130, 80),
            window(13, "projects", 900, 1_950, 140, 80),
        ],
        fullscreen: Vec::new(),
        pinned: Vec::new(),
        layers: Vec::new(),
        canvas_layers: Vec::new(),
        outputs: vec![OutputInfo {
            name: "DP-1".into(),
            camera: (1_000.0, 2_000.0),
            zoom: 1.0,
            size: [1_920, 1_080],
            active: true,
            active_bookmark: None,
        }],
        active_bookmark: None,
    }
}

#[derive(Clone)]
struct Server {
    state: Arc<Mutex<StateInfo>>,
    /// Every request the server has answered, in order, for assertions.
    log: Arc<Mutex<Vec<Request>>>,
    /// When set, every *write* request is refused with this exact message — which is how a
    /// test reproduces driftwm's "not on screen yet" and "interactive move" refusals.
    refusal: Arc<Mutex<Option<String>>>,
    /// Delay before every reply, to make a client timeout reachable.
    latency: Arc<Mutex<Duration>>,
    /// One sender per subscribed connection.
    subscribers: Arc<Mutex<Vec<Sender<String>>>>,
    stop: Arc<AtomicBool>,
    connections: Arc<AtomicU64>,
}

/// The running fake. Dropping it stops the server and removes the socket.
pub struct Fake {
    socket: PathBuf,
    dir: PathBuf,
    server: Server,
    acceptor: Option<JoinHandle<()>>,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl Fake {
    /// Start a server on a private socket in `$TMPDIR`.
    pub fn start(state: StateInfo) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("driftwm-fake-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir for the fake compositor");
        // Socket paths are limited to ~108 bytes on Linux, so the name stays short and the
        // directory is not the deep repo path a test might otherwise leave behind.
        let socket = dir.join(format!("ipc-wayland-{n}.sock"));
        let listener = UnixListener::bind(&socket).expect("bind the fake compositor socket");
        listener
            .set_nonblocking(true)
            .expect("non-blocking accept for the fake compositor");

        let server = Server {
            state: Arc::new(Mutex::new(state)),
            log: Arc::new(Mutex::new(Vec::new())),
            refusal: Arc::new(Mutex::new(None)),
            latency: Arc::new(Mutex::new(Duration::from_secs(0))),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            stop: Arc::new(AtomicBool::new(false)),
            connections: Arc::new(AtomicU64::new(0)),
        };
        let acceptor = {
            let server = server.clone();
            std::thread::Builder::new()
                .name("fake-compositor".into())
                .spawn(move || accept_loop(listener, server))
                .expect("spawn the fake compositor")
        };
        Self {
            socket,
            dir,
            server,
            acceptor: Some(acceptor),
        }
    }

    /// A server with the standard four-icon desktop.
    pub fn with_fixture() -> Self {
        Self::start(fixture_state())
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The camera the fake currently reports.
    pub fn state(&self) -> StateInfo {
        self.server.state.lock().unwrap().clone()
    }

    /// Every request answered, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.server.log.lock().unwrap().clone()
    }

    /// Refuse every write with `message`, exactly as driftwm would word it.
    pub fn refuse(&self, message: impl Into<String>) {
        *self.server.refusal.lock().unwrap() = Some(message.into());
    }

    pub fn accept_writes(&self) {
        *self.server.refusal.lock().unwrap() = None;
    }

    /// Answer every request `delay` late.
    pub fn lag(&self, delay: Duration) {
        *self.server.latency.lock().unwrap() = delay;
    }

    pub fn connections(&self) -> u64 {
        self.server.connections.load(Ordering::SeqCst)
    }

    /// Change the reported state and push it to every subscriber, as a compositor does on
    /// the frame it settles a window.
    pub fn push(&self, edit: impl FnOnce(&mut StateInfo)) {
        let line = {
            let mut state = self.server.state.lock().unwrap();
            edit(&mut state);
            line(&Event::State(state.clone()))
        };
        let mut dead = Vec::new();
        for (i, tx) in self.server.subscribers.lock().unwrap().iter().enumerate() {
            if tx.send(line.clone()).is_err() {
                dead.push(i);
            }
        }
        if !dead.is_empty() {
            let mut subs = self.server.subscribers.lock().unwrap();
            for i in dead.into_iter().rev() {
                subs.remove(i);
            }
        }
    }

    /// Move one window across `frames` steps and then go quiet — the snapshot shape a real
    /// drag produces, which is what the settle logic and the store have to survive.
    pub fn simulate_drag(&self, id: u64, dx: i32, dy: i32, frames: u32) {
        for step in 1..=frames {
            let fraction = step as f64 / frames as f64;
            let (dx, dy) = (
                (dx as f64 * fraction).round() as i32,
                (dy as f64 * fraction).round() as i32,
            );
            self.push(|state| {
                if let Some(w) = state.windows.iter_mut().find(|w| w.id == id) {
                    w.position = [900 + dx, 2_050 + dy];
                }
            });
        }
    }

    /// Stop the server and clean the socket away. Safe to call more than once, and called
    /// by `Drop`.
    pub fn shutdown(mut self) {
        self.server.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.acceptor.take() {
            let _ = join.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.server.stop.store(true, Ordering::SeqCst);
    }
}

fn line(event: &Event) -> String {
    let mut s = serde_json::to_string(event).expect("an Event always serializes");
    s.push('\n');
    s
}

fn reply(value: Reply) -> String {
    let mut s = serde_json::to_string(&value).expect("a Reply always serializes");
    s.push('\n');
    s
}

fn accept_loop(listener: UnixListener, server: Server) {
    while !server.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                server.connections.fetch_add(1, Ordering::SeqCst);
                let server = server.clone();
                let _ = std::thread::Builder::new()
                    .name("fake-compositor-conn".into())
                    .spawn(move || serve(stream, server));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
            Err(_) => return,
        }
    }
}

fn serve(stream: UnixStream, server: Server) {
    let _ = stream.set_read_timeout(Some(POLL));
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = writer;
    let mut pending = String::new();

    loop {
        if server.stop.load(Ordering::SeqCst) {
            return;
        }
        let Some(request_line) = read_line(&mut reader, &mut pending, &server.stop) else {
            return;
        };
        let Ok(request) = serde_json::from_str::<Request>(&request_line) else {
            let _ = writer.write_all(reply(Err("unparseable request".into())).as_bytes());
            continue;
        };
        if *server.latency.lock().unwrap() > Duration::from_secs(0) {
            std::thread::sleep(*server.latency.lock().unwrap());
        }
        server.log.lock().unwrap().push(request.clone());

        if request == Request::Subscribe {
            // Upstream's contract: acknowledge, then push. The connection stops being
            // readable for requests at that point, which is why the loop below never
            // looks for another line.
            let current = line(&Event::State(server.state.lock().unwrap().clone()));
            let (tx, rx) = channel::<String>();
            server.subscribers.lock().unwrap().push(tx);
            if writer
                .write_all(reply(Ok(Response::Ok)).as_bytes())
                .is_err()
            {
                return;
            }
            let _ = writer.write_all(current.as_bytes());
            let _ = writer.flush();
            push_forever(&mut writer, rx, &server.stop);
            return;
        }

        let answer = answer(&request, &server);
        if writer.write_all(reply(answer).as_bytes()).is_err() {
            return;
        }
        let _ = writer.flush();
    }
}

/// Drain the push channel until the subscriber goes away or the server stops. Writes are
/// flushed per event: a test that watches the client coalesce snapshots is watching
/// whether lines arrive, so they have to leave this thread when they are sent.
fn push_forever(writer: &mut UnixStream, rx: Receiver<String>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(POLL) {
            Ok(line) => {
                if writer.write_all(line.as_bytes()).is_err() {
                    return;
                }
                let _ = writer.flush();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Read one `\n`-terminated line across `read` timeouts, so a connection notices a
/// teardown without needing a second thread to interrupt it.
fn read_line(
    reader: &mut BufReader<UnixStream>,
    pending: &mut String,
    stop: &AtomicBool,
) -> Option<String> {
    let mut byte = [0u8; 1];
    loop {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match reader.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {
                pending.push(byte[0] as char);
                if byte[0] == b'\n' {
                    let out = std::mem::take(pending);
                    let trimmed = out.trim().to_string();
                    if !trimmed.is_empty() {
                        return Some(trimmed);
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    }
}

fn window_mut<'a>(
    state: &'a mut StateInfo,
    selector: &Option<WindowSelector>,
) -> Option<&'a mut WindowInfo> {
    match selector {
        // driftwm targets the focused window; the fixture focuses the first one.
        None => state.windows.first_mut(),
        Some(WindowSelector::Id(id)) => state.windows.iter_mut().find(|w| w.id == *id),
        Some(WindowSelector::AppId(needle)) => state.windows.iter_mut().find(|w| {
            w.app_id
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase())
        }),
    }
}

fn answer(request: &Request, server: &Server) -> Reply {
    let mut state = server.state.lock().unwrap();
    let refused = || -> Option<Reply> {
        server
            .refusal
            .lock()
            .unwrap()
            .clone()
            .map(|message| Err(message.to_string()))
    };
    match request {
        Request::State => Ok(Response::State(Box::new(state.clone()))),
        Request::Cursor => Ok(Response::Cursor {
            x: 1_300.0,
            y: 400.0,
            output: "DP-1".into(),
            canvas: Some(CanvasPoint {
                x: 1_010.0,
                y: 2_020.0,
            }),
        }),
        Request::Camera(to) => {
            if let Some((x, y)) = to {
                if let Some(r) = refused() {
                    return r;
                }
                state.camera = (*x, *y);
            }
            Ok(Response::Camera {
                x: state.camera.0,
                y: state.camera.1,
            })
        }
        Request::Zoom(to) => {
            if let Some(z) = to {
                if let Some(r) = refused() {
                    return r;
                }
                state.zoom = *z;
            }
            Ok(Response::Zoom(state.zoom))
        }
        Request::Move { window, to } => match to {
            None => window_mut(&mut state, window).map_or_else(
                || Err("no such window".into()),
                |w| {
                    Ok(Response::Position {
                        x: w.position[0],
                        y: w.position[1],
                    })
                },
            ),
            Some((x, y)) => {
                if let Some(r) = refused() {
                    return r;
                }
                match window_mut(&mut state, window) {
                    Some(w) => {
                        w.position = [*x, *y];
                        Ok(Response::Ok)
                    }
                    None => Err("no such window".into()),
                }
            }
        },
        Request::Resize { window, to } => match to {
            None => window_mut(&mut state, window).map_or_else(
                || Err("no such window".into()),
                |w| {
                    Ok(Response::Size {
                        width: w.size[0],
                        height: w.size[1],
                    })
                },
            ),
            Some((w_width, h_height)) => {
                if let Some(r) = refused() {
                    return r;
                }
                match window_mut(&mut state, window) {
                    Some(w) => {
                        w.size = [*w_width, *h_height];
                        Ok(Response::Ok)
                    }
                    None => Err("no such window".into()),
                }
            }
        },
        Request::Pin { value, .. } => match value {
            // A pin query. The fake never pins anything of its own accord, so the answer is
            // always "no"; what a client exercises here is the shape of the reply.
            None => Ok(Response::Pin(false)),
            Some(_) => {
                if let Some(r) = refused() {
                    return r;
                }
                Ok(Response::Ok)
            }
        },
        Request::Focus(target) => match target {
            None => Ok(Response::Focused(state.windows.first().map(|w| {
                driftwm_desktop::driftwm::protocol::FocusedWindow {
                    id: w.id,
                    app_id: Some(w.app_id.clone()),
                }
            }))),
            Some(selector) => {
                if let Some(r) = refused() {
                    return r;
                }
                // Which window, decided before anything is written: the borrow of the one
                // window cannot outlive the read of the list it lives in.
                let target = {
                    let read = &*state;
                    match selector {
                        WindowSelector::Id(id) => {
                            read.windows.iter().find(|w| w.id == *id).map(|w| w.id)
                        }
                        WindowSelector::AppId(needle) => read
                            .windows
                            .iter()
                            .find(|w| {
                                w.app_id
                                    .to_ascii_lowercase()
                                    .contains(&needle.to_ascii_lowercase())
                            })
                            .map(|w| w.id),
                    }
                };
                match target {
                    None => Err("no such window".into()),
                    Some(id) => {
                        for w in state.windows.iter_mut() {
                            w.is_focused = w.id == id;
                        }
                        Ok(Response::Ok)
                    }
                }
            }
        },
        Request::Close(target) => {
            if let Some(r) = refused() {
                return r;
            }
            let keep = match target {
                None => state.windows.first().map(|w| w.id),
                Some(WindowSelector::Id(id)) => Some(*id),
                Some(WindowSelector::AppId(_)) => None,
            };
            let before = state.windows.len();
            if let Some(id) = keep {
                state.windows.retain(|w| w.id != id);
            }
            if state.windows.len() == before {
                Err("no such window".into())
            } else {
                Ok(Response::Ok)
            }
        }
        Request::Action(name) => {
            if let Some(r) = refused() {
                return r;
            }
            // An action the config does not define is refused the way driftwm refuses it,
            // because a menu `exec` line has to cope with that answer.
            if name.trim().is_empty() {
                Err("unknown action".into())
            } else {
                Ok(Response::Ok)
            }
        }
        Request::Bookmark { name, to, delete } => {
            let mut books: BTreeMap<String, [f64; 2]> = BTreeMap::new();
            books.insert("home".into(), [1_000.0, 2_000.0]);
            match (name, to, *delete) {
                (None, _, false) => Ok(Response::Bookmarks(books)),
                (Some(n), None, false) => books
                    .get(n)
                    .map(|[x, y]| Ok(Response::Bookmark { x: *x, y: *y }))
                    .unwrap_or_else(|| Err(format!("no bookmark {n}"))),
                (Some(_), Some((x, y)), false) => Ok(Response::Bookmark { x: *x, y: *y }),
                (Some(_), _, true) => Ok(Response::Ok),
                (None, _, true) => Err("delete needs a name".into()),
            }
        }
        Request::Subscribe => Err("subscribe is answered by the connection".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_is_the_shape_the_app_expects() {
        let state = fixture_state();
        assert_eq!(state.windows.len(), 4);
        assert!(state.windows.iter().all(|w| w.is_widget));
        assert!(state.windows.iter().all(|w| w.app_id == "driftwm.desktop"));
        // The JSON a real compositor sends must parse into this, and back out.
        let json = serde_json::to_string(&state).unwrap();
        let back: StateInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(back, state);
    }
}
