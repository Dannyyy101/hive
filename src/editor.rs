//! A plain multi-line text editor built directly on GPUI's text system:
//! soft wrapping, cursor and selection (keyboard and mouse), clipboard,
//! IME composition and vertical scrolling.
//!
//! Starting point was GPUI's single-line `examples/input.rs`; the layout part
//! ([`TextLayout`]) is what makes it multi-line.

use std::{ops::Range, rc::Rc};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InspectorElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollWheelEvent, SharedString, Style,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill,
    point, prelude::*, px, relative, rgb, rgba, size,
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{text, theme};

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
        KeyBinding::new("escape", Close, ctx),
    ]);
}

pub enum EditorEvent {
    /// The user asked to leave the editor (escape).
    Close,
}

pub struct Editor {
    focus_handle: FocusHandle,
    content: String,
    /// Byte range into `content`; empty when there is just a cursor.
    selected_range: Range<usize>,
    /// Whether the cursor sits at the start of `selected_range`.
    selection_reversed: bool,
    /// Text being composed by an IME, shown underlined.
    marked_range: Option<Range<usize>>,
    /// Column to aim for while moving up/down, so the cursor doesn't drift
    /// left when passing through short lines.
    goal_x: Option<Pixels>,
    scroll_y: Pixels,
    /// Scroll the cursor into view on the next frame.
    autoscroll: bool,
    is_selecting: bool,
    /// Layout from the last frame, for mapping between offsets and positions.
    layout: Option<Rc<TextLayout>>,
    /// Workspace-relative path of the open file; `None` for an untitled
    /// buffer.
    path: Option<String>,
    /// Changed since the last load or save.
    dirty: bool,
    /// Bumped on every change to the text, so observers can tell edits from
    /// cursor movement.
    revision: u64,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Editor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            goal_x: None,
            scroll_y: px(0.),
            autoscroll: false,
            is_selecting: false,
            layout: None,
            path: None,
            dirty: false,
            revision: 0,
        }
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Replaces the buffer, e.g. with a freshly opened file. `None` makes it
    /// untitled.
    pub fn load(&mut self, path: Option<String>, content: String, cx: &mut Context<Self>) {
        self.content = content;
        self.path = path;
        self.dirty = false;
        self.revision += 1;
        self.marked_range = None;
        self.is_selecting = false;
        self.scroll_y = px(0.);
        self.move_to(0, cx);
    }

    /// Records that the buffer was written to `path`.
    pub fn mark_saved(&mut self, path: String, cx: &mut Context<Self>) {
        self.path = Some(path);
        self.dirty = false;
        cx.notify();
    }

    fn cursor(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.goal_x = None;
        self.reveal_cursor(cx);
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.goal_x = None;
        self.reveal_cursor(cx);
    }

    fn reveal_cursor(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = true;
        cx.notify();
    }

    // --- Offsets -----------------------------------------------------------

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn previous_word_start(&self, offset: usize) -> usize {
        self.content[..offset]
            .split_word_bound_indices()
            .rev()
            .find(|(_, word)| !word.trim().is_empty())
            .map_or(0, |(idx, _)| idx)
    }

    fn next_word_end(&self, offset: usize) -> usize {
        self.content[offset..]
            .split_word_bound_indices()
            .find(|(_, word)| !word.trim().is_empty())
            .map_or(self.content.len(), |(idx, word)| offset + idx + word.len())
    }

    fn line_start(&self, offset: usize) -> usize {
        self.content[..offset].rfind('\n').map_or(0, |idx| idx + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |idx| offset + idx)
    }

    /// Where the cursor lands one visual row up (`-1.`) or down (`1.`), and
    /// the column it aimed for.
    fn vertical_target(&self, rows: f32) -> Option<(usize, Pixels)> {
        let layout = self.layout.as_ref()?;
        let current = layout.position_for_offset(self.cursor());
        let x = self.goal_x.unwrap_or(current.x);
        let y = current.y + layout.line_height * rows;
        let offset = if y < px(0.) {
            0
        } else if y >= layout.height {
            self.content.len()
        } else {
            layout.offset_for_position(point(x, y + layout.line_height / 2.))
        };
        Some((offset, x))
    }

    // --- Actions -----------------------------------------------------------

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor()), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((offset, x)) = self.vertical_target(-1.) {
            self.move_to(offset, cx);
            self.goal_x = Some(x);
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((offset, x)) = self.vertical_target(1.) {
            self.move_to(offset, cx);
            self.goal_x = Some(x);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((offset, x)) = self.vertical_target(-1.) {
            self.select_to(offset, cx);
            self.goal_x = Some(x);
        }
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((offset, x)) = self.vertical_target(1.) {
            self.select_to(offset, cx);
            self.goal_x = Some(x);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word_start(self.cursor()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word_end(self.cursor()), cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word_start(self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word_end(self.cursor()), cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor()), cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor()), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_start(self.cursor()), cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_end(self.cursor()), cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn tab(&mut self, _: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, INDENT, window, cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn close(&mut self, _: &Close, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::Close);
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
        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.offset_for_mouse(event.position), cx);
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Clamped to the content on the next prepaint.
        self.scroll_y -= event.delta.pixel_delta(window.line_height()).y;
        cx.notify();
    }

    // --- UTF-16 (what the platform input APIs speak) ------------------------

    fn offset_to_utf16(&self, offset: usize) -> usize {
        text::offset_to_utf16(&self.content, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        text::range_to_utf16(&self.content, range)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        text::range_from_utf16(&self.content, range_utf16)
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
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content.replace_range(range.clone(), new_text);
        self.dirty = true;
        self.revision += 1;
        let cursor = range.start + new_text.len();
        self.marked_range = None;
        self.move_to(cursor, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content.replace_range(range.clone(), new_text);
        self.dirty = true;
        self.revision += 1;
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        // The new selection is relative to the inserted text.
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new| range.start + new.start..range.start + new.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.goal_x = None;
        self.reveal_cursor(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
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
        Some(self.offset_to_utf16(offset))
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .justify_center()
            .cursor(CursorStyle::IBeam)
            .text_color(rgb(theme::TEXT))
            .text_size(px(15.))
            .line_height(px(24.))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::select_all))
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
            )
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
    lines: Vec<Line>,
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

// --- Element --------------------------------------------------------------------

struct EditorElement {
    editor: Entity<Editor>,
}

struct EditorPrepaint {
    layout: Rc<TextLayout>,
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
        let content: SharedString = editor.content.clone().into();
        let selected_range = editor.selected_range.clone();
        let cursor = editor.cursor();
        let marked_range = editor.marked_range.clone();
        let autoscroll = editor.autoscroll;
        let mut scroll_y = editor.scroll_y;

        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let run = TextRun {
            len: content.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match marked_range {
            Some(marked) => vec![
                TextRun {
                    len: marked.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked.len(),
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: content.len() - marked.end,
                    ..run
                },
            ],
            None => vec![run],
        };

        // One shaped line per `\n`-separated line, each soft-wrapped.
        let shaped = window
            .text_system()
            .shape_text(content, font_size, &runs, Some(bounds.size.width), None)
            .unwrap_or_default();
        let mut lines = Vec::with_capacity(shaped.len());
        let (mut start, mut top) = (0, px(0.));
        for shaped in shaped {
            let line = Line { start, top, shaped };
            start += line.shaped.len() + 1;
            top += line_height * line.rows() as f32;
            lines.push(line);
        }

        let mut layout = TextLayout {
            bounds,
            scroll_y,
            line_height,
            lines,
            height: top,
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

        let selection_color = rgba((theme::ACCENT << 8) | 0x40);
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
            // First row from the start to the right edge, full rows in
            // between, last row from the left edge to the end.
            let start = layout.position_for_offset(selected_range.start);
            let end = layout.position_for_offset(selected_range.end);
            let width = bounds.size.width;
            let mut rect = |from: Point<Pixels>, to: Point<Pixels>| {
                selection.push(fill(
                    Bounds::from_corners(
                        layout.content_to_window(from),
                        layout.content_to_window(to),
                    ),
                    selection_color,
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

        let layout = Rc::new(layout);
        self.editor.update(cx, |editor, _| {
            editor.scroll_y = scroll_y;
            editor.autoscroll = false;
            editor.layout = Some(layout.clone());
        });

        EditorPrepaint {
            layout,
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
            for quad in prepaint.selection.drain(..) {
                window.paint_quad(quad);
            }

            for line in &layout.lines {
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
