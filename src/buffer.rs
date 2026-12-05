//! The editor's data model, free of GPUI: text, selection, IME composition
//! and cursor movement over byte offsets.
//!
//! All text changes go through [`Buffer::edit`]; that is the hook for an
//! undo stack later. The text never contains `\r`: line endings are
//! normalized on the way in and restored on the way out
//! ([`Buffer::file_contents`]).

use std::{
    borrow::Cow,
    hash::{DefaultHasher, Hash as _, Hasher as _},
    ops::Range,
};

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};

/// How lines ended in the file the buffer was loaded from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    /// The style of the first line break in `text`; `Lf` if there is none.
    fn detect(text: &str) -> Self {
        match text.find('\n') {
            Some(i) if text[..i].ends_with('\r') => Self::CrLf,
            _ => Self::Lf,
        }
    }
}

/// Cursor movements that need nothing but the text. Vertical movement
/// depends on the layout and lives in the editor view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocumentStart,
    DocumentEnd,
}

/// Identifies a text cheaply enough to compare after every edit: the
/// length rules out almost everything, the hash the rest.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    len: usize,
    hash: u64,
}

impl Fingerprint {
    fn of(text: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        Self {
            len: text.len(),
            hash: hasher.finish(),
        }
    }

    /// Whether `text` is (with overwhelming probability) the fingerprinted
    /// one. Only hashes when the lengths agree.
    fn matches(&self, text: &str) -> bool {
        text.len() == self.len && Self::of(text) == *self
    }
}

impl Default for Fingerprint {
    fn default() -> Self {
        Self::of("")
    }
}

#[derive(Default)]
pub struct Buffer {
    text: String,
    /// Byte range into `text`; empty when there is just a cursor.
    selection: Range<usize>,
    /// Whether the cursor sits at the start of `selection`.
    reversed: bool,
    /// Text being composed by an IME, shown underlined.
    marked: Option<Range<usize>>,
    line_ending: LineEnding,
    /// Bumped on every change to the text, so observers can tell edits
    /// from cursor movement.
    revision: u64,
    /// The text as of the last load or save.
    saved: Fingerprint,
    /// The text differs from `saved`. Typing something and deleting it
    /// again makes the buffer clean again.
    dirty: bool,
}

impl Buffer {
    /// A buffer holding `contents` as read from a file: line endings are
    /// normalized to `\n` and the original style is remembered.
    pub fn from_file(contents: &str) -> Self {
        let text = normalize_newlines(contents).into_owned();
        Self {
            line_ending: LineEnding::detect(contents),
            saved: Fingerprint::of(&text),
            text,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text as it should be written to disk, with the line endings the
    /// file had.
    pub fn file_contents(&self) -> Cow<'_, str> {
        match self.line_ending {
            LineEnding::Lf => Cow::Borrowed(&self.text),
            LineEnding::CrLf => Cow::Owned(self.text.replace('\n', "\r\n")),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Records that the current text is what's on disk.
    pub fn mark_saved(&mut self) {
        self.saved = Fingerprint::of(&self.text);
        self.dirty = false;
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn is_reversed(&self) -> bool {
        self.reversed
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.clone()]
    }

    /// The end of the selection that moves.
    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    // --- Editing -----------------------------------------------------------

    /// Replaces `range` with `new_text` and puts the cursor after it. The
    /// only place the text changes.
    pub fn edit(&mut self, range: Range<usize>, new_text: &str) {
        let new_text = normalize_newlines(new_text);
        self.text.replace_range(range.clone(), &new_text);
        self.revision += 1;
        self.dirty = !self.saved.matches(&self.text);
        self.marked = None;
        self.collapse_to(range.start + new_text.len());
    }

    /// Replaces `range`, or else the IME composition, or else the selection.
    pub fn replace(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let range = self.target(range);
        self.edit(range, new_text);
    }

    /// Like [`Self::replace`], but marks the new text as an IME composition.
    /// `selected` is relative to `new_text`; `None` puts the cursor at its
    /// end.
    pub fn replace_and_mark(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        selected: Option<Range<usize>>,
    ) {
        let range = self.target(range);
        let start = range.start;
        self.edit(range, new_text);
        let end = self.selection.end;
        self.marked = (end > start).then_some(start..end);
        let len = end - start;
        if let Some(selected) = selected {
            let clamp = |offset: usize| start + offset.min(len);
            self.selection = clamp(selected.start)..clamp(selected.end);
            self.reversed = false;
        }
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// Inserts `text` over the selection (or composition).
    pub fn insert(&mut self, text: &str) {
        self.replace(None, text);
    }

    /// Deletes the selection, or else the grapheme before the cursor.
    pub fn backspace(&mut self) {
        if self.selection.is_empty() {
            self.select_to(self.previous_boundary(self.cursor()));
        }
        self.replace(None, "");
    }

    /// Deletes the selection, or else the grapheme after the cursor.
    pub fn delete(&mut self) {
        if self.selection.is_empty() {
            self.select_to(self.next_boundary(self.cursor()));
        }
        self.replace(None, "");
    }

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone())
    }

    // --- Selection -----------------------------------------------------------

    /// Applies `motion`; with `extend` the selection grows instead of
    /// collapsing.
    pub fn motion(&mut self, motion: Motion, extend: bool) {
        let cursor = self.cursor();
        // Plain left/right on a selection just collapse it to that side.
        if !extend && !self.selection.is_empty() {
            match motion {
                Motion::Left => return self.collapse_to(self.selection.start),
                Motion::Right => return self.collapse_to(self.selection.end),
                _ => {}
            }
        }
        let target = match motion {
            Motion::Left => self.previous_boundary(cursor),
            Motion::Right => self.next_boundary(cursor),
            Motion::WordLeft => self.previous_word_start(cursor),
            Motion::WordRight => self.next_word_end(cursor),
            Motion::LineStart => self.line_start(cursor),
            Motion::LineEnd => self.line_end(cursor),
            Motion::DocumentStart => 0,
            Motion::DocumentEnd => self.text.len(),
        };
        self.move_to(target, extend);
    }

    /// Moves the cursor to `offset`, extending the selection if asked.
    pub fn move_to(&mut self, offset: usize, extend: bool) {
        let offset = self.clamp(offset);
        if extend {
            self.select_to(offset);
        } else {
            self.collapse_to(offset);
        }
    }

    pub fn select_all(&mut self) {
        self.collapse_to(0);
        self.select_to(self.text.len());
    }

    fn collapse_to(&mut self, offset: usize) {
        self.selection = offset..offset;
        self.reversed = false;
    }

    fn select_to(&mut self, offset: usize) {
        if self.reversed {
            self.selection.start = offset;
        } else {
            self.selection.end = offset;
        }
        if self.selection.end < self.selection.start {
            self.reversed = !self.reversed;
            self.selection = self.selection.end..self.selection.start;
        }
    }

    /// `offset` limited to the text and moved back onto a char boundary.
    fn clamp(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    // --- Offsets ---------------------------------------------------------------

    /// Looks only at the text around `offset`, not from the file start.
    fn previous_boundary(&self, offset: usize) -> usize {
        GraphemeCursor::new(offset, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        GraphemeCursor::new(offset, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    /// Start of the word before `offset`. Words never span a line break,
    /// so the search goes line by line backwards instead of from the start
    /// of the file.
    fn previous_word_start(&self, mut offset: usize) -> usize {
        loop {
            let start = self.line_start(offset);
            if let Some((i, _)) = self.text[start..offset]
                .split_word_bound_indices()
                .rev()
                .find(|(_, word)| !word.trim().is_empty())
            {
                return start + i;
            }
            if start == 0 {
                return 0;
            }
            offset = start - 1;
        }
    }

    /// End of the word after `offset`, searched line by line forwards.
    fn next_word_end(&self, mut offset: usize) -> usize {
        loop {
            let end = self.line_end(offset);
            if let Some((i, word)) = self.text[offset..end]
                .split_word_bound_indices()
                .find(|(_, word)| !word.trim().is_empty())
            {
                return offset + i + word.len();
            }
            if end == self.text.len() {
                return end;
            }
            offset = end + 1;
        }
    }

    fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |i| offset + i)
    }
}

/// `\r\n` and lone `\r` become `\n`.
fn normalize_newlines(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, cursor: usize) -> Buffer {
        let mut buffer = Buffer::from_file(text);
        buffer.move_to(cursor, false);
        buffer
    }

    #[test]
    fn crlf_is_normalized_and_restored() {
        let mut buffer = Buffer::from_file("a\r\nb\r\n");
        assert_eq!(buffer.text(), "a\nb\n");
        buffer.move_to(1, false);
        buffer.insert("x\r\ny");
        assert_eq!(buffer.text(), "ax\ny\nb\n");
        assert_eq!(buffer.file_contents(), "ax\r\ny\r\nb\r\n");

        let lf = Buffer::from_file("a\nb");
        assert_eq!(lf.file_contents(), "a\nb");
    }

    #[test]
    fn undoing_an_edit_by_hand_makes_the_buffer_clean() {
        // An empty (new or untitled) file: type, delete again.
        let mut buffer = Buffer::default();
        buffer.insert("ab");
        assert!(buffer.is_dirty());
        buffer.backspace();
        assert!(buffer.is_dirty());
        buffer.backspace();
        assert!(!buffer.is_dirty());

        // Same in a file with content, and after a save.
        let mut buffer = at("text", 4);
        buffer.insert("!");
        buffer.backspace();
        assert!(!buffer.is_dirty());
        buffer.insert("!");
        buffer.mark_saved();
        buffer.backspace();
        assert!(buffer.is_dirty(), "differs from the saved text now");
        buffer.insert("!");
        assert!(!buffer.is_dirty());

        // Same length, different text.
        let mut buffer = at("ab", 0);
        buffer.select_all();
        buffer.insert("xy");
        assert!(buffer.is_dirty());
    }

    #[test]
    fn dirty_after_edits_until_saved() {
        let mut buffer = Buffer::from_file("abc");
        assert!(!buffer.is_dirty());
        buffer.insert("x");
        assert!(buffer.is_dirty());
        buffer.mark_saved();
        assert!(!buffer.is_dirty());
        buffer.motion(Motion::Left, false);
        assert!(!buffer.is_dirty(), "moving the cursor is no edit");
    }

    #[test]
    fn backspace_and_delete_respect_graphemes() {
        // "e" + combining acute accent is one grapheme of three bytes.
        let mut buffer = at("ae\u{301}b", 4);
        buffer.backspace();
        assert_eq!(buffer.text(), "ab");
        assert_eq!(buffer.cursor(), 1);

        let mut buffer = at("a😀b", 1);
        buffer.delete();
        assert_eq!(buffer.text(), "ab");

        let mut buffer = at("ab", 0);
        buffer.backspace();
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn backspace_deletes_selection() {
        let mut buffer = at("hello world", 0);
        buffer.motion(Motion::WordRight, true);
        buffer.backspace();
        assert_eq!(buffer.text(), " world");
    }

    #[test]
    fn left_right_collapse_a_selection() {
        let mut buffer = at("abcd", 1);
        buffer.move_to(3, true);
        buffer.motion(Motion::Left, false);
        assert_eq!(buffer.selection(), 1..1);

        buffer.move_to(3, true);
        buffer.motion(Motion::Right, false);
        assert_eq!(buffer.selection(), 3..3);
    }

    #[test]
    fn selection_flips_when_crossing_the_anchor() {
        let mut buffer = at("abcd", 2);
        buffer.motion(Motion::Right, true);
        assert_eq!((buffer.selection(), buffer.is_reversed()), (2..3, false));
        buffer.motion(Motion::Left, true);
        buffer.motion(Motion::Left, true);
        assert_eq!((buffer.selection(), buffer.is_reversed()), (1..2, true));
        assert_eq!(buffer.cursor(), 1);
    }

    #[test]
    fn word_motions_cross_lines_and_skip_whitespace() {
        let text = "foo bar\n\n  baz";
        let mut buffer = at(text, text.len());
        buffer.motion(Motion::WordLeft, false);
        assert_eq!(buffer.cursor(), 11);
        buffer.motion(Motion::WordLeft, false);
        assert_eq!(buffer.cursor(), 4);
        buffer.motion(Motion::WordLeft, false);
        assert_eq!(buffer.cursor(), 0);
        buffer.motion(Motion::WordLeft, false);
        assert_eq!(buffer.cursor(), 0);

        buffer.motion(Motion::WordRight, false);
        assert_eq!(buffer.cursor(), 3);
        buffer.motion(Motion::WordRight, false);
        assert_eq!(buffer.cursor(), 7);
        buffer.motion(Motion::WordRight, false);
        assert_eq!(buffer.cursor(), text.len());
    }

    #[test]
    fn line_and_document_motions() {
        let mut buffer = at("ab\ncd\nef", 4);
        buffer.motion(Motion::LineStart, false);
        assert_eq!(buffer.cursor(), 3);
        buffer.motion(Motion::LineEnd, true);
        assert_eq!(buffer.selected_text(), "cd");
        buffer.motion(Motion::DocumentEnd, false);
        assert_eq!(buffer.cursor(), 8);
        buffer.motion(Motion::DocumentStart, false);
        assert_eq!(buffer.cursor(), 0);
        buffer.select_all();
        assert_eq!(buffer.selected_text(), "ab\ncd\nef");
    }

    #[test]
    fn ime_composition_replaces_itself() {
        let mut buffer = at("ab", 1);
        buffer.replace_and_mark(None, "k", None);
        assert_eq!(buffer.text(), "akb");
        assert_eq!(buffer.marked(), Some(1..2));

        // The next composition step replaces the marked text.
        buffer.replace_and_mark(None, "かな", Some(0..3));
        assert_eq!(buffer.text(), "aかなb");
        assert_eq!(buffer.marked(), Some(1..7));
        assert_eq!(buffer.selection(), 1..4);

        // Committing replaces the composition and unmarks.
        buffer.replace(None, "仮名");
        assert_eq!(buffer.text(), "a仮名b");
        assert_eq!(buffer.marked(), None);
        assert_eq!(buffer.cursor(), 7);
    }

    #[test]
    fn empty_composition_removes_marked_text() {
        let mut buffer = at("ab", 1);
        buffer.replace_and_mark(None, "x", None);
        buffer.replace_and_mark(None, "", None);
        assert_eq!(buffer.text(), "ab");
        assert_eq!(buffer.marked(), None);
    }

    #[test]
    fn move_to_clamps_into_the_text() {
        let mut buffer = at("ä", 0);
        buffer.move_to(1, false);
        assert_eq!(buffer.cursor(), 0);
        buffer.move_to(99, false);
        assert_eq!(buffer.cursor(), 2);
    }
}
