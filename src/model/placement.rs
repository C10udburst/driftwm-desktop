//! What the desktop believes about where each of its windows ought to be.
//!
//! The compositor is the only thing that knows where a window is, and it reports that
//! constantly — including while it is still moving the window somewhere. Two different facts
//! arrive on the same channel and must not be confused:
//!
//! * *"the window is not where you asked, yet"* — a configure still in flight, an animation
//!   still running, or a map-time placement of the compositor's own that has not given way to
//!   our request. Adopting that as the user's layout is how a saved desktop turns into
//!   three icons in one cell and a `(0, 0)` nobody chose.
//! * *"the window moved and has stopped"* — a drag, `driftwm msg move`, a keybinding. That is
//!   somebody's intention and is worth remembering.
//!
//! So each window has a placement state, and a report is interpreted against it. The machine
//! is pure and has no clock: it is driven by snapshots and answers with what the caller
//! should do next, which keeps the whole of this reasoning testable without a compositor.

use std::collections::HashMap;

/// Canvas position of a window's frame centre, as driftwm counts it.
pub type Point = (i32, i32);

/// How many times we re-send a placement the compositor has not honoured. Enough to win
/// against a map-time placement that lands after ours, bounded so a window that genuinely
/// cannot be moved — a pinned widget, a rule with a `position` — does not have us asking
/// forever.
const ASSERT_LIMIT: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// We asked for `asked` and have not seen it arrive. `left` is how many more times we
    /// will ask.
    Asking { asked: Point, left: u8 },
    /// The window sits at `at` and we agree it belongs there. Anything that moves it from
    /// here was done by somebody, and is therefore the layout now.
    AtRest { at: Point },
    /// Out of asks. The compositor is keeping this window where it wants; we stop fighting it
    /// and stop recording what it does, because a placement we cannot make is not a layout.
    GivenUp,
}

/// What a report means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    /// A window we never asked about: the compositor's own choice, and it says nothing.
    Ignore,
    /// The window is where we asked. Nothing to record, nothing to re-send.
    Honoured,
    /// Still not there. Ask for `at` again.
    Reassert { at: Point },
    /// Out of retries; leave this window alone.
    GivenUp,
    /// It moved on its own to `at`. Worth remembering.
    Adopted { at: Point },
    /// Nothing moved, and there is a change in memory that has not reached the disk: the
    /// window has stopped, so this is the moment to write.
    Settled,
}

#[derive(Debug, Default)]
pub struct Placements {
    states: HashMap<u64, State>,
    /// Windows whose adopted position is held in memory until they stop moving. Writing a
    /// state file for every frame of a drag is not what a debounce is for.
    unsaved: Vec<u64>,
}

impl Placements {
    /// We have asked the compositor to put window `id` at `at`.
    pub fn ask(&mut self, id: u64, at: Point) {
        self.states.insert(
            id,
            State::Asking {
                asked: at,
                left: ASSERT_LIMIT,
            },
        );
    }

    /// The compositor reports window `id` at `at`. `tolerance` is how far a report may sit
    /// from what we asked and still count as the same place: the compositor settles in
    /// integer steps and a border can shift a centre by a pixel or two.
    pub fn report(&mut self, id: u64, at: Point, tolerance: i32) -> News {
        let Some(state) = self.states.get(&id).copied() else {
            return News::Ignore;
        };
        match state {
            State::Asking { asked, left } => {
                if close(at, asked, tolerance) {
                    self.states.insert(id, State::AtRest { at });
                    News::Honoured
                } else if left > 0 {
                    self.states.insert(
                        id,
                        State::Asking {
                            asked,
                            left: left - 1,
                        },
                    );
                    News::Reassert { at: asked }
                } else {
                    self.states.insert(id, State::GivenUp);
                    News::GivenUp
                }
            }
            State::AtRest { at: rest } => {
                if close(at, rest, tolerance) {
                    if self.unsaved.contains(&id) {
                        self.unsaved.retain(|seen| *seen != id);
                        return News::Settled;
                    }
                    News::Ignore
                } else {
                    self.states.insert(id, State::AtRest { at });
                    self.unsaved.push(id);
                    News::Adopted { at }
                }
            }
            State::GivenUp => News::GivenUp,
        }
    }

    /// Where the windows we have stopped worrying about are. This is the set a new icon must
    /// not be dropped onto: a window still in flight is not standing anywhere reliable yet.
    pub fn resting(&self) -> impl Iterator<Item = Point> + '_ {
        self.states.values().filter_map(|s| match s {
            State::AtRest { at } => Some(*at),
            _ => None,
        })
    }

    pub fn is_resting(&self, id: u64) -> bool {
        matches!(self.states.get(&id), Some(State::AtRest { .. }))
    }

    /// A window we are no longer interested in — destroyed, or an item that went away.
    pub fn forget(&mut self, id: u64) {
        self.states.remove(&id);
        self.unsaved.retain(|seen| *seen != id);
    }

    /// Anything still held in memory, so a shutdown can write it out.
    pub fn unsaved(&self) -> &[u64] {
        &self.unsaved
    }

    /// Called once the caller has written the file.
    pub fn mark_saved(&mut self) {
        self.unsaved.clear();
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }
}

fn close(a: Point, b: Point, tolerance: i32) -> bool {
    (a.0 - b.0).abs() <= tolerance && (a.1 - b.1).abs() <= tolerance
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i32 = 3;

    /// The bug that turns a desktop into a pile: the compositor reports the window's
    /// map-time position `(0, 0)` after we asked for a slot, and a desktop that believes it
    /// saves a layout of zeros — which then poisons the search for a free cell, and every
    /// icon that arrives late lands on top of one that is already there.
    #[test]
    fn a_report_that_contradicts_an_unfulfilled_ask_is_not_a_user_move() {
        let mut p = Placements::default();
        p.ask(7, (-350, 250));
        assert_eq!(p.report(7, (0, 0), T), News::Reassert { at: (-350, 250) });
        assert_eq!(p.report(7, (0, 0), T), News::Reassert { at: (-350, 250) });
        assert!(
            !p.is_resting(7),
            "an in-flight window is not standing where a new icon should avoid"
        );
    }

    #[test]
    fn an_ask_that_arrives_is_honoured_and_then_tracked() {
        let mut p = Placements::default();
        p.ask(7, (-350, 250));
        assert_eq!(p.report(7, (-350, 251), T), News::Honoured);
        assert!(p.is_resting(7));
        // Nothing happening is not news, and nothing needs writing.
        assert_eq!(p.report(7, (-350, 251), T), News::Ignore);
    }

    /// Once the compositor has agreed to our placement, a later report elsewhere is somebody
    /// moving the window — a drag, `driftwm msg move` — and that is the layout.
    #[test]
    fn a_window_that_moves_after_settling_is_recorded() {
        let mut p = Placements::default();
        p.ask(7, (100, 100));
        assert_eq!(p.report(7, (100, 100), T), News::Honoured);
        assert_eq!(p.report(7, (480, -20), T), News::Adopted { at: (480, -20) });
        // The frames of one gesture are one change: the write waits for the window to stop.
        assert_eq!(p.report(7, (500, -20), T), News::Adopted { at: (500, -20) });
        assert_eq!(p.report(7, (500, -20), T), News::Settled);
        assert_eq!(p.report(7, (500, -20), T), News::Ignore);
    }

    #[test]
    fn asking_forever_is_not_a_strategy() {
        let mut p = Placements::default();
        p.ask(1, (0, 500));
        for _ in 0..ASSERT_LIMIT {
            assert_eq!(p.report(1, (0, 0), T), News::Reassert { at: (0, 500) });
        }
        assert_eq!(p.report(1, (0, 0), T), News::GivenUp);
        // Given up means given up: no more asks, and no recordings of what it does instead.
        assert_eq!(p.report(1, (900, 900), T), News::GivenUp);
        assert!(!p.is_resting(1));
    }

    #[test]
    fn resting_positions_are_the_ones_a_new_icon_must_avoid() {
        let mut p = Placements::default();
        p.ask(1, (0, 0));
        p.ask(2, (140, 0));
        p.report(1, (0, 0), T);
        p.report(2, (0, 0), T); // window 2 has not arrived yet
        let resting: Vec<Point> = p.resting().collect();
        assert_eq!(resting, vec![(0, 0)]);
    }

    #[test]
    fn a_window_that_went_away_stops_producing_news() {
        let mut p = Placements::default();
        p.ask(3, (10, 10));
        p.report(3, (10, 10), T);
        p.report(3, (60, 10), T);
        p.forget(3);
        assert_eq!(p.report(3, (60, 10), T), News::Ignore);
        assert!(p.unsaved().is_empty(), "nothing is owed for a lost window");
    }

    #[test]
    fn an_unwritten_change_survives_until_the_file_is_written() {
        let mut p = Placements::default();
        p.ask(4, (0, 0));
        p.report(4, (0, 0), T);
        p.report(4, (30, 0), T);
        assert_eq!(p.unsaved(), &[4]);
        p.mark_saved();
        assert!(p.unsaved().is_empty());
    }
}
