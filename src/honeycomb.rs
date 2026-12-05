//! Honeycomb geometry: hexagonal cells of different sizes, laid out in an
//! abstract unit space and scaled to fit whatever bounds they are drawn into.
//!
//! The cells are meant to become navigation targets, so besides drawing there
//! is [`Layout::hit_test`] to map a mouse position back to a cell.

use gpui::{Bounds, Pixels, Point, point, px, size};

const SQRT3_2: f32 = 0.866_025_4;

/// Edge normals of a flat-topped hexagon (30°, 90°, 150°; y points down).
/// Every cell shares the orientation, so these three axes are all that's
/// needed for both point containment and cell-vs-cell overlap checks.
const NORMALS: [(f32, f32); 3] = [(SQRT3_2, 0.5), (0.0, 1.0), (-SQRT3_2, 0.5)];

/// One flat-topped hexagon, in layout units.
#[derive(Clone, Copy, Debug)]
pub struct Hex {
    pub center: (f32, f32),
    /// Center-to-corner distance.
    pub radius: f32,
}

impl Hex {
    const fn new(x: f32, y: f32, radius: f32) -> Self {
        Self {
            center: (x, y),
            radius,
        }
    }

    /// Center-to-edge distance.
    fn apothem(&self) -> f32 {
        self.radius * SQRT3_2
    }

    fn contains(&self, p: (f32, f32)) -> bool {
        let d = (p.0 - self.center.0, p.1 - self.center.1);
        NORMALS
            .iter()
            .all(|n| (d.0 * n.0 + d.1 * n.1).abs() <= self.apothem())
    }

    /// Centered box for the cell's content, as (half width, half height):
    /// as tall as the radius and as wide as the hexagon is at that height,
    /// shrunk by [`CONTENT_INSET`] to keep text off the outline.
    fn content_half_extent(&self) -> (f32, f32) {
        let half_height = self.radius / 2.0;
        // The slanted edges run inwards by 1/√3 of the height gained.
        let half_width = self.radius - half_height / 3f32.sqrt();
        (half_width * CONTENT_INSET, half_height * CONTENT_INSET)
    }

    fn corners(&self) -> [(f32, f32); 6] {
        std::array::from_fn(|i| {
            let angle = (i as f32 * 60.0).to_radians();
            (
                self.center.0 + self.radius * angle.cos(),
                self.center.1 + self.radius * angle.sin(),
            )
        })
    }
}

/// Share of a cell's content box (see [`Hex::content_half_extent`]) that
/// content may use.
const CONTENT_INSET: f32 = 0.9;

/// Space between the edges of neighbouring cells, in layout units.
const GAP: f32 = 0.07;

// Directions from a cell's center through the middle of one of its edges.
const UP: (f32, f32) = (0.0, -1.0);
const DOWN: (f32, f32) = (0.0, 1.0);
const UP_RIGHT: (f32, f32) = (SQRT3_2, -0.5);
const UP_LEFT: (f32, f32) = (-SQRT3_2, -0.5);
const DOWN_RIGHT: (f32, f32) = (SQRT3_2, 0.5);
const DOWN_LEFT: (f32, f32) = (-SQRT3_2, 0.5);

/// A cell of `radius` sitting against `parent`'s edge in direction `dir`,
/// [`GAP`] apart, so the two facing edges run parallel.
const fn dock(parent: Hex, dir: (f32, f32), radius: f32) -> Hex {
    let distance = (parent.radius + radius) * SQRT3_2 + GAP;
    Hex::new(
        parent.center.0 + dir.0 * distance,
        parent.center.1 + dir.1 * distance,
        radius,
    )
}

const HUB: Hex = Hex::new(0.0, 0.0, 1.6);
const MID_UP_RIGHT: Hex = dock(HUB, UP_RIGHT, 1.0);
const MID_UP_LEFT: Hex = dock(HUB, UP_LEFT, 1.0);

/// Index of the hub in [`CELLS`]; it opens the editor.
pub const HUB_INDEX: usize = 0;

/// The cells on screen: one large hub, medium cells docked to it, small ones
/// filling in.
pub const CELLS: &[Hex] = &[
    HUB,
    MID_UP_RIGHT,
    MID_UP_LEFT,
    dock(HUB, DOWN_LEFT, 1.0),
    dock(HUB, UP, 1.0),
    dock(HUB, DOWN_RIGHT, 0.6),
    dock(HUB, DOWN, 0.6),
    dock(MID_UP_LEFT, DOWN_LEFT, 0.6),
    dock(MID_UP_RIGHT, UP_RIGHT, 0.4),
];

/// Share of the available space the comb takes up; the rest stays empty
/// around it.
const FILL: f32 = 0.7;

/// Maps layout units to pixels for a given set of bounds.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    origin: Point<Pixels>,
    scale: f32,
}

impl Layout {
    /// Fits all [`CELLS`] into `bounds`, centered, scaled down by [`FILL`]
    /// and leaving at least `padding` free on
    /// every side.
    pub fn fit(bounds: Bounds<Pixels>, padding: Pixels) -> Self {
        let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
        let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
        for hex in CELLS {
            min_x = min_x.min(hex.center.0 - hex.radius);
            max_x = max_x.max(hex.center.0 + hex.radius);
            min_y = min_y.min(hex.center.1 - hex.apothem());
            max_y = max_y.max(hex.center.1 + hex.apothem());
        }

        let padding = f32::from(padding);
        let width = (f32::from(bounds.size.width) - 2.0 * padding).max(1.0);
        let height = (f32::from(bounds.size.height) - 2.0 * padding).max(1.0);
        let scale = FILL * (width / (max_x - min_x)).min(height / (max_y - min_y));

        let center = bounds.center();
        let mid = ((min_x + max_x) / 2.0, (min_y + max_y) / 2.0);
        Self {
            origin: point(center.x - px(mid.0 * scale), center.y - px(mid.1 * scale)),
            scale,
        }
    }

    fn to_screen(self, p: (f32, f32)) -> Point<Pixels> {
        point(
            self.origin.x + px(p.0 * self.scale),
            self.origin.y + px(p.1 * self.scale),
        )
    }

    fn to_units(self, p: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(p.x - self.origin.x) / self.scale,
            f32::from(p.y - self.origin.y) / self.scale,
        )
    }

    /// Corner points of `hex` in window coordinates.
    pub fn corners(&self, hex: &Hex) -> [Point<Pixels>; 6] {
        hex.corners().map(|c| self.to_screen(c))
    }

    /// Where `hex`'s content goes, in window coordinates.
    pub fn content_box(&self, hex: &Hex) -> Bounds<Pixels> {
        let (half_width, half_height) = hex.content_half_extent();
        let origin = (hex.center.0 - half_width, hex.center.1 - half_height);
        Bounds::new(
            self.to_screen(origin),
            size(
                px(2.0 * half_width * self.scale),
                px(2.0 * half_height * self.scale),
            ),
        )
    }

    /// Index into [`CELLS`] of the cell under `position`, if any.
    pub fn hit_test(&self, position: Point<Pixels>) -> Option<usize> {
        let p = self.to_units(position);
        CELLS.iter().position(|hex| hex.contains(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Separating-axis test; all cells share orientation, so the three edge
    /// normals are the only candidate axes.
    fn overlap(a: &Hex, b: &Hex) -> bool {
        let d = (b.center.0 - a.center.0, b.center.1 - a.center.1);
        NORMALS
            .iter()
            .all(|n| (d.0 * n.0 + d.1 * n.1).abs() < a.apothem() + b.apothem())
    }

    #[test]
    fn cells_do_not_overlap() {
        for (i, a) in CELLS.iter().enumerate() {
            for (j, b) in CELLS.iter().enumerate().skip(i + 1) {
                assert!(!overlap(a, b), "cells {i} and {j} overlap");
            }
        }
    }

    #[test]
    fn content_stays_inside_its_cell() {
        for hex in CELLS {
            let (w, h) = hex.content_half_extent();
            for (dx, dy) in [(-w, -h), (w, -h), (-w, h), (w, h)] {
                assert!(hex.contains((hex.center.0 + dx, hex.center.1 + dy)));
            }
        }
    }

    #[test]
    fn hit_test_finds_cell_centers() {
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(800.), px(600.)));
        let layout = Layout::fit(bounds, px(24.));
        for (i, hex) in CELLS.iter().enumerate() {
            assert_eq!(layout.hit_test(layout.to_screen(hex.center)), Some(i));
        }
        assert_eq!(layout.hit_test(point(px(1.), px(1.))), None);
    }
}
