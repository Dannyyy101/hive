//! Images and the raster fallback.
//!
//! Owned by the raster agent. See the module contract in `render/mod.rs`.
//!
//! Two kinds of bitmaps are painted here, both cached in [`RasterCache`]:
//!
//! - **Raster images** (`ImageKind::Raster`) under an axis-aligned transform
//!   are decoded once and drawn natively with `paint_image`.
//! - **Fallback renders:** any item the native painters can't draw is
//!   rasterized on its own with `typst-render`, at device resolution and
//!   under the full transform, and painted as an image.
//!
//! The preview repaints on every scroll pixel, so fallback renders are keyed
//! without the integer part of their translation: scrolling moves the cached
//! bitmap instead of re-rendering it.

use std::{collections::HashMap, sync::Arc};

use gpui::{App, Bounds, Corners, Pixels, RenderImage, Window, point, px, size};
use image::{Frame as ImageFrame, RgbaImage, imageops::FilterType};
use typst::{
    foundations::{Content, Smart},
    layout::{Abs, Frame, FrameItem, GroupItem, Point, Ratio, Rect, Sides, Size, Transform},
    text::TextItem,
    utils::hash128,
    visualize::{Image, ImageKind, ImageScaling},
};
use typst_layout::Page;
use typst_render::RenderOptions;

use super::{Affine, Painter, Unsupported};

/// Largest bitmap side, in pixels. Larger fallback renders are clipped to
/// the visible area and, if still too large, rendered at lower resolution;
/// larger raster images are downsampled when decoded.
const MAX_SIDE: u32 = 4096;

/// Soft limit for all cached bitmaps. Exceeding it evicts entries not yet
/// painted in the current frame.
const MAX_BYTES: usize = 512 << 20;

/// Fallback renders of huge items are clipped to the visible area, snapped
/// outward to this grid (device px) so small scroll steps reuse them.
const TILE: i64 = 256;

/// Subpixel positions per device pixel that get their own fallback render.
const SUBPIXEL: f32 = 4.;

/// Rasterized images (decoded raster images, fallback renders), reused
/// across frames and freed once no longer painted.
#[derive(Default)]
pub(crate) struct RasterCache {
    entries: HashMap<u128, Entry>,
    /// Local bounding boxes of fallback items, keyed by item hash. Walking a
    /// large group on every paint would be wasteful.
    bboxes: HashMap<u128, (Option<Rect>, bool)>,
    /// Evicted images still to be removed from the painting window's atlas
    /// (see [`Self::evict_unused`]).
    dropped: Vec<Arc<RenderImage>>,
    /// Bytes held by `entries`.
    bytes: usize,
}

struct Entry {
    image: Arc<RenderImage>,
    bytes: usize,
    /// Painted since the last `evict_unused`.
    used: bool,
}

impl RasterCache {
    /// Called once after each full paint: frees GPU textures of entries not
    /// painted since the previous call.
    pub fn evict_unused(&mut self, cx: &mut App) {
        let unused: Vec<u128> = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.used)
            .map(|(key, _)| *key)
            .collect();
        for key in unused {
            self.remove(key, cx);
        }
        for entry in self.entries.values_mut() {
            entry.used = false;
        }
        self.bboxes.retain(|_, (_, used)| std::mem::take(used));
    }

    /// Removes an entry and frees its texture.
    ///
    /// `cx.drop_image(_, None)` can't reach a window that is currently being
    /// drawn (GPUI takes it out of `App` meanwhile), which is exactly where
    /// `evict_unused` is likely called from. So the image is also queued and
    /// dropped from the painting window on the next paint call here.
    fn remove(&mut self, key: u128, cx: &mut App) {
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes -= entry.bytes;
            cx.drop_image(entry.image.clone(), None);
            self.dropped.push(entry.image);
        }
    }

    /// Drops queued images from the window being painted. Their textures
    /// weren't part of the previous frame, so they can go before painting.
    fn flush_dropped(&mut self, window: &mut Window) {
        for image in self.dropped.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// Returns a cached image and marks it as painted.
    fn get(&mut self, key: u128) -> Option<Arc<RenderImage>> {
        let entry = self.entries.get_mut(&key)?;
        entry.used = true;
        Some(entry.image.clone())
    }

    /// Caches a new image (marked as painted). If over budget, first frees
    /// entries not painted in this frame yet — these aren't part of the
    /// frame being built, so dropping them only costs a later re-render.
    fn insert(&mut self, key: u128, buffer: RgbaImage, window: &mut Window) -> Arc<RenderImage> {
        let bytes = buffer.as_raw().len();
        if self.bytes + bytes > MAX_BYTES {
            let unused: Vec<u128> = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.used)
                .map(|(key, _)| *key)
                .collect();
            for key in unused {
                if self.bytes + bytes <= MAX_BYTES {
                    break;
                }
                if let Some(entry) = self.entries.remove(&key) {
                    self.bytes -= entry.bytes;
                    let _ = window.drop_image(entry.image);
                }
            }
        }

        let image = Arc::new(RenderImage::new(vec![ImageFrame::new(buffer)]));
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                image: image.clone(),
                bytes,
                used: true,
            },
        );
        image
    }

    /// The item's bounding box in its local pt, memoized by hash.
    fn bbox(&mut self, item_hash: u128, item: &FrameItem) -> Option<Rect> {
        let (bbox, used) = self
            .bboxes
            .entry(item_hash)
            .or_insert_with(|| (item_bbox(item), false));
        *used = true;
        *bbox
    }
}

/// Paints an image natively (raster formats under an axis-aligned
/// transform). `ts` maps the image's top-left corner to window pixels.
///
/// EXIF orientation needs no handling: Typst already applies it when
/// decoding (`RasterImage::dynamic` is upright).
///
/// GPUI always samples bitmaps bilinearly. So the image is uploaded at the
/// smallest power-of-two reduction that's still at least as large as on
/// screen (stable across small zoom steps, no aliasing from strong
/// minification), and `scaling: "pixelated"` images that would be enlarged
/// are left to the fallback, which renders them with nearest neighbor.
pub(crate) fn paint_image(
    image: &Image,
    size: Size,
    ts: Affine,
    painter: &mut Painter,
) -> Result<(), Unsupported> {
    let ImageKind::Raster(raster) = image.kind() else {
        return Err(Unsupported);
    };
    if !ts.is_axis_aligned() || ts.a <= 0. || ts.d <= 0. {
        return Err(Unsupported);
    }

    let p0 = ts.apply_pt(0., 0.);
    let p1 = ts.apply_pt(size.x.to_pt() as f32, size.y.to_pt() as f32);
    let bounds = Bounds::new(p0, gpui::size(p1.x - p0.x, p1.y - p0.y));
    let scale_factor = painter.window.scale_factor();
    let device = (
        f32::from(bounds.size.width) * scale_factor,
        f32::from(bounds.size.height) * scale_factor,
    );
    if !(device.0.is_finite() && device.1.is_finite()) {
        return Err(Unsupported);
    }
    if device.0 <= 0. || device.1 <= 0. {
        // Nothing visible.
        return Ok(());
    }

    let dynamic = raster.dynamic();
    let natural = (dynamic.width(), dynamic.height());
    let pixelated = image.scaling() == Smart::Custom(ImageScaling::Pixelated);
    if pixelated && (device.0 > natural.0 as f32 * 1.01 || device.1 > natural.1 as f32 * 1.01) {
        return Err(Unsupported);
    }

    let level = mip_level(natural, device);
    let key = hash128(&("image", image, level));
    let cache = &mut painter.caches.rasters;
    cache.flush_dropped(painter.window);
    let texture = match cache.get(key) {
        Some(texture) => texture,
        None => {
            let buffer = decode(dynamic, level, pixelated);
            cache.insert(key, buffer, painter.window)
        }
    };

    painter
        .window
        .paint_image(bounds, Corners::default(), texture, 0, false)
        .map_err(|_| Unsupported)
}

/// How often a `natural`-sized image can be halved and still cover `device`
/// pixels, but at least as often as needed to fit [`MAX_SIDE`].
fn mip_level(natural: (u32, u32), device: (f32, f32)) -> u32 {
    let mut level = 0;
    while level < 16 {
        let too_large = (natural.0 >> level).max(natural.1 >> level) > MAX_SIDE;
        let (w, h) = (natural.0 >> (level + 1), natural.1 >> (level + 1));
        let still_covers = w > 0 && h > 0 && w as f32 >= device.0 && h as f32 >= device.1;
        if !too_large && !still_covers {
            break;
        }
        level += 1;
    }
    level
}

/// Decodes a raster image to BGRA with straight alpha (what GPUI's own
/// image loader produces), reduced by `2^level`.
fn decode(dynamic: &image::DynamicImage, level: u32, pixelated: bool) -> RgbaImage {
    let mut buffer = if level == 0 {
        dynamic.to_rgba8()
    } else {
        let w = (dynamic.width() >> level).max(1);
        let h = (dynamic.height() >> level).max(1);
        let filter = if pixelated {
            FilterType::Nearest
        } else {
            FilterType::Triangle
        };
        dynamic.resize_exact(w, h, filter).into_rgba8()
    };
    rgba_to_bgra(&mut buffer);
    buffer
}

/// Paints any item by rasterizing it with `typst-render` at screen
/// resolution, under any transform. Never fails visibly: if even this
/// can't work, the item is skipped.
///
/// Known limitation: gradients and tilings relative to their *parent*
/// container see a synthetic container (the render canvas) instead of the
/// item's real parent, which isn't known here.
pub(crate) fn paint_fallback(item: &FrameItem, ts: Affine, painter: &mut Painter) {
    let cache = &mut painter.caches.rasters;
    cache.flush_dropped(painter.window);

    let item_hash = hash128(item);
    let Some(bbox) = cache.bbox(item_hash, item) else {
        return;
    };

    let scale_factor = painter.window.scale_factor();
    let device = Affine {
        a: ts.a * scale_factor,
        b: ts.b * scale_factor,
        c: ts.c * scale_factor,
        d: ts.d * scale_factor,
        e: ts.e * scale_factor,
        f: ts.f * scale_factor,
    };
    let mask = painter.window.content_mask().bounds;
    let visible = Region {
        x0: (f32::from(mask.origin.x) * scale_factor).floor() as i64,
        y0: (f32::from(mask.origin.y) * scale_factor).floor() as i64,
        x1: (f32::from(mask.origin.x + mask.size.width) * scale_factor).ceil() as i64,
        y1: (f32::from(mask.origin.y + mask.size.height) * scale_factor).ceil() as i64,
    };
    let Some(plan) = plan(item_hash, bbox, device, Some(visible)) else {
        return;
    };

    let texture = match cache.get(plan.key) {
        Some(texture) => texture,
        None => {
            let Some(buffer) = rasterize(item, &plan) else {
                return;
            };
            cache.insert(plan.key, buffer, painter.window)
        }
    };

    let _ = painter.window.paint_image(
        plan.logical_bounds(scale_factor),
        Corners::default(),
        texture,
        0,
        false,
    );
}

/// An integer rectangle in device pixels (`x1`, `y1` exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Region {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl Region {
    fn width(self) -> i64 {
        self.x1 - self.x0
    }

    fn height(self) -> i64 {
        self.y1 - self.y0
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let r = Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        };
        (r.width() > 0 && r.height() > 0).then_some(r)
    }

    /// Grows the region outward to multiples of `grid`.
    fn snap_out(self, grid: i64) -> Self {
        Self {
            x0: self.x0.div_euclid(grid) * grid,
            y0: self.y0.div_euclid(grid) * grid,
            x1: (self.x1 + grid - 1).div_euclid(grid) * grid,
            y1: (self.y1 + grid - 1).div_euclid(grid) * grid,
        }
    }
}

/// Where and how a fallback item is rendered.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    /// Cache key: independent of the integer part of the translation.
    key: u128,
    /// Device pixel the bitmap's top-left corner goes to.
    origin: (i64, i64),
    /// Device pixels the bitmap covers.
    covers: (u32, u32),
    /// Size of the bitmap itself; smaller than `covers` if downscaled.
    canvas: (u32, u32),
    /// Resolution to render at. Chosen near the transform's scale so
    /// tilings and gradients (rasterized at this resolution by
    /// `typst-render`) stay sharp.
    pixel_per_pt: f32,
    /// Maps the item's local pt to canvas pt (canvas px / `pixel_per_pt`).
    transform: Transform,
}

impl Plan {
    /// The bitmap's bounds in logical window pixels.
    ///
    /// GPUI floors the device origin and ceils the device size; the small
    /// nudges keep float error from moving or stretching it by a pixel.
    fn logical_bounds(&self, scale_factor: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(
                px((self.origin.0 as f32 + 0.01) / scale_factor),
                px((self.origin.1 as f32 + 0.01) / scale_factor),
            ),
            size(
                px((self.covers.0 as f32 - 0.01) / scale_factor),
                px((self.covers.1 as f32 - 0.01) / scale_factor),
            ),
        )
    }
}

/// Plans rendering an item with local bounding box `bbox` (pt) under
/// `device` (pt → device px). `visible` (device px) limits huge items.
/// Returns `None` if nothing would be visible.
fn plan(item_hash: u128, bbox: Rect, device: Affine, visible: Option<Region>) -> Option<Plan> {
    let Affine { a, b, c, d, e, f } = device;
    if ![a, b, c, d, e, f].iter().all(|v| v.is_finite()) {
        return None;
    }

    // Split the translation into whole pixels (not part of the key) and a
    // quantized subpixel offset (part of the key).
    let (ei, qx) = split_translation(e);
    let (fi, qy) = split_translation(f);
    let local = Affine {
        e: qx,
        f: qy,
        ..device
    };

    let (x0, y0) = (bbox.min.x.to_pt() as f32, bbox.min.y.to_pt() as f32);
    let (x1, y1) = (bbox.max.x.to_pt() as f32, bbox.max.y.to_pt() as f32);
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
        let p = local.apply_pt(x, y);
        let (px, py) = (f32::from(p.x), f32::from(p.y));
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    if ![min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite()) {
        return None;
    }

    // One pixel of margin for antialiasing.
    let full = Region {
        x0: min_x.floor() as i64 - 1,
        y0: min_y.floor() as i64 - 1,
        x1: max_x.ceil() as i64 + 1,
        y1: max_y.ceil() as i64 + 1,
    };
    let max_side = i64::from(MAX_SIDE);
    let mut region = full;
    if (full.width() > max_side || full.height() > max_side)
        && let Some(visible) = visible
    {
        let visible = Region {
            x0: visible.x0 - ei,
            y0: visible.y0 - fi,
            x1: visible.x1 - ei,
            y1: visible.y1 - fi,
        };
        region = full.intersect(visible.snap_out(TILE))?;
    }
    if region.width() <= 0 || region.height() <= 0 {
        return None;
    }

    let covers = (region.width() as u32, region.height() as u32);
    let k = (MAX_SIDE as f32 / covers.0.max(covers.1) as f32).min(1.);
    let canvas = (
        ((covers.0 as f32 * k).ceil() as u32).max(1),
        ((covers.1 as f32 * k).ceil() as u32).max(1),
    );

    let s = ((a * d - b * c).abs().sqrt() * k).max(1e-3);
    let ratio = |v: f32| Ratio::new(f64::from(k * v / s));
    let abs = |v: f32| Abs::pt(f64::from(k * v / s));
    let transform = Transform {
        sx: ratio(a),
        ky: ratio(b),
        kx: ratio(c),
        sy: ratio(d),
        tx: abs(qx - region.x0 as f32),
        ty: abs(qy - region.y0 as f32),
    };

    let quantize = |v: f32| (v * 4096.).round() as i64;
    let key = hash128(&(
        item_hash,
        [quantize(a), quantize(b), quantize(c), quantize(d)],
        [(qx * SUBPIXEL) as i32, (qy * SUBPIXEL) as i32],
        region,
        canvas,
    ));

    Some(Plan {
        key,
        origin: (ei + region.x0, fi + region.y0),
        covers,
        canvas,
        pixel_per_pt: s,
        transform,
    })
}

/// Splits `v` into whole pixels and a fraction quantized to [`SUBPIXEL`].
fn split_translation(v: f32) -> (i64, f32) {
    let whole = v.floor();
    let fraction = ((v - whole) * SUBPIXEL).round() / SUBPIXEL;
    if fraction >= 1. {
        (whole as i64 + 1, 0.)
    } else {
        (whole as i64, fraction)
    }
}

/// Renders `item` as planned: BGRA with straight alpha, transparent
/// background.
fn rasterize(item: &FrameItem, plan: &Plan) -> Option<RgbaImage> {
    let s = f64::from(plan.pixel_per_pt);
    let mut inner = Frame::soft(Size::zero());
    inner.push(Point::zero(), item.clone());
    let mut group = GroupItem::new(inner);
    group.transform = plan.transform;

    let mut frame = Frame::hard(Size::new(
        Abs::pt(f64::from(plan.canvas.0) / s),
        Abs::pt(f64::from(plan.canvas.1) / s),
    ));
    frame.push(Point::zero(), FrameItem::Group(group));

    let page = Page {
        frame,
        bleed: Sides::default(),
        fill: Smart::Custom(None),
        numbering: None,
        supplement: Content::empty(),
        number: 1,
    };
    let options = RenderOptions {
        pixel_per_pt: s.into(),
        render_bleed: false,
    };
    let pixmap = typst_render::render(&page, &options);
    let (width, height) = (pixmap.width(), pixmap.height());
    let mut data = pixmap.take();
    premultiplied_rgba_to_bgra(&mut data);
    RgbaImage::from_raw(width, height, data)
}

/// RGBA → BGRA, alpha unchanged.
fn rgba_to_bgra(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Premultiplied RGBA (tiny-skia) → straight BGRA (GPUI).
fn premultiplied_rgba_to_bgra(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        let straight = |c: u8| match a {
            0 => 0,
            255 => c,
            _ => ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8,
        };
        *pixel = [straight(b), straight(g), straight(r), a];
    }
}

/// An item's bounding box in its local pt, or `None` if it draws nothing.
fn item_bbox(item: &FrameItem) -> Option<Rect> {
    match item {
        FrameItem::Group(group) => group_bbox(group),
        FrameItem::Text(text) => text_bbox(text),
        FrameItem::Shape(shape, _) => Some(shape.bbox(true)),
        FrameItem::Image(_, size, _) => Some(Rect::from_pos_size(Point::zero(), *size)),
        FrameItem::Link(..) | FrameItem::Tag(_) => None,
    }
}

/// The union of a frame's item boxes. Content may overflow the frame's
/// size, so the size itself isn't used.
fn frame_bbox(frame: &Frame) -> Option<Rect> {
    frame
        .items()
        .filter_map(|(pos, item)| {
            let bbox = item_bbox(item)?;
            Some(Rect::new(bbox.min + *pos, bbox.max + *pos))
        })
        .reduce(union)
}

/// A group's content box, clipped and mapped through its transform.
fn group_bbox(group: &GroupItem) -> Option<Rect> {
    let mut bbox = frame_bbox(&group.frame)?;
    if let Some(clip) = &group.clip {
        bbox = intersect(bbox, clip.bbox(None))?;
    }
    Some(transform_rect(bbox, group.transform))
}

/// Glyph boxes from the font's outlines (whole-font box for bitmap/SVG
/// glyphs), widened for strokes and variable-font deviations.
fn text_bbox(text: &TextItem) -> Option<Rect> {
    let face = text.font.ttf();
    let size = text.size;
    let scale = size.to_pt() / text.font.units_per_em();
    let global = face.global_bounding_box();

    let (mut x, mut y) = (Abs::zero(), Abs::zero());
    let mut bbox: Option<Rect> = None;
    for glyph in &text.glyphs {
        let origin_x = (x + glyph.x_offset.at(size)).to_pt();
        let baseline = -(y + glyph.y_offset.at(size)).to_pt();
        let id = ttf_parser::GlyphId(glyph.id);
        let outline = face.glyph_bounding_box(id).or_else(|| {
            let image = face.glyph_raster_image(id, u16::MAX).is_some()
                || face.glyph_svg_image(id).is_some()
                || face.is_color_glyph(id);
            image.then_some(global)
        });
        if let Some(r) = outline {
            let glyph_box = Rect::new(
                Point::new(
                    Abs::pt(origin_x + f64::from(r.x_min) * scale),
                    Abs::pt(baseline - f64::from(r.y_max) * scale),
                ),
                Point::new(
                    Abs::pt(origin_x + f64::from(r.x_max) * scale),
                    Abs::pt(baseline - f64::from(r.y_min) * scale),
                ),
            );
            bbox = Some(bbox.map_or(glyph_box, |b| union(b, glyph_box)));
        }
        x += glyph.x_advance.at(size);
        y += glyph.y_advance.at(size);
    }

    let mut pad = size * 0.05;
    if let Some(stroke) = &text.stroke {
        pad += stroke.thickness * (0.5 * stroke.miter_limit.get().max(1.));
    }
    bbox.map(|b| {
        let pad = Point::new(pad, pad);
        Rect::new(b.min - pad, b.max + pad)
    })
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::new(a.min.min(b.min), a.max.max(b.max))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect::new(a.min.max(b.min), a.max.min(b.max));
    (r.min.x < r.max.x && r.min.y < r.max.y).then_some(r)
}

/// The bounding box of `rect` mapped through `ts`.
fn transform_rect(rect: Rect, ts: Transform) -> Rect {
    let corners = [
        rect.min,
        Point::new(rect.max.x, rect.min.y),
        Point::new(rect.min.x, rect.max.y),
        rect.max,
    ]
    .map(|p| p.transform(ts));
    corners[1..]
        .iter()
        .fold(Rect::new(corners[0], corners[0]), |acc, p| {
            Rect::new(acc.min.min(*p), acc.max.max(*p))
        })
}

#[cfg(test)]
mod tests {
    use typst::{
        layout::Em,
        syntax::Span,
        text::{FontVariations, Glyph, Lang},
        visualize::{Color, Curve, FixedStroke, Geometry, Paint},
    };

    use super::*;

    fn pt(x: f64, y: f64) -> Point {
        Point::new(Abs::pt(x), Abs::pt(y))
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect::new(pt(x0, y0), pt(x1, y1))
    }

    fn assert_rect(actual: Rect, expected: Rect) {
        let close =
            |a: Point, b: Point| (a - b).x.abs() < Abs::pt(1e-6) && (a - b).y.abs() < Abs::pt(1e-6);
        assert!(
            close(actual.min, expected.min) && close(actual.max, expected.max),
            "{actual:?} != {expected:?}"
        );
    }

    fn red_square(side: f64) -> FrameItem {
        let shape =
            Geometry::Rect(Size::splat(Abs::pt(side))).filled(Color::from_u8(255, 0, 0, 255));
        FrameItem::Shape(shape, Span::detached())
    }

    #[test]
    fn bbox_of_shapes_and_groups() {
        let stroked = Geometry::Rect(Size::new(Abs::pt(10.), Abs::pt(20.)))
            .stroked(FixedStroke::from_pair(Color::BLACK, Abs::pt(2.)));
        let shape = FrameItem::Shape(stroked, Span::detached());
        assert_rect(item_bbox(&shape).unwrap(), rect(-1., -1., 11., 21.));

        // Group: content at (5, 5), scaled ×2 and shifted by (1, 0).
        let mut frame = Frame::soft(Size::splat(Abs::pt(1.)));
        frame.push(pt(5., 5.), red_square(10.));
        let mut group = GroupItem::new(frame);
        group.transform = Transform::translate(Abs::pt(1.), Abs::zero())
            .pre_concat(Transform::scale(Ratio::new(2.), Ratio::new(2.)));
        assert_rect(
            item_bbox(&FrameItem::Group(group.clone())).unwrap(),
            rect(11., 10., 31., 30.),
        );

        // A clip cuts the content box before the transform.
        group.clip = Some(Curve::rect(Size::splat(Abs::pt(10.))));
        assert_rect(
            item_bbox(&FrameItem::Group(group)).unwrap(),
            rect(11., 10., 21., 20.),
        );

        let image_size = Size::new(Abs::pt(3.), Abs::pt(4.));
        assert!(frame_bbox(&Frame::soft(image_size)).is_none());
    }

    #[test]
    fn bbox_of_text() {
        let (font, _) = typst_kit::fonts::embedded()
            .next()
            .expect("an embedded font");
        let size = Abs::pt(10.);
        let instance =
            font.clone()
                .instantiate(font.info().variant, size, &FontVariations::default());
        let id = instance.ttf().glyph_index('H').expect("glyph H").0;
        let advance = instance.x_advance(id).unwrap();
        let glyph = Glyph {
            id,
            x_advance: advance,
            x_offset: Em::zero(),
            y_advance: Em::zero(),
            y_offset: Em::zero(),
            range: 0..1,
            span: (Span::detached(), 0),
        };
        let text = TextItem {
            font: instance,
            size,
            fill: Paint::Solid(Color::BLACK),
            stroke: None,
            lang: Lang::ENGLISH,
            region: None,
            text: "HH".into(),
            glyphs: vec![glyph.clone(), glyph],
        };
        let bbox = item_bbox(&FrameItem::Text(text)).unwrap();
        // Capitals sit on the baseline and reach ~0.7 em up; two of them
        // span about two advances.
        assert!(
            bbox.max.y.to_pt() > 0. && bbox.max.y.to_pt() < 1.,
            "{bbox:?}"
        );
        assert!(
            bbox.min.y.to_pt() < -6. && bbox.min.y.to_pt() > -9.,
            "{bbox:?}"
        );
        let width = advance.at(size).to_pt() * 2.;
        assert!(
            bbox.max.x.to_pt() > width - 2. && bbox.max.x.to_pt() < width + 1.,
            "{bbox:?}"
        );
    }

    #[test]
    fn key_ignores_whole_pixel_translation() {
        let bbox = rect(0., 0., 10., 10.);
        let at = |e: f32, f: f32| {
            let device = Affine {
                a: 2.,
                b: 0.5,
                c: -0.5,
                d: 2.,
                e,
                f,
            };
            plan(7, bbox, device, None).unwrap()
        };
        let a = at(10.3, 5.6);
        let b = at(110.3, -94.4);
        assert_eq!(a.key, b.key);
        assert_eq!(a.transform, b.transform);
        assert_eq!(
            (b.origin.0 - a.origin.0, b.origin.1 - a.origin.1),
            (100, -100)
        );

        // A different subpixel phase or scale is a different render.
        assert_ne!(a.key, at(10.6, 5.6).key);
        let zoomed = plan(
            7,
            bbox,
            Affine {
                a: 2.1,
                b: 0.5,
                c: -0.5,
                d: 2.,
                e: 10.3,
                f: 5.6,
            },
            None,
        );
        assert_ne!(a.key, zoomed.unwrap().key);
        // A different item, too.
        let device = Affine {
            a: 2.,
            b: 0.5,
            c: -0.5,
            d: 2.,
            e: 10.3,
            f: 5.6,
        };
        assert_ne!(a.key, plan(8, bbox, device, None).unwrap().key);
    }

    #[test]
    fn huge_items_are_clipped_and_downscaled() {
        let bbox = rect(0., 0., 10_000., 10_000.);
        let device = Affine::new(point(px(0.), px(0.)), 1.);
        let visible = Region {
            x0: 300,
            y0: 0,
            x1: 1300,
            y1: 700,
        };
        let clipped = plan(1, bbox, device, Some(visible)).unwrap();
        assert_eq!(clipped.origin, (256, 0));
        assert_eq!(clipped.covers, (1280, 768));
        assert_eq!(clipped.canvas, clipped.covers);

        let unclipped = plan(1, bbox, device, None).unwrap();
        assert_eq!(unclipped.covers, (10_002, 10_002));
        assert_eq!(unclipped.canvas, (MAX_SIDE, MAX_SIDE));

        let off_screen = Region {
            x0: -2000,
            y0: -2000,
            x1: -1000,
            y1: -1000,
        };
        assert!(plan(1, bbox, device, Some(off_screen)).is_none());
    }

    #[test]
    fn converts_pixels_for_gpui() {
        let mut straight = [1, 2, 3, 4];
        rgba_to_bgra(&mut straight);
        assert_eq!(straight, [3, 2, 1, 4]);

        // Half-transparent red, premultiplied: (128, 0, 0, 128).
        let mut premultiplied = [128, 0, 0, 128, 0, 0, 0, 0, 10, 20, 30, 255];
        premultiplied_rgba_to_bgra(&mut premultiplied);
        assert_eq!(premultiplied, [0, 0, 255, 128, 0, 0, 0, 0, 30, 20, 10, 255]);
    }

    #[test]
    fn mip_level_covers_screen_size() {
        assert_eq!(mip_level((1000, 1000), (1000., 1000.)), 0);
        assert_eq!(mip_level((1000, 1000), (2000., 2000.)), 0);
        assert_eq!(mip_level((1000, 1000), (499., 499.)), 1);
        assert_eq!(mip_level((1000, 1000), (100., 100.)), 3);
        // Too large: halved until it fits, then while it still covers.
        assert_eq!(mip_level((10_000, 100), (2000., 20.)), 2);
        assert_eq!(mip_level((20_000, 20_000), (100_000., 100_000.)), 3);
    }

    #[test]
    fn rasterizes_a_rotated_square() {
        let item = red_square(10.);
        let bbox = item_bbox(&item).unwrap();
        // 2 px per pt, rotated by 45°, at a fractional position.
        let (sin, cos) = std::f32::consts::FRAC_PI_4.sin_cos();
        let device = Affine {
            a: 2. * cos,
            b: 2. * sin,
            c: -2. * sin,
            d: 2. * cos,
            e: 50.25,
            f: 20.5,
        };
        let plan = plan(hash128(&item), bbox, device, None).unwrap();
        let image = rasterize(&item, &plan).unwrap();
        assert_eq!((image.width(), image.height()), plan.canvas);
        // Diagonal of 20 px ≈ 28.3 px plus margins.
        assert!((29..=32).contains(&image.width()), "{:?}", plan);

        // The rotated square's center is (50.25, 20.5 + 14.14) on screen.
        let center = (50.25 - plan.origin.0 as f32, 34.64 - plan.origin.1 as f32);
        let pixel = image.get_pixel(center.0 as u32, center.1 as u32).0;
        assert_eq!(pixel, [0, 0, 255, 255], "opaque red as BGRA");
        // Corners of the bitmap are outside the diamond.
        assert_eq!(image.get_pixel(0, 0).0[3], 0);
        let (w, h) = (image.width() - 1, image.height() - 1);
        assert_eq!(image.get_pixel(w, h).0[3], 0);
    }
}
