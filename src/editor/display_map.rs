//! What the editor shows for the buffer's text, line by line, and how
//! offsets map between the two.
//!
//! The buffer stays the only data model. The display map sits between it
//! and the layout: every source line becomes one display line with its own
//! text and style runs, and offsets are translated between the source
//! (byte offsets into the buffer) and the display (line plus byte column
//! into that line's display text).
//!
//! [Decorations](super::decoration) style parts of a line and hide or
//! replace the markers of closed nodes; a replaced marker becomes an atomic
//! chunk, which the cursor can't enter. A closed widget node becomes one
//! display line for all its source lines, shown as a widget; all of it is
//! one atomic chunk. Without decorations every offset maps to itself.

use std::ops::Range;

use super::decoration::{Decorations, Problem, Style, Syntax};

/// A position in the display: a line and a byte column into its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DisplayPoint {
    pub line: usize,
    pub column: usize,
}

/// How a run of display text is drawn, on top of the editor's base style.
/// Hashable, so shaped lines can be cached by text plus style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RunStyle {
    /// Underlined: links, and text an IME is composing.
    pub underline: bool,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub monospace: bool,
    /// On the inline code background.
    pub code_background: bool,
    pub color: TextColor,
    /// Underlined with a wavy line.
    pub problem: Option<Problem>,
}

/// The color of a run. Where styles overlap, the later variant wins: a
/// link's dimmed `](url)` marker is muted, not link-colored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TextColor {
    #[default]
    Text,
    Syntax(Syntax),
    Link,
    Muted,
}

impl RunStyle {
    fn apply(&mut self, style: Style) {
        match style {
            Style::Bold | Style::Heading(_) => self.bold = true,
            Style::Rule => {}
            Style::Italic => self.italic = true,
            Style::Strikethrough => self.strikethrough = true,
            Style::Monospace => self.monospace = true,
            Style::Code => {
                self.monospace = true;
                self.code_background = true;
            }
            Style::Muted => self.color = self.color.max(TextColor::Muted),
            Style::Link => {
                self.color = self.color.max(TextColor::Link);
                self.underline = true;
            }
            Style::Problem(problem) => {
                self.problem = Some(self.problem.map_or(problem, |p| p.min(problem)));
            }
            // Applied outer to inner, so the inner highlight wins.
            Style::Syntax(syntax) => {
                if matches!(self.color, TextColor::Text | TextColor::Syntax(_)) {
                    self.color = TextColor::Syntax(syntax);
                }
            }
        }
    }
}

/// `len` bytes of display text drawn with `style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Run {
    pub len: usize,
    pub style: RunStyle,
}

/// How offsets inside a [`Chunk`] map between source and display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChunkKind {
    /// Source text shown as it is: offsets map one to one.
    Text,
    /// Source text hidden or shown as something else (`**` → nothing,
    /// `...` → `…`): offsets inside snap to its ends. Said explicitly
    /// rather than inferred from the lengths, since a replacement can have
    /// the same byte length as its source.
    Atomic,
}

/// A stretch of a line that maps source to display text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chunk {
    source: Range<usize>,
    display: Range<usize>,
    kind: ChunkKind,
}

/// One line of the display.
#[derive(Debug, PartialEq, Eq)]
pub struct DisplayLine {
    /// The line in the buffer, without its `\n`; for a widget, all its
    /// lines.
    pub source: Range<usize>,
    /// What is shown for it.
    pub text: String,
    /// Style runs covering `text` exactly; never empty for non-empty text.
    pub runs: Vec<Run>,
    /// The line belongs to a heading of this level, shown larger.
    pub heading: Option<u8>,
    /// The line is drawn as a horizontal rule.
    pub rule: bool,
    /// The line is a widget drawn from its source; its text is empty.
    pub widget: bool,
    /// Sorted, gapless, covering both `source` and `text`; never empty.
    chunks: Vec<Chunk>,
}

impl DisplayLine {
    /// Panics if the line breaks its invariants; `source_text` is the
    /// buffer's whole text. Only run in debug builds and tests.
    fn check(&self, source_text: &str) {
        let total: usize = self.runs.iter().map(|run| run.len).sum();
        assert_eq!(total, self.text.len(), "runs cover the text");
        let (mut source, mut display) = (self.source.start, 0);
        for chunk in &self.chunks {
            assert_eq!((chunk.source.start, chunk.display.start), (source, display));
            if chunk.kind == ChunkKind::Text {
                assert_eq!(
                    source_text[chunk.source.clone()],
                    self.text[chunk.display.clone()],
                    "text chunks show their source"
                );
            }
            assert!(source_text.is_char_boundary(chunk.source.end));
            assert!(self.text.is_char_boundary(chunk.display.end));
            (source, display) = (chunk.source.end, chunk.display.end);
        }
        assert_eq!((source, display), (self.source.end, self.text.len()));
    }

    /// The display column for a source offset inside (or at the ends of)
    /// this line.
    fn column_for_offset(&self, offset: usize) -> usize {
        let offset = offset.clamp(self.source.start, self.source.end);
        let ix = self
            .chunks
            .partition_point(|chunk| chunk.source.end < offset)
            .min(self.chunks.len() - 1);
        let chunk = &self.chunks[ix];
        if chunk.kind == ChunkKind::Text {
            chunk.display.start + (offset - chunk.source.start)
        } else if offset == chunk.source.end {
            chunk.display.end
        } else {
            chunk.display.start
        }
    }

    /// The source offset for a display column; columns inside an atomic
    /// chunk go to whichever end is closer, the start on a tie. Where
    /// chunks meet, text wins over an atomic chunk, and the text starting
    /// at the column over the text ending there: in `a **b**` shown as
    /// `a b`, the column before `b` is the offset before `b`.
    fn offset_for_column(&self, column: usize) -> usize {
        let column = column.min(self.text.len());
        let first = self
            .chunks
            .partition_point(|chunk| chunk.display.end < column)
            .min(self.chunks.len() - 1);
        let touching = &self.chunks[first..];
        let chunk = touching
            .iter()
            .take_while(|chunk| chunk.display.start <= column)
            .filter(|chunk| chunk.kind == ChunkKind::Text)
            .last()
            .unwrap_or(&touching[0]);
        if chunk.kind == ChunkKind::Text {
            chunk.source.start + (column - chunk.display.start)
        } else if column - chunk.display.start > chunk.display.end - column {
            chunk.source.end
        } else {
            chunk.source.start
        }
    }
}

/// The whole display: one [`DisplayLine`] per `\n`-separated source line.
#[derive(Debug, PartialEq, Eq)]
pub struct DisplayMap {
    /// Never empty: an empty text has one empty line.
    lines: Vec<DisplayLine>,
}

impl DisplayMap {
    /// The display for `text` without decorations. `marked` is the range
    /// an IME is composing, shown underlined.
    #[cfg(test)]
    pub fn new(text: &str, marked: Option<Range<usize>>) -> Self {
        Self::decorated(text, marked, &Decorations::default(), &[])
    }

    /// The display for `text` with `decorations`, of which the nodes
    /// `open` (sorted indices) show their markers.
    pub fn decorated(
        text: &str,
        marked: Option<Range<usize>>,
        decorations: &Decorations,
        open: &[usize],
    ) -> Self {
        let (mut replacements, mut spans, mut widgets) = (Vec::new(), Vec::new(), Vec::new());
        for (ix, node) in decorations.nodes.iter().enumerate() {
            let is_open = open.binary_search(&ix).is_ok();
            if node.widget && !is_open {
                widgets.push(node.range.clone());
            }
            // An open rule shows its `---` instead of the line.
            spans.extend(
                node.styles
                    .iter()
                    .filter(|(_, style)| !(is_open && *style == Style::Rule))
                    .cloned(),
            );
            for marker in &node.markers {
                spans.push((marker.range.clone(), Style::Muted));
                if let Some(shown_as) = marker.shown_as.as_deref().filter(|_| !is_open) {
                    replacements.push((marker.range.clone(), shown_as));
                }
            }
        }
        replacements.sort_by_key(|(range, _)| range.start);
        spans.sort_by_key(|(range, _)| range.start);
        // Overlapping replacements are a decorator bug; drop the later one
        // rather than show garbage.
        let mut end = 0;
        replacements.retain(|(range, _)| {
            let valid = range.start >= end
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
                && !text[range.clone()].contains('\n');
            debug_assert!(valid, "bad replacement {range:?}");
            if valid {
                end = range.end;
            }
            valid
        });
        widgets.sort_by_key(|range| range.start);
        let mut end = 0;
        widgets.retain(|range| {
            let valid = range.start >= end
                && range.end <= text.len()
                && (range.start == 0 || text[..range.start].ends_with('\n'))
                && (range.end == text.len() || text[range.end..].starts_with('\n'));
            debug_assert!(valid, "bad widget {range:?}");
            if valid {
                end = range.end + 1;
            }
            valid
        });

        let mut lines = Vec::new();
        let (mut replacement, mut span, mut widget) = (0, 0, 0);
        let mut spanning: Vec<(Range<usize>, Style)> = Vec::new();
        let mut start = 0;
        // The end of the widget the lines up to it belong to.
        let mut in_widget = None;
        for line_text in text.split('\n') {
            let source = start..start + line_text.len();
            start = source.end + 1;

            if in_widget.is_some_and(|end| source.start <= end) {
                continue;
            }
            if let Some(range) = widgets.get(widget).filter(|r| r.start == source.start) {
                while replacements
                    .get(replacement)
                    .is_some_and(|(r, _)| r.end <= range.end)
                {
                    replacement += 1;
                }
                lines.push(DisplayLine::widget(range.clone()));
                in_widget = Some(range.end);
                widget += 1;
                continue;
            }

            let first = replacement;
            while replacements
                .get(replacement)
                .is_some_and(|(range, _)| range.end <= source.end)
            {
                replacement += 1;
            }
            let mut line =
                DisplayLine::with_replacements(text, &source, &replacements[first..replacement]);

            spanning.retain(|(range, _)| range.end > source.start);
            while let Some((range, style)) = spans.get(span).filter(|(r, _)| r.start <= source.end)
            {
                spanning.push((range.clone(), *style));
                span += 1;
            }
            line.heading = spanning.iter().find_map(|(range, style)| match style {
                Style::Heading(level) if range.start <= source.end && range.end > source.start => {
                    Some(*level)
                }
                _ => None,
            });
            line.rule = spanning.iter().any(|(range, style)| {
                *style == Style::Rule && range.start <= source.end && range.end > source.start
            });
            line.runs = line.runs(&spanning, marked.as_ref());
            lines.push(line);
        }
        if cfg!(debug_assertions) {
            lines.iter().for_each(|line| line.check(text));
        }
        Self { lines }
    }

    pub fn lines(&self) -> &[DisplayLine] {
        &self.lines
    }

    /// Where the source `offset` is shown.
    pub fn to_display(&self, offset: usize) -> DisplayPoint {
        let line = self
            .lines
            .partition_point(|line| line.source.start <= offset)
            .saturating_sub(1);
        DisplayPoint {
            line,
            column: self.lines[line].column_for_offset(offset),
        }
    }

    /// The source offset shown at `point`; out-of-range points are clamped
    /// to the display.
    pub fn to_source(&self, point: DisplayPoint) -> usize {
        let line = &self.lines[point.line.min(self.lines.len() - 1)];
        line.offset_for_column(point.column)
    }
}

impl Default for DisplayMap {
    fn default() -> Self {
        Self::decorated("", None, &Decorations::default(), &[])
    }
}

impl DisplayLine {
    /// The line at `source` in `text`, with `replacements` (sorted, inside
    /// the line) shown instead of their source. Runs are left empty.
    fn with_replacements(
        text: &str,
        source: &Range<usize>,
        replacements: &[(Range<usize>, &str)],
    ) -> Self {
        let mut shown = String::new();
        let mut chunks = Vec::new();
        let mut at = source.start;
        let text_chunk = |range: Range<usize>, shown: &mut String, chunks: &mut Vec<Chunk>| {
            let display = shown.len()..shown.len() + range.len();
            shown.push_str(&text[range.clone()]);
            chunks.push(Chunk {
                source: range,
                display,
                kind: ChunkKind::Text,
            });
        };
        for (range, replacement) in replacements {
            if range.start > at {
                text_chunk(at..range.start, &mut shown, &mut chunks);
            }
            let display = shown.len()..shown.len() + replacement.len();
            shown.push_str(replacement);
            chunks.push(Chunk {
                source: range.clone(),
                display,
                kind: ChunkKind::Atomic,
            });
            at = range.end;
        }
        if at < source.end || chunks.is_empty() {
            text_chunk(at..source.end, &mut shown, &mut chunks);
        }
        Self {
            source: source.clone(),
            text: shown,
            runs: Vec::new(),
            heading: None,
            rule: false,
            widget: false,
            chunks,
        }
    }

    /// The widget for the source lines at `source`.
    fn widget(source: Range<usize>) -> Self {
        Self {
            text: String::new(),
            runs: vec![Run {
                len: 0,
                style: RunStyle::default(),
            }],
            heading: None,
            rule: false,
            widget: true,
            chunks: vec![Chunk {
                source: source.clone(),
                display: 0..0,
                kind: ChunkKind::Atomic,
            }],
            source,
        }
    }

    /// Style runs for the line from `spans` (source ranges, possibly
    /// reaching beyond the line) and the IME's `marked` range.
    fn runs(&self, spans: &[(Range<usize>, Style)], marked: Option<&Range<usize>>) -> Vec<Run> {
        let clip = |range: &Range<usize>| -> Option<Range<usize>> {
            let start = range.start.max(self.source.start);
            let end = range.end.min(self.source.end);
            (start < end).then(|| self.column_for_offset(start)..self.column_for_offset(end))
        };
        // Display ranges with how they change the style.
        let mut styled: Vec<(Range<usize>, Option<Style>)> = spans
            .iter()
            .filter_map(|(range, style)| Some((clip(range)?, Some(*style))))
            .collect();
        // `None`: underlined as an IME composition.
        styled.extend(marked.and_then(clip).map(|range| (range, None)));

        let mut bounds: Vec<usize> = styled
            .iter()
            .flat_map(|(range, _)| [range.start, range.end])
            .chain([0, self.text.len()])
            .collect();
        bounds.sort_unstable();
        bounds.dedup();

        let mut runs: Vec<Run> = Vec::new();
        for pair in bounds.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            let mut style = RunStyle::default();
            for (range, change) in &styled {
                if range.start <= start && end <= range.end {
                    match change {
                        Some(change) => style.apply(*change),
                        None => style.underline = true,
                    }
                }
            }
            match runs.last_mut() {
                Some(last) if last.style == style => last.len += end - start,
                _ => runs.push(Run {
                    len: end - start,
                    style,
                }),
            }
        }
        if runs.is_empty() {
            runs.push(Run {
                len: 0,
                style: RunStyle::default(),
            });
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(line: usize, column: usize) -> DisplayPoint {
        DisplayPoint { line, column }
    }

    #[test]
    fn every_source_line_is_a_display_line() {
        let map = DisplayMap::new("ab\n\ncd", None);
        let lines: Vec<_> = map
            .lines()
            .iter()
            .map(|line| (line.source.clone(), line.text.as_str()))
            .collect();
        assert_eq!(lines, [(0..2, "ab"), (3..3, ""), (4..6, "cd")]);
    }

    #[test]
    fn an_empty_text_has_one_empty_line() {
        let map = DisplayMap::new("", None);
        assert_eq!(map.lines().len(), 1);
        assert_eq!(map.to_display(0), point(0, 0));
        assert_eq!(map.to_source(point(0, 0)), 0);
    }

    #[test]
    fn offsets_map_to_themselves_and_back() {
        let text = "héllo\nwörld\n\nend";
        let map = DisplayMap::new(text, None);
        for offset in (0..=text.len()).filter(|&o| text.is_char_boundary(o)) {
            let display = map.to_display(offset);
            assert_eq!(map.to_source(display), offset, "round trip of {offset}");
        }
        assert_eq!(map.to_display(0), point(0, 0));
        assert_eq!(map.to_display(6), point(0, 6), "end of the first line");
        assert_eq!(map.to_display(7), point(1, 0), "after the newline");
        assert_eq!(map.to_display(14), point(2, 0), "the empty line");
        assert_eq!(map.to_display(text.len()), point(3, 3));
    }

    #[test]
    fn display_points_outside_the_text_are_clamped() {
        let map = DisplayMap::new("ab\ncd", None);
        assert_eq!(map.to_source(point(0, 10)), 2, "past the line end");
        assert_eq!(map.to_source(point(9, 1)), 4, "past the last line");
    }

    #[test]
    fn marked_text_is_underlined_per_line() {
        let map = DisplayMap::new("abc\ndef", Some(1..6));
        let underlined = |line: &DisplayLine| -> Vec<(usize, bool)> {
            line.runs
                .iter()
                .map(|run| (run.len, run.style.underline))
                .collect()
        };
        assert_eq!(underlined(&map.lines()[0]), [(1, false), (2, true)]);
        assert_eq!(underlined(&map.lines()[1]), [(2, true), (1, false)]);
    }

    #[test]
    fn runs_cover_the_whole_line() {
        for (text, marked) in [("", None), ("abc", None), ("abc", Some(0..3))] {
            let map = DisplayMap::new(text, marked);
            let line = &map.lines()[0];
            let total: usize = line.runs.iter().map(|run| run.len).sum();
            assert_eq!(total, line.text.len());
        }
    }

    /// A line showing `source` (all of the buffer) through `chunks`:
    /// source ranges with what is shown for them.
    fn decorated(source: &str, chunks: &[(Range<usize>, &str, ChunkKind)]) -> DisplayLine {
        let mut text = String::new();
        let chunks = chunks
            .iter()
            .map(|(range, shown, kind)| {
                let display = text.len()..text.len() + shown.len();
                text.push_str(shown);
                Chunk {
                    source: range.clone(),
                    display,
                    kind: *kind,
                }
            })
            .collect();
        let line = DisplayLine {
            source: 0..source.len(),
            runs: vec![Run {
                len: text.len(),
                style: RunStyle::default(),
            }],
            heading: None,
            rule: false,
            widget: false,
            text,
            chunks,
        };
        line.check(source);
        line
    }

    use ChunkKind::{Atomic, Text};

    #[test]
    fn hidden_chunks_snap_to_their_ends() {
        // "**a**" shown as "a": the markers are atomic and hidden.
        let line = decorated(
            "**a**",
            &[(0..2, "", Atomic), (2..3, "a", Text), (3..5, "", Atomic)],
        );
        assert_eq!(line.column_for_offset(1), 0, "inside the opening marker");
        assert_eq!(line.column_for_offset(2), 0);
        assert_eq!(line.column_for_offset(3), 1);
        assert_eq!(line.column_for_offset(4), 1, "inside the closing marker");
        assert_eq!(line.offset_for_column(0), 2, "the text, not the marker");
        assert_eq!(line.offset_for_column(1), 3);
    }

    #[test]
    fn a_replacement_of_the_same_length_is_still_atomic() {
        // "..." and "…" are both three bytes.
        let line = decorated(
            "a...b",
            &[(0..1, "a", Text), (1..4, "…", Atomic), (4..5, "b", Text)],
        );
        assert_eq!(line.text, "a…b");
        assert_eq!(line.column_for_offset(2), 1, "not inside the `…`");
        assert_eq!(line.column_for_offset(3), 1);
        assert_eq!(line.column_for_offset(4), 4);
        assert_eq!(line.offset_for_column(1), 1);
        assert_eq!(line.offset_for_column(4), 4);
    }

    #[test]
    fn columns_inside_shown_replacements_go_to_the_closer_end() {
        // "[[note]]" shown as "note".
        let line = decorated("[[note]]", &[(0..8, "note", Atomic)]);
        assert_eq!(line.offset_for_column(0), 0);
        assert_eq!(line.offset_for_column(1), 0, "closer to the start");
        assert_eq!(line.offset_for_column(2), 0, "a tie goes to the start");
        assert_eq!(line.offset_for_column(3), 8, "closer to the end");
        assert_eq!(line.offset_for_column(4), 8);
        assert_eq!(line.column_for_offset(5), 0);
        assert_eq!(line.column_for_offset(8), 4);
    }

    #[test]
    #[should_panic(expected = "text chunks show their source")]
    fn a_text_chunk_must_show_its_source() {
        decorated("abc", &[(0..3, "xyz", Text)]);
    }

    // --- Decorations ---------------------------------------------------------

    use crate::editor::decoration::{DecoratedNode, Marker};

    /// `**b**` at 2..7 in "a **b** c": bold, with hidden markers.
    fn bold_node() -> DecoratedNode {
        let hidden = |range| Marker {
            range,
            shown_as: Some(String::new()),
        };
        DecoratedNode {
            range: 2..7,
            styles: vec![(2..7, Style::Bold)],
            markers: vec![hidden(2..4), hidden(5..7)],
            ..DecoratedNode::default()
        }
    }

    /// The line's runs as `(shown text, bold, muted)`.
    fn styled(line: &DisplayLine) -> Vec<(&str, bool, bool)> {
        let mut at = 0;
        line.runs
            .iter()
            .map(|run| {
                let text = &line.text[at..at + run.len];
                at += run.len;
                (text, run.style.bold, run.style.color == TextColor::Muted)
            })
            .collect()
    }

    #[test]
    fn a_closed_node_hides_its_markers() {
        let text = "a **b** c";
        let decorations = Decorations {
            nodes: vec![bold_node()],
        };
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let line = &map.lines()[0];
        assert_eq!(line.text, "a b c");
        assert_eq!(
            styled(line),
            [
                ("a ", false, false),
                ("b", true, false),
                (" c", false, false)
            ]
        );
        // The hidden markers can't hold the cursor: offsets inside snap
        // to the visible text.
        assert_eq!(map.to_display(3), point(0, 2));
        assert_eq!(map.to_display(4), point(0, 2));
        assert_eq!(map.to_source(point(0, 2)), 4, "the `b`, not the marker");
        assert_eq!(
            map.to_source(point(0, 3)),
            7,
            "after the closing marker: the text that starts there"
        );
        assert_eq!(map.to_display(7), point(0, 3));
    }

    #[test]
    fn an_open_node_shows_its_markers_dimmed() {
        let text = "a **b** c";
        let decorations = Decorations {
            nodes: vec![bold_node()],
        };
        let map = DisplayMap::decorated(text, None, &decorations, &[0]);
        let line = &map.lines()[0];
        assert_eq!(line.text, text);
        assert_eq!(
            styled(line),
            [
                ("a ", false, false),
                ("**", true, true),
                ("b", true, false),
                ("**", true, true),
                (" c", false, false)
            ]
        );
        assert_eq!(map.to_display(3), point(0, 3), "offsets map 1:1 again");
    }

    #[test]
    fn replacements_show_other_text() {
        let text = "- item
- next";
        let bullet = |start: usize| DecoratedNode {
            range: start..start + 6,
            markers: vec![Marker {
                range: start..start + 2,
                shown_as: Some("• ".into()),
            }],
            ..DecoratedNode::default()
        };
        let decorations = Decorations {
            nodes: vec![bullet(0), bullet(7)],
        };
        let map = DisplayMap::decorated(text, None, &decorations, &[1]);
        let shown: Vec<_> = map.lines().iter().map(|l| l.text.as_str()).collect();
        assert_eq!(shown, ["• item", "- next"]);
        assert_eq!(map.to_display(2), point(0, "• ".len()));
        assert_eq!(
            map.to_source(point(0, 1)),
            0,
            "inside the bullet: its start"
        );
    }

    #[test]
    fn heading_lines_know_their_level() {
        let text = "Title\n===\nbody";
        let decorations = Decorations {
            nodes: vec![DecoratedNode {
                range: 0..9,
                styles: vec![(0..9, Style::Heading(1))],
                ..DecoratedNode::default()
            }],
        };
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let levels: Vec<_> = map.lines().iter().map(|l| l.heading).collect();
        assert_eq!(levels, [Some(1), Some(1), None]);
    }

    #[test]
    fn styles_and_ime_marking_combine() {
        let text = "a **b** c";
        let decorations = Decorations {
            nodes: vec![bold_node()],
        };
        let map = DisplayMap::decorated(text, Some(0..5), &decorations, &[0]);
        let underlined: Vec<_> = map.lines()[0]
            .runs
            .iter()
            .map(|run| (run.len, run.style.underline, run.style.bold))
            .collect();
        assert_eq!(
            underlined,
            [
                (2, true, false),
                (2, true, true),
                (1, true, true),
                (2, false, true),
                (2, false, false)
            ],
            "the composition's end splits the bold run"
        );
    }

    #[test]
    fn a_closed_widget_is_one_line_for_all_its_source_lines() {
        let text = "a\n```\nx\n```\nb";
        let decorations = Decorations {
            nodes: vec![DecoratedNode {
                range: 2..11,
                widget: true,
                markers: vec![Marker {
                    range: 2..5,
                    shown_as: None,
                }],
                ..DecoratedNode::default()
            }],
        };
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let lines: Vec<_> = map
            .lines()
            .iter()
            .map(|line| (line.source.clone(), line.text.as_str(), line.widget))
            .collect();
        assert_eq!(
            lines,
            [(0..1, "a", false), (2..11, "", true), (12..13, "b", false)]
        );
        // All of it is atomic: inside goes to its start, the end stays.
        assert_eq!(map.to_display(7), point(1, 0));
        assert_eq!(map.to_display(11), point(1, 0));
        assert_eq!(map.to_source(point(1, 0)), 2);
        assert_eq!(map.to_display(12), point(2, 0));

        let open = DisplayMap::decorated(text, None, &decorations, &[0]);
        assert_eq!(open.lines().len(), 5, "open, it shows its source");
    }
}
