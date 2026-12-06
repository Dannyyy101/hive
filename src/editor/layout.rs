//! Shaping the display map's lines and mapping between offsets and
//! positions on screen.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher as _},
    ops::Range,
    rc::Rc,
};

use gpui::{
    Bounds, Font, FontStyle, FontWeight, Hsla, PaintQuad, Pixels, Point, Rgba, SharedString,
    StrikethroughStyle, TextRun, UnderlineStyle, Window, WrappedLine, fill, point, px, rgb,
};

use super::{
    decoration::{Decorations, Problem},
    display_map::{DisplayMap, DisplayPoint, Run, TextColor},
};
use crate::theme;

/// The shaped text of one frame plus where it sits on screen.
pub(super) struct TextLayout {
    /// The visible text area, in window coordinates.
    pub bounds: Bounds<Pixels>,
    pub scroll_y: Pixels,
    /// The text and style this layout was built for. Offsets from any
    /// other revision of the text must not be looked up in it; see
    /// `Editor::layout`.
    pub key: ShapeKey,
    pub map: Rc<DisplayMap>,
    /// One entry per display line, in the same order; never empty.
    pub lines: Rc<Vec<Line>>,
    /// Height of all lines together.
    pub height: Pixels,
}

pub(super) struct Line {
    /// Distance from the top of the content.
    pub top: Pixels,
    /// Height of each of the line's rows; for a widget, its height.
    pub line_height: Pixels,
    /// Empty for a widget.
    pub shaped: WrappedLine,
    /// Drawn as a horizontal rule across the text area.
    pub rule: bool,
    /// A widget is drawn instead of text, in a single row.
    pub widget: bool,
}

impl Line {
    pub fn rows(&self) -> usize {
        self.shaped.wrap_boundaries().len() + 1
    }

    pub fn height(&self) -> Pixels {
        self.line_height * self.rows() as f32
    }

    /// Whether any of the line is shown between `top` and `bottom`, in
    /// content coordinates.
    pub fn is_within(&self, top: Pixels, bottom: Pixels) -> bool {
        self.top < bottom && self.top + self.height() > top
    }

    /// Where `column` is shown, relative to the line's top-left. A column
    /// at a soft wrap is shown at the start of the next row rather than
    /// the end of the previous one (GPUI's choice). Otherwise the cursor
    /// could never be moved onto that row with up and down: its start
    /// would map back to the row above.
    fn position_for_column(&self, column: usize) -> Point<Pixels> {
        match self.row_starts().position(|start| start == column) {
            Some(row) => point(px(0.), self.line_height * (row + 1) as f32),
            None => self
                .shaped
                .position_for_index(column, self.line_height)
                .unwrap_or_default(),
        }
    }

    /// The columns where the line's rows after the first start (its soft
    /// wraps).
    fn row_starts(&self) -> impl Iterator<Item = usize> + '_ {
        let layout = &self.shaped.unwrapped_layout;
        self.shaped
            .wrap_boundaries
            .iter()
            .map(|boundary| layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index)
    }

    /// Top and bottom of the line's `row`, in content coordinates.
    fn row_extent(&self, row: usize) -> Range<Pixels> {
        let top = self.top + self.line_height * row as f32;
        top..top + self.line_height
    }
}

impl TextLayout {
    pub fn new(
        bounds: Bounds<Pixels>,
        scroll_y: Pixels,
        key: ShapeKey,
        (map, lines): (Rc<DisplayMap>, Rc<Vec<Line>>),
    ) -> Self {
        let height = lines.last().map_or(px(0.), |line| line.top + line.height());
        Self {
            bounds,
            scroll_y,
            key,
            map,
            lines,
            height,
        }
    }

    /// Top-left of the character at the source `offset`, in content
    /// coordinates.
    pub fn position_for_offset(&self, offset: usize) -> Point<Pixels> {
        let DisplayPoint { line: ix, column } = self.map.to_display(offset);
        let Some(line) = self.lines.get(ix) else {
            return Point::default();
        };
        let local = line.position_for_column(column);
        point(local.x, line.top + local.y)
    }

    /// Height of the row the source `offset` is shown in.
    pub fn row_height_for_offset(&self, offset: usize) -> Pixels {
        let ix = self.map.to_display(offset).line;
        self.lines.get(ix).map_or(px(0.), |line| line.line_height)
    }

    /// The vertical extent of the row just above the one `offset` is shown
    /// in; `None` in the first row.
    pub fn row_above(&self, offset: usize) -> Option<Range<Pixels>> {
        let (ix, row) = self.row_for_offset(offset);
        if row > 0 {
            Some(self.lines[ix].row_extent(row - 1))
        } else {
            let line = self.lines.get(ix.checked_sub(1)?)?;
            Some(line.row_extent(line.rows() - 1))
        }
    }

    /// The vertical extent of the row just below the one `offset` is shown
    /// in; `None` in the last row.
    pub fn row_below(&self, offset: usize) -> Option<Range<Pixels>> {
        let (ix, row) = self.row_for_offset(offset);
        let line = self.lines.get(ix)?;
        if row + 1 < line.rows() {
            Some(line.row_extent(row + 1))
        } else {
            Some(self.lines.get(ix + 1)?.row_extent(0))
        }
    }

    /// The source range of the visual row `offset` is shown in. A row that
    /// ends at a soft wrap ends before its last character (usually the
    /// space the line wrapped at): the offset after it is shown at the
    /// start of the next row.
    pub fn row_range(&self, offset: usize) -> Range<usize> {
        let (ix, row) = self.row_for_offset(offset);
        let (Some(line), Some(display)) = (self.lines.get(ix), self.map.lines().get(ix)) else {
            return offset..offset;
        };
        let starts: Vec<usize> = line.row_starts().collect();
        let start = if row == 0 { 0 } else { starts[row - 1] };
        let end = match starts.get(row) {
            Some(&next) => display.text[..next]
                .char_indices()
                .next_back()
                .map_or(next, |(last, _)| last)
                .max(start),
            None => display.text.len(),
        };
        let source = |column| self.map.to_source(DisplayPoint { line: ix, column });
        source(start)..source(end)
    }

    /// The display line and the row within it that `offset` is shown in.
    fn row_for_offset(&self, offset: usize) -> (usize, usize) {
        let ix = self.map.to_display(offset).line;
        let Some(line) = self.lines.get(ix) else {
            return (ix, 0);
        };
        let y = self.position_for_offset(offset).y - line.top;
        let row = (y / line.line_height).round() as usize;
        (ix, row.min(line.rows() - 1))
    }

    /// The source of the widget shown at `y`, in content coordinates.
    pub fn widget_at(&self, y: Pixels) -> Option<Range<usize>> {
        self.widget_at_position(point(px(0.), y))
            .map(|(source, _)| source)
    }

    /// The source of the widget shown at `position`, in content
    /// coordinates, and the position relative to the widget's top left.
    pub fn widget_at_position(
        &self,
        position: Point<Pixels>,
    ) -> Option<(Range<usize>, Point<Pixels>)> {
        let ix = self
            .lines
            .partition_point(|line| line.top <= position.y)
            .saturating_sub(1);
        let line = self.lines.get(ix).filter(|line| line.widget)?;
        let local = point(position.x, position.y - line.top);
        Some((self.map.lines()[ix].source.clone(), local))
    }

    /// Closest source offset to `position`, in content coordinates.
    pub fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        let ix = self
            .lines
            .partition_point(|line| line.top <= position.y)
            .saturating_sub(1);
        let Some(line) = self.lines.get(ix) else {
            return 0;
        };
        let local = point(
            position.x.max(px(0.)),
            (position.y - line.top)
                .max(px(0.))
                .min(line.height() - px(1.)),
        );
        let (Ok(column) | Err(column)) = line
            .shaped
            .closest_index_for_position(local, line.line_height);
        self.map.to_source(DisplayPoint { line: ix, column })
    }

    pub fn content_to_window(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(
            self.bounds.left() + p.x,
            self.bounds.top() + p.y - self.scroll_y,
        )
    }

    pub fn window_to_content(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(
            p.x - self.bounds.left(),
            p.y - self.bounds.top() + self.scroll_y,
        )
    }

    /// Rectangles covering the source `range`: the first row from its
    /// start to the right edge, full rows in between, the last row from
    /// the left edge to its end.
    pub fn range_quads(&self, range: &Range<usize>, color: Rgba, quads: &mut Vec<PaintQuad>) {
        let start = self.position_for_offset(range.start);
        let end = self.position_for_offset(range.end);
        let start_bottom = start.y + self.row_height_for_offset(range.start);
        let end_bottom = end.y + self.row_height_for_offset(range.end);
        let width = self.bounds.size.width;
        let mut rect = |from: Point<Pixels>, to: Point<Pixels>| {
            quads.push(fill(
                Bounds::from_corners(self.content_to_window(from), self.content_to_window(to)),
                color,
            ));
        };
        if start.y == end.y {
            rect(start, point(end.x, end_bottom));
        } else {
            rect(start, point(width, start_bottom));
            if end.y > start_bottom {
                rect(point(px(0.), start_bottom), point(width, end.y));
            }
            rect(point(px(0.), end.y), point(end.x, end_bottom));
        }
    }
}

// --- Shaping cache ---------------------------------------------------------------

/// Everything a frame's display map and line positions depend on.
#[derive(Clone, PartialEq)]
pub(super) struct ShapeKey {
    /// Which document the text belongs to; revisions restart per document.
    pub document: u64,
    pub revision: u64,
    pub marked: Option<Range<usize>>,
    /// Bumped whenever the decorations are made anew.
    pub decorations: u64,
    /// The decorated nodes that show their markers (sorted indices).
    pub open: Vec<usize>,
    pub style: ShapeStyle,
    pub line_height: Pixels,
}

/// The editor's text style and width: everything shaping depends on
/// besides a line's own text and runs. Shaped lines are only reused while
/// it stays the same.
#[derive(Clone, PartialEq)]
pub(super) struct ShapeStyle {
    pub width: Pixels,
    pub font_size: Pixels,
    pub font: Font,
    pub color: Hsla,
}

/// A shaped display line, with what it was shaped from.
struct Shaped {
    text: String,
    runs: Vec<Run>,
    heading: Option<u8>,
    line: WrappedLine,
}

/// The cache key for a display line: a hash of its text, runs and size,
/// so looking a line up allocates nothing. Hits are confirmed against the
/// stored values.
fn text_hash(text: &str, runs: &[Run], heading: Option<u8>) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    runs.hash(&mut hasher);
    heading.hash(&mut hasher);
    hasher.finish()
}

/// How much larger than body text a heading of `level` is shown.
fn scale(heading: Option<u8>) -> f32 {
    match heading {
        Some(1) => 1.6,
        Some(2) => 1.4,
        Some(3) => 1.2,
        Some(4) => 1.1,
        _ => 1.,
    }
}

/// The display map and shaped lines kept across frames: a frame that only
/// blinks, scrolls or moves the cursor shapes nothing, and an edit
/// reshapes only the lines whose display text or style changed.
#[derive(Default)]
pub(super) struct ShapeCache {
    key: Option<ShapeKey>,
    /// A widget's height changed since the lines were laid out.
    stale: bool,
    map: Rc<DisplayMap>,
    lines: Rc<Vec<Line>>,
    /// Shaped lines for the current [`ShapeStyle`], by [`text_hash`].
    by_text: HashMap<u64, Shaped>,
    /// Measured widget heights for the current [`ShapeStyle`], by their
    /// source. Widgets that weren't measured yet are one row high.
    widget_heights: HashMap<String, Pixels>,
}

impl ShapeCache {
    /// The display map for `text` with `decorations` and its shaped lines.
    pub fn layout(
        &mut self,
        key: ShapeKey,
        text: &str,
        decorations: &Decorations,
        window: &mut Window,
    ) -> (Rc<DisplayMap>, Rc<Vec<Line>>) {
        if !self.stale && self.key.as_ref() == Some(&key) {
            return (self.map.clone(), self.lines.clone());
        }
        let same_style = self.key.as_ref().is_some_and(|old| old.style == key.style);
        // Only lines and widgets still present survive into the new map.
        let (mut previous, mut previous_heights) = if same_style {
            (
                std::mem::take(&mut self.by_text),
                std::mem::take(&mut self.widget_heights),
            )
        } else {
            (HashMap::new(), HashMap::new())
        };
        let mut by_text = HashMap::with_capacity(previous.len());
        let mut widget_heights = HashMap::with_capacity(previous_heights.len());

        let map = DisplayMap::decorated(text, key.marked.clone(), decorations, &key.open);
        let mut lines = Vec::with_capacity(map.lines().len());
        let mut top = px(0.);
        for display in map.lines() {
            if display.widget {
                let source = &text[display.source.clone()];
                let height = match previous_heights.remove_entry(source) {
                    Some((source, height)) => {
                        widget_heights.insert(source, height);
                        height
                    }
                    None => widget_heights
                        .get(source)
                        .copied()
                        .unwrap_or(key.line_height),
                };
                let line = Line {
                    top,
                    line_height: height,
                    shaped: WrappedLine::default(),
                    rule: false,
                    widget: true,
                };
                top += line.height();
                lines.push(line);
                continue;
            }
            let (text, runs, heading) = (&display.text, &display.runs, display.heading);
            let hash = text_hash(text, runs, heading);
            let is_hit = |shaped: &Shaped| {
                shaped.text == *text && shaped.runs == *runs && shaped.heading == heading
            };
            let shaped = if let Some(shaped) = by_text.get(&hash).filter(|s| is_hit(s)) {
                WrappedLine::clone(&shaped.line)
            } else {
                let line = previous
                    .remove(&hash)
                    .filter(is_hit)
                    .map(|shaped| shaped.line)
                    .unwrap_or_else(|| shape(text, runs, heading, &key.style, window));
                // On a hash collision the later line wins; the earlier
                // one is just shaped again next time.
                let shaped = Shaped {
                    text: text.clone(),
                    runs: runs.clone(),
                    heading,
                    line: line.clone(),
                };
                by_text.insert(hash, shaped);
                line
            };
            let line = Line {
                top,
                line_height: key.line_height * scale(heading),
                shaped,
                rule: display.rule,
                widget: false,
            };
            top += line.height();
            lines.push(line);
        }

        self.key = Some(key);
        self.stale = false;
        self.by_text = by_text;
        self.widget_heights = widget_heights;
        self.map = Rc::new(map);
        self.lines = Rc::new(lines);
        (self.map.clone(), self.lines.clone())
    }
}

impl ShapeCache {
    /// The measured height of the widget showing `source`, if any.
    pub fn widget_height(&self, source: &str) -> Option<Pixels> {
        self.widget_heights.get(source).copied()
    }

    /// Records the height of the widget showing `source`; returns whether
    /// it changed, so the lines have to be laid out again.
    pub fn set_widget_height(&mut self, source: &str, height: Pixels) -> bool {
        if self.widget_height(source) == Some(height) {
            return false;
        }
        self.widget_heights.insert(source.to_string(), height);
        self.stale = true;
        true
    }
}

/// Shapes one display line (no `\n`), soft-wrapped to the style's width,
/// larger if it belongs to a heading.
fn shape(
    text: &str,
    runs: &[Run],
    heading: Option<u8>,
    style: &ShapeStyle,
    window: &mut Window,
) -> WrappedLine {
    let runs: Vec<TextRun> = runs
        .iter()
        .map(|run| {
            let mut font = style.font.clone();
            if run.style.monospace {
                font.family = markdown_gpui::MONO.into();
            }
            if run.style.bold {
                font.weight = FontWeight::BOLD;
            }
            if run.style.italic {
                font.style = FontStyle::Italic;
            }
            let color: Hsla = match run.style.color {
                TextColor::Text => style.color,
                TextColor::Link => rgb(theme::ACCENT).into(),
                TextColor::Muted => rgb(theme::TEXT_MUTED).into(),
                TextColor::Syntax(syntax) => rgb(theme::syntax(syntax)).into(),
            };
            TextRun {
                len: run.len,
                font,
                color,
                background_color: run.style.code_background.then(|| rgb(theme::BORDER).into()),
                underline: match run.style.problem {
                    Some(problem) => Some(UnderlineStyle {
                        color: Some(
                            rgb(match problem {
                                Problem::Error => theme::ERROR,
                                Problem::Warning => theme::ACCENT,
                            })
                            .into(),
                        ),
                        thickness: px(1.),
                        wavy: true,
                    }),
                    None => run.style.underline.then_some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                },
                strikethrough: run.style.strikethrough.then_some(StrikethroughStyle {
                    color: Some(color),
                    thickness: px(1.),
                }),
            }
        })
        .collect();
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            style.font_size * scale(heading),
            &runs,
            Some(style.width),
            None,
        )
        .ok()
        .and_then(|lines| lines.into_iter().next())
        .unwrap_or_default()
}
