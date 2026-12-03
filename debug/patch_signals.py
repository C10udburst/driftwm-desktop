import pathlib

# ---------------------------------------------------------------- Cargo.toml
p = pathlib.Path('Cargo.toml')
s = p.read_text()
s = s.replace('''futures-util = "0.3"''','''futures-util = "0.3"
# The bus thread waits on the socket *and* on the UI thread's events; `StreamExt::select`
# needs a stream on both sides, and the standard library's channel cannot be polled.
futures-channel = "0.3"''')
p.write_text(s)
print('cargo ok')

# ---------------------------------------------------------------- service.rs
p = pathlib.Path('src/ipc/service.rs')
s = p.read_text()

s = s.replace('''/// The object behind the bus name.
struct Desktop {
    bridge: Bridge,
    status: StatusHandle,
}''', '''/// What the desktop is willing to announce.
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
}''')

s = s.replace('''    /// Cheap liveness probe for scripts; answers even while the UI thread is busy.
    async fn ping(&self) -> String {
        "pong".into()
    }
}''', '''    /// Cheap liveness probe for scripts; answers even while the UI thread is busy.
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
}''')

# start(): hand back a Notifier; serve(): select over bus messages and events.
s = s.replace('''pub fn start(bridge: Bridge, stop: Arc<AtomicBool>) -> Result<(Service, StatusHandle)> {
    let status = StatusHandle::default();
    let thread_status = status.clone();
    let thread_stop = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("dbus-service".into())
        .spawn(
            move || match zbus::block_on(serve(bridge, thread_status, thread_stop)) {''','''pub fn start(bridge: Bridge, stop: Arc<AtomicBool>) -> Result<(Service, StatusHandle, Notifier)> {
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
            move || match zbus::block_on(serve(bridge, thread_status, thread_stop, rx)) {''')
s = s.replace('''        .map_err(|e| Error::other(format!("spawn the D-Bus thread: {e}")))?;
    Ok((Service { stop }, status))
}''','''        .map_err(|e| Error::other(format!("spawn the D-Bus thread: {e}")))?;
    Ok((Service { stop }, status, Notifier(tx)))
}''')

s = s.replace('''async fn serve(bridge: Bridge, status: StatusHandle, stop: Arc<AtomicBool>) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let server = conn.object_server();
    server.at(OBJECT_PATH, Desktop { bridge, status }).await?;
    conn.request_name(BUS_NAME).await?;
    tracing::info!("owning {BUS_NAME}");

    // Parking on the message stream is what keeps the single-threaded runtime servicing
    // calls: `block_on` polls this, and the object server's tasks run inside it.
    let mut stream = zbus::MessageStream::from(&conn);
    while !stop.load(Ordering::Relaxed) {
        if stream.next().await.is_none() {
            break;
        }
    }
    Ok(())
}''', '''async fn serve(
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
    // thread's signals are the second stream — one await site, so neither direction can
    // starve the other, and nothing in here blocks.
    use futures_util::stream::StreamExt;
    let bus = zbus::MessageStream::from(&conn).map(|_| 0u8);
    let outgoing = events.map(|event| {
        let emitter = &emitter;
        Box::pin(async move {
            emit(emitter, event).await;
            1u8
        })
            as std::pin::Pin<Box<dyn std::future::Future<Output = u8>>>
    });
    let mut both = futures_util::stream::select(Box::pin(bus), Box::pin(outgoing.flatten()));
    while !stop.load(Ordering::Relaxed) {
        if both.next().await.is_none() {
            break;
        }
    }
    Ok(())
}''')
p.write_text(s)
print('service ok')
