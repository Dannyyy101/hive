//! What the editor shows for the buffer's text, line by line, and how
//! offsets map between the two.
//!
//! The buffer stays the only data model. The display map sits between it
//! and the layout: every source line becomes one display line with its own
//! text and style runs, and offsets are translated between the source
//! (byte offsets into the buffer) and the display (line plus byte column
//! into that line's display text).
//!
//! For now every line is shown as it is, so the mapping is the identity.
//! Live editing (#35) adds decorations that hide or replace parts of a
//! line; they become atomic chunks, which the mapping below already
//! handles.

use std::ops::Range;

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
    /// Underlined, e.g. text an IME is composing.
    pub underline: bool,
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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "created by decorations from #37 on")
    )]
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
    /// The line in the buffer, without its `\n`.
    pub source: Range<usize>,
    /// What is shown for it.
    pub text: String,
    /// Style runs covering `text` exactly; never empty for non-empty text.
    pub runs: Vec<Run>,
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
    /// chunks meet, text wins over an atomic chunk.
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
            .find(|chunk| chunk.kind == ChunkKind::Text)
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
    /// The display for `text`. `marked` is the range an IME is composing,
    /// shown underlined.
    pub fn new(text: &str, marked: Option<Range<usize>>) -> Self {
        let mut lines = Vec::new();
        let mut start = 0;
        for line_text in text.split('\n') {
            let source = start..start + line_text.len();
            let display = 0..line_text.len();
            lines.push(DisplayLine {
                runs: runs(line_text.len(), marked_within(marked.as_ref(), &source)),
                text: line_text.to_string(),
                chunks: vec![Chunk {
                    source: source.clone(),
                    display,
                    kind: ChunkKind::Text,
                }],
                source,
            });
            start += line_text.len() + 1;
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
        DisplayMap::new("", None)
    }
}

/// The part of `marked` inside the line at `line`, relative to the line.
fn marked_within(marked: Option<&Range<usize>>, line: &Range<usize>) -> Option<Range<usize>> {
    let marked = marked.filter(|m| m.start < line.end && m.end > line.start)?;
    let start = marked.start.clamp(line.start, line.end) - line.start;
    let end = marked.end.clamp(line.start, line.end) - line.start;
    Some(start..end)
}

/// Style runs for a line of `len` bytes with `marked` underlined.
fn runs(len: usize, marked: Option<Range<usize>>) -> Vec<Run> {
    let plain = |len| Run {
        len,
        style: RunStyle::default(),
    };
    let Some(marked) = marked else {
        return vec![plain(len)];
    };
    let underlined = Run {
        len: marked.len(),
        style: RunStyle { underline: true },
    };
    [plain(marked.start), underlined, plain(len - marked.end)]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect()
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
}
