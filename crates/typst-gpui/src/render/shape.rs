//! Shapes: lines, rectangles and curves painted as GPUI quads and paths.
//!
//! Owned by the shape agent. See the module contract in `render/mod.rs`.
//!
//! Two routes:
//!
//! - **Quads:** a `Rect` under an axis-aligned transform with solid paints
//!   and an undashed, miter-joined stroke maps exactly onto
//!   `window.paint_quad` (Typst strokes are centered on the edge, GPUI
//!   borders lie inside the bounds, so the bounds grow by half the stroke).
//! - **Paths:** everything else is converted to window pixels point by
//!   point (exact for any affine map) and tessellated by lyon through
//!   GPUI's `PathBuilder`. Strokes need a similarity transform (uniform
//!   scale + rotation/flip), otherwise their width would have to vary.
//!
//! Everything is decided and built before anything is painted, so an
//! unsupported feature or a failed tessellation paints nothing.

use gpui::{
    Background, BorderStyle, Bounds, FillOptions, FillRule as GpuiFillRule, Hsla, Path,
    PathBuilder, PathStyle, Pixels, Rgba, StrokeOptions, point, px, quad, size, transparent_black,
};
use lyon::tessellation::{LineCap as LyonCap, LineJoin as LyonJoin};
use typst::layout::Abs;
use typst::visualize::{
    CurveItem, DashPattern, FillRule, FixedStroke, Geometry, LineCap, LineJoin, Paint, Shape,
};

use super::{Affine, Painter, Unsupported};

/// Flattening tolerance for curves, in logical px.
const TOLERANCE: f32 = 0.05;

/// Upper bound for the number of dashes GPUI's dasher has to emit for one
/// shape; finer patterns go to the raster fallback.
const MAX_DASHES: f32 = 4096.;

/// Paints one shape. `ts` maps the shape's origin to window pixels.
pub(crate) fn paint_shape(
    shape: &Shape,
    ts: Affine,
    painter: &mut Painter,
) -> Result<(), Unsupported> {
    match plan(shape, ts)? {
        Plan::Nothing => {}
        Plan::Quads(quads) => {
            for q in quads {
                painter.window.paint_quad(quad(
                    q.bounds,
                    px(0.),
                    q.background
                        .map_or_else(|| transparent_black().into(), Background::from),
                    px(q.border.map_or(0., |(width, _)| width)),
                    q.border
                        .map_or_else(transparent_black, |(_, color)| Hsla::from(color)),
                    BorderStyle::Solid,
                ));
            }
        }
        Plan::Paths(paths) => {
            // Tessellate everything first: a failure must not leave the fill
            // painted without its stroke.
            let built = paths
                .into_iter()
                .map(|p| Ok((p.build()?, p.color)))
                .collect::<Result<Vec<(Path<Pixels>, Rgba)>, Unsupported>>()?;
            for (path, color) in built {
                painter.window.paint_path(path, color);
            }
        }
    }
    Ok(())
}

/// What to paint for a shape, decided without touching the window.
#[derive(Debug, PartialEq)]
enum Plan {
    Nothing,
    Quads(Vec<QuadSpec>),
    /// In paint order (fill, then stroke).
    Paths(Vec<PathSpec>),
}

/// One `paint_quad` call: optional background, optional border
/// `(width px, color)` drawn inside `bounds`.
#[derive(Debug, PartialEq)]
struct QuadSpec {
    bounds: Bounds<Pixels>,
    background: Option<Rgba>,
    border: Option<(f32, Rgba)>,
}

/// One path in window px, ready to tessellate.
#[derive(Debug, PartialEq)]
struct PathSpec {
    segments: Vec<Segment>,
    style: PathKind,
    color: Rgba,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PathKind {
    Fill(FillRule),
    Stroke(StrokeSpec),
}

/// A stroke in window px.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StrokeSpec {
    width: f32,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f32,
    /// Even-length dash array in px (at most [`MAX_DASH_LEN`] entries).
    dash: Option<([f32; MAX_DASH_LEN], usize)>,
}

/// Longest dash array (after doubling odd ones) handled natively.
const MAX_DASH_LEN: usize = 16;

/// Path commands in window px. Every subpath starts with `Move`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    Cubic((f32, f32), (f32, f32), (f32, f32)),
    Close,
}

impl PathSpec {
    fn build(&self) -> Result<Path<Pixels>, Unsupported> {
        let mut builder = match self.style {
            PathKind::Fill(rule) => PathBuilder::fill().with_style(PathStyle::Fill(
                FillOptions::tolerance(TOLERANCE).with_fill_rule(match rule {
                    FillRule::NonZero => GpuiFillRule::NonZero,
                    FillRule::EvenOdd => GpuiFillRule::EvenOdd,
                }),
            )),
            PathKind::Stroke(stroke) => {
                let options = StrokeOptions::tolerance(TOLERANCE)
                    .with_line_width(stroke.width)
                    .with_line_cap(match stroke.cap {
                        LineCap::Butt => LyonCap::Butt,
                        LineCap::Round => LyonCap::Round,
                        LineCap::Square => LyonCap::Square,
                    })
                    .with_line_join(match stroke.join {
                        LineJoin::Miter => LyonJoin::Miter,
                        LineJoin::Round => LyonJoin::Round,
                        LineJoin::Bevel => LyonJoin::Bevel,
                    })
                    .with_miter_limit(stroke.miter_limit);
                let builder = PathBuilder::fill().with_style(PathStyle::Stroke(options));
                match stroke.dash {
                    Some((array, len)) => {
                        builder.dash_array(&array[..len].iter().map(|&d| px(d)).collect::<Vec<_>>())
                    }
                    None => builder,
                }
            }
        };
        let p = |(x, y): (f32, f32)| point(px(x), px(y));
        for segment in &self.segments {
            match *segment {
                Segment::Move(x, y) => builder.move_to(p((x, y))),
                Segment::Line(x, y) => builder.line_to(p((x, y))),
                Segment::Cubic(c1, c2, to) => builder.cubic_bezier_to(p(to), p(c1), p(c2)),
                Segment::Close => builder.close(),
            }
        }
        builder.build().map_err(|_| Unsupported)
    }
}

/// Decides how to paint `shape` under `ts`.
fn plan(shape: &Shape, ts: Affine) -> Result<Plan, Unsupported> {
    let fill = shape.fill.as_ref().map(solid).transpose()?;
    // Typst skips strokes without thickness.
    let stroke = shape
        .stroke
        .as_ref()
        .filter(|s| s.thickness.to_pt() > 0.)
        .map(|s| Ok::<_, Unsupported>((s, solid(&s.paint)?)))
        .transpose()?;
    // A line encloses no area; Typst's renderer fills nothing for it.
    let fill = fill.filter(|_| !matches!(shape.geometry, Geometry::Line(_)));
    if fill.is_none() && stroke.is_none() {
        return Ok(Plan::Nothing);
    }

    if let Geometry::Rect(rect) = shape.geometry
        && let Some(quads) = quad_plan(
            rect.x.to_pt() as f32,
            rect.y.to_pt() as f32,
            ts,
            fill,
            stroke,
        )
    {
        return Ok(Plan::Quads(quads));
    }

    let segments = outline(&shape.geometry, ts)?;
    if segments.is_empty() {
        return Ok(Plan::Nothing);
    }

    let mut paths = Vec::new();
    if let Some(color) = fill {
        paths.push(PathSpec {
            segments: segments.clone(),
            style: PathKind::Fill(shape.fill_rule),
            color,
        });
    }
    if let Some((stroke, color)) = stroke {
        let spec = stroke_spec(stroke, ts, &segments)?;
        paths.push(PathSpec {
            segments,
            style: PathKind::Stroke(spec),
            color,
        });
    }
    Ok(Plan::Paths(paths))
}

/// Converts a paint to an sRGB color; gradients and tilings are unsupported.
///
/// Gradients are not mapped onto GPUI's `linear_gradient`: Typst gradients
/// have arbitrary stops, interpolate in Oklab by default and are sized
/// relative to the shape or its parent, while GPUI's gradient has two stops
/// and CSS angle/extent semantics over the primitive's bounds.
fn solid(paint: &Paint) -> Result<Rgba, Unsupported> {
    match paint {
        // `to_vec4` returns the components of the color's own space (Oklab,
        // CMYK, …), so convert to sRGB first.
        Paint::Solid(color) => {
            let (r, g, b, a) = color.to_rgb().into_components();
            Ok(Rgba { r, g, b, a })
        }
        Paint::Gradient(_) | Paint::Tiling(_) => Err(Unsupported),
    }
}

/// The scale factor if `ts`'s linear part is a uniform scale combined with
/// a rotation and/or flip — the only maps under which a stroke keeps a
/// constant width.
fn similarity_scale(ts: Affine) -> Option<f32> {
    let s1 = ts.a.hypot(ts.b);
    let s2 = ts.c.hypot(ts.d);
    let eps = 1e-4 * s1.max(s2);
    ((s1 - s2).abs() <= eps && (ts.a * ts.c + ts.b * ts.d).abs() <= eps * s1.max(s2) && s1 > 0.)
        .then_some(s1)
}

/// The quad route for a `w`×`h` pt rectangle, if it is exact.
fn quad_plan(
    w: f32,
    h: f32,
    ts: Affine,
    fill: Option<Rgba>,
    stroke: Option<(&FixedStroke, Rgba)>,
) -> Option<Vec<QuadSpec>> {
    if !ts.is_axis_aligned() {
        return None;
    }
    let (p0, p1) = (ts.apply_pt(0., 0.), ts.apply_pt(w, h));
    let (x0, x1) = minmax(f32::from(p0.x), f32::from(p1.x));
    let (y0, y1) = minmax(f32::from(p0.y), f32::from(p1.y));
    if ![x0, x1, y0, y1].iter().all(|v| v.is_finite()) {
        return None;
    }
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0)))
    };

    let Some((stroke, color)) = stroke else {
        // Zero-area fills paint nothing anyway.
        return Some(match fill {
            Some(fill) if x1 > x0 && y1 > y0 => {
                vec![QuadSpec {
                    bounds: rect(x0, y0, x1, y1),
                    background: Some(fill),
                    border: None,
                }]
            }
            _ => Vec::new(),
        });
    };

    // The stroke must be uniform, undashed and have square outer corners
    // (miter joins at 90° need a limit of at least √2). A collapsed rect
    // strokes as a line with turn-around joins, which a quad can't express.
    let scale = similarity_scale(ts)?;
    let square_corners =
        stroke.join == LineJoin::Miter && stroke.miter_limit.get() >= std::f64::consts::SQRT_2;
    if stroke.dash.is_some() || !square_corners || w == 0. || h == 0. {
        return None;
    }
    let width = stroke.thickness.to_pt() as f32 * scale;
    let half = width / 2.;
    let border = QuadSpec {
        bounds: rect(x0 - half, y0 - half, x1 + half, y1 + half),
        background: None,
        border: Some((width, color)),
    };
    Some(match fill {
        None => vec![border],
        // GPUI's quad background extends under the border, so one quad is
        // only exact if the border hides it completely.
        Some(fill) if color.a >= 1. => vec![QuadSpec {
            background: Some(fill),
            ..border
        }],
        Some(fill) => vec![
            QuadSpec {
                bounds: rect(x0, y0, x1, y1),
                background: Some(fill),
                border: None,
            },
            border,
        ],
    })
}

fn minmax(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Converts the geometry to path segments in window px.
///
/// Mirrors tiny-skia's builder (what `typst-render` uses): drawing without a
/// preceding move starts a subpath at the current point (the last subpath's
/// start after a close, the origin initially); a trailing lone move draws
/// nothing.
fn outline(geometry: &Geometry, ts: Affine) -> Result<Vec<Segment>, Unsupported> {
    let pt = |x: Abs, y: Abs| (x.to_pt() as f32, y.to_pt() as f32);
    let items = match geometry {
        Geometry::Line(to) => vec![CurveItem::Move(Default::default()), CurveItem::Line(*to)],
        Geometry::Rect(size) => {
            let (w, h) = (size.x, size.y);
            let corner = |x, y| typst::layout::Point::new(x, y);
            // Same corner order as tiny-skia's `from_rect`.
            vec![
                CurveItem::Move(corner(Abs::zero(), Abs::zero())),
                CurveItem::Line(corner(w, Abs::zero())),
                CurveItem::Line(corner(w, h)),
                CurveItem::Line(corner(Abs::zero(), h)),
                CurveItem::Close,
            ]
        }
        Geometry::Curve(curve) => curve.0.clone(),
    };

    let map = |(x, y): (f32, f32)| -> Result<(f32, f32), Unsupported> {
        let p = ts.apply_pt(x, y);
        let (x, y) = (f32::from(p.x), f32::from(p.y));
        if x.is_finite() && y.is_finite() {
            Ok((x, y))
        } else {
            Err(Unsupported)
        }
    };

    let mut segments = Vec::new();
    // Current point and subpath start in local pt.
    let mut current = (0., 0.);
    let mut start = (0., 0.);
    let mut pending_move: Option<(f32, f32)> = None;
    let mut open = false;
    let begin = |segments: &mut Vec<Segment>,
                 pending: &mut Option<(f32, f32)>,
                 open: &mut bool,
                 current: (f32, f32),
                 start: &mut (f32, f32)| {
        if let Some(p) = pending.take() {
            *start = p;
        } else if *open {
            return Ok(());
        } else {
            *start = current;
        }
        let (x, y) = map(*start)?;
        segments.push(Segment::Move(x, y));
        *open = true;
        Ok::<_, Unsupported>(())
    };

    for item in &items {
        match item {
            CurveItem::Move(p) => {
                pending_move = Some(pt(p.x, p.y));
                current = pt(p.x, p.y);
                open = false;
            }
            CurveItem::Line(p) => {
                begin(
                    &mut segments,
                    &mut pending_move,
                    &mut open,
                    current,
                    &mut start,
                )?;
                current = pt(p.x, p.y);
                let (x, y) = map(current)?;
                segments.push(Segment::Line(x, y));
            }
            CurveItem::Cubic(c1, c2, to) => {
                begin(
                    &mut segments,
                    &mut pending_move,
                    &mut open,
                    current,
                    &mut start,
                )?;
                current = pt(to.x, to.y);
                segments.push(Segment::Cubic(
                    map(pt(c1.x, c1.y))?,
                    map(pt(c2.x, c2.y))?,
                    map(current)?,
                ));
            }
            CurveItem::Close => {
                if open {
                    segments.push(Segment::Close);
                    current = start;
                    open = false;
                }
            }
        }
    }
    Ok(segments)
}

/// Maps a Typst stroke to px under `ts`, or rejects it.
fn stroke_spec(
    stroke: &FixedStroke,
    ts: Affine,
    segments: &[Segment],
) -> Result<StrokeSpec, Unsupported> {
    let scale = similarity_scale(ts).ok_or(Unsupported)?;
    let miter_limit = stroke.miter_limit.get() as f32;
    if !miter_limit.is_finite() {
        return Err(Unsupported);
    }
    Ok(StrokeSpec {
        width: stroke.thickness.to_pt() as f32 * scale,
        cap: stroke.cap,
        join: stroke.join,
        // lyon asserts a limit of at least 1 (smaller ones bevel every join
        // in tiny-skia too, and so does 1).
        miter_limit: miter_limit.max(StrokeOptions::MINIMUM_MITER_LIMIT),
        dash: match &stroke.dash {
            Some(dash) => dash_spec(dash, scale, segments)?,
            None => None,
        },
    })
}

/// Maps a dash pattern to px for GPUI's dasher.
///
/// Patterns tiny-skia rejects (empty, negative entries, zero period) render
/// solid there, so they are solid here too. GPUI has no dash phase and
/// dashes all subpaths as one continuous run (tiny-skia restarts the
/// pattern per subpath), so those cases are unsupported, as are patterns so
/// fine that dashing would explode.
fn dash_spec(
    dash: &DashPattern<Abs, Abs>,
    scale: f32,
    segments: &[Segment],
) -> Result<Option<([f32; MAX_DASH_LEN], usize)>, Unsupported> {
    let lens: Vec<f32> = dash.array.iter().map(|l| l.to_pt() as f32).collect();
    let len = if lens.len() % 2 == 1 {
        2 * lens.len()
    } else {
        lens.len()
    };
    let period: f32 = lens.iter().cycle().take(len).sum();
    if len < 2
        || lens.iter().any(|l| *l < 0. || !l.is_finite())
        || !(period > 0. && period.is_finite())
    {
        return Ok(None);
    }
    if len > MAX_DASH_LEN {
        return Err(Unsupported);
    }

    let phase = (dash.phase.to_pt() as f32).rem_euclid(period);
    if !phase.is_finite() || (phase > 1e-4 * period && period - phase > 1e-4 * period) {
        return Err(Unsupported);
    }
    let subpaths = segments
        .iter()
        .filter(|s| matches!(s, Segment::Move(..)))
        .count();
    if subpaths > 1 {
        return Err(Unsupported);
    }
    // The control polygon is at least as long as the path.
    if polygon_length(segments) / (period * scale) * len as f32 > MAX_DASHES {
        return Err(Unsupported);
    }

    let mut array = [0.; MAX_DASH_LEN];
    for (slot, l) in array.iter_mut().zip(lens.iter().cycle().take(len)) {
        *slot = l * scale;
    }
    Ok(Some((array, len)))
}

/// Length of the segments' control polygon in px (an upper bound for the
/// path length).
fn polygon_length(segments: &[Segment]) -> f32 {
    let dist = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let (mut length, mut current, mut start) = (0., (0., 0.), (0., 0.));
    for segment in segments {
        match *segment {
            Segment::Move(x, y) => (current, start) = ((x, y), (x, y)),
            Segment::Line(x, y) => {
                length += dist(current, (x, y));
                current = (x, y);
            }
            Segment::Cubic(c1, c2, to) => {
                length += dist(current, c1) + dist(c1, c2) + dist(c2, to);
                current = to;
            }
            Segment::Close => {
                length += dist(current, start);
                current = start;
            }
        }
    }
    length
}

#[cfg(test)]
mod tests {
    use typst::layout::{Point as TPoint, Ratio, Size, Transform};
    use typst::visualize::{Color, Curve};

    use super::*;

    fn pt(v: f64) -> Abs {
        Abs::pt(v)
    }

    fn tp(x: f64, y: f64) -> TPoint {
        TPoint::new(pt(x), pt(y))
    }

    fn rect_shape(w: f64, h: f64, fill: Option<Color>, stroke: Option<FixedStroke>) -> Shape {
        Shape {
            geometry: Geometry::Rect(Size::new(pt(w), pt(h))),
            fill: fill.map(Paint::Solid),
            fill_rule: FillRule::NonZero,
            stroke,
        }
    }

    fn black_stroke(thickness: f64) -> FixedStroke {
        FixedStroke {
            thickness: pt(thickness),
            ..FixedStroke::default()
        }
    }

    fn scaled(scale: f32) -> Affine {
        Affine::new(point(px(10.), px(20.)), scale)
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    const BLACK: Rgba = Rgba {
        r: 0.,
        g: 0.,
        b: 0.,
        a: 1.,
    };

    #[test]
    fn solid_paint_is_converted_to_srgb() {
        let c = solid(&Paint::Solid(Color::from_u8(255, 0, 0, 128))).unwrap();
        assert_eq!((c.r, c.g, c.b), (1., 0., 0.));
        assert!((c.a - 128. / 255.).abs() < 1e-6);
        // Luma/Oklab components are not RGB; they must be converted.
        let gray = solid(&Paint::Solid(Color::BLACK)).unwrap();
        assert_eq!(gray, BLACK);
        let white = Color::WHITE.to_process_space(typst::visualize::ProcessColorSpace::Oklab);
        let c = solid(&Paint::Solid(white)).unwrap();
        assert!((c.r - 1.).abs() < 1e-3 && (c.g - 1.).abs() < 1e-3 && (c.b - 1.).abs() < 1e-3);
    }

    #[test]
    fn filled_rect_becomes_one_quad() {
        let shape = rect_shape(10., 5., Some(Color::BLACK), None);
        let Plan::Quads(quads) = plan(&shape, scaled(2.)).unwrap() else {
            panic!()
        };
        assert_eq!(
            quads,
            vec![QuadSpec {
                bounds: bounds(10., 20., 20., 10.),
                background: Some(BLACK),
                border: None
            }]
        );
    }

    #[test]
    fn stroked_rect_quad_grows_by_half_the_stroke() {
        let shape = rect_shape(10., 5., Some(Color::BLACK), Some(black_stroke(1.)));
        let Plan::Quads(quads) = plan(&shape, scaled(2.)).unwrap() else {
            panic!()
        };
        // 2 px border centered on the edge: bounds grow by 1 px per side.
        assert_eq!(
            quads,
            vec![QuadSpec {
                bounds: bounds(9., 19., 22., 12.),
                background: Some(BLACK),
                border: Some((2., BLACK))
            }]
        );
    }

    #[test]
    fn translucent_border_over_fill_uses_two_quads() {
        let stroke = FixedStroke {
            paint: Paint::Solid(Color::BLACK.with_alpha(0.5)),
            ..black_stroke(1.)
        };
        let shape = rect_shape(10., 5., Some(Color::BLACK), Some(stroke));
        let Plan::Quads(quads) = plan(&shape, scaled(1.)).unwrap() else {
            panic!()
        };
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[0].bounds, bounds(10., 20., 10., 5.));
        assert_eq!(quads[1].bounds, bounds(9.5, 19.5, 11., 6.));
        assert_eq!(quads[1].background, None);
    }

    #[test]
    fn flipped_rect_quad_is_normalized() {
        let shape = rect_shape(-10., 5., Some(Color::BLACK), None);
        let Plan::Quads(quads) = plan(&shape, scaled(1.)).unwrap() else {
            panic!()
        };
        assert_eq!(quads[0].bounds, bounds(0., 20., 10., 5.));
    }

    #[test]
    fn rect_falls_back_to_paths_when_quads_differ() {
        let round = FixedStroke {
            join: LineJoin::Round,
            ..black_stroke(1.)
        };
        let dashed = FixedStroke {
            dash: Some(DashPattern {
                array: vec![pt(2.)],
                phase: pt(0.),
            }),
            ..black_stroke(1.)
        };
        let low_miter = FixedStroke {
            miter_limit: Ratio::new(1.2),
            ..black_stroke(1.)
        };
        for stroke in [round, dashed, low_miter] {
            let shape = rect_shape(10., 5., None, Some(stroke));
            assert!(matches!(plan(&shape, scaled(1.)).unwrap(), Plan::Paths(_)));
        }
        // Rotated: paths, with the rect's corners transformed.
        let ts = scaled(1.).pre_transform(&Transform::rotate(typst::layout::Angle::deg(90.)));
        let Plan::Paths(paths) = plan(&rect_shape(10., 5., Some(Color::BLACK), None), ts).unwrap()
        else {
            panic!()
        };
        let Segment::Line(x, y) = paths[0].segments[1] else {
            panic!()
        };
        assert!((x - 10.).abs() < 1e-4 && (y - 30.).abs() < 1e-4);
    }

    #[test]
    fn strokes_need_a_similarity_transform() {
        let skew = Affine {
            a: 1.,
            b: 0.,
            c: 0.5,
            d: 1.,
            e: 0.,
            f: 0.,
        };
        let stretch = Affine {
            a: 2.,
            b: 0.,
            c: 0.,
            d: 1.,
            e: 0.,
            f: 0.,
        };
        let rotated = Affine {
            a: 0.,
            b: 3.,
            c: -3.,
            d: 0.,
            e: 0.,
            f: 0.,
        };
        let flipped = Affine {
            a: 2.,
            b: 0.,
            c: 0.,
            d: -2.,
            e: 0.,
            f: 0.,
        };
        assert_eq!(similarity_scale(skew), None);
        assert_eq!(similarity_scale(stretch), None);
        assert_eq!(similarity_scale(rotated), Some(3.));
        assert_eq!(similarity_scale(flipped), Some(2.));

        let line = Shape {
            geometry: Geometry::Line(tp(10., 0.)),
            fill: None,
            fill_rule: FillRule::NonZero,
            stroke: Some(black_stroke(1.)),
        };
        assert_eq!(plan(&line, stretch), Err(Unsupported));
        // Fills are exact under any affine map, also on the quad route.
        let filled = rect_shape(10., 5., Some(Color::BLACK), None);
        assert!(plan(&filled, stretch).is_ok());
        assert!(plan(&filled, skew).is_ok());
        assert_eq!(
            plan(&rect_shape(10., 5., None, Some(black_stroke(1.))), stretch),
            Err(Unsupported)
        );
    }

    #[test]
    fn shapes_without_paint_paint_nothing() {
        let bare = rect_shape(10., 5., None, None);
        assert_eq!(plan(&bare, scaled(1.)), Ok(Plan::Nothing));
    }

    #[test]
    fn stroke_maps_to_px() {
        let stroke = FixedStroke {
            cap: LineCap::Round,
            join: LineJoin::Bevel,
            miter_limit: Ratio::new(0.5),
            dash: Some(DashPattern {
                array: vec![pt(1.), pt(2.), pt(3.)],
                phase: pt(12.),
            }),
            ..black_stroke(2.)
        };
        let segments = [Segment::Move(0., 0.), Segment::Line(100., 0.)];
        let spec = stroke_spec(&stroke, scaled(2.), &segments).unwrap();
        assert_eq!(spec.width, 4.);
        assert_eq!(
            (spec.cap, spec.join, spec.miter_limit),
            (LineCap::Round, LineJoin::Bevel, 1.)
        );
        // Odd arrays repeat; a phase of a whole period is no phase.
        let (array, len) = spec.dash.unwrap();
        assert_eq!(&array[..len], &[2., 4., 6., 2., 4., 6.]);
    }

    #[test]
    fn dash_edge_cases() {
        let one = [Segment::Move(0., 0.), Segment::Line(100., 0.)];
        let dash = |array: Vec<f64>, phase: f64| DashPattern {
            array: array.into_iter().map(pt).collect(),
            phase: pt(phase),
        };
        // Solid like tiny-skia.
        assert_eq!(dash_spec(&dash(vec![], 0.), 1., &one), Ok(None));
        assert_eq!(dash_spec(&dash(vec![0., 0.], 0.), 1., &one), Ok(None));
        assert_eq!(dash_spec(&dash(vec![-1., 2.], 0.), 1., &one), Ok(None));
        // No phase in GPUI.
        assert_eq!(
            dash_spec(&dash(vec![1., 2.], 1.), 1., &one),
            Err(Unsupported)
        );
        assert!(
            dash_spec(&dash(vec![1., 2.], -3.), 1., &one)
                .unwrap()
                .is_some()
        );
        // Dashing runs across subpaths in GPUI.
        let two = [
            Segment::Move(0., 0.),
            Segment::Line(1., 0.),
            Segment::Move(0., 1.),
            Segment::Line(1., 1.),
        ];
        assert_eq!(
            dash_spec(&dash(vec![1., 2.], 0.), 1., &two),
            Err(Unsupported)
        );
        // Too fine.
        let long = [Segment::Move(0., 0.), Segment::Line(1e6, 0.)];
        assert_eq!(
            dash_spec(&dash(vec![1., 1.], 0.), 1., &long),
            Err(Unsupported)
        );
    }

    #[test]
    fn curve_outline_follows_tiny_skia_rules() {
        let mut curve = Curve::new();
        curve.line(tp(1., 0.)); // implicit move to the origin
        curve.cubic(tp(1., 1.), tp(2., 1.), tp(2., 0.));
        curve.close();
        curve.line(tp(0., 5.)); // starts at the closed subpath's start
        curve.move_(tp(9., 9.)); // trailing lone move: nothing
        let segments = outline(&Geometry::Curve(curve), scaled(1.)).unwrap();
        assert_eq!(
            segments,
            vec![
                Segment::Move(10., 20.),
                Segment::Line(11., 20.),
                Segment::Cubic((11., 21.), (12., 21.), (12., 20.)),
                Segment::Close,
                Segment::Move(10., 20.),
                Segment::Line(10., 25.),
            ]
        );
        assert_eq!(
            outline(&Geometry::Curve(Curve::new()), scaled(1.)),
            Ok(vec![])
        );
    }

    #[test]
    fn degenerate_shapes_paint_nothing() {
        let empty = Shape {
            geometry: Geometry::Curve(Curve::new()),
            fill: Some(Paint::Solid(Color::BLACK)),
            fill_rule: FillRule::EvenOdd,
            stroke: Some(black_stroke(1.)),
        };
        assert_eq!(plan(&empty, scaled(1.)), Ok(Plan::Nothing));
        let zero = rect_shape(0., 5., Some(Color::BLACK), None);
        assert_eq!(plan(&zero, scaled(1.)), Ok(Plan::Quads(vec![])));
        let hairless = rect_shape(10., 5., None, Some(black_stroke(0.)));
        assert_eq!(plan(&hairless, scaled(1.)), Ok(Plan::Nothing));
    }

    #[test]
    fn paths_tessellate() {
        let mut curve = Curve::new();
        curve.move_(tp(0., 0.));
        curve.cubic(tp(0., 10.), tp(10., 10.), tp(10., 0.));
        curve.close();
        let shape = Shape {
            geometry: Geometry::Curve(curve),
            fill: Some(Paint::Solid(Color::BLACK)),
            fill_rule: FillRule::EvenOdd,
            stroke: Some(FixedStroke {
                dash: Some(DashPattern {
                    array: vec![pt(2.), pt(1.)],
                    phase: pt(0.),
                }),
                cap: LineCap::Square,
                ..black_stroke(1.)
            }),
        };
        let Plan::Paths(paths) = plan(&shape, scaled(2.)).unwrap() else {
            panic!()
        };
        assert_eq!(paths.len(), 2);
        for path in &paths {
            path.build().unwrap();
        }
    }
}
