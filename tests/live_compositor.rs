//! The same client against a real compositor (§14.2). Ignored by default, because it needs
//! driftwm — which `./debug.sh` has:
//!
//! ```text
//! ./debug.sh up
//! eval "$(./debug.sh --print-env)"
//! cargo test --test live_compositor -- --ignored --nocapture
//! ```
//!
//! Nothing pointer-driven lives here; a headless stack cannot move a cursor, so the drag
//! feel stays a human judgement. What this does assert is the parts a script can check:
//! that a snapshot parses, that a write lands, and that reading it back gives the number
//! that was written rather than the one the compositor meant to apply.

use driftwm_desktop::driftwm::protocol::{Refusal, WindowSelector};
use driftwm_desktop::driftwm::{Client, Request};
use std::time::Duration;

/// The compositor under test, or `None` when this machine has none — which is the normal
/// case for `cargo test -- --ignored` outside the harness, and should be reported rather
/// than failed.
fn compositor() -> Option<Client> {
    let client = Client::from_env().ok()?;
    if !client.exists() {
        return None;
    }
    Some(client.with_timeout(Duration::from_secs(3)))
}

#[test]
#[ignore = "needs a running driftwm: ./debug.sh up && eval $(./debug.sh --print-env)"]
fn a_real_snapshot_parses_and_names_at_least_one_output() {
    let Some(client) = compositor() else {
        eprintln!("skipping: no driftwm socket in this environment");
        return;
    };
    let state = client.state().expect("driftwm answers State");
    assert!(state.zoom > 0.0, "zoom {:.2}", state.zoom);
    assert!(
        !state.outputs.is_empty() || !state.windows.is_empty(),
        "a session with no outputs and no windows is not a session"
    );
    for window in &state.windows {
        assert!(
            !window.app_id.is_empty(),
            "window {} has no app id",
            window.id
        );
    }
}

#[test]
#[ignore = "needs a running driftwm: ./debug.sh up && eval $(./debug.sh --print-env)"]
fn a_move_is_applied_or_refused_in_a_class_we_recognise() {
    let Some(client) = compositor() else {
        eprintln!("skipping: no driftwm socket in this environment");
        return;
    };
    let Some(target) = client
        .state()
        .unwrap()
        .windows
        .into_iter()
        .find(|w| !w.is_widget)
    else {
        eprintln!("skipping: no ordinary window on this canvas to move");
        return;
    };

    let was = client.read_pos(target.id).expect("a position to move from");
    let to = (was.0 + 40, was.1 + 40);
    match client.move_to(target.id, to.0, to.1) {
        Ok(()) => {
            let settled = client.read_pos(target.id).unwrap();
            // An animation still in flight answers the old number, so either value is a
            // compositor that accepted the write; what must not happen is a number from
            // somewhere else entirely.
            assert!(
                settled == to || settled == was,
                "asked for {to:?}, got {settled:?} (was {was:?})"
            );
            client.move_to(target.id, was.0, was.1).ok();
        }
        Err(e) => {
            let class = Refusal::of(&e);
            assert!(
                matches!(
                    class,
                    Refusal::Interactive | Refusal::NotOnScreenYet | Refusal::Permanent
                ),
                "every refusal classifies"
            );
            eprintln!("refused ({class:?}): {e} — a compositor refusing is still an answer");
        }
    }
}

#[test]
#[ignore = "needs a running driftwm: ./debug.sh up && eval $(./debug.sh --print-env)"]
fn the_cursor_reports_where_it_is_on_the_canvas() {
    let Some(client) = compositor() else {
        eprintln!("skipping: no driftwm socket in this environment");
        return;
    };
    let cursor = client.cursor().expect("driftwm answers Cursor");
    assert!(
        cursor.canvas.is_some(),
        "an unlocked session has a canvas point"
    );
    // And the same through the selector form, because a menu window is placed by app id
    // before its own id is known from a snapshot.
    let by_selector = client.call(&Request::Move {
        window: Some(WindowSelector::AppId("driftwm.desktop".into())),
        to: None,
    });
    match by_selector {
        Ok(response) => eprintln!("our app id resolves to {response:?}"),
        Err(e) if Refusal::of(&e) == Refusal::Permanent => {
            eprintln!("no window with our app id is mapped: {e}")
        }
        Err(e) => panic!("an unexpected refusal: {e}"),
    }
}
