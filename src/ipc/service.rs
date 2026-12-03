//! `org.driftwm.Desktop` — the second-instance forwarder (§1).
//!
//! One instance owns the bus name. Every other invocation decodes its argv into a
//! [`Command`], calls `Run` with the JSON of it, prints the reply and exits; nothing but
//! the compositor can make a window appear, so a second daemon would fight the first over
//! the same icon windows.
//!
//! zbus 6 dropped the blocking API, so the service lives on its own thread inside
//! `zbus::block_on`, parked on the connection's message stream — which is what keeps the
//! single-threaded runtime servicing calls. The UI thread never awaits D-Bus: the handler
//! below only pushes into the UI channel and returns.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use futures_util::stream::StreamExt;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::ipc::command::Command;
use crate::ui::{Bridge, UiInbound};

pub const BUS_NAME: &str = "org.driftwm.Desktop";
pub const OBJECT_PATH: &str = "/org/driftwm/Desktop";
pub const INTERFACE: &str = "org.driftwm.Desktop";

/// The live status blob, readable without waking the UI thread.
#[derive(Clone, Default)]
pub struct StatusHandle(Arc<RwLock<Value>>);

impl StatusHandle {
    pub fn set(&self, value: Value) {
        if let Ok(mut slot) = self.0.write() {
            *slot = value;
        }
    }

    pub fn json(&self) -> String {
        self.0
            .read()
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "{}".into())
    }
}

/// What the desktop is willing to announce.
///
/// A signal is the only way a script learns that something happened *while it was waiting*
/// for it; everything else in this interface is a question. The names are the plan's (§"the
/// bus"), and each one is emitted at exactly the place the thing becomes true, so a listener
/// never sees `ItemAdded` for a file that was not there when it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The desktop has its windows, its name on the bus and its first snapshot.
    Ready,
    /// A file appeared on the desktop.
    ItemAdded(String),
    /// A file left it — deleted, trashed, or moved out.
    ItemRemoved(String),
    /// A file kept its place and changed its name.
    ItemRenamed { from: String, to: String },
    /// The state file was written.
    PositionsSaved,
    /// The config was reloaded, so menus and settings are the file's again.
    ConfigReloaded,
}

/// The UI thread's way into the bus thread's emitter.
///
/// `zbus` emits asynchronously, and the UI thread must not await anything — a desktop that
/// waits on D-Bus is a desktop that has stopped drawing. So the event is pushed into an
/// unbounded, non-blocking channel and the bus thread, which owns the connection and its
/// runtime, emits it. Losing a signal because a channel is full is not possible here;
/// losing the bus entirely is, and costs only the announcement.
#[derive(Clone)]
pub struct Notifier(futures_channel::mpsc::UnboundedSender<Event>);

impl Notifier {
    fn send(&self, event: Event) {
        if self.0.unbounded_send(event).is_err() {
            // The bus thread is gone: the desktop still works, it just cannot speak.
            tracing::debug!("the bus thread has stopped; the signal was not sent");
        }
    }

    pub fn ready(&self) {
        self.send(Event::Ready);
    }

    pub fn item_added(&self, name: &str) {
        self.send(Event::ItemAdded(name.to_string()));
    }

    pub fn item_removed(&self, name: &str) {
        self.send(Event::ItemRemoved(name.to_string()));
    }

    pub fn item_renamed(&self, from: &str, to: &str) {
        self.send(Event::ItemRenamed {
            from: from.to_string(),
            to: to.to_string(),
        });
    }

    pub fn positions_saved(&self) {
        self.send(Event::PositionsSaved);
    }

    pub fn config_reloaded(&self) {
        self.send(Event::ConfigReloaded);
    }
}

/// The object behind the bus name.
struct Desktop {
    bridge: Bridge,
    status: StatusHandle,
}

#[zbus::interface(name = "org.driftwm.Desktop")]
impl Desktop {
    /// Execute a [`Command`] given as JSON. Replies as soon as it is queued: the desktop
    /// is not a request/response service, and a caller that needs the outcome reads the
    /// state file or the log.
    async fn run(&self, json: String) -> std::result::Result<String, zbus::fdo::Error> {
        let cmd = Command::from_json(&json).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        tracing::debug!("dbus Run({})", cmd.describe());
        self.bridge.try_send_lossy(UiInbound::Command(cmd.clone()));
        Ok(cmd.describe())
    }

    /// A JSON blob: item count, hidden state, camera, icon preset.
    async fn status(&self) -> String {
        self.status.json()
    }

    /// Cheap liveness probe for scripts; answers even while the UI thread is busy.
    async fn ping(&self) -> String {
        "pong".into()
    }

    // The signals (§ the bus). No bodies: the macro emits them from the emitter the bus
    // thread holds. A script watches them with, for example,
    // `gdbus monitor --session --dest org.driftwm.Desktop`.
    //
    // Emitting is done by the bus thread rather than by `Desktop` itself because the UI
    // thread may never await: see [`Notifier`].

    /// The desktop is up: windows mapped, name owned, first snapshot seen.
    #[zbus(signal)]
    async fn ready(signal_emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    /// `name` appeared on the desktop.
    #[zbus(signal)]
    async fn item_added(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
        name: String,
    ) -> zbus::Result<()>;

    /// `name` is gone from the desktop.
    #[zbus(signal)]
    async fn item_removed(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
        name: String,
    ) -> zbus::Result<()>;

    /// `from` became `to`; its cell on the grid did not move.
    #[zbus(signal)]
    async fn item_renamed(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
        from: String,
        to: String,
    ) -> zbus::Result<()>;

    /// The state file was written.
    #[zbus(signal)]
    async fn positions_saved(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;

    /// The config file was reloaded; menus and settings follow the file again.
    #[zbus(signal)]
    async fn config_reloaded(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;
}

/// Push one [`Event`] onto the bus as the matching signal.
async fn emit(emitter: &zbus::object_server::SignalEmitter<'_>, event: Event) {
    let sent = match event {
        Event::Ready => Desktop::ready(emitter).await,
        Event::ItemAdded(name) => Desktop::item_added(emitter, name).await,
        Event::ItemRemoved(name) => Desktop::item_removed(emitter, name).await,
        Event::ItemRenamed { from, to } => Desktop::item_renamed(emitter, from, to).await,
        Event::PositionsSaved => Desktop::positions_saved(emitter).await,
        Event::ConfigReloaded => Desktop::config_reloaded(emitter).await,
    };
    if let Err(e) = sent {
        tracing::debug!("the signal did not reach the bus: {e}");
    }
}

/// The running service. Dropping it asks the thread to stop; the bus name goes with the
/// connection, so a crashed daemon frees the name for the next invocation.
pub struct Service {
    stop: Arc<AtomicBool>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Take the bus name on a dedicated thread. Failing to reach the session bus is not
/// fatal — the desktop still works, `driftwm-desktop` invocations just run locally.
pub fn start(bridge: Bridge, stop: Arc<AtomicBool>) -> Result<(Service, StatusHandle, Notifier)> {
    let status = StatusHandle::default();
    let thread_status = status.clone();
    let thread_stop = Arc::clone(&stop);
    // The channel is created here rather than inside `serve` so that a caller holds a
    // sender even before the thread has reached the bus — an event raised in that window is
    // queued and goes out as soon as it has.
    let (tx, rx) = futures_channel::mpsc::unbounded::<Event>();
    std::thread::Builder::new()
        .name("dbus-service".into())
        .spawn(
            move || match zbus::block_on(serve(bridge, thread_status, thread_stop, rx)) {
                Ok(()) => tracing::debug!("the D-Bus service finished"),
                Err(e) => tracing::warn!("{BUS_NAME} is not on the session bus: {e}"),
            },
        )
        .map_err(|e| Error::other(format!("spawn the D-Bus thread: {e}")))?;
    Ok((Service { stop }, status, Notifier(tx)))
}

async fn serve(
    bridge: Bridge,
    status: StatusHandle,
    stop: Arc<AtomicBool>,
    events: futures_channel::mpsc::UnboundedReceiver<Event>,
) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let server = conn.object_server();
    server.at(OBJECT_PATH, Desktop { bridge, status }).await?;
    conn.request_name(BUS_NAME).await?;
    tracing::info!("owning {BUS_NAME}");

    let emitter = zbus::object_server::SignalEmitter::new(&conn, OBJECT_PATH)?;

    // Parking on the message stream is what keeps the single-threaded runtime servicing
    // calls: `block_on` polls this, and the object server's tasks run inside it. The UI
    // thread's signals are the second stream, so one await site serves both directions and
    // neither can starve the other — and nothing in here blocks, which is the property that
    // keeps a slow or deaf bus from freezing the desktop.
    // `Pin<Box<dyn Stream>>` is itself `Unpin` even when the stream inside is not, which is
    // what makes the two selectable: the async block the signal emission builds cannot be
    // pinned in place across a `select!` of its own.
    use futures_util::stream::Stream;
    let bus: std::pin::Pin<Box<dyn Stream<Item = u8>>> =
        Box::pin(zbus::MessageStream::from(&conn).map(|_| 0u8));
    let out: std::pin::Pin<Box<dyn Stream<Item = u8>>> =
        Box::pin(events.then(move |event| {
            let emitter = emitter.clone();
            async move {
                emit(&emitter, event).await;
                1u8
            }
        }));
    let mut both = futures_util::stream::select(bus, out);
    while !stop.load(Ordering::Relaxed) {
        if both.next().await.is_none() {
            break;
        }
    }
    Ok(())
}

/// Ask the instance that owns the bus name to run a command.
pub fn forward(cmd: &Command) -> Result<String> {
    let json = cmd.to_json();
    zbus::block_on(async move {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| Error::NoSession(e.to_string()))?;
        if !name_taken(&conn).await {
            return Err(Error::NoInstance("nobody owns org.driftwm.Desktop"));
        }
        let proxy = zbus::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, INTERFACE)
            .await
            .map_err(|e| Error::other(format!("proxy: {e}")))?;
        let reply: String = proxy
            .call("Run", &(json,))
            .await
            .map_err(|e| Error::other(format!("Run: {e}")))?;
        Ok(reply)
    })
}

/// A snapshot of the running desktop, for `driftwm-desktop status --json`.
pub fn remote_status() -> Result<Value> {
    zbus::block_on(async {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| Error::NoSession(e.to_string()))?;
        if !name_taken(&conn).await {
            return Err(Error::NoInstance("nobody owns org.driftwm.Desktop"));
        }
        let proxy = zbus::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, INTERFACE)
            .await
            .map_err(|e| Error::other(format!("proxy: {e}")))?;
        let text: String = proxy
            .call("Status", &())
            .await
            .map_err(|e| Error::other(format!("Status: {e}")))?;
        serde_json::from_str(&text).map_err(|e| Error::other(format!("status is not JSON: {e}")))
    })
}

/// Does the bus have an owner for our name *right now*?
///
/// `zbus::Proxy::new` builds a lazy handle and never asks the bus whether the destination
/// exists, so "the proxy was built" means "there is a session bus" — which is true even on a
/// machine where no desktop is running. Asking the bus daemon itself is the only answer that
/// means anything; getting this wrong turns the single-instance lock into a refusal to start.
async fn name_taken(conn: &zbus::Connection) -> bool {
    name_taken_for(conn, BUS_NAME).await
}

/// The same question for any bus name — `doctor` asks it about the portal and about
/// `FileManager1`, because both change what the desktop does and nothing else reports it.
async fn name_taken_for(conn: &zbus::Connection, wanted: &str) -> bool {
    let Ok(name) = zbus::names::BusName::try_from(wanted) else {
        return false;
    };
    match zbus::fdo::DBusProxy::new(conn).await {
        Ok(dbus) => dbus.name_has_owner(name).await.unwrap_or(false),
        Err(e) => {
            tracing::warn!("cannot ask the bus who owns {BUS_NAME}: {e}");
            false
        }
    }
}

/// Does anything on the session bus own `name`? Bounded by the caller — see
/// [`crate::probe`] — because a bus that is up and silent is a real state, not a bug in
/// this function.
pub fn bus_name_taken(name: &str) -> bool {
    let name = name.to_string();
    zbus::block_on(async move {
        match zbus::Connection::session().await {
            Ok(conn) => name_taken_for(&conn, &name).await,
            Err(_) => false,
        }
    })
}

/// Is a desktop already running? Used by the CLI to decide between forwarding and
/// starting the daemon itself, and by the daemon to refuse a second canvas.
pub fn instance_up() -> bool {
    zbus::block_on(async {
        match zbus::Connection::session().await {
            Ok(conn) => name_taken(&conn).await,
            Err(_) => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_handle_reads_back_what_was_put_in() {
        let handle = StatusHandle::default();
        assert_eq!(handle.json(), "null");
        handle.set(serde_json::json!({"items": 3}));
        let back: Value = serde_json::from_str(&handle.json()).unwrap();
        assert_eq!(back["items"], 3);
    }

    #[test]
    fn asking_without_a_bus_says_so_rather_than_panicking() {
        // No session bus in `cargo test` on a CI box: both calls must return an Err.
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            assert!(forward(&Command::Refresh).is_err());
            assert!(!instance_up());
        }
    }
}
