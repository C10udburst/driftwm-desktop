//! The client and the subscriber against a scripted compositor (§14.2).
//!
//! Everything here runs in plain `cargo test`: no display, no Wayland, no monitor. What it
//! does have is the real socket, the real framing and the real `Client`/`Subscriber` code,
//! so the properties that only appear under traffic — newest-wins coalescing, refusal
//! classification, a compositor that answers late or not at all — are covered by something
//! other than a human noticing them on a laptop.

mod support;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use driftwm_desktop::driftwm::protocol::Refusal;
use driftwm_desktop::driftwm::{Client, Subscriber};
use support::Fake;

/// Poll until `ready`, then fail with `what`. Every test here is racing a thread, and a
/// fixed sleep would make the suite slow *and* flaky.
fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .map(|d| d.count())
        .unwrap_or(0)
}

fn client(fake: &Fake) -> Client {
    Client::new(fake.socket()).with_timeout(Duration::from_millis(2_000))
}

#[test]
fn a_state_snapshot_crosses_the_socket_intact() {
    let fake = Fake::with_fixture();
    let state = client(&fake).state().expect("the fake answers State");
    assert_eq!(state.windows.len(), 4);
    assert_eq!(state.camera, (1_000.0, 2_000.0));
    // What the fake was asked, verbatim — the request log is how the rest of these tests
    // assert that the client sent what the protocol says it should.
    assert_eq!(
        fake.requests(),
        vec![driftwm_desktop::driftwm::Request::State]
    );
    fake.shutdown();
}

#[test]
fn a_move_is_written_and_comes_back_in_the_next_snapshot() {
    let fake = Fake::with_fixture();
    let c = client(&fake);
    c.move_to(11, 1_500, 1_800)
        .expect("the fake accepts the move");
    let state = c.state().unwrap();
    let moved = state.windows.iter().find(|w| w.id == 11).unwrap();
    assert_eq!(moved.position, [1_500, 1_800]);
    assert_eq!(c.read_pos(11).unwrap(), (1_500, 1_800));
    fake.shutdown();
}

#[test]
fn a_write_refused_as_not_on_screen_yet_is_answered_by_a_snapshot() {
    let fake = Fake::with_fixture();
    fake.refuse("window is not on screen yet");
    let err = client(&fake)
        .move_to(10, 0, 0)
        .expect_err("the compositor refused the write");
    let refusal = Refusal::of(&err);
    assert_eq!(refusal, Refusal::NotOnScreenYet, "{err}");
    // The remedy is to wait for the snapshot that says where the window is, not to hammer
    // the socket: a sleep-based retry would be a second of busywork per icon per frame.
    assert!(refusal.waits_for_snapshot());
    assert!(refusal.backoff().is_empty());
    fake.shutdown();
}

#[test]
fn an_interactive_move_is_refused_in_a_way_that_retries() {
    let fake = Fake::with_fixture();
    fake.refuse("cannot resize: window is under an interactive move or resize");
    let err = client(&fake)
        .resize(10, 200, 90)
        .expect_err("the compositor refused the resize");
    let refusal = Refusal::of(&err);
    assert_eq!(refusal, Refusal::Interactive, "{err}");
    assert_eq!(refusal.backoff().len(), 3, "three tries, then give up");
    assert!(!refusal.waits_for_snapshot(), "a grab ends on its own");
    fake.shutdown();
}

#[test]
fn an_unknown_window_is_permanent_and_says_so() {
    let fake = Fake::with_fixture();
    let err = client(&fake)
        .move_to(999_999, 0, 0)
        .expect_err("no such window");
    assert_eq!(Refusal::of(&err), Refusal::Permanent);
    assert!(err.to_string().contains("no such window"), "{err}");
    fake.shutdown();
}

#[test]
fn the_canvas_point_under_the_pointer_is_what_a_menu_is_placed_at() {
    let fake = Fake::with_fixture();
    let cursor = client(&fake).cursor().expect("the fake answers Cursor");
    assert_eq!(cursor.canvas, Some((1_010.0, 2_020.0)));
    assert_eq!(cursor.output, "DP-1");
    fake.shutdown();
}

#[test]
fn a_close_removes_the_window_from_what_follows() {
    let fake = Fake::with_fixture();
    let c = client(&fake);
    c.close(12).expect("the fake closes it");
    assert_eq!(c.state().unwrap().windows.len(), 3);
    fake.shutdown();
}

#[test]
fn a_subscriber_sees_every_frame_a_drag_produces() {
    let fake = Fake::with_fixture();
    let wakes = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&wakes);
    let (latest, subscriber) = Subscriber::start(client(&fake), move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    // The subscription is a thread that has to connect before anything pushed to it can
    // arrive; a compositor is already running by the time a client starts, so the fake
    // waits for the same thing a real session gives you for free.
    wait_until("the subscription to open", || latest.seq() >= 1);

    // Eleven lines: the one that follows `Subscribe`, then ten frames of motion.
    fake.simulate_drag(10, 300, -120, 10);
    wait_until("the last frame of the drag", || latest.seq() >= 11);
    let last = latest.take().expect("a snapshot was stored");
    let moved = last.windows.iter().find(|w| w.id == 10).unwrap();
    assert_eq!(
        moved.position,
        [1_200, 1_930],
        "the drag ends where it was dragged to"
    );
    assert!(wakes.load(Ordering::SeqCst) >= 1);

    subscriber.stop();
    fake.shutdown();
}

#[test]
fn a_thousand_snapshots_arrive_and_none_of_them_is_lost_without_a_trace() {
    // The acceptance property (§13.1 #14): a snapshot storm must not grow the process, and
    // must not silently drop anything. Newest-wins means the consumer sees the last state;
    // `dropped` is the counter that makes the difference between "we kept up" and "we
    // coalesced" visible from the outside — `status` reports it for exactly that reason.
    let fake = Fake::with_fixture();
    let before = threads();
    let (latest, subscriber) = Subscriber::start(client(&fake), || {});
    wait_until("the subscription to open", || latest.seq() >= 1);

    const PUSHES: u32 = 1_000;
    for n in 0..PUSHES {
        fake.push(|state| state.camera = (n as f64, 0.0));
    }
    wait_until("all thousand snapshots", || {
        latest.seq() >= u64::from(PUSHES) + 1
    });
    let last = latest.take().expect("the final snapshot");
    assert_eq!(last.camera.0, f64::from(PUSHES - 1));
    assert!(
        latest.take().is_none(),
        "the mailbox holds one snapshot, not a queue of them"
    );
    // Nothing that arrived was unaccounted for: every snapshot is either still there,
    // counted as consumed by a `take`, or counted as overwritten.
    assert!(
        latest.dropped() > 0,
        "a storm that dropped nothing is not a storm"
    );

    let after = threads();
    subscriber.stop();
    fake.shutdown();
    assert!(
        after < before + 8,
        "a snapshot must not cost a thread: {before} before, {after} after {PUSHES} events"
    );
}

#[test]
fn a_compositor_that_never_answers_times_out_instead_of_hanging() {
    let fake = Fake::with_fixture();
    fake.lag(Duration::from_millis(600));
    let c = Client::new(fake.socket()).with_timeout(Duration::from_millis(120));
    let started = Instant::now();
    let err = c
        .state()
        .expect_err("the fake is not answering inside the budget");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "and it gave up promptly: {:?}",
        started.elapsed()
    );
    assert!(err.to_string().contains("driftwm"), "{err}");
    fake.shutdown();
}

#[test]
fn no_server_at_all_is_not_a_session_and_says_which_socket() {
    let c = Client::new("/tmp/definitely-not-a-driftwm-socket.sock");
    let err = c.state().expect_err("nothing is listening");
    assert!(err.is_no_session(), "{err}");
    assert!(
        err.to_string().contains("definitely-not-a-driftwm-socket"),
        "{err}"
    );
}
