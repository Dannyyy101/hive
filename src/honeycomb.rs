//! Honeycomb geometry: an axial grid of equal, flat-topped hexagons with
//! the same [`GAP`] in pixels between every pair of neighbours, scaled to
//! fit whatever bounds it is drawn into.

use gpui::{Bounds, Pixels, Point, point, px, size};

const SQRT3: f32 = 1.732_050_8;

/// Edge normals of a flat-topped hexagon (30°, 90°, 150°; y points down);
/// a point is inside if its distance along all three is within the
/// apothem.
const NORMALS: [(f32, f32); 3] = [(SQRT3 / 2.0, 0.5), (0.0, 1.0), (-SQRT3 / 2.0, 0.5)];

/// Space between facing edges of neighbouring tiles, whatever the scale.
pub const GAP: Pixels = px(10.);

/// How tall the box for a tile's content is, relative to the tile's
/// radius; its width follows from the hexagon at that height.
const CONTENT_HEIGHT: f32 = 1.0;
/// Kept free between a tile's content and its outline.
const CONTENT_PADDING: f32 = 3.;

/// A cell of the grid, in axial coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub q: i32,
    pub r: i32,
}

impl Tile {
    pub const fn new(q: i32, r: i32) -> Self {
        Self { q, r }
    }

    /// Center in layout units (one unit = a cell's radius).
    fn center(self) -> (f32, f32) {
        let (q, r) = (self.q as f32, self.r as f32);
        (1.5 * q, SQRT3 * (r + q / 2.0))
    }

    /// Number of steps from the center cell.
    fn ring(self) -> i32 {
        (self.q.abs() + self.r.abs() + (self.q + self.r).abs()) / 2
    }
}

// The center and the places around it that hold tiles.
pub const CENTER: Tile = Tile::new(0, 0);
pub const UP_RIGHT: Tile = Tile::new(1, -1);
pub const DOWN: Tile = Tile::new(0, 1);
pub const UP_LEFT: Tile = Tile::new(-1, 0);

/// The rings around the center that are always fitted onto the screen.
const FIT_RINGS: i32 = 2;

/// Rings drawn as decoration around the tiles, the first one at the
/// strongest opacity, the last at the faintest.
const DECORATION_RINGS: (i32, i32) = (1, 4);
const DECORATION_OPACITY: (f32, f32) = (0.6, 0.1);

/// The grid cells around the center that are not in `occupied`, each with
/// an opacity that fades out with the distance from the center.
pub fn decoration(occupied: &[Tile]) -> Vec<(Tile, f32)> {
    let (first, last) = DECORATION_RINGS;
    let (strong, faint) = DECORATION_OPACITY;
    let mut cells = Vec::new();
    for q in -last..=last {
        for r in -last..=last {
            let cell = Tile::new(q, r);
            let ring = cell.ring();
            if ring < first || ring > last || occupied.contains(&cell) {
                continue;
            }
            let t = (ring - first) as f32 / (last - first) as f32;
            cells.push((cell, strong + (faint - strong) * t));
        }
    }
    cells
}

/// Maps layout units to pixels for a given set of bounds.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    origin: Point<Pixels>,
    /// Pixels per layout unit.
    scale: f32,
}

impl Layout {
    /// Fits the first [`FIT_RINGS`] rings around the center into `bounds`,
    /// centered, leaving at least `padding` free on every side. Decoration
    /// further out may reach beyond.
    pub fn fit(bounds: Bounds<Pixels>, padding: Pixels) -> Self {
        // The outermost fitted ring reaches this far from the center: its
        // corners sideways, its flat edges up and down.
        let half_width = 1.5 * FIT_RINGS as f32 + 1.0;
        let half_height = SQRT3 * (FIT_RINGS as f32 + 0.5);

        let padding = f32::from(padding);
        let width = (f32::from(bounds.size.width) - 2.0 * padding).max(1.0);
        let height = (f32::from(bounds.size.height) - 2.0 * padding).max(1.0);
        let scale = (width / (2.0 * half_width)).min(height / (2.0 * half_height));
        Self {
            origin: bounds.center(),
            scale,
        }
    }

    fn to_screen(self, p: (f32, f32)) -> Point<Pixels> {
        point(
            self.origin.x + px(p.0 * self.scale),
            self.origin.y + px(p.1 * self.scale),
        )
    }

    /// Center-to-corner distance of a tile as drawn: its grid cell shrunk
    /// by half the gap on every edge.
    fn radius(self) -> f32 {
        (self.scale - f32::from(GAP) / SQRT3).max(0.0)
    }

    /// Corner points of `tile` in window coordinates.
    pub fn corners(&self, tile: Tile) -> [Point<Pixels>; 6] {
        let center = self.to_screen(tile.center());
        let radius = self.radius();
        std::array::from_fn(|i| {
            let angle = (i as f32 * 60.0).to_radians();
            point(
                center.x + px(radius * angle.cos()),
                center.y + px(radius * angle.sin()),
            )
        })
    }

    /// Smallest box around `tile`, in window coordinates.
    pub fn bounds(&self, tile: Tile) -> Bounds<Pixels> {
        let radius = self.radius();
        self.centered_box(tile, radius, radius * SQRT3 / 2.0)
    }

    /// Where `tile`'s content goes, in window coordinates: a centered box
    /// as wide as the hexagon allows at that height, minus some padding.
    pub fn content_box(&self, tile: Tile) -> Bounds<Pixels> {
        let radius = self.radius();
        let half_height = radius * CONTENT_HEIGHT / 2.0;
        // The slanted edges run inwards by 1/√3 of the height gained.
        let half_width = radius - half_height / SQRT3;
        self.centered_box(
            tile,
            (half_width - CONTENT_PADDING).max(0.0),
            (half_height - CONTENT_PADDING).max(0.0),
        )
    }

    fn centered_box(&self, tile: Tile, half_width: f32, half_height: f32) -> Bounds<Pixels> {
        let center = self.to_screen(tile.center());
        Bounds::new(
            center - point(px(half_width), px(half_height)),
            size(px(2.0 * half_width), px(2.0 * half_height)),
        )
    }

    /// Whether `position` lies on `tile` as drawn (not in the gap around
    /// it).
    pub fn contains(&self, tile: Tile, position: Point<Pixels>) -> bool {
        let center = self.to_screen(tile.center());
        let d = (
            f32::from(position.x - center.x),
            f32::from(position.y - center.y),
        );
        let apothem = self.radius() * SQRT3 / 2.0;
        NORMALS
            .iter()
            .all(|n| (d.0 * n.0 + d.1 * n.1).abs() <= apothem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: Tile = Tile::new(0, -1);
    const DOWN_LEFT: Tile = Tile::new(-1, 1);
    const AROUND: [Tile; 6] = [UP, UP_RIGHT, Tile::new(1, 0), DOWN, DOWN_LEFT, UP_LEFT];

    fn layout() -> Layout {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1040.), px(680.)));
        Layout::fit(bounds, px(8.))
    }

    #[test]
    fn neighbours_are_one_gap_apart() {
        let layout = layout();
        let center = layout.to_screen(CENTER.center());
        let apothem = layout.radius() * SQRT3 / 2.0;
        for tile in AROUND {
            let other = layout.to_screen(tile.center());
            let (dx, dy) = (f32::from(other.x - center.x), f32::from(other.y - center.y));
            let distance = (dx * dx + dy * dy).sqrt();
            assert!((distance - (2.0 * apothem + f32::from(GAP))).abs() < 0.01);
        }
    }

    #[test]
    fn decoration_fills_the_free_grid_and_fades_out() {
        let cells = decoration(&[CENTER, DOWN]);
        let opacity = |cell: Tile| cells.iter().find(|(c, _)| *c == cell).map(|(_, o)| *o);
        assert_eq!(opacity(CENTER), None);
        assert_eq!(opacity(DOWN), None);
        let (near, middle, far) = (
            opacity(UP).unwrap(),
            opacity(Tile::new(0, -2)).unwrap(),
            opacity(Tile::new(0, -4)).unwrap(),
        );
        assert!(near > middle && middle > far);
    }

    #[test]
    fn content_stays_inside_its_tile() {
        let layout = layout();
        for tile in [CENTER, UP, DOWN_LEFT] {
            let content = layout.content_box(tile);
            for corner in [
                content.origin,
                content.top_right(),
                content.bottom_left(),
                content.bottom_right(),
            ] {
                assert!(layout.contains(tile, corner), "{tile:?}");
            }
        }
    }

    #[test]
    fn the_gap_belongs_to_no_tile() {
        let layout = layout();
        let center = layout.to_screen(CENTER.center());
        let up = layout.to_screen(UP.center());
        assert!(layout.contains(CENTER, center));
        assert!(layout.contains(UP, up));

        let between = point(center.x, (center.y + up.y) / 2.0);
        assert!(!layout.contains(CENTER, between));
        assert!(!layout.contains(UP, between));
    }
}
