//! The wire format, checked against recorded compositor output rather than against this
//! program's own idea of it (§14.2).
//!
//! These fixtures are the shapes driftwm actually sent — `state.json` is a `driftwm msg
//! state` from a real 3840×2160 session with a Konsole and three of our windows in it.
//! Round-tripping them through the vendored types is what catches a protocol drift *before*
//! a live session does: an upstream field rename, a new required key, or an optional one we
//! made mandatory and now refuse to parse.

mod support;

use driftwm_desktop::driftwm::client::parse_reply;
use driftwm_desktop::driftwm::protocol::{Event, Refusal, Reply, Response, StateInfo, WindowMode};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path} must exist: {e}"))
}

/// The refusal class for a recorded `{"Err": …}` line.
///
/// `parse_reply` hands back a `serde_json::Error`; `Client::call` is what turns that into
/// the `Error::Driftwm` the classifier is written against, so this reproduces that one
/// wrap rather than testing the classifier against a type it never sees.
fn refusal_of(line: &str) -> Refusal {
    let err = parse_reply(line).expect_err("an Err reply is not a response");
    Refusal::of(&driftwm_desktop::error::Error::Driftwm(err.to_string()))
}

#[test]
fn a_real_snapshot_parses_exactly() {
    let state: StateInfo = serde_json::from_str(&fixture("state.json")).unwrap();
    assert_eq!(state.camera.0, 3332.4370215558233);
    assert_eq!(state.zoom, 1.0);
    assert_eq!(state.layout_short, "pl");
    assert_eq!(state.active_bookmark.as_deref(), Some("desk"));
    assert_eq!(state.layers, vec!["waybar".to_string()]);

    let icon = state
        .windows
        .iter()
        .find(|w| w.title == "rysunek.svg")
        .expect("the icon in the recording");
    assert_eq!(icon.app_id, "driftwm.desktop");
    assert!(
        icon.is_widget,
        "the widget rule fired, and `state` is how we learn that"
    );
    assert_eq!(icon.position, [2457, 3825]);
    assert_eq!(icon.size, [105, 74]);
    assert_eq!(icon.mode, WindowMode::Normal);
    assert_eq!(icon.pid, Some(412007));

    let menu = state
        .windows
        .iter()
        .find(|w| w.app_id == "driftwm.desktop.menu")
        .expect("the menu window in the recording");
    assert!(
        !menu.is_widget,
        "a menu that became a widget would sit behind every window"
    );

    // Out and back again, so a field we serialize wrongly cannot hide behind a
    // deserialization that happens to forgive it.
    let again: StateInfo = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(again, state);
}

#[test]
fn a_window_without_a_pid_is_still_a_window() {
    // A suspended or foreign surface: `pid` is absent, not zero, and the layout fields and
    // `mode` are absent too. Every one of those has to default rather than fail, because a
    // snapshot we cannot read is a desktop that stops following the compositor.
    let state: StateInfo = serde_json::from_str(&fixture("state_no_pid.json")).unwrap();
    let w = &state.windows[0];
    assert_eq!(w.pid, None);
    assert!(w.suspended);
    assert_eq!(w.mode, WindowMode::default());
    assert_eq!(state.layout, "");
    assert_eq!(state.zoom, 0.4);
    assert!(state.outputs.is_empty());
}

#[test]
fn fields_that_do_not_exist_yet_are_tolerated() {
    // Upstream adds fields; a compositor newer than this build must still parse. This is
    // the tolerance the vendored types inherited from upstream and must not lose.
    let state: StateInfo = serde_json::from_str(&fixture("state_future_fields.json")).unwrap();
    assert_eq!(state.windows.len(), 1);
    assert_eq!(state.windows[0].title, "a.txt");
}

#[test]
fn the_pointer_answers_with_a_canvas_point_when_there_is_one() {
    let reply: Reply = serde_json::from_str(&fixture("cursor.json")).unwrap();
    let Response::Cursor {
        x,
        y,
        output,
        canvas,
    } = reply.unwrap()
    else {
        panic!("expected a Cursor reply");
    };
    assert_eq!((x, y), (1300.0, 400.0));
    assert_eq!(output, "DP-1");
    assert_eq!(canvas.map(|c| (c.x, c.y)), Some((1010.0, 2020.0)));
}

#[test]
fn a_locked_session_has_no_canvas_under_the_pointer() {
    // The lock screen covers the canvas, so `canvas` is absent — and a menu placed from it
    // must fall back rather than default to the origin and land under the panel.
    let reply: Reply = serde_json::from_str(&fixture("cursor_locked.json")).unwrap();
    let Response::Cursor { canvas, .. } = reply.unwrap() else {
        panic!("expected a Cursor reply");
    };
    assert!(canvas.is_none());
}

#[test]
fn a_refusal_becomes_an_error_that_carries_the_class() {
    assert_eq!(
        refusal_of(fixture("refusal_not_on_screen.json").trim()),
        Refusal::NotOnScreenYet,
        "and that class is what makes the caller wait for a snapshot instead of sleeping"
    );

    assert_eq!(
        refusal_of(fixture("refusal_interactive.json").trim()),
        Refusal::Interactive
    );
    assert_eq!(Refusal::Interactive.backoff().len(), 3);
}

#[test]
fn an_event_line_is_not_wrapped_in_a_reply() {
    // Events are one-way: they have no `Ok`/`Err` envelope, which is exactly the thing a
    // subscriber that parses every line as a `Reply` gets wrong.
    let event: Event = serde_json::from_str(&fixture("event_state.json")).unwrap();
    let Event::State(state) = event;
    assert_eq!(state.camera, (10.0, 20.0));
    assert_eq!(state.zoom, 2.0);
    assert!(serde_json::from_str::<Reply>(&fixture("event_state.json")).is_err());
}
