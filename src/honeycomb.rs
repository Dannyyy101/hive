//! Honeycomb geometry: an axial grid of flat-topped hexagons, scaled to fit
//! whatever bounds it is drawn into, with the same [`GAP`] in pixels
//! between every pair of facing edges.
//!
//! Tiles come in multiples of the grid cell. A 3× tile is a cell with its
//! first ring merged in, so it still sits on the grid: 1× tiles dock flush
//! to the middle of each of its edges (the satellites), and everything
//! else keeps to the regular grid around it.

use gpui::{Bounds, Pixels, Point, point, px, size};

const SQRT3: f32 = 1.732_050_8;

/// Edge normals of a flat-topped hexagon (30°, 90°, 150°; y points down).
/// Every tile shares the orientation, so these three axes are all that's
/// needed for both point containment and tile-vs-tile overlap checks.
const NORMALS: [(f32, f32); 3] = [(SQRT3 / 2.0, 0.5), (0.0, 1.0), (-SQRT3 / 2.0, 0.5)];

/// Space between facing edges of neighbouring tiles, whatever the scale.
pub const GAP: Pixels = px(10.);

/// How tall the box for a tile's content is, relative to the tile's
/// radius; its width follows from the hexagon at that height.
const CONTENT_HEIGHT: f32 = 1.1;
/// Kept free between a tile's content and its outline.
const CONTENT_PADDING: f32 = 3.;
/// Share of the available space the hub and its satellites take up; the
/// rest shows more of the decoration around them.
const FILL: f32 = 0.85;

/// A hexagonal tile on the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    /// Axial coordinates of the center cell.
    pub q: i32,
    pub r: i32,
    /// In grid cells, center to corner: 1 or 3.
    pub size: i32,
}

impl Tile {
    pub const fn new(q: i32, r: i32, size: i32) -> Self {
        Self { q, r, size }
    }

    /// Center in layout units (one unit = a grid cell's radius).
    fn center(self) -> (f32, f32) {
        let (q, r) = (self.q as f32, self.r as f32);
        (1.5 * q, SQRT3 * (r + q / 2.0))
    }

    /// Center-to-edge distance of the grid slot, in layout units.
    fn apothem(self) -> f32 {
        self.size as f32 * SQRT3 / 2.0
    }

    /// Number of grid steps from the hub's center.
    fn ring(self) -> i32 {
        (self.q.abs() + self.r.abs() + (self.q + self.r).abs()) / 2
    }

    /// Whether the two slots overlap (touching is fine). Separating-axis
    /// test: all tiles share orientation, so the three edge normals are the
    /// only candidate axes.
    fn overlaps(self, other: Tile) -> bool {
        let (a, b) = (self.center(), other.center());
        let d = (b.0 - a.0, b.1 - a.1);
        NORMALS
            .iter()
            .all(|n| (d.0 * n.0 + d.1 * n.1).abs() < self.apothem() + other.apothem() - 1e-3)
    }
}

/// The large tile in the middle.
pub const HUB: Tile = Tile::new(0, 0, 3);

// The six 1× tiles docked to the hub's edges.
pub const HUB_UP: Tile = Tile::new(0, -2, 1);
pub const HUB_UP_RIGHT: Tile = Tile::new(2, -2, 1);
pub const HUB_DOWN_RIGHT: Tile = Tile::new(2, 0, 1);
pub const HUB_DOWN: Tile = Tile::new(0, 2, 1);
pub const HUB_DOWN_LEFT: Tile = Tile::new(-2, 2, 1);
pub const HUB_UP_LEFT: Tile = Tile::new(-2, 0, 1);

/// Hub and satellites: what is always fitted onto the screen.
const CORE: [Tile; 7] = [
    HUB,
    HUB_UP,
    HUB_UP_RIGHT,
    HUB_DOWN_RIGHT,
    HUB_DOWN,
    HUB_DOWN_LEFT,
    HUB_UP_LEFT,
];

/// Rings of the grid drawn as decoration around the tiles, the first one
/// at the strongest opacity, the last at the faintest.
const DECORATION_RINGS: (i32, i32) = (2, 6);
const DECORATION_OPACITY: (f32, f32) = (0.6, 0.1);

/// The empty grid cells around the hub that no tile in `occupied` covers,
/// each with an opacity that fades out with the distance from the hub.
pub fn decoration(occupied: &[Tile]) -> Vec<(Tile, f32)> {
    let (first, last) = DECORATION_RINGS;
    let (strong, faint) = DECORATION_OPACITY;
    let mut cells = Vec::new();
    for q in -last..=last {
        for r in -last..=last {
            let cell = Tile::new(q, r, 1);
            let ring = cell.ring();
            if ring < first || ring > last {
                continue;
            }
            if cell.overlaps(HUB) || occupied.iter().any(|tile| cell.overlaps(*tile)) {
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
    /// Fits the hub and its satellites into `bounds`, centered, scaled down
    /// by [`FILL`] and leaving at least `padding` free on every side.
    /// Decoration may reach beyond.
    pub fn fit(bounds: Bounds<Pixels>, padding: Pixels) -> Self {
        let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
        let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
        for tile in CORE {
            let (x, y) = tile.center();
            min_x = min_x.min(x - tile.size as f32);
            max_x = max_x.max(x + tile.size as f32);
            min_y = min_y.min(y - tile.apothem());
            max_y = max_y.max(y + tile.apothem());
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

    /// Center-to-corner distance of the tile as drawn: its grid slot
    /// shrunk by half the gap on every edge.
    fn radius(self, tile: Tile) -> f32 {
        (tile.size as f32 * self.scale - f32::from(GAP) / SQRT3).max(0.0)
    }

    /// Corner points of `tile` in window coordinates.
    pub fn corners(&self, tile: Tile) -> [Point<Pixels>; 6] {
        let center = self.to_screen(tile.center());
        let radius = self.radius(tile);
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
        let center = self.to_screen(tile.center());
        let radius = self.radius(tile);
        let half = size(px(radius), px(radius * SQRT3 / 2.0));
        Bounds::new(
            center - point(half.width, half.height),
            size(half.width * 2.0, half.height * 2.0),
        )
    }

    /// Where `tile`'s content goes, in window coordinates: a centered box
    /// as wide as the hexagon allows at that height, minus some padding.
    pub fn content_box(&self, tile: Tile) -> Bounds<Pixels> {
        let radius = self.radius(tile);
        let half_height = radius * CONTENT_HEIGHT / 2.0;
        // The slanted edges run inwards by 1/√3 of the height gained.
        let half_width = radius - half_height / SQRT3;
        let half = size(
            px((half_width - CONTENT_PADDING).max(0.0)),
            px((half_height - CONTENT_PADDING).max(0.0)),
        );
        let center = self.to_screen(tile.center());
        Bounds::new(
            center - point(half.width, half.height),
            size(half.width * 2.0, half.height * 2.0),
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
        let apothem = self.radius(tile) * SQRT3 / 2.0;
        NORMALS
            .iter()
            .all(|n| (d.0 * n.0 + d.1 * n.1).abs() <= apothem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1040.), px(680.)));
        Layout::fit(bounds, px(24.))
    }

    #[test]
    fn satellites_dock_flush_to_the_hub() {
        for tile in &CORE[1..] {
            assert!(!tile.overlaps(HUB), "{tile:?} overlaps the hub");
            // Facing edges touch: center distance is the sum of apothems.
            let (x, y) = tile.center();
            let distance = (x * x + y * y).sqrt();
            assert!((distance - (HUB.apothem() + tile.apothem())).abs() < 1e-4);
        }
    }

    #[test]
    fn decoration_fills_the_free_grid_and_fades_out() {
        let occupied = [HUB_DOWN];
        let cells = decoration(&occupied);
        for (cell, _) in &cells {
            assert!(!cell.overlaps(HUB) && !cell.overlaps(HUB_DOWN), "{cell:?}");
        }
        // The free satellite places are decoration, the taken one isn't.
        assert!(cells.iter().any(|(cell, _)| *cell == HUB_UP));
        assert!(!cells.iter().any(|(cell, _)| *cell == HUB_DOWN));

        let opacity = |cell: Tile| cells.iter().find(|(c, _)| *c == cell).unwrap().1;
        assert!(opacity(HUB_UP) > opacity(Tile::new(0, -4, 1)));
        assert!(opacity(Tile::new(0, -4, 1)) > opacity(Tile::new(0, -6, 1)));
    }

    #[test]
    fn content_stays_inside_its_tile() {
        let layout = layout();
        for tile in CORE {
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
        let hub = layout.to_screen(HUB.center());
        let up = layout.to_screen(HUB_UP.center());
        assert!(layout.contains(HUB, hub));
        assert!(layout.contains(HUB_UP, up));

        // Halfway through the gap below HUB_UP, above the hub's top edge.
        let below_up = layout.radius(HUB_UP) * SQRT3 / 2.0;
        let between = point(up.x, up.y + px(below_up) + GAP / 2.0);
        assert!(!layout.contains(HUB, between));
        assert!(!layout.contains(HUB_UP, between));
    }
}
