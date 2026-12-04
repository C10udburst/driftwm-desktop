//! The camera-anchored grid, and the only coordinate conversions in the program.
//!
//! driftwm reports and accepts the **visible frame centre, Y-up**, in canvas units
//! (§5.4). Everything stored is a frame centre; the top-left corner exists only inside
//! this module, computed with the item's own height so rows align on top edges instead
//! of jittering with label height. Canvas units are zoom-invariant: no zoom factor
//! appears anywhere below.

#[cfg(test)]
use std::collections::HashSet;

/// A point in canvas units, Y-up, as `driftwm msg move` takes it.
pub type Point = (i32, i32);
/// A window's visible frame size, canvas units.
pub type Size = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub columns: usize,
    /// `[dx, dy]` from one slot to the next; `dy` is subtracted (Y-up means down is less).
    pub spacing: [i32; 2],
    /// The first slot's offset from the camera centre.
    pub origin: [i32; 2],
}

impl Grid {
    pub fn new(columns: usize, spacing: [i32; 2], origin: [i32; 2]) -> Self {
        Self {
            columns: columns.max(1),
            spacing,
            origin,
        }
    }

    /// Centre of slot `slot` (0-based, row-major) for a camera at `camera`.
    pub fn slot_centre(&self, camera: (f64, f64), slot: usize) -> Point {
        let col = (slot % self.columns) as i64;
        let row = (slot / self.columns) as i64;
        let x = camera.0 + f64::from(self.origin[0]) + (col * i64::from(self.spacing[0])) as f64;
        let y = camera.1 + f64::from(self.origin[1]) - (row * i64::from(self.spacing[1])) as f64;
        (round_i32(x), round_i32(y))
    }

    /// Is nothing standing in this cell? "Occupied" is proximity, not equality: a slot is
    /// spoken for when something sits within half a cell of its centre. Equality was the
    /// bug — slots are camera-relative, the camera moves while the first icons are still
    /// being measured, and a point that was slot 0 for the old camera is nothing like slot 0
    /// for the new one, so every icon that arrived late was handed slot 0 again and landed
    /// on top of one that was already there.
    pub fn cell_taken(&self, centre: Point, occupied: &[Point]) -> bool {
        let rx = (self.spacing[0] / 2).max(1);
        let ry = (self.spacing[1] / 2).max(1);
        occupied
            .iter()
            .any(|p| (p.0 - centre.0).abs() < rx && (p.1 - centre.1).abs() < ry)
    }

    /// The first cell nothing stands in. `occupied` holds the points things actually are at —
    /// remembered placements and reported positions — in the same canvas space the grid
    /// computes for `camera`.
    pub fn first_free_slot(&self, camera: (f64, f64), occupied: &[Point]) -> usize {
        let mut slot = 0usize;
        while self.cell_taken(self.slot_centre(camera, slot), occupied) {
            slot += 1;
            // A desktop with more items than sane slots is a bug in the caller, not a
            // loop we should sit in forever.
            if slot > 100_000 {
                break;
            }
        }
        slot
    }

    /// Top-left corner → frame centre, Y-up.
    pub fn topleft_to_centre(topleft: Point, size: Size) -> Point {
        (topleft.0 + size.0 / 2, topleft.1 - size.1 / 2)
    }

    /// Frame centre → top-left corner, Y-up.
    pub fn centre_to_topleft(centre: Point, size: Size) -> Point {
        (centre.0 - size.0 / 2, centre.1 + size.1 / 2)
    }

    /// The centre an item must move to so that its top-left corner stays put while its
    /// size changes — what keeps an icon from drifting when the preset changes (§6).
    pub fn reanchor(centre: Point, old: Size, new: Size) -> Point {
        Self::topleft_to_centre(Self::centre_to_topleft(centre, old), new)
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self::new(8, [140, 100], [-350, 250])
    }
}

fn round_i32(v: f64) -> i32 {
    // f64 → i32 with saturating behaviour rather than a wrap, for a wild camera value.
    if v > i32::MAX as f64 {
        i32::MAX
    } else if v < i32::MIN as f64 {
        i32::MIN
    } else {
        v.round() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn slot_zero_sits_at_the_origin_offset() {
        let g = Grid::default();
        assert_eq!(g.slot_centre((0.0, 0.0), 0), (-350, 250));
        // Python's grid, byte for byte: 8 columns of 140, rows of 100 downward.
        assert_eq!(g.slot_centre((0.0, 0.0), 1), (-210, 250));
        assert_eq!(g.slot_centre((0.0, 0.0), 7), (630, 250));
        assert_eq!(g.slot_centre((0.0, 0.0), 8), (-350, 150));
    }

    #[test]
    fn the_grid_follows_the_camera() {
        let g = Grid::default();
        let base = g.slot_centre((0.0, 0.0), 3);
        let moved = g.slot_centre((1000.0, -500.0), 3);
        assert_eq!((moved.0 - base.0, moved.1 - base.1), (1000, -500));
    }

    #[test]
    fn rounding_follows_the_camera_not_the_slot() {
        let g = Grid::default();
        assert_eq!(g.slot_centre((0.4, 0.4), 0), (-350, 250));
        assert_eq!(g.slot_centre((0.6, 0.6), 0), (-349, 251));
    }

    #[test]
    fn first_free_slot_skips_taken_centres() {
        let g = Grid::default();
        let mut taken: Vec<Point> = Vec::new();
        assert_eq!(g.first_free_slot((0.0, 0.0), &taken), 0);
        taken.push(g.slot_centre((0.0, 0.0), 0));
        taken.push(g.slot_centre((0.0, 0.0), 1));
        assert_eq!(g.first_free_slot((0.0, 0.0), &taken), 2);
    }

    /// The regression this whole function exists for: the camera moved between the pass that
    /// placed the first icons and the pass that places the rest, so nothing in `occupied`
    /// equals any slot centre exactly — and three late icons were handed slot 0.
    #[test]
    fn a_cell_is_taken_by_what_stands_near_it_not_by_an_exact_match() {
        let g = Grid::default();
        let settled = g.slot_centre((0.0, 0.0), 0);
        // The camera has drifted by a few pixels since that icon was placed.
        assert_eq!(
            g.first_free_slot((12.0, -7.0), &[settled]),
            1,
            "slot 0 of a drifted camera is still the cell the icon occupies"
        );
        // A whole cell away, though, and the cell is free again — proximity has a limit, and
        // without one the grid would run away from every icon on the canvas.
        assert_eq!(g.first_free_slot((0.0, 0.0), &[settled]), 1);
        assert_eq!(g.first_free_slot((140.0, -100.0), &[settled]), 0);
    }

    /// Icons that arrive late (their size lands a snapshot or two after their window) must
    /// still get their own cell, whatever the camera did in between.
    #[test]
    fn six_icons_never_share_a_cell_across_passes_with_a_moving_camera() {
        let g = Grid::default();
        let mut occupied: Vec<Point> = Vec::new();
        let cameras = [
            (0.0, 0.0),
            (0.0, 0.0),
            (-31.0, 9.0),
            (-31.0, 9.0),
            (5.0, -3.0),
            (5.0, -3.0),
        ];
        for camera in cameras {
            let centre = g.slot_centre(camera, g.first_free_slot(camera, &occupied));
            assert!(
                !g.cell_taken(centre, &occupied),
                "{centre:?} was placed on top of {occupied:?}"
            );
            occupied.push(centre);
        }
        assert_eq!(occupied.len(), 6);
        assert_eq!(
            occupied.iter().collect::<HashSet<_>>().len(),
            6,
            "six placements, six cells"
        );
    }

    #[test]
    fn columns_below_one_are_a_typo_not_a_hang() {
        let g = Grid::new(0, [10, 10], [0, 0]);
        assert_eq!(g.columns, 1, "zero columns is a typo for one");
        assert_eq!(
            g.slot_centre((0.0, 0.0), 3),
            (0, -30),
            "one column stacks downward"
        );
    }

    #[test]
    fn reanchor_keeps_the_top_edge() {
        let centre = (100, -40);
        let big = Grid::centre_to_topleft(centre, (96, 78));
        let moved = Grid::reanchor(centre, (96, 78), (48, 60));
        assert_eq!(Grid::centre_to_topleft(moved, (48, 60)), big);
    }

    proptest::proptest! {
        #[test]
        fn centre_roundtrip_is_exact(tl in -20000i32..20000, ty in -20000i32..20000,
                                     w in 1i32..4000, h in 1i32..4000) {
            let c = Grid::topleft_to_centre((tl, ty), (w, h));
            let back = Grid::centre_to_topleft(c, (w, h));
            prop_assert_eq!(back, (tl, ty));
        }

        #[test]
        fn slot_centres_are_unique_per_slot_and_follow_rows(
            slot in 0usize..4096usize,
            camx in -5000.0f64..5000.0,
            camy in -5000.0f64..5000.0,
        ) {
            let g = Grid::default();
            let c = g.slot_centre((camx, camy), slot);
            let row = slot / g.columns;
            let col = slot % g.columns;
            // Same row → same y; same column → same x offset pattern.
            prop_assert_eq!(c, g.slot_centre((camx, camy), slot));
            if col + 1 < g.columns {
                let right = g.slot_centre((camx, camy), row * g.columns + col + 1);
                prop_assert_eq!(right.0 - c.0, g.spacing[0]);
                prop_assert_eq!(right.1, c.1);
            }
            let below = g.slot_centre((camx, camy), (row + 1) * g.columns + col);
            prop_assert_eq!(below.1 - c.1, -g.spacing[1]);
        }

        #[test]
        fn resize_never_moves_the_top_left(
            cx in -20000i32..20000, cy in -20000i32..20000,
            w1 in 1i32..4000, h1 in 1i32..4000, w2 in 1i32..4000, h2 in 1i32..4000,
        ) {
            let c = (cx, cy);
            let anchored = Grid::reanchor(c, (w1, h1), (w2, h2));
            prop_assert_eq!(
                Grid::centre_to_topleft(anchored, (w2, h2)),
                Grid::centre_to_topleft(c, (w1, h1))
            );
        }
    }
}
