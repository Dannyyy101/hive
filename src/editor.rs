//! A plain multi-line text editor built directly on GPUI's text system:
//! soft wrapping, cursor and selection (keyboard and mouse), clipboard,
//! IME composition, vertical scrolling and find and replace.
//!
//! Starting point was GPUI's single-line `examples/input.rs`; the layout part
//! ([`TextLayout`]) is what makes it multi-line.

use std::{collections::HashMap, ops::Range, rc::Rc};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font,
    GlobalElementId, Hsla, InspectorElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Rgba, ScrollWheelEvent, SharedString,
    Style, Subscription, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, rgb, rgba, size,
};

use crate::{
    buffer::{AfterReplace, Buffer, Motion},
    find_bar::{self, FindBar, FindBarEvent, Status},
    project::{Document, RelPath},
    search::{self, Matcher},
    text, theme,
};

actions!(
    editor,
    [
        Backspace,
        Delete,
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
        DocumentStart,
        DocumentEnd,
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
}

pub enum EditorEvent {
    /// The user asked to leave the editor (escape).
    Close,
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
    is_selecting: bool,
    /// Layout from the last frame, for mapping between offsets and positions.
    layout: Option<Rc<TextLayout>>,
    shape_cache: ShapeCache,
    /// Bumped whenever another document is shown.
    document_generation: u64,
    find_bar: Entity<FindBar>,
    find: FindState,
    _subscriptions: Vec<Subscription>,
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
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let find_bar = cx.new(FindBar::new);
        let subscription = cx.subscribe_in(&find_bar, window, Self::on_find_event);
        Self {
            focus_handle: cx.focus_handle(),
            document: Document::default(),
            goal_x: None,
            scroll_y: px(0.),
            autoscroll: false,
            is_selecting: false,
            layout: None,
            shape_cache: ShapeCache::default(),
            document_generation: 0,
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

    fn buffer(&self) -> &Buffer {
        &self.document.buffer
    }

    /// Runs `f` on the buffer, then scrolls the cursor into view.
    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Buffer)) {
        f(&mut self.document.buffer);
        self.goal_x = None;
        self.reveal_cursor(cx);
        self.refresh_matches(cx);
    }

    fn reveal_cursor(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = true;
        cx.notify();
    }

    // --- Movement ------------------------------------------------------------

    fn motion(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.change(cx, |buffer| buffer.motion(motion, extend));
    }

    /// One visual row up (`-1.`) or down (`1.`), keeping the goal column.
    fn move_vertically(&mut self, rows: f32, extend: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let current = layout.position_for_offset(self.buffer().cursor());
        let x = self.goal_x.unwrap_or(current.x);
        let y = current.y + layout.line_height * rows;
        let offset = if y < px(0.) {
            0
        } else if y >= layout.height {
            self.buffer().text().len()
        } else {
            layout.offset_for_position(point(x, y + layout.line_height / 2.))
        };
        self.change(cx, |buffer| buffer.move_to(offset, extend));
        self.goal_x = Some(x);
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

    fn offset_for_mouse(&self, position: Point<Pixels>) -> usize {
        self.layout.as_ref().map_or(0, |layout| {
            layout.offset_for_position(layout.window_to_content(position))
        })
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        let offset = self.offset_for_mouse(event.position);
        self.change(cx, |buffer| buffer.move_to(offset, event.modifiers.shift));
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let offset = self.offset_for_mouse(event.position);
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
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.layout.as_ref()?;
        let start = layout.content_to_window(layout.position_for_offset(range.start));
        let end = layout.content_to_window(layout.position_for_offset(range.end));
        let width = if end.y == start.y {
            end.x - start.x
        } else {
            px(1.)
        };
        Some(Bounds::new(
            start,
            size(width.max(px(1.)), layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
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
            Up => |this, cx| this.move_vertically(-1., false, cx),
            Down => |this, cx| this.move_vertically(1., false, cx),
            SelectUp => |this, cx| this.move_vertically(-1., true, cx),
            SelectDown => |this, cx| this.move_vertically(1., true, cx),
            SelectAll => |this, cx| this.change(cx, Buffer::select_all),
            Backspace => |this, cx| this.change(cx, Buffer::backspace),
            Delete => |this, cx| this.change(cx, Buffer::delete),
            Newline => |this, cx| this.change(cx, |buffer| buffer.insert("\n")),
            Tab => |this, cx| this.change(cx, |buffer| buffer.insert(INDENT)),
            Undo => |this, cx| this.change(cx, |buffer| {
                buffer.undo();
            }),
            Redo => |this, cx| this.change(cx, |buffer| {
                buffer.redo();
            }),
        });
        let text_area = root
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

// --- Layout -------------------------------------------------------------------

/// The shaped text of one frame plus where it sits on screen.
struct TextLayout {
    /// The visible text area, in window coordinates.
    bounds: Bounds<Pixels>,
    scroll_y: Pixels,
    line_height: Pixels,
    /// One entry per `\n`-separated line; never empty.
    lines: Rc<Vec<Line>>,
    /// Height of all lines together.
    height: Pixels,
}

struct Line {
    /// Byte offset of the line's first character in the content.
    start: usize,
    /// Distance from the top of the content.
    top: Pixels,
    shaped: WrappedLine,
}

impl Line {
    fn rows(&self) -> usize {
        self.shaped.wrap_boundaries().len() + 1
    }
}

impl TextLayout {
    /// Top-left of the character at `offset`, in content coordinates.
    fn position_for_offset(&self, offset: usize) -> Point<Pixels> {
        let ix = self
            .lines
            .partition_point(|line| line.start <= offset)
            .saturating_sub(1);
        let Some(line) = self.lines.get(ix) else {
            return Point::default();
        };
        let local = line
            .shaped
            .position_for_index(offset - line.start, self.line_height)
            .unwrap_or_default();
        point(local.x, line.top + local.y)
    }

    /// Closest character boundary to `position`, in content coordinates.
    fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        let ix = self
            .lines
            .partition_point(|line| line.top <= position.y)
            .saturating_sub(1);
        let Some(line) = self.lines.get(ix) else {
            return 0;
        };
        let bottom = self.line_height * line.rows() as f32 - px(1.);
        let local = point(
            position.x.max(px(0.)),
            (position.y - line.top).max(px(0.)).min(bottom),
        );
        let (Ok(index) | Err(index)) = line
            .shaped
            .closest_index_for_position(local, self.line_height);
        line.start + index
    }

    fn content_to_window(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(
            self.bounds.left() + p.x,
            self.bounds.top() + p.y - self.scroll_y,
        )
    }

    fn window_to_content(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(
            p.x - self.bounds.left(),
            p.y - self.bounds.top() + self.scroll_y,
        )
    }
}

// --- Shaping cache ---------------------------------------------------------------

/// Everything a frame's shaped lines depend on.
#[derive(Clone, PartialEq)]
struct ShapeKey {
    /// Which document the text belongs to; revisions restart per document.
    document: u64,
    revision: u64,
    marked: Option<Range<usize>>,
    width: Pixels,
    font_size: Pixels,
    font: Font,
    color: Hsla,
}

/// Shaped lines kept across frames: a frame that only blinks, scrolls or
/// moves the cursor shapes nothing, and an edit reshapes only the lines
/// whose text changed.
#[derive(Default)]
struct ShapeCache {
    key: Option<ShapeKey>,
    lines: Rc<Vec<Line>>,
    /// Shaped lines by text, for the current width and font. Lines with IME
    /// marking are not stored; they are shaped every time.
    by_text: HashMap<String, WrappedLine>,
}

impl ShapeCache {
    fn lines(
        &mut self,
        key: ShapeKey,
        text: &str,
        line_height: Pixels,
        window: &mut Window,
    ) -> Rc<Vec<Line>> {
        if self.key.as_ref() == Some(&key) {
            return self.lines.clone();
        }
        let same_style = self.key.as_ref().is_some_and(|old| {
            (old.width, old.font_size, &old.font, old.color)
                == (key.width, key.font_size, &key.font, key.color)
        });
        // Only lines still present survive into the new map.
        let mut previous = if same_style {
            std::mem::take(&mut self.by_text)
        } else {
            HashMap::new()
        };
        let mut by_text = HashMap::with_capacity(previous.len());

        let mut lines = Vec::new();
        let (mut start, mut top) = (0, px(0.));
        for line_text in text.split('\n') {
            let range = start..start + line_text.len();
            let marked = key
                .marked
                .clone()
                .filter(|m| m.start < range.end && m.end > range.start);
            let shaped = match marked {
                Some(marked) => shape(
                    line_text,
                    &key,
                    Some(marked_within(&marked, &range)),
                    window,
                ),
                None => {
                    if let Some(shaped) = by_text.get(line_text) {
                        WrappedLine::clone(shaped)
                    } else {
                        let shaped = previous
                            .remove(line_text)
                            .unwrap_or_else(|| shape(line_text, &key, None, window));
                        by_text.insert(line_text.to_string(), shaped.clone());
                        shaped
                    }
                }
            };
            let line = Line { start, top, shaped };
            top += line_height * line.rows() as f32;
            lines.push(line);
            start = range.end + 1;
        }

        self.key = Some(key);
        self.by_text = by_text;
        self.lines = Rc::new(lines);
        self.lines.clone()
    }
}

/// `marked` relative to the line at `line`, clipped to it.
fn marked_within(marked: &Range<usize>, line: &Range<usize>) -> Range<usize> {
    let start = marked.start.clamp(line.start, line.end) - line.start;
    let end = marked.end.clamp(line.start, line.end) - line.start;
    start..end
}

/// Shapes one line (no `\n`), soft-wrapped to the key's width; `marked`
/// is underlined.
fn shape(
    text: &str,
    key: &ShapeKey,
    marked: Option<Range<usize>>,
    window: &mut Window,
) -> WrappedLine {
    let run = |len: usize, underline: bool| TextRun {
        len,
        font: key.font.clone(),
        color: key.color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            color: Some(key.color),
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: None,
    };
    let runs = match marked {
        Some(m) => vec![
            run(m.start, false),
            run(m.len(), true),
            run(text.len() - m.end, false),
        ],
        None => vec![run(text.len(), false)],
    };
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            key.font_size,
            &runs,
            Some(key.width),
            None,
        )
        .ok()
        .and_then(|lines| lines.into_iter().next())
        .unwrap_or_default()
}

/// Rectangles covering `range`: the first row from its start to the right
/// edge, full rows in between, the last row from the left edge to its end.
fn range_quads(layout: &TextLayout, range: &Range<usize>, color: Rgba, quads: &mut Vec<PaintQuad>) {
    let start = layout.position_for_offset(range.start);
    let end = layout.position_for_offset(range.end);
    let width = layout.bounds.size.width;
    let line_height = layout.line_height;
    let mut rect = |from: Point<Pixels>, to: Point<Pixels>| {
        quads.push(fill(
            Bounds::from_corners(layout.content_to_window(from), layout.content_to_window(to)),
            color,
        ));
    };
    if start.y == end.y {
        rect(start, point(end.x, end.y + line_height));
    } else {
        rect(start, point(width, start.y + line_height));
        if end.y > start.y + line_height {
            rect(point(px(0.), start.y + line_height), point(width, end.y));
        }
        rect(point(px(0.), end.y), point(end.x, end.y + line_height));
    }
}

// --- Element --------------------------------------------------------------------

struct EditorElement {
    editor: Entity<Editor>,
}

struct EditorPrepaint {
    layout: Rc<TextLayout>,
    /// Find matches, drawn under the selection.
    matches: Vec<PaintQuad>,
    selection: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let editor = self.editor.read(cx);
        let buffer = editor.buffer();
        let selected_range = buffer.selection();
        let cursor = buffer.cursor();
        let autoscroll = editor.autoscroll;
        let mut scroll_y = editor.scroll_y;
        let searched = (editor.document_generation, buffer.revision());

        let style = window.text_style();
        let line_height = window.line_height();
        let key = ShapeKey {
            document: editor.document_generation,
            revision: buffer.revision(),
            marked: buffer.marked(),
            width: bounds.size.width,
            font_size: style.font_size.to_pixels(window.rem_size()),
            font: style.font(),
            color: style.color,
        };
        // Taken out for the duration of shaping, put back with the layout.
        let mut cache = self
            .editor
            .update(cx, |editor, _| std::mem::take(&mut editor.shape_cache));
        let lines = cache.lines(
            key,
            self.editor.read(cx).buffer().text(),
            line_height,
            window,
        );
        let height = lines
            .last()
            .map_or(px(0.), |line| line.top + line_height * line.rows() as f32);

        let mut layout = TextLayout {
            bounds,
            scroll_y,
            line_height,
            lines,
            height,
        };

        let cursor_pos = layout.position_for_offset(cursor);
        if autoscroll {
            if cursor_pos.y < scroll_y {
                scroll_y = cursor_pos.y;
            } else if cursor_pos.y + line_height > scroll_y + bounds.size.height {
                scroll_y = cursor_pos.y + line_height - bounds.size.height;
            }
        }
        let max_scroll = (layout.height - bounds.size.height).max(px(0.));
        scroll_y = scroll_y.max(px(0.)).min(max_scroll);
        layout.scroll_y = scroll_y;

        // Only the matches on screen; stale ones (text changed without a
        // new search) are not drawn at all.
        let mut matches = Vec::new();
        let find = &self.editor.read(cx).find;
        if find.open && find.searched == Some(searched) {
            let visible_start = layout.offset_for_position(point(px(0.), scroll_y));
            let visible_end =
                layout.offset_for_position(point(bounds.size.width, scroll_y + bounds.size.height));
            let first = find.matches.partition_point(|m| m.end <= visible_start);
            for (ix, range) in find.matches.iter().enumerate().skip(first) {
                if range.start > visible_end {
                    break;
                }
                let color = if find.active == Some(ix) && *range != selected_range {
                    theme::MATCH_ACTIVE
                } else {
                    theme::MATCH
                };
                range_quads(&layout, range, rgba(color), &mut matches);
            }
        }

        let mut selection = Vec::new();
        let mut cursor_quad = None;
        if selected_range.is_empty() {
            cursor_quad = Some(fill(
                Bounds::new(
                    layout.content_to_window(cursor_pos),
                    size(px(2.), line_height),
                ),
                rgb(theme::ACCENT),
            ));
        } else {
            range_quads(
                &layout,
                &selected_range,
                rgba(theme::SELECTION),
                &mut selection,
            );
        }

        let layout = Rc::new(layout);
        self.editor.update(cx, |editor, _| {
            editor.scroll_y = scroll_y;
            editor.autoscroll = false;
            editor.layout = Some(layout.clone());
            editor.shape_cache = cache;
        });

        EditorPrepaint {
            layout,
            matches,
            selection,
            cursor: cursor_quad,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        let layout = prepaint.layout.clone();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in prepaint
                .matches
                .drain(..)
                .chain(prepaint.selection.drain(..))
            {
                window.paint_quad(quad);
            }

            for line in layout.lines.iter() {
                let origin = layout.content_to_window(point(px(0.), line.top));
                let height = layout.line_height * line.rows() as f32;
                if origin.y + height < bounds.top() || origin.y > bounds.bottom() {
                    continue;
                }
                line.shaped
                    .paint(
                        origin,
                        layout.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }

            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    /// An editor showing `text`, focused, with the real key bindings.
    fn editor_with<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            bind_keys(cx);
            find_bar::bind_keys(cx);
        });
        let text = text.to_string();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            let mut editor = Editor::new(window, cx);
            let document = Document {
                buffer: Buffer::from_file(&text),
                ..Document::default()
            };
            editor.replace_document(document, cx);
            window.focus(&editor.focus_handle);
            editor
        });
        cx.run_until_parked();
        (editor, cx)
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
                let EditorEvent::Close = event;
                observed.set(true);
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
