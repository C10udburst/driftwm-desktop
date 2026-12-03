//! The long-lived subscription: driftwm pushes a whole `StateInfo` per rendered frame
//! while anything moves, and this turns that stream into "the newest snapshot, whenever
//! you look" (§8).
//!
//! A slow consumer is not a bug to fix with a queue: snapshots are *whole*, so the right
//! reaction to falling behind is to drop the stale one and take the next. Hence a
//! one-slot latest-value, not a channel — memory is constant no matter how many frames
//! the compositor pushes (acceptance criterion 14).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::driftwm::client::Client;
use crate::driftwm::protocol::{Event, Reply, Request, Response, StateInfo};
use crate::error::{Error, Result};

/// How long a blocking read waits before checking the stop flag.
const READ_TICK: Duration = Duration::from_millis(500);
/// Reconnect ladder for a compositor that is down or restarting.
const RECONNECT: &[Duration] = &[
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(4000),
];
/// A server that sends 16 MiB without a newline is not speaking NDJSON.
const MAX_LINE: usize = 16 << 20;

/// One-slot "newest wins" mailbox, plus how many snapshots it overwrote unconsumed.
#[derive(Default)]
pub struct LatestSnapshot {
    slot: Mutex<Option<StateInfo>>,
    seq: AtomicU64,
    dropped: AtomicU64,
}

impl LatestSnapshot {
    /// Store a snapshot. Returns `true` when the slot was empty, i.e. when the consumer
    /// needs waking; a store that overwrites an unread snapshot needs no second wake.
    pub fn store(&self, state: StateInfo) -> bool {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        let was_empty = slot.is_none();
        if !was_empty {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        *slot = Some(state);
        self.seq.fetch_add(1, Ordering::SeqCst);
        was_empty
    }

    /// The newest snapshot, emptying the slot.
    pub fn take(&self) -> Option<StateInfo> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Snapshots observed so far — a monotonic clock for "did the stream move".
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Snapshots overwritten before anyone looked, since the process started.
    /// Cumulative by design: `status` reports it as a rate against `seq`.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// A running subscription. Stop it on shutdown; dropping alone leaves the thread reading.
pub struct Subscriber {
    latest: Arc<LatestSnapshot>,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Subscriber {
    /// Connect, switch to push mode, and keep the newest snapshot in `latest`.
    ///
    /// `wake` runs on the subscriber thread only when a snapshot arrives that nobody has
    /// consumed yet; `app.rs` uses it for `gtk4::glib::MainContext::invoke`.
    pub fn start(client: Client, wake: impl Fn() + Send + 'static) -> (Arc<LatestSnapshot>, Self) {
        let latest = Arc::new(LatestSnapshot::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (l, s) = (Arc::clone(&latest), Arc::clone(&stop));
        let join = std::thread::Builder::new()
            .name("driftwm-subscribe".into())
            .spawn(move || run(client, l, s, &wake))
            .expect("spawn driftwm subscriber");
        (
            Arc::clone(&latest),
            Self {
                latest,
                stop,
                join: Mutex::new(Some(join)),
            },
        )
    }

    pub fn latest(&self) -> Arc<LatestSnapshot> {
        Arc::clone(&self.latest)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.lock().unwrap().take() {
            let _ = join.join();
        }
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn run(client: Client, latest: Arc<LatestSnapshot>, stop: Arc<AtomicBool>, wake: &dyn Fn()) {
    let mut attempt = 0usize;
    while !stop.load(Ordering::SeqCst) {
        match subscribe_once(&client, &latest, &stop, wake) {
            Ok(()) if stop.load(Ordering::SeqCst) => return,
            Ok(()) => {
                tracing::info!("driftwm closed the subscription; resubscribing")
            }
            Err(e) if !stop.load(Ordering::SeqCst) => {
                tracing::warn!("driftwm subscription failed: {e}")
            }
            Err(_) => return,
        }
        let wait = RECONNECT[attempt.min(RECONNECT.len() - 1)];
        attempt += 1;
        // Sliced so Ctrl-C does not wait out the ladder.
        let mut left = wait;
        while !stop.load(Ordering::SeqCst) && !left.is_zero() {
            let step = left.min(Duration::from_millis(100));
            std::thread::sleep(step);
            left -= step;
        }
    }
}

/// One connection's life: subscribe, drain, end. `Ok` means the server hung up.
fn subscribe_once(
    client: &Client,
    latest: &LatestSnapshot,
    stop: &AtomicBool,
    wake: &dyn Fn(),
) -> Result<()> {
    let stream = client.connect()?;
    let _ = stream.set_read_timeout(Some(READ_TICK));
    let mut writer = stream
        .try_clone()
        .map_err(|e| Error::io("clone socket", e))?;
    let payload =
        serde_json::to_vec(&Request::Subscribe).map_err(|e| Error::other(e.to_string()))?;
    writer
        .write_all(&payload)
        .and_then(|()| writer.write_all(b"\n"))
        .map_err(|e| Error::io("send Subscribe", e))?;
    writer.flush().ok();

    let mut lines = Ndjson::new(stream);

    // The ack says whether push mode turned on at all; it precedes every event.
    match lines.next(stop)? {
        Some(line) => match serde_json::from_str::<Reply>(&line) {
            Ok(Ok(Response::Ok)) => {}
            Ok(Ok(other)) => tracing::debug!("unexpected subscribe ack: {other:?}"),
            Ok(Err(msg)) => return Err(Error::Driftwm(format!("subscribe refused: {msg}"))),
            Err(e) => return Err(Error::Driftwm(format!("subscribe ack: {e}"))),
        },
        None => return Err(Error::Driftwm("subscription closed before the ack".into())),
    }
    tracing::info!("driftwm subscription active");

    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let Some(line) = lines.next(stop)? else {
            return Ok(());
        };
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Event>(&line) {
            Ok(Event::State(state)) => {
                // Only the newest snapshot matters, so a snapshot nobody is waiting for
                // is stored and left to be overwritten.
                if latest.store(state) {
                    wake();
                }
            }
            Err(e) => tracing::debug!("ignoring an unparsable subscription line: {e}"),
        }
    }
}

/// Line-framed reads over a socket whose timeout is shorter than a message, so the stop
/// flag gets checked while the compositor is quiet. Partial reads accumulate here —
/// losing bytes on a timeout would corrupt the stream.
struct Ndjson {
    stream: UnixStream,
    buf: Vec<u8>,
    scratch: Vec<u8>,
}

impl Ndjson {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            buf: Vec::with_capacity(8192),
            scratch: vec![0u8; 8192],
        }
    }

    /// `None` means the peer closed (or we were asked to stop).
    fn next(&mut self, stop: &AtomicBool) -> Result<Option<String>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let bytes: Vec<u8> = self.buf.drain(..=pos).collect();
                let mut line = String::from_utf8_lossy(&bytes).into_owned();
                while line.ends_with('\n') || line.ends_with('\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            if self.buf.len() > MAX_LINE {
                return Err(Error::Driftwm(
                    "compositor sent 16 MiB without a newline".into(),
                ));
            }
            match self.stream.read(&mut self.scratch) {
                Ok(0) => return Ok(None),
                Ok(n) => self.buf.extend_from_slice(&self.scratch[..n]),
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if stop.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(Error::io("read subscription", e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(zoom: f64) -> StateInfo {
        StateInfo {
            camera: (0.0, 0.0),
            zoom,
            layout: String::new(),
            layout_short: String::new(),
            windows: vec![],
            fullscreen: vec![],
            pinned: vec![],
            layers: vec![],
            canvas_layers: vec![],
            outputs: vec![],
            active_bookmark: None,
        }
    }

    #[test]
    fn the_slot_keeps_only_the_newest_and_counts_overwrites() {
        let slot = LatestSnapshot::default();
        assert!(slot.take().is_none());
        assert!(slot.store(state(1.0)), "an empty slot needs a wake");
        assert!(
            !slot.store(state(2.0)),
            "a pending snapshot needs no second wake"
        );
        assert!(!slot.store(state(3.0)));
        assert_eq!(slot.dropped(), 2);
        let got = slot.take().expect("a snapshot");
        assert_eq!(got.zoom, 3.0, "the newest, not the first");
        assert!(slot.take().is_none());
        assert!(
            slot.store(state(4.0)),
            "after draining, a wake is due again"
        );
        assert_eq!(
            slot.dropped(),
            2,
            "the counter is cumulative, not per-drain"
        );
    }

    #[test]
    fn sequence_numbers_never_go_backwards() {
        let slot = LatestSnapshot::default();
        let mut last = 0;
        for i in 0..1000 {
            slot.store(state(i as f64));
            let s = slot.seq();
            assert!(s > last, "{s} after {last}");
            last = s;
        }
        assert_eq!(last, 1000);
    }

    #[test]
    fn a_thousand_snapshots_cost_one_slot() {
        // Acceptance 14's memory half: constant footprint regardless of event count.
        let slot = LatestSnapshot::default();
        for i in 0..1000 {
            slot.store(state(i as f64));
        }
        assert_eq!(slot.dropped(), 999);
        assert!(slot.take().is_some());
    }
}
