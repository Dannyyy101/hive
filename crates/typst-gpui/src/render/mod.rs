//! Native rendering: walks Typst's laid-out frames and paints them with
//! GPUI primitives (glyphs, quads, paths, images).
//!
//! Anything GPUI can't draw natively (rotated text, curved clips, tilings,
//! SVG/PDF images, …) is rasterized with `typst-render` for just that item
//! and painted as an image — see [`raster::paint_fallback`].
//!
//! Contract for the item painters ([`text::paint_text`],
//! [`shape::paint_shape`], [`raster::paint_image`]): either paint the item
//! completely and return `Ok(())`, or paint **nothing** and return
//! `Err(Unsupported)`; the caller then uses the raster fallback.
//!
//! See `docs/typst-gpui-native.md` for the research behind this.

pub(crate) mod raster;
pub(crate) mod shape;
pub(crate) mod text;

use gpui::{App, Bounds, ContentMask, Pixels, Point, Window, point, px};
use typst::{
    layout::{Abs, Frame, FrameItem, GroupItem, Transform},
    visualize::{Curve, CurveItem},
};

/// The painter could not draw an item natively; use the raster fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unsupported;

/// An affine map from Typst points (pt, y down) to GPUI window pixels
/// (logical px, y down):
///
/// ```text
/// x' = a·x + c·y + e
/// y' = b·x + d·y + f
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    /// Places Typst's origin at `origin`, `scale` px per pt.
    pub fn new(origin: Point<Pixels>, scale: f32) -> Self {
        Self {
            a: scale,
            b: 0.,
            c: 0.,
            d: scale,
            e: f32::from(origin.x),
            f: f32::from(origin.y),
        }
    }

    /// Moves the local origin to `by` (in local pt).
    pub fn pre_translate(self, by: typst::layout::Point) -> Self {
        let (x, y) = (by.x.to_pt() as f32, by.y.to_pt() as f32);
        Self {
            e: self.a * x + self.c * y + self.e,
            f: self.b * x + self.d * y + self.f,
            ..self
        }
    }

    /// Applies `t` in local space first (what a Typst group transform does).
    pub fn pre_transform(self, t: &Transform) -> Self {
        let (sx, ky, kx, sy) = (
            t.sx.get() as f32,
            t.ky.get() as f32,
            t.kx.get() as f32,
            t.sy.get() as f32,
        );
        let (tx, ty) = (t.tx.to_pt() as f32, t.ty.to_pt() as f32);
        // Typst: x' = sx·x + kx·y + tx, y' = ky·x + sy·y + ty
        Self {
            a: self.a * sx + self.c * ky,
            b: self.b * sx + self.d * ky,
            c: self.a * kx + self.c * sy,
            d: self.b * kx + self.d * sy,
            e: self.a * tx + self.c * ty + self.e,
            f: self.b * tx + self.d * ty + self.f,
        }
    }

    /// Maps a local point to window pixels.
    pub fn apply(self, p: typst::layout::Point) -> Point<Pixels> {
        self.apply_pt(p.x.to_pt() as f32, p.y.to_pt() as f32)
    }

    /// Maps local `(x, y)` in pt to window pixels.
    pub fn apply_pt(self, x: f32, y: f32) -> Point<Pixels> {
        point(
            px(self.a * x + self.c * y + self.e),
            px(self.b * x + self.d * y + self.f),
        )
    }

    /// No rotation or skew (scaling and flipping allowed).
    pub fn is_axis_aligned(self) -> bool {
        self.b.abs() < 1e-6 && self.c.abs() < 1e-6
    }

    /// The scale factor if this is translation plus one positive uniform
    /// scale — the only form glyphs and images can be painted in natively.
    pub fn uniform_scale(self) -> Option<f32> {
        (self.is_axis_aligned() && self.a > 0. && (self.a - self.d).abs() < 1e-4 * self.a)
            .then_some(self.a)
    }
}

/// Converts a Typst length to px under a uniform `scale`.
pub(crate) fn to_px(length: Abs, scale: f32) -> Pixels {
    px(length.to_pt() as f32 * scale)
}

/// State kept across frames: registered fonts, rasterized fallbacks.
#[derive(Default)]
pub(crate) struct RenderCaches {
    pub fonts: text::FontRegistry,
    pub rasters: raster::RasterCache,
}

/// Everything an item painter needs.
pub(crate) struct Painter<'a> {
    pub window: &'a mut Window,
    pub cx: &'a mut App,
    pub caches: &'a mut RenderCaches,
}

/// Paints `frame` with its origin mapped through `ts`.
///
/// Handles groups (transform, clip) itself and dispatches items to the
/// painters in `text`, `shape` and `raster`, with the raster fallback.
pub(crate) fn paint_frame(frame: &Frame, ts: Affine, painter: &mut Painter) {
    for (pos, item) in frame.items() {
        paint_item(item, ts.pre_translate(*pos), painter);
    }
}

/// Like [`paint_frame`], but only the items at `indices`: those of a page
/// that reach into the strip shown.
pub(crate) fn paint_items(frame: &Frame, indices: &[usize], ts: Affine, painter: &mut Painter) {
    let items = frame.items().as_slice();
    for (pos, item) in indices.iter().filter_map(|&ix| items.get(ix)) {
        paint_item(item, ts.pre_translate(*pos), painter);
    }
}

fn paint_item(item: &FrameItem, ts: Affine, painter: &mut Painter) {
    let painted = match item {
        FrameItem::Group(group) => {
            paint_group(item, group, ts, painter);
            return;
        }
        FrameItem::Text(text) => text::paint_text(text, ts, painter),
        FrameItem::Shape(shape, _) => shape::paint_shape(shape, ts, painter),
        FrameItem::Image(image, size, _) => raster::paint_image(image, *size, ts, painter),
        FrameItem::Link(..) | FrameItem::Tag(_) => return,
    };
    if painted.is_err() {
        raster::paint_fallback(item, ts, painter);
    }
}

/// Paints a group: its transform is folded into the affine map, a
/// rectangular clip becomes a content mask. Any other clip can't be
/// expressed in GPUI, so the whole group is rasterized.
fn paint_group(item: &FrameItem, group: &GroupItem, ts: Affine, painter: &mut Painter) {
    let group_ts = ts.pre_transform(&group.transform);
    let Some(clip) = &group.clip else {
        paint_frame(&group.frame, group_ts, painter);
        return;
    };
    match clip_bounds(clip, group_ts) {
        Some(bounds) => {
            // The window is borrowed for the mask; hand the rest of the
            // painter through to the nested one.
            let Painter { window, cx, caches } = painter;
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let mut inner = Painter { window, cx, caches };
                paint_frame(&group.frame, group_ts, &mut inner);
            });
        }
        None => raster::paint_fallback(item, ts, painter),
    }
}

/// The window bounds of `clip` if it is an axis-aligned rectangle under an
/// axis-aligned `ts`, i.e. if a content mask clips exactly the same.
fn clip_bounds(clip: &Curve, ts: Affine) -> Option<Bounds<Pixels>> {
    if !ts.is_axis_aligned() {
        return None;
    }
    let (min, max) = rect_corners(clip)?;
    let (p, q) = (ts.apply(min), ts.apply(max));
    // Flips swap the corners.
    Some(Bounds::from_corners(
        point(p.x.min(q.x), p.y.min(q.y)),
        point(p.x.max(q.x), p.y.max(q.y)),
    ))
}

/// The top-left and bottom-right corners if `curve` is an axis-aligned
/// rectangle: a move followed by lines along its edges (the last one back
/// to the start may be left to the close), in either direction.
fn rect_corners(curve: &Curve) -> Option<(typst::layout::Point, typst::layout::Point)> {
    let mut items = curve.0.iter();
    let Some(CurveItem::Move(start)) = items.next() else {
        return None;
    };
    let mut points = vec![*start];
    let mut closed = false;
    for item in items {
        match item {
            CurveItem::Line(p) if !closed => points.push(*p),
            CurveItem::Close if !closed => closed = true,
            // Anything after the close (another subpath) or any curve.
            _ => return None,
        }
    }
    // An explicit final line back to the start is the same as closing.
    if points.len() == 5 && points[4] == points[0] {
        points.pop();
    }
    if points.len() != 4 {
        return None;
    }
    // Every edge (including the closing one) must be horizontal or
    // vertical, alternating, so the four points span a rectangle.
    let horizontal = |a: &typst::layout::Point, b: &typst::layout::Point| a.y == b.y;
    let vertical = |a: &typst::layout::Point, b: &typst::layout::Point| a.x == b.x;
    let first_horizontal = horizontal(&points[0], &points[1]);
    for i in 0..4 {
        let (a, b) = (&points[i], &points[(i + 1) % 4]);
        let ok = if (i % 2 == 0) == first_horizontal {
            horizontal(a, b)
        } else {
            vertical(a, b)
        };
        if !ok {
            return None;
        }
    }
    let min = typst::layout::Point::new(
        points.iter().map(|p| p.x).fold(Abs::inf(), Abs::min),
        points.iter().map(|p| p.y).fold(Abs::inf(), Abs::min),
    );
    let max = typst::layout::Point::new(
        points.iter().map(|p| p.x).fold(-Abs::inf(), Abs::max),
        points.iter().map(|p| p.y).fold(-Abs::inf(), Abs::max),
    );
    Some((min, max))
}

#[cfg(test)]
mod tests {
    use typst::layout::{Abs, Point as TPoint, Ratio, Size};

    use super::*;

    fn pt(x: f64, y: f64) -> TPoint {
        TPoint::new(Abs::pt(x), Abs::pt(y))
    }

    #[test]
    fn detects_rect_clips() {
        let rect = Curve::rect(Size::new(Abs::pt(10.), Abs::pt(20.)));
        assert_eq!(rect_corners(&rect), Some((pt(0., 0.), pt(10., 20.))));

        // Counter-clockwise, starting elsewhere, explicitly closed by a line.
        let mut ccw = Curve::new();
        ccw.move_(pt(5., 5.));
        ccw.line(pt(5., 1.));
        ccw.line(pt(2., 1.));
        ccw.line(pt(2., 5.));
        ccw.line(pt(5., 5.));
        assert_eq!(rect_corners(&ccw), Some((pt(2., 1.), pt(5., 5.))));
    }

    #[test]
    fn rejects_other_clips() {
        let size = Size::new(Abs::pt(10.), Abs::pt(20.));
        assert_eq!(rect_corners(&Curve::ellipse(size)), None);
        assert_eq!(rect_corners(&Curve::new()), None);

        // A diamond: four lines, but not axis-aligned.
        let mut diamond = Curve::new();
        diamond.move_(pt(5., 0.));
        diamond.line(pt(10., 5.));
        diamond.line(pt(5., 10.));
        diamond.line(pt(0., 5.));
        diamond.close();
        assert_eq!(rect_corners(&diamond), None);

        // Two rectangles (two subpaths).
        let mut two = Curve::rect(size);
        two.move_(pt(20., 20.));
        two.line(pt(30., 20.));
        two.line(pt(30., 30.));
        two.line(pt(20., 30.));
        two.close();
        assert_eq!(rect_corners(&two), None);
    }

    #[test]
    fn maps_clip_bounds_only_when_axis_aligned() {
        let rect = Curve::rect(Size::new(Abs::pt(10.), Abs::pt(20.)));
        let ts = Affine::new(point(px(100.), px(50.)), 2.);
        let bounds = clip_bounds(&rect, ts).unwrap();
        assert_eq!(bounds.origin, point(px(100.), px(50.)));
        assert_eq!(bounds.size, gpui::size(px(20.), px(40.)));

        // Flipped vertically: still a rectangle, corners swap.
        let flipped = ts.pre_transform(&Transform::scale(Ratio::one(), -Ratio::one()));
        let bounds = clip_bounds(&rect, flipped).unwrap();
        assert_eq!(bounds.origin, point(px(100.), px(10.)));

        let rotated = ts.pre_transform(&Transform::rotate(typst::layout::Angle::deg(30.)));
        assert_eq!(clip_bounds(&rect, rotated), None);
    }

    #[test]
    fn affine_composes_like_typst() {
        let ts = Affine::new(point(px(10.), px(20.)), 2.)
            .pre_translate(TPoint::new(Abs::pt(5.), Abs::pt(0.)))
            .pre_transform(&Transform::scale(Ratio::new(3.), Ratio::new(3.)));
        let p = ts.apply_pt(1., 1.);
        // ((1·3) + 5)·2 + 10 = 26, (1·3)·2 + 20 = 26
        assert_eq!((f32::from(p.x), f32::from(p.y)), (26., 26.));
        assert_eq!(ts.uniform_scale(), Some(6.));
    }
}
