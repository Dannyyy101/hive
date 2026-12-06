//! Text selection and links in the preview: an index of every glyph's box
//! and text and every link's area, built once per document from Typst's
//! frames, plus the queries the UI needs (caret under the mouse, highlight
//! rects, the selected text, the link under the mouse).
//!
//! Everything here is in page coordinates (pt, origin at the page's top
//! left), independent of zoom and scroll. Positions between glyphs are
//! "carets": caret `i` sits before glyph `i`, so a selection is a caret
//! range and covers the glyphs inside it.

use std::ops::Range;

use typst::{
    layout::{Frame, FrameItem, Point, Size},
    model::Destination,
    text::TextItem,
};
use typst_layout::{PagedDocument, PagedIntrospector};

use crate::render::Affine;

/// An axis-aligned rectangle in page pt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    fn union(self, other: Rect) -> Rect {
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn mid_x(self) -> f32 {
        (self.x0 + self.x1) / 2.
    }

    /// Distance from `p` to the rect along each axis (0 inside).
    pub fn distance(self, (x, y): (f32, f32)) -> (f32, f32) {
        let dx = (self.x0 - x).max(x - self.x1).max(0.);
        let dy = (self.y0 - y).max(y - self.y1).max(0.);
        (dx, dy)
    }
}

#[derive(Clone, Debug)]
struct Glyph {
    page: usize,
    rect: Rect,
    /// y of the baseline, for telling lines apart.
    baseline: f32,
    /// Font size in pt, the yardstick for gaps.
    size: f32,
    /// The characters this glyph stands for; empty for further glyphs of
    /// the same cluster (e.g. combining marks).
    text: String,
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LinkTarget {
    /// An external URL, as written in the document.
    Url(String),
    /// A spot in this document: page index (0-based) and y in pt.
    Page { page: usize, y: f32 },
}

#[derive(Clone, Debug)]
struct Link {
    page: usize,
    rect: Rect,
    target: LinkTarget,
}

/// Every glyph of a document in reading (= frame) order, and its links.
#[derive(Default)]
pub(crate) struct TextIndex {
    glyphs: Vec<Glyph>,
    links: Vec<Link>,
}

impl TextIndex {
    pub fn new(document: &PagedDocument) -> Self {
        let mut collector = Collector {
            introspector: document.introspector(),
            page: 0,
            index: Self::default(),
        };
        for (page, p) in document.pages().iter().enumerate() {
            collector.page = page;
            // Scale 1 with origin 0: the "px" coming out are page pt.
            let ts = Affine::new(gpui::point(gpui::px(0.), gpui::px(0.)), 1.);
            collector.frame(&p.frame, ts);
        }
        collector.index
    }

    /// The link under `point` on `page`; the innermost (last painted) one
    /// wins where links overlap.
    pub fn link_at(&self, page: usize, point: (f32, f32)) -> Option<&LinkTarget> {
        self.links
            .iter()
            .rev()
            .find(|link| link.page == page && link.rect.distance(point) == (0., 0.))
            .map(|link| &link.target)
    }

    /// Number of carets: one before each glyph plus one at the end.
    pub fn carets(&self) -> usize {
        self.glyphs.len() + 1
    }

    /// The caret closest to `point` on `page`; `None` if the page has no
    /// text. Glyphs on the same line win over ones that are merely close.
    pub fn caret_at(&self, page: usize, point: (f32, f32)) -> Option<usize> {
        let (index, glyph) = self
            .glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.page == page)
            .min_by(|(_, a), (_, b)| {
                let score = |g: &Glyph| {
                    let (dx, dy) = g.rect.distance(point);
                    dy * 8. + dx
                };
                score(a).total_cmp(&score(b))
            })?;
        Some(if point.0 < glyph.rect.mid_x() {
            index
        } else {
            index + 1
        })
    }

    /// Whether `point` on `page` is over a glyph.
    pub fn hits_text(&self, page: usize, point: (f32, f32)) -> bool {
        self.glyphs
            .iter()
            .any(|g| g.page == page && g.rect.distance(point) == (0., 0.))
    }

    /// The carets around the word containing the glyph after `caret` (or
    /// before it, at the end of a word).
    pub fn word_at(&self, caret: usize) -> Range<usize> {
        let is_word = |i: usize| {
            self.glyphs
                .get(i)
                .is_some_and(|g| !g.text.is_empty() && !g.text.chars().all(char::is_whitespace))
        };
        let same_line = |a: usize, b: usize| same_line(&self.glyphs[a], &self.glyphs[b]);

        let Some(start) = [caret, caret.wrapping_sub(1)]
            .into_iter()
            .find(|&i| is_word(i))
        else {
            return caret..caret;
        };
        let mut lo = start;
        while lo > 0 && is_word(lo - 1) && same_line(lo - 1, lo) {
            lo -= 1;
        }
        let mut hi = start + 1;
        while is_word(hi) && same_line(hi - 1, hi) {
            hi += 1;
        }
        lo..hi
    }

    /// Highlight rects for the glyphs in `carets`, one per page and line.
    pub fn highlights(&self, carets: Range<usize>) -> Vec<(usize, Rect)> {
        let mut rects: Vec<(usize, Rect)> = Vec::new();
        let mut previous: Option<&Glyph> = None;
        for glyph in self.selected(carets) {
            match (previous, rects.last_mut()) {
                (Some(prev), Some((_, rect))) if same_line(prev, glyph) => {
                    *rect = rect.union(glyph.rect);
                }
                _ => rects.push((glyph.page, glyph.rect)),
            }
            previous = Some(glyph);
        }
        rects
    }

    /// The text of the glyphs in `carets`. Line changes become newlines,
    /// visible gaps without a space glyph become spaces.
    pub fn text(&self, carets: Range<usize>) -> String {
        let mut text = String::new();
        let mut previous: Option<&Glyph> = None;
        for glyph in self.selected(carets) {
            if let Some(prev) = previous {
                if !same_line(prev, glyph) {
                    text.push('\n');
                } else if glyph.rect.x0 - prev.rect.x1 > glyph.size * 0.15
                    && !text.ends_with(char::is_whitespace)
                    && !glyph.text.starts_with(char::is_whitespace)
                {
                    text.push(' ');
                }
            }
            text.push_str(&glyph.text);
            previous = Some(glyph);
        }
        text
    }

    fn selected(&self, carets: Range<usize>) -> &[Glyph] {
        let end = carets.end.min(self.glyphs.len());
        &self.glyphs[carets.start.min(end)..end]
    }
}

fn same_line(a: &Glyph, b: &Glyph) -> bool {
    a.page == b.page && (a.baseline - b.baseline).abs() < a.size.min(b.size) * 0.5
}

struct Collector<'a> {
    introspector: &'a PagedIntrospector,
    page: usize,
    index: TextIndex,
}

impl Collector<'_> {
    fn frame(&mut self, frame: &Frame, ts: Affine) {
        for (pos, item) in frame.items() {
            let ts = ts.pre_translate(*pos);
            match item {
                FrameItem::Group(group) => {
                    self.frame(&group.frame, ts.pre_transform(&group.transform));
                }
                FrameItem::Text(text) => collect_text(text, ts, self.page, &mut self.index.glyphs),
                FrameItem::Link(destination, size) => self.link(destination, *size, ts),
                _ => {}
            }
        }
    }

    fn link(&mut self, destination: &Destination, size: Size, ts: Affine) {
        let target = match destination {
            Destination::Url(url) => LinkTarget::Url(url.to_string()),
            Destination::Position(position) => LinkTarget::Page {
                page: position.page.get() - 1,
                y: position.point.y.to_pt() as f32,
            },
            Destination::Location(location) => {
                let Some(position) = self.introspector.position(*location) else {
                    return;
                };
                LinkTarget::Page {
                    page: position.page.get() - 1,
                    y: position.point.y.to_pt() as f32,
                }
            }
        };
        let (w, h) = (size.x.to_pt() as f32, size.y.to_pt() as f32);
        self.index.links.push(Link {
            page: self.page,
            rect: bounding_rect([
                ts.apply_pt(0., 0.),
                ts.apply_pt(w, 0.),
                ts.apply_pt(0., h),
                ts.apply_pt(w, h),
            ]),
            target,
        });
    }
}

/// Axis-aligned box around transformed corners (in pt, see [`TextIndex::new`]).
pub(crate) fn bounding_rect(corners: [gpui::Point<gpui::Pixels>; 4]) -> Rect {
    let xs = corners.map(|p| f32::from(p.x));
    let ys = corners.map(|p| f32::from(p.y));
    Rect {
        x0: xs.into_iter().fold(f32::MAX, f32::min),
        y0: ys.into_iter().fold(f32::MAX, f32::min),
        x1: xs.into_iter().fold(f32::MIN, f32::max),
        y1: ys.into_iter().fold(f32::MIN, f32::max),
    }
}

fn collect_text(item: &TextItem, ts: Affine, page: usize, out: &mut Vec<Glyph>) {
    let size = item.size.to_pt() as f32;
    let mut previous_range = None;
    for (glyph, rect) in glyph_boxes(item, ts) {
        let range = glyph.range();
        let text = if previous_range.as_ref() == Some(&range) {
            String::new()
        } else {
            item.text.get(range.clone()).unwrap_or_default().to_string()
        };
        previous_range = Some(range);

        out.push(Glyph {
            page,
            rect,
            baseline: f32::from(ts.apply(Point::zero()).y),
            size: size * ts.a.hypot(ts.b),
            text,
        });
    }
}

/// Each glyph of `item` under `ts` with its box, from the font's ascender
/// to its descender (in pt, see [`TextIndex::new`]).
pub(crate) fn glyph_boxes(
    item: &TextItem,
    ts: Affine,
) -> impl Iterator<Item = (&typst::text::Glyph, Rect)> {
    let size = item.size.to_pt() as f32;
    let metrics = item.font.metrics();
    let ascent = metrics.ascender.get() as f32 * size;
    let descent = -(metrics.descender.get() as f32) * size;

    let mut x = 0.;
    item.glyphs.iter().map(move |glyph| {
        let advance = glyph.x_advance.get() as f32 * size;
        let left = x + glyph.x_offset.get() as f32 * size;
        // Zero-width glyphs (marks) still get a sliver to be hit.
        let right = left + advance.max(size * 0.05);
        x += advance;

        let rect = bounding_rect([
            ts.apply_pt(left, -ascent),
            ts.apply_pt(right, -ascent),
            ts.apply_pt(left, descent),
            ts.apply_pt(right, descent),
        ]);
        (glyph, rect)
    })
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use typst_kit::fonts::{self, FontStore};

    use super::*;
    use crate::{compile, world::PreviewWorld};

    fn index(source: &str) -> TextIndex {
        let mut store = FontStore::new();
        store.extend(fonts::embedded());
        let mut world = PreviewWorld::new(PathBuf::from("."), Arc::new(store));
        world.set_main("main.typ", source.into()).unwrap();
        compile::compile(&world).compiled.expect("compiles").text
    }

    #[test]
    fn copies_lines_and_words() {
        let index = index("Hallo Welt\n\nZweite Zeile");
        assert_eq!(index.text(0..index.carets()), "Hallo Welt\nZweite Zeile");
    }

    #[test]
    fn finds_carets_and_words() {
        let index = index("Hallo Welt");
        let first = &index.glyphs[0];
        let left_edge = (first.rect.x0 + 0.1, first.baseline - 1.);
        assert_eq!(index.caret_at(0, left_edge), Some(0));
        assert!(index.hits_text(0, left_edge));
        assert_eq!(index.caret_at(1, left_edge), None);

        let word = index.word_at(7);
        assert_eq!(index.text(word), "Welt");
    }

    #[test]
    fn finds_links() {
        let index = index(
            "#link(\"https://typst.app\")[Typst]\n\n= Ziel <ziel>\n#pagebreak()\n#link(<ziel>)[zurück]",
        );
        let first = &index.glyphs[0];
        let on_first = (first.rect.mid_x(), first.baseline - 1.);
        assert_eq!(
            index.link_at(0, on_first),
            Some(&LinkTarget::Url("https://typst.app".into()))
        );
        assert_eq!(index.link_at(0, (400., 700.)), None);

        let back = index.glyphs.iter().find(|g| g.page == 1).unwrap();
        let target = index.link_at(1, (back.rect.mid_x(), back.baseline - 1.));
        assert!(matches!(target, Some(LinkTarget::Page { page: 0, y }) if *y > 0.));
    }

    #[test]
    fn highlights_one_rect_per_line() {
        let index = index("eins zwei\n\ndrei");
        let rects = index.highlights(0..index.carets());
        assert_eq!(rects.len(), 2);
        assert!(rects[0].1.y1 < rects[1].1.y0);
    }
}
