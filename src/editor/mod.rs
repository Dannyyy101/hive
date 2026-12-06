//! A plain multi-line text editor built directly on GPUI's text system:
//! soft wrapping, cursor and selection (keyboard and mouse), clipboard,
//! IME composition, vertical scrolling and find and replace.
//!
//! Starting point was GPUI's single-line `examples/input.rs`. The text
//! goes through a [display map](display_map) (what is shown for each source
//! line) into a [layout](layout) (shaped, soft-wrapped lines on screen),
//! which the [element](element) paints.
//!
//! Markdown files are edited live: a [decorator](decoration) shows them
//! rendered, with the syntax of the element under the cursor visible.
//! Tables, code blocks and images are drawn as widgets by the app's
//! [`WidgetRenderer`] until the cursor enters them. Typst files are
//! highlighted; live, every block of the last compiled document (see
//! [`BlockMap`]) is a widget, drawn as its slice of the document.

mod decoration;
mod display_map;
mod element;
mod layout;
mod markdown;
mod typst;

use std::{ops::Range, rc::Rc, sync::Arc};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollWheelEvent, Subscription, UTF16Selection, Window, actions, div, point,
    prelude::*, px, rgb, size,
};

pub use self::decoration::{Language, Link, LinkKind, Syntax, Widget, WidgetRenderer};
use self::{
    decoration::{Checkbox, DecoratedNode, Decorations, Decorator, Problem, Style},
    element::EditorElement,
    layout::{ShapeCache, ShapeKey, ShapeStyle, TextLayout},
    markdown::Markdown,
    typst::Typst,
};
use crate::{
    buffer::{AfterReplace, Buffer, Motion},
    find_bar::{self, FindBar, FindBarEvent, Status},
    project::{Document, RelPath},
    search::{self, Matcher},
    text, theme,
};
use typst_gpui::{BlockMap, Diagnosed, Severity};

actions!(
    editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToRowStart,
        DeleteToRowEnd,
        Newline,
        Tab,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        RowStart,
        RowEnd,
        SelectRowStart,
        SelectRowEnd,
        DocumentStart,
        DocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Find,
        FindAndReplace,
        Close,
    ]
);

const KEY_CONTEXT: &str = "Editor";

/// Text inserted for the tab key.
const INDENT: &str = "    ";

/// Registers the editor's key bindings; call once at startup.
pub fn bind_keys(cx: &mut App) {
    // Word-wise movement is ctrl on Windows/Linux, alt on macOS.
    let word = if cfg!(target_os = "macos") {
        "alt"
    } else {
        "ctrl"
    };
    let ctx = Some(KEY_CONTEXT);

    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("enter", Newline, ctx),
        KeyBinding::new("tab", Tab, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new(&format!("{word}-left"), WordLeft, ctx),
        KeyBinding::new(&format!("{word}-right"), WordRight, ctx),
        KeyBinding::new(&format!("{word}-shift-left"), SelectWordLeft, ctx),
        KeyBinding::new(&format!("{word}-shift-right"), SelectWordRight, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("secondary-home", DocumentStart, ctx),
        KeyBinding::new("secondary-end", DocumentEnd, ctx),
        KeyBinding::new("secondary-shift-home", SelectDocumentStart, ctx),
        KeyBinding::new("secondary-shift-end", SelectDocumentEnd, ctx),
        KeyBinding::new(&format!("{word}-backspace"), DeleteWordLeft, ctx),
        KeyBinding::new(&format!("{word}-delete"), DeleteWordRight, ctx),
        KeyBinding::new("secondary-a", SelectAll, ctx),
        KeyBinding::new("secondary-c", Copy, ctx),
        KeyBinding::new("secondary-x", Cut, ctx),
        KeyBinding::new("secondary-v", Paste, ctx),
        KeyBinding::new("secondary-z", Undo, ctx),
        KeyBinding::new("secondary-y", Redo, ctx),
        KeyBinding::new("secondary-shift-z", Redo, ctx),
        KeyBinding::new("secondary-f", Find, ctx),
        KeyBinding::new(find_bar::REPLACE_KEY, FindAndReplace, ctx),
        KeyBinding::new("escape", Close, ctx),
    ]);

    if cfg!(target_os = "macos") {
        cx.bind_keys(mac_bindings());
    }
}

/// macOS moves through visual rows and the document with Cmd and the
/// arrows, and deletes to a row's ends with Cmd. Elsewhere Ctrl+arrows
/// already move by word, and Home/End cover lines. A function of its own
/// so tests can bind them on every platform.
fn mac_bindings() -> Vec<KeyBinding> {
    let ctx = Some(KEY_CONTEXT);
    vec![
        KeyBinding::new("cmd-left", RowStart, ctx),
        KeyBinding::new("cmd-right", RowEnd, ctx),
        KeyBinding::new("cmd-shift-left", SelectRowStart, ctx),
        KeyBinding::new("cmd-shift-right", SelectRowEnd, ctx),
        KeyBinding::new("cmd-up", DocumentStart, ctx),
        KeyBinding::new("cmd-down", DocumentEnd, ctx),
        KeyBinding::new("cmd-shift-up", SelectDocumentStart, ctx),
        KeyBinding::new("cmd-shift-down", SelectDocumentEnd, ctx),
        KeyBinding::new("cmd-backspace", DeleteToRowStart, ctx),
        KeyBinding::new("cmd-delete", DeleteToRowEnd, ctx),
    ]
}

pub enum EditorEvent {
    /// The user asked to leave the editor (escape).
    Close,
    /// A link was Cmd/Ctrl+clicked.
    FollowLink(Link),
}

/// The view around a [`Document`]: input, layout and painting. Text,
/// selection and movement rules live in [`Buffer`](crate::buffer::Buffer).
pub struct Editor {
    focus_handle: FocusHandle,
    document: Document,
    /// Column to aim for while moving up/down, so the cursor doesn't drift
    /// left when passing through short lines.
    goal_x: Option<Pixels>,
    scroll_y: Pixels,
    /// Scroll the cursor into view on the next frame.
    autoscroll: bool,
    /// Where the cursor's line was on screen before it moved.
    anchor: Option<ScrollAnchor>,
    is_selecting: bool,
    /// Layout from the last frame, for mapping between offsets and positions.
    layout: Option<Rc<TextLayout>>,
    shape_cache: ShapeCache,
    /// Bumped whenever another document is shown.
    document_generation: u64,
    /// Whether languages with a decorator are shown live (rendered), not
    /// as plain source.
    live: bool,
    /// How the text is shown; empty for languages without a decorator.
    decorations: Rc<Decorations>,
    /// What the decorations were made for.
    decorated: Option<DecorationKey>,
    /// The blocks of the Typst document last compiled for the live editor.
    typst_blocks: Option<Arc<BlockMap>>,
    /// Bumped whenever `typst_blocks` change.
    typst_blocks_version: u64,
    /// The compiler's last messages about this file.
    diagnosed: Option<Arc<Diagnosed>>,
    /// Bumped whenever `diagnosed` changes.
    diagnosed_version: u64,
    /// Where the messages point in the current text, sorted by start;
    /// those about text changed since are left out.
    problems: Vec<(Range<usize>, Problem)>,
    /// Bumped whenever the decorations are made anew.
    decorations_version: u64,
    widgets: Rc<dyn WidgetRenderer>,
    find_bar: Entity<FindBar>,
    find: FindState,
    _subscriptions: Vec<Subscription>,
}

/// A source offset and how far below the top of the text area it was
/// shown, before the selection moved. Moving the selection opens and
/// closes nodes, and with them the height of the lines above it changes
/// (a code block becomes a widget); the next frame scrolls so the offset
/// is shown at the same height again, and the text doesn't jump.
struct ScrollAnchor {
    document: u64,
    revision: u64,
    offset: usize,
    y: Pixels,
}

impl ScrollAnchor {
    /// Whether the anchor belongs to the text laid out with `key`.
    fn is_for(&self, key: &ShapeKey) -> bool {
        (self.document, self.revision) == (key.document, key.revision)
    }
}

/// What decorations are made for: they are made again when it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DecorationKey {
    document: u64,
    revision: u64,
    language: Option<Language>,
    live: bool,
    typst_blocks: u64,
    diagnosed: u64,
}

/// Files larger than this are shown undecorated: decorating runs on the
/// UI thread on every edit and grows with the text (about 2 ms per
/// 100 KB in a release build).
const DECORATE_LIMIT: usize = 512 * 1024;

impl Language {
    /// The language `document` is decorated as. Markdown is decorated only
    /// when shown `live`: its decorations render it. Typst's only highlight
    /// the source, so they always apply.
    fn for_document(document: &Document, live: bool) -> Option<Self> {
        if document.buffer.text().len() > DECORATE_LIMIT {
            return None;
        }
        let path = document.path.as_ref()?;
        if path.is_markdown() && live {
            Some(Self::Markdown)
        } else if path.is_typst() {
            Some(Self::Typst)
        } else {
            None
        }
    }
}

/// Where the messages of `diagnosed` point in `text`, sorted by start.
/// Those about a part changed since it was compiled are left out until it
/// is compiled again.
fn problems(diagnosed: &Diagnosed, text: &str) -> Vec<(Range<usize>, Problem)> {
    let edit = Edit::between(&diagnosed.text, text);
    let mut problems: Vec<(Range<usize>, Problem)> = diagnosed
        .diagnostics
        .iter()
        .filter_map(|diagnostic| {
            let range = edit.follow(diagnostic.range.clone()?)?;
            let problem = match diagnostic.severity {
                Severity::Error => Problem::Error,
                Severity::Warning => Problem::Warning,
            };
            Some((visible(text, range), problem))
        })
        .collect();
    problems.sort_by_key(|(range, _)| range.start);
    problems
}

/// `range`, if empty, widened to the character after it (or before it at
/// the end of a line), so its underline shows.
fn visible(text: &str, range: Range<usize>) -> Range<usize> {
    if !range.is_empty() {
        return range;
    }
    let after = text[range.start..].chars().next().filter(|c| *c != '\n');
    let before = text[..range.start]
        .chars()
        .next_back()
        .filter(|c| *c != '\n');
    match (after, before) {
        (Some(c), _) => range.start..range.start + c.len_utf8(),
        (None, Some(c)) => range.start - c.len_utf8()..range.start,
        (None, None) => range,
    }
}

/// How one text became another: the part between their common start and
/// end was replaced.
#[derive(Debug, PartialEq, Eq)]
struct Edit {
    /// Where the replaced part starts, in both texts.
    start: usize,
    /// Where it ends in the old text and in the new one.
    old_end: usize,
    new_end: usize,
}

impl Edit {
    fn between(old: &str, new: &str) -> Self {
        let mut start = old
            .bytes()
            .zip(new.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(start) {
            start -= 1;
        }
        let most = old.len().min(new.len()) - start;
        let mut common_end = old
            .bytes()
            .rev()
            .zip(new.bytes().rev())
            .take(most)
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - common_end) {
            common_end -= 1;
        }
        Self {
            start,
            old_end: old.len() - common_end,
            new_end: new.len() - common_end,
        }
    }

    /// Where `range` of the old text is in the new one; `None` if it
    /// reaches into the replaced part.
    fn follow(&self, range: Range<usize>) -> Option<Range<usize>> {
        if range.end <= self.start {
            Some(range)
        } else if range.start >= self.old_end {
            let shift = |offset: usize| offset - self.old_end + self.new_end;
            Some(shift(range.start)..shift(range.end))
        } else {
            None
        }
    }
}

/// The editor's side of find and replace: where the find bar's query
/// matches in the text.
#[derive(Default)]
struct FindState {
    open: bool,
    query: CompiledQuery,
    /// Sorted, non-overlapping byte ranges.
    matches: Vec<Range<usize>>,
    /// The selected match, or else the one Enter goes to next; follows
    /// the cursor.
    active: Option<usize>,
    /// Document generation and revision `matches` belong to.
    searched: Option<(u64, u64)>,
}

/// The find bar's query, ready to run.
#[derive(Default)]
enum CompiledQuery {
    /// Nothing to look for.
    #[default]
    Empty,
    /// Not a valid regular expression.
    Invalid,
    Ready(Matcher),
}

impl CompiledQuery {
    fn matcher(&self) -> Option<&Matcher> {
        match self {
            CompiledQuery::Ready(matcher) => Some(matcher),
            CompiledQuery::Empty | CompiledQuery::Invalid => None,
        }
    }
}

impl EventEmitter<EditorEvent> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Editor {
    /// Widgets (tables, code blocks, images) are drawn by `widgets`.
    pub fn new(
        widgets: Rc<dyn WidgetRenderer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find_bar = cx.new(FindBar::new);
        let subscription = cx.subscribe_in(&find_bar, window, Self::on_find_event);
        Self {
            focus_handle: cx.focus_handle(),
            document: Document::default(),
            goal_x: None,
            scroll_y: px(0.),
            autoscroll: false,
            anchor: None,
            is_selecting: false,
            layout: None,
            shape_cache: ShapeCache::default(),
            document_generation: 0,
            live: true,
            decorations: Rc::default(),
            decorated: None,
            typst_blocks: None,
            typst_blocks_version: 0,
            diagnosed: None,
            diagnosed_version: 0,
            problems: Vec::new(),
            decorations_version: 0,
            widgets,
            find_bar,
            find: FindState::default(),
            _subscriptions: vec![subscription],
        }
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Shows `document` instead of the current one, which is returned.
    pub fn replace_document(&mut self, document: Document, cx: &mut Context<Self>) -> Document {
        self.is_selecting = false;
        self.goal_x = None;
        self.scroll_y = px(0.);
        self.layout = None;
        self.document_generation += 1;
        // They belong to the previous text.
        self.set_typst_blocks(None, cx);
        self.set_diagnostics(None, cx);
        self.reveal_cursor(cx);
        let previous = std::mem::replace(&mut self.document, document);
        self.refresh_matches(cx);
        previous
    }

    /// Swaps in a fresh copy of the same file (changed on disk), keeping
    /// the cursor and scroll position as far as the new text allows.
    pub fn reload_document(&mut self, mut document: Document, cx: &mut Context<Self>) {
        document.buffer.move_to(self.buffer().cursor(), false);
        self.document = document;
        self.document_generation += 1;
        self.goal_x = None;
        self.reveal_cursor(cx);
        self.refresh_matches(cx);
    }

    /// Records that the buffer was written to `path`, which now has
    /// `version` on disk.
    pub fn mark_saved(
        &mut self,
        path: RelPath,
        version: Option<std::time::SystemTime>,
        cx: &mut Context<Self>,
    ) {
        self.document.path = Some(path);
        self.document.buffer.mark_saved();
        self.document.disk_version = version;
        cx.notify();
    }

    /// The file on disk has `version` but the same content as the buffer.
    pub fn set_disk_version(&mut self, version: Option<std::time::SystemTime>) {
        self.document.disk_version = version;
    }

    #[cfg(test)]
    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Shows the text live (rendered) or as plain source.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            cx.notify();
        }
    }

    /// Underlines what the compiler's messages in `diagnosed` point at, as
    /// far as the text is still the one compiled.
    pub fn set_diagnostics(&mut self, diagnosed: Option<Arc<Diagnosed>>, cx: &mut Context<Self>) {
        let same = match (&self.diagnosed, &diagnosed) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.diagnosed = diagnosed;
            self.diagnosed_version += 1;
            cx.notify();
        }
    }

    /// Shows the blocks of `blocks`, the Typst document last compiled for
    /// the live editor, as its slices wherever the text still has their
    /// source.
    pub fn set_typst_blocks(&mut self, blocks: Option<Arc<BlockMap>>, cx: &mut Context<Self>) {
        let same = match (&self.typst_blocks, &blocks) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.typst_blocks = blocks;
            self.typst_blocks_version += 1;
            cx.notify();
        }
    }

    fn buffer(&self) -> &Buffer {
        &self.document.buffer
    }

    /// The language the current decorations were made for.
    fn language(&self) -> Option<Language> {
        self.decorated.and_then(|key| key.language)
    }

    /// Runs `f` on the buffer, then scrolls the cursor into view.
    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Buffer)) {
        f(&mut self.document.buffer);
        self.goal_x = None;
        // Several moves before a frame (key repeat): `self.layout` may
        // already have been rebuilt for an earlier move and was never on
        // screen, so the first move's anchor is kept; it still refers to
        // what is shown.
        let (document, revision) = (self.document_generation, self.buffer().revision());
        self.anchor = match self.anchor.take() {
            Some(anchor) if (anchor.document, anchor.revision) == (document, revision) => {
                Some(anchor)
            }
            _ => self.anchor_at_cursor(),
        };
        self.reveal_cursor(cx);
        self.refresh_matches(cx);
    }

    /// Where the last frame showed the cursor, if the text is still the
    /// one laid out then; after an edit the lines move anyway.
    fn anchor_at_cursor(&self) -> Option<ScrollAnchor> {
        let layout = self.layout.as_ref()?;
        let (document, revision) = (self.document_generation, self.buffer().revision());
        if (layout.key.document, layout.key.revision) != (document, revision) {
            return None;
        }
        let offset = self.buffer().cursor();
        Some(ScrollAnchor {
            document,
            revision,
            offset,
            y: layout.position_for_offset(offset).y - layout.scroll_y,
        })
    }

    fn reveal_cursor(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = true;
        cx.notify();
    }

    // --- Movement ------------------------------------------------------------

    fn motion(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.change(cx, |buffer| buffer.motion(motion, extend));
    }

    /// Decorates the text again if it changed since the decorations were
    /// made. Parsing runs synchronously; it is fast enough for every edit.
    fn refresh_decorations(&mut self) {
        let language = Language::for_document(&self.document, self.live);
        let wanted = DecorationKey {
            document: self.document_generation,
            revision: self.buffer().revision(),
            language,
            live: self.live,
            typst_blocks: self.typst_blocks_version,
            diagnosed: self.diagnosed_version,
        };
        if self.decorated == Some(wanted) {
            return;
        }
        let text = self.buffer().text();
        let mut decorations = match language {
            Some(Language::Markdown) => Markdown.decorate(text),
            Some(Language::Typst) => Typst {
                live: self.live,
                blocks: self.typst_blocks.as_deref(),
            }
            .decorate(text),
            None => Decorations::default(),
        };
        self.problems = self
            .diagnosed
            .as_deref()
            .map(|diagnosed| problems(diagnosed, text))
            .unwrap_or_default();
        decorations
            .nodes
            .extend(self.problems.iter().map(|(range, problem)| DecoratedNode {
                range: range.clone(),
                styles: vec![(range.clone(), Style::Problem(*problem))],
                ..DecoratedNode::default()
            }));
        self.decorations = Rc::new(decorations);
        self.decorated = Some(wanted);
        self.decorations_version += 1;
    }

    /// The key for laying out the current text with `style`: decorations
    /// brought up to date, and the nodes under the selection open.
    fn shape_key(&mut self, style: ShapeStyle, line_height: Pixels) -> ShapeKey {
        self.refresh_decorations();
        let buffer = self.buffer();
        ShapeKey {
            document: self.document_generation,
            revision: buffer.revision(),
            marked: buffer.marked(),
            decorations: self.decorations_version,
            open: self.decorations.open_nodes(&buffer.selection()),
            style,
            line_height,
        }
    }

    /// The last frame's layout, brought up to date first if the text or
    /// selection changed since (e.g. several key repeats before a redraw),
    /// so offsets of the current text are never looked up in an older
    /// display map.
    fn layout(&mut self, window: &mut Window) -> Option<Rc<TextLayout>> {
        let layout = self.layout.clone()?;
        let key = self.shape_key(layout.key.style.clone(), layout.key.line_height);
        if key == layout.key {
            return Some(layout);
        }
        let decorations = self.decorations.clone();
        let shaped = self.shape_cache.layout(
            key.clone(),
            self.document.buffer.text(),
            &decorations,
            window,
        );
        let layout = Rc::new(TextLayout::new(layout.bounds, layout.scroll_y, key, shaped));
        self.layout = Some(layout.clone());
        Some(layout)
    }

    /// One visual row up or down, keeping the goal column. Above the first
    /// row is the start of the text, below the last row its end. A widget
    /// counts as one row: the cursor enters it at the side it comes from,
    /// which opens it, so no widget is skipped unseen.
    fn move_vertically(
        &mut self,
        up: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.layout(window) else {
            return;
        };
        let cursor = self.buffer().cursor();
        let x = self
            .goal_x
            .unwrap_or_else(|| layout.position_for_offset(cursor).x);
        let target = if up {
            layout.row_above(cursor)
        } else {
            layout.row_below(cursor)
        };
        let offset = match target {
            Some(row) => {
                let middle = (row.start + row.end) / 2.;
                match layout.widget_at(middle) {
                    Some(widget) if up => widget.end,
                    Some(widget) => widget.start,
                    None => layout.offset_for_position(point(x, middle)),
                }
            }
            None if up => 0,
            None => self.buffer().text().len(),
        };
        self.change(cx, |buffer| buffer.move_to(offset, extend));
        self.goal_x = Some(x);
    }

    /// To the start or end of the visual row the cursor is in (Cmd+←/→ on
    /// macOS): in a soft-wrapped paragraph that's the wrap, not the line
    /// break.
    fn move_in_row(
        &mut self,
        to_end: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.layout(window) else {
            return;
        };
        let row = layout.row_range(self.buffer().cursor());
        let target = if to_end { row.end } else { row.start };
        self.change(cx, |buffer| buffer.move_to(target, extend));
    }

    /// Deletes to the start or end of the cursor's visual row (Cmd+Backspace
    /// and Cmd+Delete on macOS), as an undo step of its own. Already at
    /// the row's edge, it takes the line break there, or else the row
    /// before (backwards) or the wrap's space (forwards).
    fn delete_in_row(&mut self, to_end: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout(window) else {
            return;
        };
        let buffer = self.buffer();
        let cursor = buffer.cursor();
        let row = layout.row_range(cursor);
        let target = if to_end {
            if row.end > cursor {
                row.end
            } else {
                buffer.motion_offset(Motion::Right)
            }
        } else if row.start < cursor {
            row.start
        } else {
            let before = buffer.motion_offset(Motion::Left);
            if buffer.text()[before..cursor].contains('\n') {
                before
            } else {
                layout.row_range(before).start
            }
        };
        self.change(cx, |buffer| buffer.delete_to_offset(target));
    }

    // --- Clipboard -----------------------------------------------------------

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.buffer().selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer().selection().is_empty() {
            self.copy(&Copy, window, cx);
            self.change(cx, |buffer| buffer.insert(""));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.change(cx, |buffer| buffer.paste(&text));
        }
    }

    /// Escape closes the find bar first, then the editor.
    fn close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.open {
            self.close_find(window, cx);
        } else {
            cx.emit(EditorEvent::Close);
        }
    }

    // --- Find and replace ------------------------------------------------------

    /// Shows the find bar and focuses its search field. A selection on a
    /// single line becomes the query.
    fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.buffer().selected_text();
        let query =
            (!selected.is_empty() && !selected.contains('\n')).then(|| selected.to_string());
        self.find_bar.update(cx, |bar, cx| {
            if let Some(query) = &query {
                bar.search_for(query, cx);
            }
            if replace {
                bar.show_replace(cx);
            }
            bar.focus(window, cx);
        });
        self.find.open = true;
        self.search(cx);
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = FindState::default();
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn on_find_event(
        &mut self,
        _: &Entity<FindBar>,
        event: &FindBarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FindBarEvent::QueryChanged => self.search(cx),
            FindBarEvent::Next => self.find_next(cx),
            FindBarEvent::Previous => self.find_previous(cx),
            FindBarEvent::Replace => self.replace_match(cx),
            FindBarEvent::ReplaceAll => self.replace_all(cx),
            FindBarEvent::Dismiss => self.close_find(window, cx),
        }
    }

    /// Runs the bar's (changed) query and selects the first match from the
    /// cursor on, so typing a longer query stays on the same match.
    fn search(&mut self, cx: &mut Context<Self>) {
        self.find.query = match self.find_bar.read(cx).query().compile() {
            Ok(Some(matcher)) => CompiledQuery::Ready(matcher),
            Ok(None) => CompiledQuery::Empty,
            Err(_) => CompiledQuery::Invalid,
        };
        self.find.searched = None;
        self.refresh_matches(cx);
        let start = self.buffer().selection().start;
        match search::nearest(&self.find.matches, start) {
            Some(ix) => self.select_match(ix, cx),
            None => cx.notify(),
        }
    }

    /// Finds the matches again if the text changed since the last search,
    /// and follows the cursor with the active match.
    fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        let key = (self.document_generation, self.buffer().revision());
        if self.find.searched != Some(key) {
            let text = self.document.buffer.text();
            self.find.matches = self
                .find
                .query
                .matcher()
                .map(|matcher| matcher.find_all(text))
                .unwrap_or_default();
            self.find.searched = Some(key);
        }
        let selection = self.buffer().selection();
        self.find.active = search::position(&self.find.matches, &selection)
            .or_else(|| search::nearest(&self.find.matches, selection.start));
        let status = Status {
            count: self.find.matches.len(),
            active: self.find.active,
            invalid: matches!(self.find.query, CompiledQuery::Invalid),
        };
        self.find_bar
            .update(cx, |bar, cx| bar.set_status(status, cx));
    }

    /// The tint over the closed widget showing `source`, as `0xRRGGBBAA`,
    /// if it hides something to see: an error in its source, or else a
    /// find match. Selecting the match opens the widget.
    fn widget_mark(&self, source: &Range<usize>) -> Option<u32> {
        let touches = |range: &Range<usize>| range.start < source.end && source.start < range.end;
        if self
            .problems
            .iter()
            .any(|(range, problem)| *problem == Problem::Error && touches(range))
        {
            return Some(theme::ERROR_MARK);
        }
        let key = (self.document_generation, self.buffer().revision());
        let found = self.find.open && self.find.searched == Some(key);
        let first = self
            .find
            .matches
            .partition_point(|range| range.end <= source.start);
        let matched = self.find.matches.get(first).is_some_and(touches);
        (found && matched).then_some(theme::MATCH)
    }

    /// Selects match `ix` (which makes it the active one) and scrolls it
    /// into view.
    fn select_match(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(range) = self.find.matches.get(ix).cloned() {
            self.change(cx, |buffer| buffer.select(range));
        }
    }

    fn find_next(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = search::next(&self.find.matches, &self.buffer().selection()) {
            self.select_match(ix, cx);
        }
    }

    fn find_previous(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = search::previous(&self.find.matches, &self.buffer().selection()) {
            self.select_match(ix, cx);
        }
    }

    /// Replaces the selected match and selects the next one. If the
    /// selection is no match (e.g. after the cursor moved), it only goes
    /// to the next match, so nothing is replaced unseen.
    fn replace_match(&mut self, cx: &mut Context<Self>) {
        let selection = self.buffer().selection();
        let replacement = self.find_bar.read(cx).replacement().to_string();
        let new_text = self
            .find
            .query
            .matcher()
            .filter(|_| search::position(&self.find.matches, &selection).is_some())
            .and_then(|matcher| {
                matcher.replacement_for(self.buffer().text(), &selection, &replacement)
            });
        let Some(new_text) = new_text else {
            return self.find_next(cx);
        };
        self.change(cx, |buffer| {
            buffer.replace_ranges(vec![(selection, new_text)], AfterReplace::CursorAfterLast);
        });
        if let Some(ix) = search::nearest(&self.find.matches, self.buffer().cursor()) {
            self.select_match(ix, cx);
        }
    }

    /// Replaces every match, as one undo step. The selection stays on the
    /// same text and the view doesn't move, so the user keeps their place.
    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let Some(matcher) = self.find.query.matcher() else {
            return;
        };
        let replacement = self.find_bar.read(cx).replacement();
        let edits = matcher.replace_all(self.buffer().text(), replacement);
        if edits.is_empty() {
            return;
        }
        self.document
            .buffer
            .replace_ranges(edits, AfterReplace::KeepSelection);
        self.goal_x = None;
        self.refresh_matches(cx);
        cx.notify();
    }

    // --- Mouse -------------------------------------------------------------

    /// The source offset shown at `position`, in window coordinates. On a
    /// widget it's where the widget says it shows the source there, if it
    /// can tell.
    fn offset_for_mouse(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> usize {
        let Some(layout) = self.layout(window) else {
            return 0;
        };
        let position = layout.window_to_content(position);
        if let Some((source, local)) = layout.widget_at_position(position)
            && let Some(language) = self.language()
        {
            let widget = Widget {
                language,
                offset: source.start,
                source: &self.buffer().text()[source.clone()],
            };
            let width = layout.bounds.size.width;
            if let Some(offset) = self.widgets.offset_at(widget, local, width, cx) {
                return (source.start + offset).min(source.end);
            }
        }
        layout.offset_for_position(position)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        if !event.modifiers.secondary()
            && !event.modifiers.shift
            && let Some(checkbox) = self.checkbox_at(event.position, window)
        {
            return self.toggle(checkbox, cx);
        }
        let offset = self.offset_for_mouse(event.position, window, cx);
        // Cmd/Ctrl+click follows a link; a plain click places the cursor.
        if event.modifiers.secondary()
            && let Some(link) = self.decorations.link_at(offset)
        {
            cx.emit(EditorEvent::FollowLink(link.clone()));
            return;
        }
        // Cmd/Ctrl+click on a widget is the widget's: its links follow
        // themselves on mouse up, which needs it to stay closed until then.
        if event.modifiers.secondary()
            && self.layout(window).is_some_and(|layout| {
                layout
                    .widget_at(layout.window_to_content(event.position).y)
                    .is_some()
            })
        {
            return;
        }
        self.is_selecting = true;
        self.change(cx, |buffer| buffer.move_to(offset, event.modifiers.shift));
    }

    /// The checkbox of a closed node shown at `position`, in window
    /// coordinates.
    fn checkbox_at(&mut self, position: Point<Pixels>, window: &mut Window) -> Option<Checkbox> {
        let layout = self.layout(window)?;
        let position = layout.window_to_content(position);
        self.decorations
            .nodes
            .iter()
            .enumerate()
            .filter(|(ix, _)| layout.key.open.binary_search(ix).is_err())
            .filter_map(|(_, node)| node.checkbox.as_ref())
            .find(|checkbox| {
                let start = layout.position_for_offset(checkbox.range.start);
                let end = layout.position_for_offset(checkbox.range.end);
                let bottom = start.y + layout.row_height_for_offset(checkbox.range.start);
                start.y == end.y
                    && (start.x..end.x).contains(&position.x)
                    && (start.y..bottom).contains(&position.y)
            })
            .cloned()
    }

    /// Ticks or unticks a checkbox, as an undo step of its own. The cursor
    /// stays where it is, so the item stays closed.
    fn toggle(&mut self, checkbox: Checkbox, cx: &mut Context<Self>) {
        self.document.buffer.replace_ranges(
            vec![(checkbox.range, checkbox.toggled.to_string())],
            AfterReplace::KeepSelection,
        );
        self.goal_x = None;
        self.refresh_matches(cx);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let offset = self.offset_for_mouse(event.position, window, cx);
            self.change(cx, |buffer| buffer.move_to(offset, true));
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Clamped to the content on the next prepaint.
        self.scroll_y -= event.delta.pixel_delta(window.line_height()).y;
        cx.notify();
    }

    // --- UTF-16 (what the platform input APIs speak) ------------------------

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        text::range_to_utf16(self.buffer().text(), range)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        text::range_from_utf16(self.buffer().text(), range_utf16)
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.buffer().text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.buffer().selection()),
            reversed: self.buffer().is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer()
            .marked()
            .map(|range| self.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.document.buffer.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.range_from_utf16(&r));
        self.change(cx, |buffer| buffer.replace(range, new_text));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.range_from_utf16(&r));
        // The new selection is relative to the inserted text.
        let selected = new_selected_range_utf16.map(|r| text::range_from_utf16(new_text, &r));
        self.change(cx, |buffer| {
            buffer.replace_and_mark(range, new_text, selected);
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.layout(window)?;
        let start = layout.content_to_window(layout.position_for_offset(range.start));
        let end = layout.content_to_window(layout.position_for_offset(range.end));
        let width = if end.y == start.y {
            end.x - start.x
        } else {
            px(1.)
        };
        Some(Bounds::new(
            start,
            size(width.max(px(1.)), layout.row_height_for_offset(range.start)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout(window)?;
        let offset = layout.offset_for_position(layout.window_to_content(point));
        Some(text::offset_to_utf16(self.buffer().text(), offset))
    }
}

/// Registers one listener per action: `Action => expression on (this, cx)`.
macro_rules! on_actions {
    ($element:expr, $cx:expr, { $($action:ty => |$this:ident, $c:ident| $body:expr),* $(,)? }) => {
        $element$(.on_action($cx.listener(|$this: &mut Editor, _: &$action, _, $c| $body)))*
    };
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The text area; the find bar sits above it, outside its key
        // context, so typing in the bar doesn't trigger editor bindings.
        let root = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .flex()
            .flex_1()
            .min_h_0()
            .justify_center()
            .cursor(CursorStyle::IBeam)
            .text_color(rgb(theme::TEXT))
            .text_size(px(15.))
            .line_height(px(24.));
        let root = on_actions!(root, cx, {
            Left => |this, cx| this.motion(Motion::Left, false, cx),
            Right => |this, cx| this.motion(Motion::Right, false, cx),
            SelectLeft => |this, cx| this.motion(Motion::Left, true, cx),
            SelectRight => |this, cx| this.motion(Motion::Right, true, cx),
            WordLeft => |this, cx| this.motion(Motion::WordLeft, false, cx),
            WordRight => |this, cx| this.motion(Motion::WordRight, false, cx),
            SelectWordLeft => |this, cx| this.motion(Motion::WordLeft, true, cx),
            SelectWordRight => |this, cx| this.motion(Motion::WordRight, true, cx),
            Home => |this, cx| this.motion(Motion::LineStart, false, cx),
            End => |this, cx| this.motion(Motion::LineEnd, false, cx),
            SelectHome => |this, cx| this.motion(Motion::LineStart, true, cx),
            SelectEnd => |this, cx| this.motion(Motion::LineEnd, true, cx),
            DocumentStart => |this, cx| this.motion(Motion::DocumentStart, false, cx),
            DocumentEnd => |this, cx| this.motion(Motion::DocumentEnd, false, cx),
            SelectDocumentStart => |this, cx| this.motion(Motion::DocumentStart, true, cx),
            SelectDocumentEnd => |this, cx| this.motion(Motion::DocumentEnd, true, cx),
            SelectAll => |this, cx| this.change(cx, Buffer::select_all),
            Backspace => |this, cx| this.change(cx, Buffer::backspace),
            Delete => |this, cx| this.change(cx, Buffer::delete),
            DeleteWordLeft => |this, cx| this.change(cx, |b| b.delete_to(Motion::WordLeft)),
            DeleteWordRight => |this, cx| this.change(cx, |b| b.delete_to(Motion::WordRight)),
            Newline => |this, cx| this.change(cx, |buffer| buffer.insert("\n")),
            Tab => |this, cx| this.change(cx, |buffer| buffer.insert(INDENT)),
            Undo => |this, cx| this.change(cx, |buffer| {
                buffer.undo();
            }),
            Redo => |this, cx| this.change(cx, |buffer| {
                buffer.redo();
            }),
        });
        let text_area =
            root.on_action(cx.listener(|this, _: &Up, window, cx| {
                this.move_vertically(true, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Down, window, cx| {
                this.move_vertically(false, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| {
                this.move_vertically(true, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| {
                this.move_vertically(false, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RowStart, window, cx| {
                this.move_in_row(false, false, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &RowEnd, window, cx| {
                    this.move_in_row(true, false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &SelectRowStart, window, cx| {
                this.move_in_row(false, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRowEnd, window, cx| {
                this.move_in_row(true, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteToRowStart, window, cx| {
                this.delete_in_row(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteToRowEnd, window, cx| {
                this.delete_in_row(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(false, window, cx)))
            .on_action(
                cx.listener(|this, _: &FindAndReplace, window, cx| {
                    this.open_find(true, window, cx)
                }),
            )
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::close))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(
                // A comfortable reading width; the text area wraps inside it.
                div()
                    .size_full()
                    .max_w(px(760.))
                    .px_8()
                    .py_6()
                    .child(EditorElement {
                        editor: cx.entity(),
                    }),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.find.open, |editor| editor.child(self.find_bar.clone()))
            .child(text_area)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AnyElement, TestAppContext, VisualTestContext};

    use super::*;

    /// An editor showing `text`, focused, with the real key bindings.
    fn editor_with<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        file_with(None, text, cx)
    }

    /// An editor showing `text` as the file at `path`.
    fn file_with<'a>(
        path: Option<&str>,
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        file_with_widgets(path, text, |_| test_widget(), cx)
    }

    /// Like [`file_with`], with widgets drawn by what `widgets` returns.
    fn file_with_widgets<'a>(
        path: Option<&str>,
        text: &str,
        widgets: impl FnOnce(&mut App) -> Rc<dyn WidgetRenderer> + 'static,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        let path = path.map(|path| RelPath::new(path).expect("valid path"));
        cx.update(|cx| {
            bind_keys(cx);
            find_bar::bind_keys(cx);
        });
        let text = text.to_string();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            let mut editor = Editor::new(widgets(cx), window, cx);
            let document = Document {
                buffer: Buffer::from_file(&text),
                path,
                ..Document::default()
            };
            editor.replace_document(document, cx);
            window.focus(&editor.focus_handle);
            editor
        });
        cx.run_until_parked();
        (editor, cx)
    }

    /// Height of each source line in a [`test_widget`].
    const WIDGET_LINE: f32 = 10.;

    /// Draws a widget as a box [`WIDGET_LINE`] high per source line.
    struct TestWidgets;

    impl WidgetRenderer for TestWidgets {
        fn render(&self, widget: Widget, _: &mut Window, _: &mut App) -> AnyElement {
            let lines = widget.source.lines().count() as f32;
            div().w_full().h(px(WIDGET_LINE * lines)).into_any_element()
        }
    }

    fn test_widget() -> Rc<dyn WidgetRenderer> {
        Rc::new(TestWidgets)
    }

    fn text(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> String {
        editor.read_with(cx, |editor, _| editor.buffer().text().to_string())
    }

    fn selection(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> Range<usize> {
        editor.read_with(cx, |editor, _| editor.buffer().selection())
    }

    /// Number of matches and the active one.
    fn found(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> (usize, Option<usize>) {
        editor.read_with(cx, |editor, _| {
            (editor.find.matches.len(), editor.find.active)
        })
    }

    fn is_open(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> bool {
        editor.read_with(cx, |editor, _| editor.find.open)
    }

    fn move_cursor(editor: &Entity<Editor>, offset: usize, cx: &mut VisualTestContext) {
        editor.update(cx, |editor, cx| {
            editor.change(cx, |buffer| buffer.move_to(offset, false));
        });
    }

    fn cursor(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> usize {
        editor.read_with(cx, |editor, _| editor.buffer().cursor())
    }

    #[gpui::test]
    fn word_deletion_keys_delete_whole_words(cx: &mut TestAppContext) {
        let word = if cfg!(target_os = "macos") {
            "alt"
        } else {
            "ctrl"
        };
        let (editor, cx) = editor_with("one two three", cx);
        move_cursor(&editor, 7, cx);
        cx.simulate_keystrokes(&format!("{word}-backspace"));
        assert_eq!(text(&editor, cx), "one  three");
        cx.simulate_keystrokes(&format!("{word}-delete"));
        assert_eq!(text(&editor, cx), "one ");
    }

    /// Like [`editor_with`], with the macOS bindings, on any platform.
    fn mac_editor_with<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        let (editor, cx) = editor_with(text, cx);
        cx.update(|_, cx| cx.bind_keys(mac_bindings()));
        (editor, cx)
    }

    #[gpui::test]
    fn cmd_with_arrows_and_backspace_works_on_lines(cx: &mut TestAppContext) {
        let (editor, cx) = mac_editor_with("first line\nsecond line", cx);
        move_cursor(&editor, 15, cx);
        cx.simulate_keystrokes("cmd-left");
        assert_eq!(cursor(&editor, cx), 11, "start of the line");
        cx.simulate_keystrokes("cmd-right");
        assert_eq!(cursor(&editor, cx), 22, "end of the line");
        cx.simulate_keystrokes("cmd-shift-left");
        assert_eq!(selection(&editor, cx), 11..22);
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(cursor(&editor, cx), 0);
        cx.simulate_keystrokes("cmd-shift-down");
        assert_eq!(selection(&editor, cx), 0..22);
        cx.simulate_keystrokes("cmd-down");

        cx.simulate_keystrokes("cmd-backspace");
        assert_eq!(text(&editor, cx), "first line\n");
        cx.simulate_keystrokes("cmd-backspace");
        assert_eq!(text(&editor, cx), "first line", "at the start: the break");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&editor, cx), "first line\n", "one step per deletion");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&editor, cx), "first line\nsecond line");
    }

    #[gpui::test]
    fn cmd_with_arrows_and_backspace_works_on_visual_rows(cx: &mut TestAppContext) {
        let line = "word ".repeat(100);
        let (editor, cx) = mac_editor_with(&line, cx);
        cx.simulate_keystrokes("down");
        let second_row = cursor(&editor, cx);
        assert!(second_row > 0, "the line wraps");
        let row_top = |editor: &Entity<Editor>, offset: usize, cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| {
                let layout = editor.layout.as_ref().expect("laid out");
                layout.position_for_offset(offset).y
            })
        };
        let second_row_top = row_top(&editor, second_row, cx);

        move_cursor(&editor, second_row + 7, cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-left");
        assert_eq!(
            cursor(&editor, cx),
            second_row,
            "the wrap, not the line start"
        );
        cx.simulate_keystrokes("cmd-right");
        let row_end = cursor(&editor, cx);
        assert!(row_end > second_row + 7);
        assert_eq!(
            row_top(&editor, row_end, cx),
            second_row_top,
            "still on that row"
        );
        assert_eq!(
            &line[row_end..row_end + 1],
            " ",
            "before the space it wrapped at"
        );

        move_cursor(&editor, second_row + 7, cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-backspace");
        let after = text(&editor, cx);
        assert_eq!(after.len(), line.len() - 7, "only the row up to the cursor");
        assert_eq!(after[..second_row], line[..second_row]);
    }

    #[gpui::test]
    fn up_and_down_keep_the_goal_column(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("abcdef\nab\nabcdef", cx);
        move_cursor(&editor, 5, cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&editor, cx), 9, "end of the short line");
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&editor, cx), 15, "back in column 5");
        cx.simulate_keystrokes("down");
        assert_eq!(cursor(&editor, cx), 16, "below the last row: the end");
        cx.simulate_keystrokes("up up");
        assert_eq!(cursor(&editor, cx), 5);
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&editor, cx), 0, "above the first row: the start");
        cx.simulate_keystrokes("shift-down");
        assert_eq!(selection(&editor, cx), 0..9, "still aiming for column 5");
    }

    #[gpui::test]
    fn up_and_down_move_through_soft_wrapped_rows(cx: &mut TestAppContext) {
        let line = "word ".repeat(100);
        let (editor, cx) = editor_with(&line, cx);
        let (wrapped, line_height) = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            (layout.lines[0].rows() > 2, layout.lines[0].line_height)
        });
        assert!(wrapped, "the line wraps into several rows");
        let row_top = |editor: &Entity<Editor>, cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| {
                let layout = editor.layout.as_ref().expect("laid out");
                layout.position_for_offset(editor.buffer().cursor()).y
            })
        };

        cx.simulate_keystrokes("down");
        let second_row = cursor(&editor, cx);
        assert!(second_row > 0 && second_row < line.len());
        assert_eq!(row_top(&editor, cx), line_height);
        cx.simulate_keystrokes("down");
        assert_eq!(row_top(&editor, cx), line_height * 2.);
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&editor, cx), second_row);
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&editor, cx), 0);
    }

    #[gpui::test]
    fn moving_before_the_next_frame_uses_the_current_text(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("ab", cx);
        move_cursor(&editor, 2, cx);
        cx.run_until_parked();
        // No frame between the edit and the movement, as with fast key
        // repeat: the last frame's layout still has a single line.
        editor.update_in(cx, |editor, window, cx| {
            editor.change(cx, |buffer| buffer.insert("\ncd"));
            editor.move_vertically(true, false, window, cx);
        });
        assert_eq!(cursor(&editor, cx), 2, "up into the first line");
    }

    /// What line `ix` shows.
    fn shown_line(editor: &Entity<Editor>, ix: usize, cx: &mut VisualTestContext) -> String {
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            layout.map.lines()[ix].text.clone()
        })
    }

    /// Where the source `offset` is shown, in window coordinates, slightly
    /// inside the character as a real click would be.
    fn window_position(
        editor: &Entity<Editor>,
        offset: usize,
        cx: &mut VisualTestContext,
    ) -> Point<Pixels> {
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            let target = layout.position_for_offset(offset);
            layout.content_to_window(point(target.x + px(1.), target.y + px(2.)))
        })
    }

    #[test]
    fn large_files_are_not_decorated() {
        let document = |len: usize| Document {
            buffer: Buffer::from_file(&"a".repeat(len)),
            path: Some(RelPath::new("big.md").expect("valid path")),
            ..Document::default()
        };
        let kind = |len| Language::for_document(&document(len), true);
        assert_eq!(kind(DECORATE_LIMIT), Some(Language::Markdown));
        assert_eq!(kind(DECORATE_LIMIT + 1), None);
    }

    #[test]
    fn typst_is_highlighted_in_every_view_markdown_rendered_only_live() {
        let kind = |path: &str, live| {
            let document = Document {
                path: Some(RelPath::new(path).expect("valid path")),
                ..Document::default()
            };
            Language::for_document(&document, live)
        };
        assert_eq!(kind("a.typ", true), Some(Language::Typst));
        assert_eq!(kind("a.typ", false), Some(Language::Typst));
        assert_eq!(kind("a.md", true), Some(Language::Markdown));
        assert_eq!(kind("a.md", false), None);
        assert_eq!(kind("a.txt", true), None);
    }

    #[gpui::test]
    fn markdown_is_shown_rendered_until_the_cursor_enters_a_node(cx: &mut TestAppContext) {
        let text = "Some **bold** text\n\nend";
        let (editor, cx) = file_with(Some("note.md"), text, cx);
        move_cursor(&editor, text.len(), cx);
        cx.run_until_parked();
        assert_eq!(shown_line(&editor, 0, cx), "Some bold text");

        // A click on the rendered `b` lands before it and opens the node.
        let position = window_position(&editor, "Some **".len(), cx);
        cx.simulate_click(position, gpui::Modifiers::none());
        assert_eq!(cursor(&editor, cx), "Some **".len());
        assert_eq!(shown_line(&editor, 0, cx), "Some **bold** text");

        // Leaving the node closes it again; text files aren't decorated.
        cx.simulate_keystrokes("down");
        assert_eq!(shown_line(&editor, 0, cx), "Some bold text");
        let (plain, cx) = file_with(Some("note.txt"), text, &mut cx.cx);
        assert_eq!(shown_line(&plain, 0, cx), "Some **bold** text");
    }

    #[gpui::test]
    fn arrow_keys_open_a_node_as_the_cursor_reaches_it(cx: &mut TestAppContext) {
        let (editor, cx) = file_with(Some("note.md"), "ab *c*", cx);
        cx.simulate_keystrokes("right");
        assert_eq!(shown_line(&editor, 0, cx), "ab c");
        cx.simulate_keystrokes("right right");
        assert_eq!(cursor(&editor, cx), 3, "at the node's start");
        assert_eq!(shown_line(&editor, 0, cx), "ab *c*");
    }

    /// A note with a code block on lines 2 to 4 (offsets 7..19).
    const CODE: &str = "intro\n\n```\ncode\n```\n\nend";
    const CODE_BLOCK: Range<usize> = 7..19;

    /// Whether display line `ix` is a widget, and its height.
    fn widget_line(
        editor: &Entity<Editor>,
        ix: usize,
        cx: &mut VisualTestContext,
    ) -> Option<Pixels> {
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            let line = &layout.lines[ix];
            line.widget.then_some(line.line_height)
        })
    }

    #[gpui::test]
    fn a_closed_block_is_a_widget_until_a_click_opens_it(cx: &mut TestAppContext) {
        let (editor, cx) = file_with(Some("note.md"), CODE, cx);
        move_cursor(&editor, CODE.len(), cx);
        cx.run_until_parked();
        assert_eq!(
            widget_line(&editor, 2, cx),
            Some(px(WIDGET_LINE * 3.)),
            "measured"
        );
        assert_eq!(shown_line(&editor, 3, cx), "", "the line after it");

        let on_widget = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            let line = &layout.lines[2];
            layout.content_to_window(point(px(50.), line.top + line.height() / 2.))
        });
        cx.simulate_click(on_widget, gpui::Modifiers::none());
        assert_eq!(cursor(&editor, cx), CODE_BLOCK.start, "at its start");
        assert_eq!(widget_line(&editor, 2, cx), None);
        assert_eq!(shown_line(&editor, 2, cx), "```", "its source");
    }

    #[gpui::test]
    fn a_secondary_click_leaves_a_widget_to_its_links(cx: &mut TestAppContext) {
        let (editor, cx) = file_with(Some("note.md"), CODE, cx);
        move_cursor(&editor, CODE.len(), cx);
        cx.run_until_parked();
        let on_widget = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            let line = &layout.lines[2];
            layout.content_to_window(point(px(50.), line.top + line.height() / 2.))
        });
        cx.simulate_click(on_widget, gpui::Modifiers::secondary_key());
        assert_eq!(cursor(&editor, cx), CODE.len(), "the cursor stayed");
        assert!(widget_line(&editor, 2, cx).is_some(), "still closed");
    }

    /// Every widget of the Markdown preview's sample document, drawn by
    /// the preview's renderer as in the app, is laid out and measured.
    #[gpui::test]
    fn the_preview_draws_the_widgets(cx: &mut TestAppContext) {
        const SAMPLE: &str = "# Title\n\n*a* **b** ~~c~~ `d` [web](https://x.org) [[Note]]\n\n\
            - one\n  - two\n1. three\n- [ ] four\n- [x] five\n\n> quote\n> > deeper\n\n\
            ```rust\nfn x() {}\n```\n\n| a | b |\n|:-:|--:|\n| 1 |\n\n---\n\n<div>html</div>\n\n\
            text ![alt](img/a.png) more ![[b.png|80]] ![x](https://x.org/a.png)\n\n###### small\n";
        struct Markdown(Entity<markdown_gpui::Preview>);
        impl WidgetRenderer for Markdown {
            fn render(&self, widget: Widget, window: &mut Window, cx: &mut App) -> AnyElement {
                self.0.update(cx, |preview, cx| {
                    preview.render_block(widget.source, window, cx)
                })
            }
        }
        let markdown = |cx: &mut App| -> Rc<dyn WidgetRenderer> {
            let colors = theme::markdown_colors();
            let preview = cx.new(|_| markdown_gpui::Preview::new("/nowhere".into(), colors));
            Rc::new(Markdown(preview))
        };
        let (editor, cx) = file_with_widgets(Some("a.md"), SAMPLE, markdown, cx);
        move_cursor(&editor, SAMPLE.len(), cx);
        cx.run_until_parked();
        let widgets = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            layout
                .lines
                .iter()
                .filter(|line| line.widget)
                .map(|line| line.line_height)
                .collect::<Vec<_>>()
        });
        assert_eq!(widgets.len(), 3, "the code block, the table, the images");
        let row = editor.read_with(cx, |editor, _| {
            editor.layout.as_ref().unwrap().key.line_height
        });
        for height in widgets {
            assert!(
                height > row,
                "measured, not the one-row placeholder: {height:?}"
            );
        }
    }

    /// Draws Typst blocks as the preview draws them in the app.
    struct Slices(Entity<typst_gpui::Preview>);

    impl WidgetRenderer for Slices {
        fn render(&self, widget: Widget, _: &mut Window, cx: &mut App) -> AnyElement {
            self.0
                .update(cx, |preview, cx| {
                    preview.render_slice(widget.source, widget.offset, cx)
                })
                .expect("a slice for every widget")
        }

        fn offset_at(
            &self,
            widget: Widget,
            position: Point<Pixels>,
            width: Pixels,
            cx: &mut App,
        ) -> Option<usize> {
            self.0
                .read(cx)
                .slice_offset(widget.source, widget.offset, position, width)
        }
    }

    /// An editor showing the Typst `text` live, with the blocks of `text`
    /// compiled, drawn by the preview.
    fn typst_live<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        let blocks = BlockMap::compile(text, 300.);
        let preview_blocks = blocks.clone();
        let slices = move |cx: &mut App| -> Rc<dyn WidgetRenderer> {
            let colors = theme::preview_colors();
            let preview = cx.new(|cx| typst_gpui::Preview::new("/nowhere".into(), colors, cx));
            preview.update(cx, |preview, cx| preview.show_blocks(preview_blocks, cx));
            Rc::new(Slices(preview))
        };
        let (editor, cx) = file_with_widgets(Some("a.typ"), text, slices, cx);
        editor.update(cx, |editor, cx| editor.set_typst_blocks(Some(blocks), cx));
        cx.run_until_parked();
        (editor, cx)
    }

    /// The display lines that are widgets, and their heights.
    fn widget_heights(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> Vec<Pixels> {
        editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            layout
                .lines
                .iter()
                .filter(|line| line.widget)
                .map(|line| line.line_height)
                .collect()
        })
    }

    #[gpui::test]
    fn live_typst_blocks_are_drawn_as_slices(cx: &mut TestAppContext) {
        const TEXT: &str = "#set text(12pt)\n= Title\n\nA paragraph.\n\n$ x^2 $\n\nlast\n";
        let (editor, cx) = typst_live(TEXT, cx);
        let heights = widget_heights(&editor, cx);
        assert_eq!(heights.len(), 4, "the cursor is on the set rule");
        let row = editor.read_with(cx, |editor, _| {
            editor.layout.as_ref().unwrap().key.line_height
        });
        for height in heights {
            assert!(
                height > px(0.) && height != row,
                "measured, not the one-row placeholder: {height:?}"
            );
        }

        move_cursor(&editor, TEXT.find("paragraph").unwrap(), cx);
        cx.run_until_parked();
        assert_eq!(widget_heights(&editor, cx).len(), 3, "it shows its source");

        editor.update(cx, |editor, cx| editor.set_live(false, cx));
        cx.run_until_parked();
        assert!(widget_heights(&editor, cx).is_empty(), "source again");
    }

    #[gpui::test]
    fn a_click_on_a_slice_puts_the_cursor_at_the_source_shown_there(cx: &mut TestAppContext) {
        const TEXT: &str = "= Title\n\n  Hello world\n";
        let (editor, cx) = typst_live(TEXT, cx);
        // The cursor is in the heading; the paragraph is display line 2.
        let click = |x: f32, editor: &Entity<Editor>, cx: &mut VisualTestContext| {
            let at = editor.read_with(cx, |editor, _| {
                let layout = editor.layout.as_ref().expect("laid out");
                let line = &layout.lines[2];
                assert!(line.widget);
                let x = if x < 0. {
                    layout.bounds.size.width + px(x)
                } else {
                    px(x)
                };
                layout.content_to_window(point(x, line.top + line.height() / 2.))
            });
            cx.simulate_click(at, gpui::Modifiers::none());
            cursor(editor, cx)
        };

        assert_eq!(
            click(1., &editor, cx),
            TEXT.find('H').unwrap(),
            "before the H"
        );
        move_cursor(&editor, 0, cx);
        cx.run_until_parked();
        let end = TEXT.find("world").unwrap() + "world".len();
        assert_eq!(click(-1., &editor, cx), end, "past the end of the line");
    }

    #[gpui::test]
    fn up_and_down_enter_a_widget_at_the_side_they_come_from(cx: &mut TestAppContext) {
        let (editor, cx) = file_with(Some("note.md"), CODE, cx);
        move_cursor(&editor, CODE.len(), cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("up");
        assert!(widget_line(&editor, 2, cx).is_some(), "still closed");
        cx.simulate_keystrokes("up");
        assert_eq!(cursor(&editor, cx), CODE_BLOCK.end, "at its end");
        assert_eq!(shown_line(&editor, 4, cx), "```", "open");

        move_cursor(&editor, 0, cx);
        cx.run_until_parked();
        assert!(widget_line(&editor, 2, cx).is_some(), "closed again");
        cx.simulate_keystrokes("down down");
        assert_eq!(cursor(&editor, cx), CODE_BLOCK.start, "at its start");
        assert_eq!(shown_line(&editor, 2, cx), "```", "open");
        cx.simulate_keystrokes("down");
        assert_eq!(
            &CODE[cursor(&editor, cx)..][..4],
            "code",
            "on to its next line"
        );
    }

    #[gpui::test]
    fn the_clicked_line_stays_put_when_a_block_above_it_closes(cx: &mut TestAppContext) {
        let code: String = (0..30).map(|i| format!("let x{i} = {i};\n")).collect();
        let lines: String = (0..60).map(|i| format!("line {i}\n\n")).collect();
        let text = format!("```\n{code}```\n\n{lines}");
        let (editor, cx) = file_with(Some("note.md"), &text, cx);
        move_cursor(&editor, 10, cx);
        cx.run_until_parked();
        assert!(
            widget_line(&editor, 0, cx).is_none(),
            "the cursor opened it"
        );
        editor.update(cx, |editor, cx| {
            editor.scroll_y = px(900.);
            cx.notify();
        });
        cx.run_until_parked();

        // A line a bit below the top of the text area.
        let target = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            layout.offset_for_position(point(px(1.), layout.scroll_y + px(60.)))
        });
        assert!(
            target > text.find("line").expect("in text"),
            "below the block"
        );
        let before = window_position(&editor, target, cx);
        cx.simulate_click(before, gpui::Modifiers::none());
        assert_eq!(cursor(&editor, cx), target);
        assert!(widget_line(&editor, 0, cx).is_some(), "the block closed");
        assert_eq!(window_position(&editor, target, cx), before);
    }

    #[gpui::test]
    fn a_click_on_a_checkbox_toggles_it(cx: &mut TestAppContext) {
        let task = "- [ ] task\n\nend";
        let (editor, cx) = file_with(Some("note.md"), task, cx);
        move_cursor(&editor, task.len(), cx);
        cx.run_until_parked();
        assert_eq!(shown_line(&editor, 0, cx), "☐ task");

        let on_box = window_position(&editor, "- ".len(), cx);
        cx.simulate_click(on_box, gpui::Modifiers::none());
        assert_eq!(text(&editor, cx), "- [x] task\n\nend");
        assert_eq!(cursor(&editor, cx), task.len(), "the cursor stayed");
        assert_eq!(shown_line(&editor, 0, cx), "☑ task");

        cx.simulate_click(on_box, gpui::Modifiers::none());
        assert_eq!(text(&editor, cx), task, "unticked");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&editor, cx), "- [x] task\n\nend", "one undo step each");

        let on_text = window_position(&editor, task.find("task").expect("in text"), cx);
        cx.simulate_click(on_text, gpui::Modifiers::none());
        assert_eq!(
            text(&editor, cx),
            "- [x] task\n\nend",
            "the text isn't the box"
        );
        assert_eq!(
            shown_line(&editor, 0, cx),
            "- [x] task",
            "it opened the item"
        );
    }

    #[gpui::test]
    fn secondary_click_follows_a_link_without_moving_the_cursor(cx: &mut TestAppContext) {
        let text = "see [[Other|the note]] here";
        let (editor, cx) = file_with(Some("note.md"), text, cx);
        let followed = Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = followed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event, _| {
                if let EditorEvent::FollowLink(link) = event {
                    observed.borrow_mut().push((link.dest.clone(), link.kind));
                }
            })
            .detach();
        });

        let on_link = window_position(&editor, text.find("note").expect("in text"), cx);
        cx.simulate_click(on_link, gpui::Modifiers::secondary_key());
        assert_eq!(*followed.borrow(), [("Other".to_string(), LinkKind::Wiki)]);
        assert_eq!(cursor(&editor, cx), 0, "the cursor stayed");

        cx.simulate_click(on_link, gpui::Modifiers::none());
        assert_eq!(followed.borrow().len(), 1, "a plain click doesn't follow");
        assert_ne!(cursor(&editor, cx), 0);
    }

    #[gpui::test]
    fn a_click_puts_the_cursor_where_the_text_is_shown(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("first line\nsecond line", cx);
        let position = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            let target = layout.position_for_offset(14);
            // Slightly inside the character, as a real click would be.
            layout.content_to_window(point(target.x + px(1.), target.y + px(2.)))
        });
        cx.simulate_click(position, gpui::Modifiers::none());
        assert_eq!(cursor(&editor, cx), 14);
    }

    #[gpui::test]
    fn ime_composition_is_shown_and_committed(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("ab", cx);
        move_cursor(&editor, 1, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.replace_and_mark_text_in_range(None, "ä", None, window, cx);
        });
        cx.run_until_parked();
        let underlined = editor.read_with(cx, |editor, _| {
            let layout = editor.layout.as_ref().expect("laid out");
            layout.map.lines()[0]
                .runs
                .iter()
                .map(|run| (run.len, run.style.underline))
                .collect::<Vec<_>>()
        });
        assert_eq!(underlined, [(1, false), (2, true), (1, false)]);
        cx.simulate_input("x");
        assert_eq!(text(&editor, cx), "axb", "the composition was replaced");
    }

    #[gpui::test]
    fn typing_a_query_selects_matches_and_enter_walks_them(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("one two one two one", cx);
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("one");
        assert_eq!(
            text(&editor, cx),
            "one two one two one",
            "typed into the bar"
        );
        assert_eq!(found(&editor, cx), (3, Some(0)));
        assert_eq!(selection(&editor, cx), 0..3);

        cx.simulate_keystrokes("enter");
        assert_eq!(
            (selection(&editor, cx), found(&editor, cx).1),
            (8..11, Some(1))
        );
        cx.simulate_keystrokes("shift-enter shift-enter");
        assert_eq!(
            (selection(&editor, cx), found(&editor, cx).1),
            (16..19, Some(2))
        );
        cx.simulate_keystrokes("enter");
        assert_eq!(selection(&editor, cx), 0..3, "wraps around");
    }

    #[gpui::test]
    fn a_match_in_a_widget_marks_it_until_selecting_the_match_opens_it(cx: &mut TestAppContext) {
        const TEXT: &str = "code\n\n```\ncode\n```\n";
        let block = 6..18;
        let (editor, cx) = file_with(Some("note.md"), TEXT, cx);
        let mark = |editor: &Entity<Editor>, cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| editor.widget_mark(&block))
        };
        assert_eq!(mark(&editor, cx), None, "nothing searched");

        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("code");
        assert_eq!(selection(&editor, cx), 0..4, "the match before it");
        assert!(widget_line(&editor, 2, cx).is_some(), "still closed");
        assert_eq!(mark(&editor, cx), Some(theme::MATCH));

        cx.simulate_keystrokes("enter");
        assert_eq!(selection(&editor, cx), 10..14);
        assert_eq!(widget_line(&editor, 2, cx), None, "open, the match visible");
    }

    /// How long the work done on every keystroke takes for large files:
    /// decorating the whole text and building the display map, and for
    /// Typst the compile the live view waits for. Run with
    /// `cargo test --release -- --ignored --nocapture keystroke_cost`;
    /// the numbers are in `docs/live-editor.md`.
    #[test]
    #[ignore]
    fn keystroke_cost() {
        fn time(label: &str, text: &str, decorate: impl Fn(&str) -> Decorations) {
            let runs = 10;
            let start = std::time::Instant::now();
            let mut decorations = Decorations::default();
            for _ in 0..runs {
                decorations = decorate(text);
            }
            let decorating = start.elapsed() / runs;
            let open = decorations.open_nodes(&(0..0));
            let start = std::time::Instant::now();
            for _ in 0..runs {
                display_map::DisplayMap::decorated(text, None, &decorations, &open);
            }
            let mapping = start.elapsed() / runs;
            println!(
                "{label} {} KB: decorate {decorating:?}, display map {mapping:?}",
                text.len() / 1024
            );
        }
        let markdown_block = "## Heading\n\nSome *emphasis*, **strong**, `code` and a [link](https://x.org) \
            in a paragraph long enough to wrap, with [[a wiki link]] too.\n\n\
            - item one\n- [ ] a task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn x() {}\n```\n\n";
        let typst_block = "== Heading\n\nSome _emphasis_, *strong*, `code` and a #link(\"https://x.org\")[link] \
            in a paragraph long enough to wrap, with $x^2$ inline.\n\n- item one\n- item two\n\n\
            $ sum_(k=0)^n k $\n\n#figure(rect(width: 1cm), caption: [A box])\n\n";
        for kb in [100, 500] {
            let markdown = markdown_block.repeat(kb * 1024 / markdown_block.len());
            time("Markdown", &markdown, |text| Markdown.decorate(text));
            let typst = typst_block.repeat(kb * 1024 / typst_block.len());
            time("Typst source", &typst, |text| {
                Typst {
                    live: false,
                    blocks: None,
                }
                .decorate(text)
            });
            let start = std::time::Instant::now();
            let blocks = BlockMap::compile(&typst, 500.);
            println!(
                "Typst {} KB: compile and cut into blocks {:?} (in the background)",
                typst.len() / 1024,
                start.elapsed()
            );
            time("Typst live", &typst, |text| {
                Typst {
                    live: true,
                    blocks: Some(&*blocks),
                }
                .decorate(text)
            });
        }
    }

    #[test]
    fn ranges_follow_an_edit_unless_they_touch_it() {
        let edit = Edit::between("one two three", "one 2 three");
        assert_eq!(
            edit,
            Edit {
                start: 4,
                old_end: 7,
                new_end: 5
            }
        );
        assert_eq!(edit.follow(0..3), Some(0..3), "before it");
        assert_eq!(edit.follow(8..13), Some(6..11), "after it");
        assert_eq!(edit.follow(4..7), None, "the replaced word");
        assert_eq!(edit.follow(2..5), None, "into it");

        let same = Edit::between("abc", "abc");
        assert_eq!(same.follow(1..2), Some(1..2));
        // Only whole characters count as unchanged: ä and ö share a byte.
        let edit = Edit::between("aä", "aö");
        assert_eq!((edit.start, edit.old_end), (1, 3));
    }

    #[test]
    fn empty_ranges_widen_to_a_character() {
        assert_eq!(visible("ab\ncd", 1..1), 1..2);
        assert_eq!(visible("ab\ncd", 2..2), 1..2, "at the end of a line");
        assert_eq!(visible("ab\ncd", 0..2), 0..2);
    }

    /// The runs of display line `ix` with a problem, as `(shown text,
    /// problem)`.
    fn problems_shown(
        editor: &Entity<Editor>,
        ix: usize,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, Problem)> {
        editor.read_with(cx, |editor, _| {
            let line = &editor.layout.as_ref().expect("laid out").map.lines()[ix];
            let mut at = 0;
            let mut shown = Vec::new();
            for run in &line.runs {
                if let Some(problem) = run.style.problem {
                    shown.push((line.text[at..at + run.len].to_string(), problem));
                }
                at += run.len;
            }
            shown
        })
    }

    /// What the compiler said about `text`: `(range, error)` per message.
    fn diagnosed(text: &str, messages: &[(Range<usize>, bool)]) -> Arc<Diagnosed> {
        Arc::new(Diagnosed {
            path: "a.typ".into(),
            text: text.into(),
            diagnostics: messages
                .iter()
                .map(|(range, error)| typst_gpui::Diagnostic {
                    severity: if *error {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                    message: "message".into(),
                    location: None,
                    range: Some(range.clone()),
                })
                .collect(),
        })
    }

    #[gpui::test]
    fn compile_errors_are_underlined_where_the_text_is_unchanged(cx: &mut TestAppContext) {
        const TEXT: &str = "#nope(1)\nok $x\n";
        let (editor, cx) = file_with(Some("a.typ"), TEXT, cx);
        let messages = diagnosed(
            TEXT,
            &[(1..5, true), (TEXT.len() - 1..TEXT.len() - 1, false)],
        );
        editor.update(cx, |editor, cx| editor.set_diagnostics(Some(messages), cx));
        cx.run_until_parked();
        assert_eq!(
            problems_shown(&editor, 0, cx),
            [("nope".into(), Problem::Error)]
        );
        assert_eq!(
            problems_shown(&editor, 1, cx),
            [("x".into(), Problem::Warning)],
            "the empty range at the line's end"
        );

        // Typing before the error moves it along.
        move_cursor(&editor, 0, cx);
        cx.simulate_input("// ");
        cx.run_until_parked();
        assert_eq!(
            problems_shown(&editor, 0, cx),
            [("nope".into(), Problem::Error)]
        );
        assert_eq!(
            problems_shown(&editor, 1, cx),
            [("x".into(), Problem::Warning)]
        );

        // Typing where a message points hides it until the next compile.
        let edited = text(&editor, cx);
        let warning = edited.len() - 2..edited.len() - 1;
        let messages = diagnosed(&edited, &[(4..8, true), (warning, false)]);
        editor.update(cx, |editor, cx| editor.set_diagnostics(Some(messages), cx));
        move_cursor(&editor, 6, cx);
        cx.simulate_input("x");
        cx.run_until_parked();
        assert_eq!(text(&editor, cx), "// #noxpe(1)\nok $x\n");
        assert_eq!(problems_shown(&editor, 0, cx), []);
        assert_eq!(
            problems_shown(&editor, 1, cx),
            [("x".into(), Problem::Warning)]
        );
    }

    #[gpui::test]
    fn a_rendered_block_with_an_error_is_marked(cx: &mut TestAppContext) {
        const TEXT: &str = "= Title\n\nA paragraph.\n";
        let (editor, cx) = typst_live(TEXT, cx);
        let paragraph = TEXT.find('A').unwrap()..TEXT.len() - 1;
        let mark = |editor: &Entity<Editor>, cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| editor.widget_mark(&paragraph))
        };
        assert_eq!(mark(&editor, cx), None);
        let messages = diagnosed(TEXT, &[(paragraph.start + 2..paragraph.start + 5, true)]);
        editor.update(cx, |editor, cx| editor.set_diagnostics(Some(messages), cx));
        cx.run_until_parked();
        assert_eq!(mark(&editor, cx), Some(theme::ERROR_MARK));
    }

    #[gpui::test]
    fn the_search_starts_at_the_cursor(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("ab ab ab", cx);
        move_cursor(&editor, 4, cx);
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("ab");
        assert_eq!(selection(&editor, cx), 6..8);
    }

    #[gpui::test]
    fn reopening_selects_the_old_query_so_typing_replaces_it(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("foo bar", cx);
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("foo");
        cx.simulate_keystrokes("escape");
        assert!(!is_open(&editor, cx));
        move_cursor(&editor, 7, cx);

        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("bar");
        assert_eq!(found(&editor, cx), (1, Some(0)));
        assert_eq!(selection(&editor, cx), 4..7, "searched for bar, not foobar");
    }

    #[gpui::test]
    fn editor_keys_do_not_reach_the_text_while_the_bar_has_focus(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("", cx);
        cx.simulate_input("abc");
        assert_eq!(text(&editor, cx), "abc");
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("b");
        cx.simulate_keystrokes("secondary-z left backspace tab");
        assert_eq!(
            text(&editor, cx),
            "abc",
            "undo and arrows stayed in the bar"
        );
        assert_eq!(found(&editor, cx), (0, None), "backspace emptied the query");
    }

    #[gpui::test]
    fn replace_changes_only_the_selected_match(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("cat cat cat", cx);
        cx.simulate_keystrokes(find_bar::REPLACE_KEY);
        assert!(is_open(&editor, cx));
        // The search field has focus; tab goes to the replace field, where
        // Enter replaces.
        cx.simulate_input("cat");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("dog");
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&editor, cx), "dog cat cat");
        assert_eq!(selection(&editor, cx), 4..7, "the next match is selected");

        // The cursor moved away: Enter first goes to a match, unseen text
        // is never replaced.
        move_cursor(&editor, 0, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&editor, cx), "dog cat cat");
        assert_eq!(selection(&editor, cx), 4..7);
    }

    #[gpui::test]
    fn replace_all_is_one_undo_step_and_keeps_the_selection(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("cat x\ncat x cat", cx);
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("x");
        cx.simulate_keystrokes("enter");
        assert_eq!(selection(&editor, cx), 10..11);

        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("cat");
        cx.simulate_keystrokes(find_bar::REPLACE_KEY);
        cx.simulate_input("lion");
        cx.simulate_keystrokes("secondary-alt-enter");
        assert_eq!(text(&editor, cx), "lion x\nlion x lion");
        assert_eq!(found(&editor, cx).0, 0);
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().selected_text().to_string()),
            "lion",
            "still on the second line's match, not moved to the end"
        );

        cx.simulate_keystrokes("escape secondary-z");
        assert_eq!(text(&editor, cx), "cat x\ncat x cat");
    }

    #[gpui::test]
    fn matches_follow_edits_and_escape_closes_the_bar_first(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("a", cx);
        let closed = Rc::new(std::cell::Cell::new(false));
        let observed = closed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event, _| {
                if let EditorEvent::Close = event {
                    observed.set(true);
                }
            })
            .detach();
        });

        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("a");
        editor.update_in(cx, |editor, window, _| window.focus(&editor.focus_handle));
        move_cursor(&editor, 1, cx);
        cx.simulate_input("a");
        assert_eq!(text(&editor, cx), "aa");
        assert_eq!(found(&editor, cx), (2, Some(0)));

        cx.simulate_keystrokes("escape");
        assert!(!is_open(&editor, cx));
        assert!(!closed.get(), "only the bar closed");
        cx.simulate_keystrokes("escape");
        assert!(closed.get());
    }

    #[gpui::test]
    fn an_invalid_regex_finds_nothing(cx: &mut TestAppContext) {
        let (editor, cx) = editor_with("(a)", cx);
        cx.simulate_keystrokes("secondary-f");
        let bar = editor.read_with(cx, |editor, _| editor.find_bar.clone());
        bar.update(cx, |bar, cx| bar.toggle_option(true, cx));
        cx.simulate_input("(");
        assert_eq!(found(&editor, cx), (0, None));
        assert!(editor.read_with(cx, |editor, _| matches!(
            editor.find.query,
            CompiledQuery::Invalid
        )));
    }
}
