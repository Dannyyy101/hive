//! Text: Typst glyph runs painted as GPUI glyphs.
//!
//! Typst has already shaped the text, so we paint its glyph ids one by one
//! with `Window::paint_glyph` instead of letting GPUI shape again. That only
//! works if the GPUI font id refers to the very same font face, so the
//! [`FontRegistry`] registers Typst's font data with GPUI and then checks
//! glyph metrics of the face GPUI resolves before trusting it.
//!
//! Falls back to the raster path (`Err(Unsupported)`) for: rotated, skewed
//! or non-uniformly scaled text, non-solid fills, strokes, non-default
//! variable font instances, fonts GPUI can't resolve to the same face,
//! huge glyphs and color glyphs GPUI can't draw like Typst does.
//!
//! See the module contract in `render/mod.rs`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};

use gpui::{App, FontId, GlyphId, Hsla, Pixels, Point, Rgba, TextSystem, px};
use ttf_parser::name_id;
use typst::foundations::Bytes;
use typst::layout::Abs;
use typst::text::color::should_outline;
use typst::text::{Font, FontAxis, FontInstance, FontStyle, FontVariations, Glyph, TextItem};
use typst::visualize::{Color, Paint};

use super::{Affine, Painter, Unsupported};

/// Glyphs larger than this (in device pixels) go to the raster fallback:
/// GPUI keeps every rasterized glyph in its atlas, so huge ones would eat
/// texture memory for little gain.
const MAX_GLYPH_DEVICE_PX: f32 = 1024.;

/// How many characters are compared when verifying a resolved font.
const MAX_SAMPLE_CHARS: usize = 24;

/// Characters compared first when verifying a resolved font (if the font
/// has them): wide, narrow and differently shaped letters, digits and
/// punctuation.
const PREFERRED_SAMPLE_CHARS: &str = "HOWagimnoxy0147.,;?&@";

// `GlyphId` has no public constructor; see `gpui_glyph_id`.
const _: () = assert!(size_of::<GlyphId>() == size_of::<u32>());
const _: () = assert!(align_of::<GlyphId>() == align_of::<u32>());

/// Font data registered with GPUI's text system, for the whole process.
///
/// Global rather than per [`FontRegistry`]: the data must outlive the text
/// system anyway (it is leaked), and registering the same file twice would
/// only duplicate faces in GPUI's collection. A process has one GPUI `App`.
static REGISTERED: LazyLock<Mutex<HashSet<Bytes>>> = LazyLock::new(Default::default);

/// Maps Typst fonts to GPUI font ids, registering font data with GPUI on
/// first use.
#[derive(Default)]
pub(crate) struct FontRegistry {
    /// Resolution result per Typst font (data + collection index); `None`
    /// if GPUI can't paint the font's glyphs (raster fallback). Holding the
    /// `Font` keeps its data alive, so keys are never reused.
    fonts: HashMap<Font, Option<FontId>>,
}

impl FontRegistry {
    /// The GPUI font id for `font`'s default instance, resolving and
    /// verifying it on first use.
    fn font_id(&mut self, font: &FontInstance, cx: &App) -> Option<FontId> {
        if let Some(&id) = self.fonts.get(font.font()) {
            return id;
        }
        let id = resolve(font, cx.text_system());
        self.fonts.insert(font.font().clone(), id);
        id
    }
}

/// Registers `font`'s data with GPUI and finds a GPUI font id that
/// demonstrably refers to the same face.
fn resolve(font: &FontInstance, text_system: &TextSystem) -> Option<FontId> {
    if !register(font.data(), text_system) {
        return None;
    }
    let info = font.info();
    let weight = gpui::FontWeight(f32::from(info.variant.weight.to_number()));
    let style = match info.variant.style {
        FontStyle::Normal => gpui::FontStyle::Normal,
        FontStyle::Italic => gpui::FontStyle::Italic,
        FontStyle::Oblique => gpui::FontStyle::Oblique,
    };
    // GPUI only matches family, weight and style (DirectWrite: custom fonts
    // first, then system fonts, then the UI font). Several names are tried
    // because platforms disagree on which name table entry is "the family",
    // and the full name singles out one face where family + weight + style
    // is ambiguous (e.g. width variants). Every candidate is verified, so a
    // wrong match (system font of another version, fallback font) is
    // rejected rather than painted.
    family_candidates(font).into_iter().find_map(|family| {
        let id = text_system.resolve_font(&gpui::Font {
            family: family.into(),
            features: Default::default(),
            fallbacks: None,
            weight,
            style,
        });
        same_face(font, id, text_system).then_some(id)
    })
}

/// Makes `data` available to GPUI's text system, once per process.
/// Returns whether it is registered.
fn register(data: &Bytes, text_system: &TextSystem) -> bool {
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    if registered.contains(data) {
        return true;
    }
    // Only `Cow::Borrowed` is safe: DirectWrite references the bytes in
    // place without copying, so they must live as long as the text system.
    // Leaking a clone of the (reference-counted) `Bytes` pins the data for
    // the rest of the process without copying it. Leaked even if adding
    // fails, because the platform may already hold a reference.
    let leaked: &'static Bytes = Box::leak(Box::new(data.clone()));
    // Each call rebuilds GPUI's custom font collection, hence once per file
    // (a collection file registers all its faces at once).
    if text_system
        .add_fonts(vec![Cow::Borrowed(leaked.as_slice())])
        .is_err()
    {
        return false;
    }
    registered.insert(data.clone());
    true
}

/// Family names to look the font up by in GPUI, most likely match first.
fn family_candidates(font: &FontInstance) -> Vec<String> {
    let mut candidates = vec![font.info().family.clone()];
    for id in [
        name_id::FULL_NAME,
        name_id::TYPOGRAPHIC_FAMILY,
        name_id::WWS_FAMILY,
        name_id::FAMILY,
    ] {
        if let Some(name) = font_name(font, id)
            && !name.is_empty()
            && !candidates.contains(&name)
        {
            candidates.push(name);
        }
    }
    candidates
}

/// A name table entry, preferring US English.
fn font_name(font: &FontInstance, id: u16) -> Option<String> {
    const EN_US: u16 = 0x0409;
    let names = font.ttf().names();
    let mut entries = names.into_iter().filter(|name| name.name_id == id);
    let english = entries
        .clone()
        .filter(|name| name.language_id == EN_US)
        .find_map(|name| name.to_string());
    english.or_else(|| entries.find_map(|name| name.to_string()))
}

/// Whether GPUI's font `id` is the same face as Typst's `font` (default
/// instance): same units per em, and for a sample of characters GPUI maps
/// to the same advance and glyph bounds. Compares through the character
/// map, so a face with a different glyph order or cmap fails too.
fn same_face(font: &FontInstance, id: FontId, text_system: &TextSystem) -> bool {
    let ttf = font.ttf();
    let upem = ttf.units_per_em();
    if text_system.units_per_em(id) != u32::from(upem) {
        return false;
    }
    // At a font size of one em in px, GPUI's metrics come out in font units.
    let size = px(f32::from(upem));
    let tolerance = (f32::from(upem) / 100.).max(2.);

    let mut compared = 0;
    let mut available = 0;
    for ch in sample_chars(font) {
        let Some(glyph) = ttf.glyph_index(ch) else {
            continue;
        };
        let Some(advance) = ttf.glyph_hor_advance(glyph) else {
            continue;
        };
        available += 1;

        let Ok(gpui_advance) = text_system.advance(id, size, ch) else {
            return false;
        };
        if (f32::from(gpui_advance.width) - f32::from(advance)).abs() > 0.5 {
            return false;
        }

        // Bitmap-only glyphs (emoji fonts) have no outline bounds.
        if let Some(bbox) = ttf.glyph_bounding_box(glyph) {
            let Ok(bounds) = text_system.typographic_bounds(id, size, ch) else {
                return false;
            };
            let expected = [
                f32::from(bbox.x_max) - f32::from(bbox.x_min),
                f32::from(bbox.y_max) - f32::from(bbox.y_min),
                f32::from(bbox.y_min),
            ];
            let actual = [
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                f32::from(bounds.origin.y),
            ];
            if expected
                .iter()
                .zip(actual)
                .any(|(e, a)| (e - a).abs() > tolerance)
            {
                return false;
            }
        }
        compared += 1;
    }
    compared > 0 && compared >= available.min(3)
}

/// Characters to verify a font with: preferred ones it covers, then an even
/// spread over its coverage. No control or whitespace characters (their
/// metrics say little about the face).
fn sample_chars(font: &FontInstance) -> Vec<char> {
    let coverage = &font.info().coverage;
    let usable = |ch: &char| !ch.is_control() && !ch.is_whitespace();

    let mut chars: Vec<char> = PREFERRED_SAMPLE_CHARS
        .chars()
        .filter(|&ch| coverage.contains(ch as u32))
        .collect();

    let all: Vec<char> = coverage
        .iter()
        .filter_map(char::from_u32)
        .filter(usable)
        .collect();
    let wanted = MAX_SAMPLE_CHARS.saturating_sub(chars.len()).min(all.len());
    for i in 0..wanted {
        let ch = all[i * all.len() / wanted];
        if !chars.contains(&ch) {
            chars.push(ch);
        }
    }
    chars
}

/// Whether `font` uses its default variation coordinates — the only
/// instance GPUI can be relied on to paint (it selects faces by family,
/// weight and style; it can't set axis values like `opsz`).
fn is_default_instance(font: &FontInstance) -> bool {
    at_defaults(&font.info().axes, font.variations())
}

/// Whether every variation sets its axis to the default (or names an axis
/// the font doesn't have, which has no effect).
fn at_defaults(axes: &[FontAxis], variations: &FontVariations) -> bool {
    variations.0.iter().all(|(tag, value)| {
        axes.iter()
            .find(|axis| axis.tag == *tag)
            .is_none_or(|axis| (axis.default.0 - value.0).abs() < 1e-3)
    })
}

/// How a glyph can be painted natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GlyphKind {
    /// A plain outline, painted in the text color.
    Outline,
    /// A COLRv0 color glyph, painted with its own colors.
    Color,
}

/// Decides how glyph `id` of `font` is painted, or `None` if GPUI can't
/// paint it like Typst does.
fn classify(font: &FontInstance, id: u16) -> Option<GlyphKind> {
    let ttf = font.ttf();
    if id >= ttf.number_of_glyphs() {
        return None;
    }
    let glyph = ttf_parser::GlyphId(id);
    // Same rule typst-render uses to pick outline rendering.
    if should_outline(font, glyph) {
        return Some(GlyphKind::Outline);
    }
    // GPUI's Windows backend only rasterizes COLR layers (version 0) and
    // ignores the foreground palette entry (Typst uses the text fill for
    // it). Bitmap, SVG and COLRv1 glyphs go to the raster fallback.
    let colr = ttf.tables().colr?;
    let simple = colr.is_simple()
        && colr.contains(glyph)
        && ttf.glyph_svg_image(glyph).is_none()
        && ttf.glyph_raster_image(glyph, u16::MAX).is_none()
        && !uses_foreground(&colr, glyph);
    simple.then_some(GlyphKind::Color)
}

/// Whether a COLRv0 glyph has a layer in the foreground color.
fn uses_foreground(colr: &ttf_parser::colr::Table, glyph: ttf_parser::GlyphId) -> bool {
    /// Records the solid colors a COLR glyph paints with.
    struct Colors(Vec<ttf_parser::RgbaColor>, bool);

    impl<'a> ttf_parser::colr::Painter<'a> for Colors {
        fn outline_glyph(&mut self, _: ttf_parser::GlyphId) {}
        fn paint(&mut self, paint: ttf_parser::colr::Paint<'a>) {
            match paint {
                ttf_parser::colr::Paint::Solid(color) => self.0.push(color),
                _ => self.1 = true,
            }
        }
        fn push_clip(&mut self) {}
        fn push_clip_box(&mut self, _: ttf_parser::colr::ClipBox) {}
        fn pop_clip(&mut self) {}
        fn push_layer(&mut self, _: ttf_parser::colr::CompositeMode) {}
        fn pop_layer(&mut self) {}
        fn push_transform(&mut self, _: ttf_parser::Transform) {}
        fn pop_transform(&mut self) {}
    }

    // A sentinel no sane palette contains; if one does, the glyph merely
    // goes to the raster fallback.
    let sentinel = ttf_parser::RgbaColor::new(1, 2, 3, 4);
    let mut colors = Colors(Vec::new(), false);
    let painted = colr.paint(glyph, 0, &mut colors, &[], sentinel).is_some();
    !painted || colors.1 || colors.0.contains(&sentinel)
}

/// GPUI's id for glyph `id`.
fn gpui_glyph_id(id: u16) -> GlyphId {
    // SAFETY: `GlyphId` is `#[repr(C)] pub struct GlyphId(pub(crate) u32)`
    // in gpui 0.2.2 (pinned with `=` in the workspace Cargo.toml), so it has exactly the layout of a `u32` (also
    // asserted at compile time above) and every `u32` is a valid value. The
    // field is just not public; GPUI's own glyph ids are the font's glyph
    // indices widened to `u32`, which is what we produce.
    unsafe { std::mem::transmute::<u32, GlyphId>(u32::from(id)) }
}

/// The origins of `glyphs` relative to the run's origin on the baseline, in
/// pt with y down — positioned exactly like typst-render does: the pen
/// advances by `x_advance`/`y_advance`, offsets apply to one glyph only,
/// and Typst's y values point up.
fn glyph_origins(glyphs: &[Glyph], size: Abs) -> Vec<(f32, f32)> {
    let mut x = Abs::zero();
    let mut y = Abs::zero();
    glyphs
        .iter()
        .map(|glyph| {
            let origin = (
                (x + glyph.x_offset.at(size)).to_pt() as f32,
                -(y + glyph.y_offset.at(size)).to_pt() as f32,
            );
            x += glyph.x_advance.at(size);
            y += glyph.y_advance.at(size);
            origin
        })
        .collect()
}

/// Converts a Typst color (any color space) to GPUI's color.
pub(crate) fn to_hsla(color: &Color) -> Hsla {
    let rgb = color.to_rgb();
    Rgba {
        r: rgb.red.clamp(0., 1.),
        g: rgb.green.clamp(0., 1.),
        b: rgb.blue.clamp(0., 1.),
        a: rgb.alpha.clamp(0., 1.),
    }
    .into()
}

/// Paints one shaped text run. `ts` maps the run's origin (on the baseline)
/// to window pixels.
pub(crate) fn paint_text(
    item: &TextItem,
    ts: Affine,
    painter: &mut Painter,
) -> Result<(), Unsupported> {
    // Everything that can be decided is checked before painting anything.
    // `paint_glyph` can't rotate, skew or scale glyphs non-uniformly.
    let scale = ts.uniform_scale().ok_or(Unsupported)?;
    if item.stroke.is_some() {
        return Err(Unsupported);
    }
    let Paint::Solid(color) = &item.fill else {
        return Err(Unsupported);
    };
    let font_size = item.size.to_pt() as f32 * scale;
    if !font_size.is_finite() || font_size < 0. {
        return Err(Unsupported);
    }
    if font_size == 0. || item.glyphs.is_empty() {
        // Nothing visible, which is the complete result.
        return Ok(());
    }
    if font_size * painter.window.scale_factor() > MAX_GLYPH_DEVICE_PX {
        return Err(Unsupported);
    }
    if !is_default_instance(&item.font) {
        return Err(Unsupported);
    }
    let font_id = painter
        .caches
        .fonts
        .font_id(&item.font, painter.cx)
        .ok_or(Unsupported)?;

    let glyphs = glyph_origins(&item.glyphs, item.size)
        .into_iter()
        .zip(&item.glyphs)
        .map(|((x, y), glyph)| {
            let kind = classify(&item.font, glyph.id).ok_or(Unsupported)?;
            Ok((ts.apply_pt(x, y), gpui_glyph_id(glyph.id), kind))
        })
        .collect::<Result<Vec<(Point<Pixels>, GlyphId, GlyphKind)>, Unsupported>>()?;

    let color = to_hsla(color);
    let font_size = px(font_size);
    let mut painted = false;
    for (origin, glyph, kind) in glyphs {
        let result = match kind {
            GlyphKind::Outline => painter
                .window
                .paint_glyph(origin, font_id, glyph, font_size, color),
            GlyphKind::Color => painter
                .window
                .paint_emoji(origin, font_id, glyph, font_size),
        };
        // Painting only fails on platform errors (rasterization, atlas), which
        // can't be checked up front. Before the first glyph is down, the
        // fallback can still take over cleanly; after that, falling back
        // would draw the run twice, so the remaining glyphs are painted and
        // the failed one is lost.
        if result.is_err() && !painted {
            return Err(Unsupported);
        }
        painted = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use typst::layout::Em;
    use typst::syntax::Span;
    use typst::text::{AxisValue, Tag};

    use super::*;

    fn glyph(x_advance: f64, x_offset: f64, y_advance: f64, y_offset: f64) -> Glyph {
        Glyph {
            id: 1,
            x_advance: Em::new(x_advance),
            x_offset: Em::new(x_offset),
            y_advance: Em::new(y_advance),
            y_offset: Em::new(y_offset),
            range: 0..1,
            span: (Span::detached(), 0),
        }
    }

    fn embedded_fonts() -> Vec<Font> {
        typst_kit::fonts::embedded().map(|(font, _)| font).collect()
    }

    fn instance(font: &Font) -> FontInstance {
        font.clone().instantiate(
            font.info().variant,
            Abs::pt(10.),
            &FontVariations::default(),
        )
    }

    #[test]
    fn glyphs_positioned_like_typst_render() {
        let glyphs = [
            glyph(0.5, 0., 0., 0.),
            glyph(0.25, 0.1, 0., 0.2),
            glyph(0.5, 0., 0.1, 0.),
            glyph(0., -0.05, 0., -0.1),
        ];
        let origins = glyph_origins(&glyphs, Abs::pt(10.));
        // Last glyph: pen at 12.5 pt and 1 pt up, offset 0.5 pt left and 1 pt down.
        let expected = [(0., 0.), (6., -2.), (7.5, 0.), (12., 0.)];
        assert_eq!(origins.len(), expected.len());
        for ((x, y), (ex, ey)) in origins.iter().zip(expected) {
            assert!(
                (x - ex).abs() < 1e-5 && (y - ey).abs() < 1e-5,
                "{x},{y} vs {ex},{ey}"
            );
        }
    }

    #[test]
    fn vertical_advance_moves_pen_up() {
        let glyphs = [glyph(0., 0., 1., 0.), glyph(0., 0., 0., 0.5)];
        let origins = glyph_origins(&glyphs, Abs::pt(2.));
        // Second glyph: pen 2 pt up, offset 1 pt further up -> y = -3 pt.
        assert_eq!(origins[1], (0., -3.));
    }

    #[test]
    fn colors_convert_to_srgb() {
        let red: Rgba = to_hsla(&Color::from_u8(255, 0, 0, 255)).into();
        assert!((red.r - 1.).abs() < 1e-4 && red.g.abs() < 1e-4 && red.b.abs() < 1e-4);
        assert!((red.a - 1.).abs() < 1e-4);

        let gray: Rgba = to_hsla(&Color::from_u8(128, 128, 128, 64)).into();
        assert!((gray.r - 128. / 255.).abs() < 1e-3 && (gray.g - gray.r).abs() < 1e-4);
        assert!((gray.a - 64. / 255.).abs() < 1e-3);

        // Non-RGB spaces are converted, not reinterpreted: luma 0 is black,
        // CMYK all-zero is white.
        let black: Rgba = to_hsla(&Color::BLACK).into();
        assert!(black.r.abs() < 1e-4 && (black.a - 1.).abs() < 1e-4);
        let white: Rgba = to_hsla(&Color::from(Color::WHITE.to_cmyk())).into();
        assert!((white.r - 1.).abs() < 1e-3 && (white.b - 1.).abs() < 1e-3);
    }

    #[test]
    fn glyph_id_transmute_keeps_value() {
        assert_eq!(format!("{:?}", gpui_glyph_id(0)), "GlyphId(0)");
        assert_eq!(format!("{:?}", gpui_glyph_id(1234)), "GlyphId(1234)");
        assert_eq!(format!("{:?}", gpui_glyph_id(u16::MAX)), "GlyphId(65535)");
    }

    #[test]
    fn font_key_is_data_and_index() {
        let fonts = embedded_fonts();
        let mut registry = FontRegistry::default();
        for font in &fonts {
            registry.fonts.insert(font.clone(), None);
        }
        // Every embedded face is its own key, and a re-parsed face with the
        // same data and index finds the same entry.
        assert_eq!(registry.fonts.len(), fonts.len());
        let font = &fonts[0];
        let again = Font::new(font.data().clone(), font.index()).unwrap();
        assert!(registry.fonts.contains_key(&again));
        // A different index into the same data is a different key.
        if let Some(other) = Font::new(font.data().clone(), font.index() + 1) {
            assert_ne!(other, *font);
        }
    }

    #[test]
    fn sample_chars_are_covered_and_bounded() {
        for font in embedded_fonts() {
            let font = instance(&font);
            let chars = sample_chars(&font);
            assert!(!chars.is_empty(), "{:?}", font.info().family);
            assert!(chars.len() <= MAX_SAMPLE_CHARS + PREFERRED_SAMPLE_CHARS.len());
            for ch in chars {
                assert!(font.info().coverage.contains(ch as u32));
                assert!(!ch.is_whitespace() && !ch.is_control());
            }
        }
    }

    #[test]
    fn family_candidates_start_with_typst_family() {
        for font in embedded_fonts() {
            let font = instance(&font);
            let candidates = family_candidates(&font);
            assert_eq!(candidates[0], font.info().family);
            let mut unique = candidates.clone();
            unique.dedup();
            assert_eq!(unique.len(), candidates.len());
        }
    }

    #[test]
    fn embedded_text_glyphs_are_outlines() {
        for font in embedded_fonts() {
            let font = instance(&font);
            let Some(glyph) = font.ttf().glyph_index('a') else {
                continue;
            };
            assert_eq!(classify(&font, glyph.0), Some(GlyphKind::Outline));
            assert_eq!(classify(&font, font.ttf().number_of_glyphs()), None);
        }
    }

    #[test]
    fn default_instance_detection() {
        // Static fonts have no axes: always the default instance.
        for font in embedded_fonts() {
            assert!(is_default_instance(&instance(&font)));
        }

        let wght = Tag::from_bytes(b"wght");
        let opsz = Tag::from_bytes(b"opsz");
        let axes = [
            FontAxis {
                tag: wght,
                min: AxisValue(100.),
                max: AxisValue(900.),
                default: AxisValue(400.),
            },
            FontAxis {
                tag: opsz,
                min: AxisValue(8.),
                max: AxisValue(72.),
                default: AxisValue(14.),
            },
        ];
        let set = |values: &[(Tag, f32)]| {
            FontVariations(values.iter().map(|&(t, v)| (t, AxisValue(v))).collect())
        };
        assert!(at_defaults(&axes, &set(&[])));
        assert!(at_defaults(&axes, &set(&[(wght, 400.), (opsz, 14.)])));
        assert!(!at_defaults(&axes, &set(&[(wght, 700.)])));
        assert!(!at_defaults(&axes, &set(&[(wght, 400.), (opsz, 10.)])));
        // Unknown axes have no effect.
        assert!(at_defaults(&axes, &set(&[(Tag::from_bytes(b"XXXX"), 1.)])));
    }
}
