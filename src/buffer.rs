//! The editor's data model, free of GPUI: text, selection, IME composition
//! and cursor movement over byte offsets.
//!
//! All text changes go through one private method that records them in
//! the undo history ([`Buffer::undo`], [`Buffer::redo`]). The text never
//! contains `\r`: line endings are normalized on the way in and restored on
//! the way out ([`Buffer::file_contents`]).
//!
//! Every change to the text is also reported as an [`Edit`]
//! ([`Buffer::edits_since`]), so views can shift what they derived from an
//! older text until they catch up.

use std::{
    borrow::Cow,
    collections::VecDeque,
    hash::{DefaultHasher, Hash as _, Hasher as _},
    ops::Range,
    time::{Duration, Instant},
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Typing that pauses longer than this starts a new undo step. Shorter
/// than a thinking pause, longer than the gap between keystrokes of a slow
/// typist, so a word is not undone letter by letter.
const GROUP_TIMEOUT: Duration = Duration::from_secs(1);

/// What caused an edit; consecutive edits of the same kind can become one
/// undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    /// A single grapheme typed (possibly over a selection).
    Typing,
    /// The grapheme before the cursor deleted.
    Backspace,
    /// The grapheme after the cursor deleted.
    DeleteForward,
    /// Anything else (paste, cut, tab, IME): always its own step.
    Other,
}

/// `old` at byte `start` was replaced by `new`.
#[derive(Debug)]
struct Change {
    start: usize,
    old: String,
    new: String,
}

/// `old_len` bytes at `start` were replaced by `new_len` bytes. Its
/// offsets refer to the text as it was right before this edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub old_len: usize,
    pub new_len: usize,
}

impl Edit {
    /// Where `offset` in the text before this edit is after it. Offsets
    /// before the edit stay, offsets after it shift by the change in length,
    /// and offsets inside the replaced range move to the end of the new
    /// text.
    #[cfg_attr(not(test), expect(dead_code, reason = "used by live editing (#37)"))]
    pub fn apply(&self, offset: usize) -> usize {
        let old_end = self.start + self.old_len;
        if offset <= self.start {
            offset
        } else if offset < old_end {
            self.start + self.new_len
        } else {
            offset - self.old_len + self.new_len
        }
    }
}

/// How many edits [`Buffer::edits_since`] can go back.
const EDIT_LOG_LEN: usize = 1024;

/// The most recent edits, each with the revision it produced.
#[derive(Debug, Default)]
struct EditLog {
    edits: VecDeque<(u64, Edit)>,
    /// Edits since this revision are all still in `edits`.
    complete_since: u64,
}

impl EditLog {
    fn push(&mut self, revision: u64, edit: Edit) {
        if self.edits.len() == EDIT_LOG_LEN
            && let Some((dropped, _)) = self.edits.pop_front()
        {
            self.complete_since = dropped;
        }
        self.edits.push_back((revision, edit));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SelectionState {
    range: Range<usize>,
    reversed: bool,
}

/// One undo step: changes applied in order, and the selection around them.
#[derive(Debug)]
struct Transaction {
    changes: Vec<Change>,
    before: SelectionState,
    after: SelectionState,
    kind: EditKind,
    /// When the last change was added.
    last_edit: Instant,
    /// No more changes may be merged into this step.
    sealed: bool,
}

impl Transaction {
    fn new(before: SelectionState, kind: EditKind) -> Self {
        Self {
            changes: Vec::new(),
            after: before.clone(),
            before,
            kind,
            last_edit: Instant::now(),
            sealed: kind == EditKind::Other,
        }
    }

    /// Whether `change`, made with the selection at `before`, continues
    /// this step.
    fn continues_with(
        &self,
        kind: EditKind,
        change: &Change,
        before: &SelectionState,
        now: Instant,
    ) -> bool {
        if self.sealed
            || kind != self.kind
            || *before != self.after
            || now.saturating_duration_since(self.last_edit) > GROUP_TIMEOUT
        {
            return false;
        }
        match kind {
            // A word boundary (whitespace after non-whitespace) starts a new
            // step, so undo goes back word by word.
            EditKind::Typing => {
                let previous = self.changes.last().map_or("", |c| c.new.as_str());
                change.old.is_empty() && !(is_blank(&change.new) && !is_blank(previous))
            }
            EditKind::Backspace | EditKind::DeleteForward => true,
            EditKind::Other => false,
        }
    }
}

fn is_blank(text: &str) -> bool {
    !text.is_empty() && text.chars().all(char::is_whitespace)
}

#[derive(Debug, Default)]
struct History {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    /// An IME composition in progress. Its intermediate states are
    /// collected here and become one step once it is committed.
    composition: Option<(Transaction, Fingerprint)>,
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
    /// Boxed: it is rarely touched and would make every document large.
    history: Box<History>,
    edits: EditLog,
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

    /// The edits that turned the text at `revision` into the current one,
    /// in the order they were made; apply them one after another. `None` if
    /// `revision` is too old to be covered any more (or from the future).
    #[cfg_attr(not(test), expect(dead_code, reason = "used by live editing (#37)"))]
    pub fn edits_since(&self, revision: u64) -> Option<Vec<Edit>> {
        if revision < self.edits.complete_since || revision > self.revision {
            return None;
        }
        let first = self.edits.edits.partition_point(|(r, _)| *r <= revision);
        Some(self.edits.edits.range(first..).map(|(_, e)| *e).collect())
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

    /// Replaces `range` with `new_text` and puts the cursor after it.
    pub fn edit(&mut self, range: Range<usize>, new_text: &str) {
        let kind = if new_text.graphemes(true).count() == 1 {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.edit_as(range, new_text, kind);
        self.finish_composition();
    }

    /// Like [`Self::edit`], recorded in the history as `kind`. Every text
    /// change made by the user goes through here.
    fn edit_as(&mut self, range: Range<usize>, new_text: &str, kind: EditKind) {
        let before = self.selection_state();
        let change = Change {
            start: range.start,
            old: self.text[range.clone()].to_string(),
            new: normalize_newlines(new_text).into_owned(),
        };
        self.splice(range, &change.new);
        self.text_changed();
        self.collapse_to(change.start + change.new.len());
        self.record(change, kind, before);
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
        if self.history.composition.is_none() {
            let transaction = Transaction::new(self.selection_state(), EditKind::Other);
            self.history.composition = Some((transaction, Fingerprint::of(&self.text)));
        }
        self.edit_as(range, new_text, EditKind::Other);
        let end = self.selection.end;
        self.marked = (end > start).then_some(start..end);
        if self.marked.is_none() {
            self.finish_composition();
        }
        let len = end - start;
        if let Some(selected) = selected {
            let clamp = |offset: usize| start + offset.min(len);
            self.selection = clamp(selected.start)..clamp(selected.end);
            self.reversed = false;
        }
    }

    pub fn unmark(&mut self) {
        self.marked = None;
        self.finish_composition();
    }

    /// Inserts `text` over the selection (or composition).
    pub fn insert(&mut self, text: &str) {
        self.replace(None, text);
    }

    /// Like [`Self::insert`], but always its own undo step, even for a
    /// single character, which [`Self::insert`] would merge with typing.
    pub fn paste(&mut self, text: &str) {
        let range = self.target(None);
        self.edit_as(range, text, EditKind::Other);
        self.finish_composition();
    }

    /// Deletes the selection, or else the grapheme before the cursor.
    pub fn backspace(&mut self) {
        if self.selection.is_empty() && self.marked.is_none() {
            let cursor = self.cursor();
            let start = self.previous_boundary(cursor);
            self.edit_as(start..cursor, "", EditKind::Backspace);
        } else {
            self.replace(None, "");
        }
    }

    /// Deletes the selection, or else the grapheme after the cursor.
    pub fn delete(&mut self) {
        if self.selection.is_empty() && self.marked.is_none() {
            let cursor = self.cursor();
            let end = self.next_boundary(cursor);
            self.edit_as(cursor..end, "", EditKind::DeleteForward);
        } else {
            self.replace(None, "");
        }
    }

    /// Replaces several ranges at once (find and replace) as one undo step
    /// of its own. Ranges are offsets into the current text.
    ///
    /// Overlapping ranges or ones off char boundaries are a bug in the
    /// caller: debug builds panic, release builds skip them rather than
    /// corrupt the text.
    pub fn replace_ranges(&mut self, mut edits: Vec<(Range<usize>, String)>, cursor: AfterReplace) {
        self.finish_composition();
        edits.sort_by_key(|(range, _)| range.start);
        let mut end = 0;
        edits.retain(|(range, _)| {
            let valid = range.start >= end
                && range.start <= range.end
                && self.text.is_char_boundary(range.start)
                && self.text.is_char_boundary(range.end);
            debug_assert!(valid, "bad edit range {range:?}");
            if valid {
                end = range.end;
            }
            valid
        });

        let mut transaction = Transaction::new(self.selection_state(), EditKind::Other);
        let changes: Vec<Change> = edits
            .into_iter()
            .map(|(range, new)| Change {
                start: range.start,
                old: self.text[range].to_string(),
                new: normalize_newlines(&new).into_owned(),
            })
            .filter(|change| change.old != change.new)
            .collect();
        let Some(last) = changes.last() else {
            return;
        };
        let selection = match cursor {
            AfterReplace::CursorAfterLast => {
                // Sorted, so all other changes lie before the last one.
                let end = changes
                    .iter()
                    .map(|c| c.new.len() as isize - c.old.len() as isize)
                    .sum::<isize>()
                    .saturating_add((last.start + last.old.len()) as isize)
                    as usize;
                end..end
            }
            AfterReplace::KeepSelection => {
                shifted(&changes, self.selection.start)..shifted(&changes, self.selection.end)
            }
        };
        // Back to front, so the offsets of the ones still to come hold.
        // Undo reverts them in the opposite order, front to back.
        for change in changes.into_iter().rev() {
            self.splice(change.start..change.start + change.old.len(), &change.new);
            transaction.changes.push(change);
        }
        self.text_changed();
        self.selection = selection;
        if self.selection.is_empty() {
            self.reversed = false;
        }
        transaction.after = self.selection_state();
        self.history.redo.clear();
        self.history.undo.push(transaction);
    }

    /// Selects `range`, with the cursor at its end.
    pub fn select(&mut self, range: Range<usize>) {
        self.move_to(range.start, false);
        self.move_to(range.end, true);
    }

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone())
    }

    /// Replaces `range` in the text without touching selection or history.
    /// Callers follow up with [`Self::text_changed`], which bumps the
    /// revision this edit is logged under.
    fn splice(&mut self, range: Range<usize>, new_text: &str) {
        let edit = Edit {
            start: range.start,
            old_len: range.len(),
            new_len: new_text.len(),
        };
        self.text.replace_range(range, new_text);
        self.edits.push(self.revision + 1, edit);
        self.marked = None;
    }

    fn text_changed(&mut self) {
        self.revision += 1;
        self.dirty = !self.saved.matches(&self.text);
    }

    // --- Undo ------------------------------------------------------------------

    /// Reverts the last undo step, restoring text and selection. Returns
    /// whether there was anything to undo.
    pub fn undo(&mut self) -> bool {
        self.finish_composition();
        let Some(mut transaction) = self.history.undo.pop() else {
            return false;
        };
        for change in transaction.changes.iter().rev() {
            self.splice(change.start..change.start + change.new.len(), &change.old);
        }
        self.text_changed();
        self.restore_selection(&transaction.before);
        transaction.sealed = true;
        self.history.redo.push(transaction);
        self.seal_undo_step();
        true
    }

    /// Re-applies the last undone step. Returns whether there was one.
    pub fn redo(&mut self) -> bool {
        self.finish_composition();
        let Some(transaction) = self.history.redo.pop() else {
            return false;
        };
        for change in &transaction.changes {
            self.splice(change.start..change.start + change.old.len(), &change.new);
        }
        self.text_changed();
        self.restore_selection(&transaction.after);
        self.history.undo.push(transaction);
        true
    }

    fn record(&mut self, change: Change, kind: EditKind, before: SelectionState) {
        let after = self.selection_state();
        if let Some((composition, _)) = &mut self.history.composition {
            composition.changes.push(change);
            composition.after = after;
            return;
        }
        if change.old == change.new {
            return;
        }
        self.history.redo.clear();
        let now = Instant::now();
        let transaction = match self.history.undo.last_mut() {
            Some(last) if last.continues_with(kind, &change, &before, now) => last,
            _ => {
                self.history.undo.push(Transaction::new(before, kind));
                self.history.undo.last_mut().expect("just pushed")
            }
        };
        transaction.changes.push(change);
        transaction.after = after;
        transaction.last_edit = now;
    }

    /// Turns a pending IME composition into one undo step, unless it left
    /// the text as it was.
    fn finish_composition(&mut self) {
        let Some((mut transaction, initial)) = self.history.composition.take() else {
            return;
        };
        if initial.matches(&self.text) {
            return;
        }
        transaction.after = self.selection_state();
        self.history.redo.clear();
        self.history.undo.push(transaction);
    }

    /// The next edit starts a new undo step.
    fn seal_undo_step(&mut self) {
        self.finish_composition();
        if let Some(last) = self.history.undo.last_mut() {
            last.sealed = true;
        }
    }

    fn selection_state(&self) -> SelectionState {
        SelectionState {
            range: self.selection.clone(),
            reversed: self.reversed,
        }
    }

    fn restore_selection(&mut self, state: &SelectionState) {
        self.selection = self.clamp(state.range.start)..self.clamp(state.range.end);
        self.reversed = state.reversed;
    }

    // --- Selection -----------------------------------------------------------

    /// Applies `motion`; with `extend` the selection grows instead of
    /// collapsing.
    pub fn motion(&mut self, motion: Motion, extend: bool) {
        self.seal_undo_step();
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
        self.seal_undo_step();
        let offset = self.clamp(offset);
        if extend {
            self.select_to(offset);
        } else {
            self.collapse_to(offset);
        }
    }

    pub fn select_all(&mut self) {
        self.seal_undo_step();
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

/// Where the cursor goes after [`Buffer::replace_ranges`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterReplace {
    /// Right after the last replacement (replacing one match).
    CursorAfterLast,
    /// The selection stays on the same text, moved along with the
    /// replacements before it (replacing all matches).
    KeepSelection,
}

/// Where `offset` in the text before `changes` (sorted, applied at once)
/// ends up after them. An offset inside a replaced range moves to the end
/// of its replacement.
fn shifted(changes: &[Change], offset: usize) -> usize {
    let mut shift = 0isize;
    for change in changes {
        let end = change.start + change.old.len();
        if offset < end && offset > change.start {
            return (change.start + change.new.len()).saturating_add_signed(shift);
        }
        if end > offset || (end == offset && change.start == offset) {
            break;
        }
        shift += change.new.len() as isize - change.old.len() as isize;
    }
    offset.saturating_add_signed(shift)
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

    /// Types `text` one grapheme at a time, as the platform delivers it.
    fn type_text(buffer: &mut Buffer, text: &str) {
        for grapheme in text.graphemes(true) {
            buffer.replace(None, grapheme);
        }
    }

    /// Pretends the last edit happened long ago.
    fn pause(buffer: &mut Buffer) {
        let last = buffer.history.undo.last_mut().unwrap();
        last.last_edit -= GROUP_TIMEOUT * 2;
    }

    #[test]
    fn undo_and_redo_restore_text_and_selection() {
        let mut buffer = at("hello world", 6);
        buffer.move_to(11, true);
        buffer.insert("there");
        assert_eq!(buffer.text(), "hello there");

        assert!(buffer.undo());
        assert_eq!(buffer.text(), "hello world");
        assert_eq!(buffer.selection(), 6..11);

        assert!(buffer.redo());
        assert_eq!(buffer.text(), "hello there");
        assert_eq!(buffer.selection(), 11..11);
        assert!(!buffer.redo());
    }

    #[test]
    fn reversed_selection_is_restored() {
        let mut buffer = at("abcd", 3);
        buffer.move_to(1, true);
        buffer.backspace();
        buffer.undo();
        assert_eq!((buffer.selection(), buffer.is_reversed()), (1..3, true));
    }

    #[test]
    fn nothing_to_undo() {
        let mut buffer = at("abc", 1);
        assert!(!buffer.undo());
        assert!(!buffer.redo());
        assert_eq!(buffer.text(), "abc");
    }

    #[test]
    fn typing_is_undone_word_by_word() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "hello world");
        buffer.undo();
        assert_eq!(buffer.text(), "hello");
        assert_eq!(buffer.cursor(), 5);
        buffer.undo();
        assert_eq!(buffer.text(), "");
        assert!(!buffer.undo());
    }

    #[test]
    fn typing_over_a_selection_is_one_step() {
        let mut buffer = at("a old b", 2);
        buffer.move_to(5, true);
        type_text(&mut buffer, "new");
        assert_eq!(buffer.text(), "a new b");
        buffer.undo();
        assert_eq!(buffer.text(), "a old b");
        assert_eq!(buffer.selection(), 2..5);
    }

    #[test]
    fn a_pause_starts_a_new_step() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "ab");
        pause(&mut buffer);
        type_text(&mut buffer, "cd");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn moving_the_cursor_starts_a_new_step() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "ab");
        buffer.motion(Motion::Left, false);
        buffer.motion(Motion::Right, false);
        type_text(&mut buffer, "c");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn deleting_runs_are_one_step() {
        let mut buffer = at("abcdef", 3);
        buffer.backspace();
        buffer.backspace();
        assert_eq!(buffer.text(), "adef");
        buffer.delete();
        buffer.delete();
        assert_eq!(buffer.text(), "af");

        buffer.undo();
        assert_eq!(buffer.text(), "adef");
        assert_eq!(buffer.cursor(), 1);
        buffer.undo();
        assert_eq!(buffer.text(), "abcdef");
        assert_eq!(buffer.cursor(), 3);
    }

    #[test]
    fn backspace_at_the_start_records_nothing() {
        let mut buffer = at("ab", 0);
        buffer.backspace();
        assert!(!buffer.undo());
    }

    #[test]
    fn pasting_is_its_own_step() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "a");
        buffer.paste("pasted");
        type_text(&mut buffer, "b");
        buffer.undo();
        assert_eq!(buffer.text(), "apasted");
        buffer.undo();
        assert_eq!(buffer.text(), "a");
    }

    #[test]
    fn pasting_a_single_character_is_its_own_step() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "a");
        buffer.paste("b");
        type_text(&mut buffer, "c");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
        buffer.undo();
        assert_eq!(buffer.text(), "a");
        buffer.undo();
        assert_eq!(buffer.text(), "");
    }

    #[test]
    fn a_new_edit_after_undo_discards_redo() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "one two");
        buffer.undo();
        type_text(&mut buffer, "!");
        assert!(!buffer.redo());
        assert_eq!(buffer.text(), "one!");
        buffer.undo();
        assert_eq!(buffer.text(), "one");
    }

    #[test]
    fn typing_after_undo_does_not_merge_into_the_older_step() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "ab");
        pause(&mut buffer);
        type_text(&mut buffer, "c");
        buffer.undo();
        type_text(&mut buffer, "d");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn undo_back_to_the_saved_text_is_clean() {
        let mut buffer = at("abc", 3);
        type_text(&mut buffer, "d");
        assert!(buffer.is_dirty());
        buffer.undo();
        assert!(!buffer.is_dirty());
        buffer.redo();
        assert!(buffer.is_dirty());

        buffer.mark_saved();
        buffer.undo();
        assert!(buffer.is_dirty(), "the saved text has the d");
        buffer.redo();
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn undo_and_redo_bump_the_revision() {
        let mut buffer = Buffer::default();
        type_text(&mut buffer, "a");
        let revision = buffer.revision();
        buffer.undo();
        assert!(buffer.revision() > revision);
        let revision = buffer.revision();
        buffer.redo();
        assert!(buffer.revision() > revision);
    }

    #[test]
    fn ime_composition_is_recorded_once_committed() {
        let mut buffer = at("ab", 1);
        buffer.replace_and_mark(None, "k", None);
        buffer.replace_and_mark(None, "かな", Some(0..3));
        assert!(
            buffer.history.undo.is_empty(),
            "nothing recorded mid-composition"
        );

        buffer.replace(None, "仮名");
        assert_eq!(buffer.text(), "a仮名b");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
        assert_eq!(buffer.selection(), 1..1);
        assert_eq!(buffer.marked(), None);
        buffer.redo();
        assert_eq!(buffer.text(), "a仮名b");
        assert_eq!(buffer.cursor(), 7);
    }

    #[test]
    fn undo_during_a_composition_commits_it_first() {
        let mut buffer = at("ab", 1);
        buffer.replace_and_mark(None, "x", None);
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
        assert_eq!(buffer.marked(), None);
    }

    #[test]
    fn a_cancelled_composition_leaves_no_step() {
        let mut buffer = at("ab", 1);
        buffer.replace_and_mark(None, "x", None);
        buffer.replace_and_mark(None, "", None);
        assert!(!buffer.undo());

        buffer.replace_and_mark(None, "y", None);
        buffer.replace(None, "");
        buffer.unmark();
        assert!(!buffer.undo());
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn replacing_ranges_is_one_undo_step() {
        let mut buffer = at("a cat, a cät, a cat", 0);
        type_text(&mut buffer, "x");
        buffer.move_to(3, false);
        let before = buffer.selection();
        let text = buffer.text().to_string();
        // Different lengths, multi-byte text in between.
        let edits = ["cat", "cät"]
            .iter()
            .flat_map(|word| text.match_indices(word))
            .map(|(i, word)| (i..i + word.len(), "dog".to_string()))
            .collect();
        buffer.replace_ranges(edits, AfterReplace::CursorAfterLast);
        assert_eq!(buffer.text(), "xa dog, a dog, a dog");
        assert_eq!(buffer.cursor(), "xa dog, a dog, a dog".len());
        assert!(buffer.is_dirty());

        assert!(buffer.undo());
        assert_eq!(buffer.text(), "xa cat, a cät, a cat");
        assert_eq!(buffer.selection(), before);
        assert!(buffer.redo());
        assert_eq!(buffer.text(), "xa dog, a dog, a dog");
        assert!(buffer.undo());
        assert!(buffer.undo(), "the typing before is a step of its own");
        assert_eq!(buffer.text(), "a cat, a cät, a cat");
    }

    #[test]
    fn replacing_ranges_puts_the_cursor_after_the_last_one() {
        let mut buffer = at("aXbXc", 0);
        buffer.replace_ranges(
            vec![(3..4, "--".into()), (1..2, "".into())],
            AfterReplace::CursorAfterLast,
        );
        assert_eq!(buffer.text(), "ab--c");
        assert_eq!(buffer.cursor(), 4);
    }

    #[test]
    fn replacing_ranges_with_nothing_to_change_records_nothing() {
        let mut buffer = at("abc", 0);
        buffer.replace_ranges(vec![(0..1, "a".into())], AfterReplace::CursorAfterLast);
        buffer.replace_ranges(Vec::new(), AfterReplace::KeepSelection);
        assert!(!buffer.undo());
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn replacing_ranges_can_keep_the_selection_in_place() {
        // Selection "cd": one replacement before it grows the text, one
        // after it doesn't matter.
        let mut buffer = at("ab cd ab", 0);
        buffer.select(3..5);
        buffer.replace_ranges(
            vec![(0..2, "xyz".into()), (6..8, "".into())],
            AfterReplace::KeepSelection,
        );
        assert_eq!(buffer.text(), "xyz cd ");
        assert_eq!(buffer.selected_text(), "cd");

        // A cursor inside a replaced range moves to its end; one at its
        // start stays before it.
        let mut buffer = at("aXXb", 2);
        buffer.replace_ranges(vec![(1..3, "Y".into())], AfterReplace::KeepSelection);
        assert_eq!((buffer.text(), buffer.cursor()), ("aYb", 2));
        let mut buffer = at("aXXb", 1);
        buffer.replace_ranges(vec![(1..3, "Y".into())], AfterReplace::KeepSelection);
        assert_eq!(buffer.cursor(), 1);
        // A selected match replaced in place stays selected.
        let mut buffer = at("a XX b", 0);
        buffer.select(2..4);
        buffer.replace_ranges(vec![(2..4, "long".into())], AfterReplace::KeepSelection);
        assert_eq!(buffer.selected_text(), "long");
    }

    #[test]
    fn insertions_put_the_cursor_after_the_inserted_text() {
        let mut buffer = at("ab", 0);
        buffer.replace_ranges(vec![(1..1, "xy".into())], AfterReplace::CursorAfterLast);
        assert_eq!((buffer.text(), buffer.cursor()), ("axyb", 3));
    }

    #[test]
    #[should_panic(expected = "bad edit range")]
    fn overlapping_ranges_are_a_bug() {
        let mut buffer = at("abcd", 0);
        buffer.replace_ranges(
            vec![(0..2, "x".into()), (1..3, "y".into())],
            AfterReplace::CursorAfterLast,
        );
    }

    #[test]
    fn select_puts_the_cursor_at_the_end() {
        let mut buffer = at("hello", 0);
        buffer.select(1..4);
        assert_eq!((buffer.selection(), buffer.cursor()), (1..4, 4));
    }

    /// `offset` in the text at `revision`, carried through the edits since.
    fn carried(buffer: &Buffer, revision: u64, offset: usize) -> usize {
        let edits = buffer.edits_since(revision).expect("revision is covered");
        edits.iter().fold(offset, |offset, edit| edit.apply(offset))
    }

    #[test]
    fn edits_shift_offsets_after_them() {
        let edit = Edit {
            start: 2,
            old_len: 3,
            new_len: 1,
        };
        assert_eq!(edit.apply(1), 1, "before");
        assert_eq!(edit.apply(2), 2, "at the start");
        assert_eq!(edit.apply(3), 3, "inside: to the end of the new text");
        assert_eq!(edit.apply(5), 3, "at the old end");
        assert_eq!(edit.apply(9), 7, "after");
    }

    #[test]
    fn edits_since_a_revision_carry_offsets_to_the_current_text() {
        let mut buffer = at("one two three", 3);
        let start = buffer.revision();
        // "three" starts at 8.
        buffer.insert("!!");
        buffer.select(0..3);
        buffer.insert("1");
        assert_eq!(buffer.text(), "1!! two three");
        assert_eq!(&buffer.text()[carried(&buffer, start, 8)..], "three");
        assert_eq!(buffer.edits_since(buffer.revision()), Some(vec![]));

        let after_typing = buffer.revision();
        buffer.replace_ranges(
            vec![(0..1, "one".into()), (8..13, "3".into())],
            AfterReplace::KeepSelection,
        );
        assert_eq!(buffer.text(), "one!! two 3");
        assert_eq!(&buffer.text()[carried(&buffer, after_typing, 4)..], "two 3");
    }

    #[test]
    fn undo_and_redo_are_reported_as_edits() {
        let mut buffer = at("abc", 3);
        buffer.paste("def");
        let before_undo = buffer.revision();
        buffer.undo();
        assert_eq!(
            buffer.edits_since(before_undo),
            Some(vec![Edit {
                start: 3,
                old_len: 3,
                new_len: 0
            }])
        );
        buffer.redo();
        assert_eq!(carried(&buffer, before_undo, 2), 2);
    }

    #[test]
    fn edits_too_old_or_from_the_future_are_unknown() {
        let mut buffer = at("", 0);
        assert_eq!(buffer.edits_since(1), None, "from the future");
        for _ in 0..EDIT_LOG_LEN + 1 {
            buffer.paste("x");
        }
        assert_eq!(buffer.edits_since(0), None, "dropped from the log");
        let recent = buffer.revision() - 10;
        assert_eq!(buffer.edits_since(recent).map(|e| e.len()), Some(10));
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
