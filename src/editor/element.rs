//! The GPUI element that lays out and paints the editor's text.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, ElementInputHandler,
    Entity, GlobalElementId, InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, Style,
    TextAlign, Window, div, fill, point, prelude::*, px, relative, rgb, rgba, size,
};

use super::{
    Editor, Language, Widget, WidgetRenderer,
    layout::{ShapeStyle, TextLayout},
};
use crate::theme;

pub(super) struct EditorElement {
    pub editor: Entity<Editor>,
}

pub(super) struct EditorPrepaint {
    layout: Rc<TextLayout>,
    /// Find matches, drawn under the selection.
    matches: Vec<PaintQuad>,
    selection: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    /// The widgets on screen, prepainted where their lines are.
    widgets: Vec<AnyElement>,
    /// Tints over widgets that hide something: a match, an error.
    marks: Vec<PaintQuad>,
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

        let text_style = window.text_style();
        let style = ShapeStyle {
            width: bounds.size.width,
            font_size: text_style.font_size.to_pixels(window.rem_size()),
            font: text_style.font(),
            color: text_style.color,
        };
        let line_height = window.line_height();
        // The cache is taken out for the duration of shaping and put back
        // with the layout.
        let (key, decorations, mut cache, anchor) = self.editor.update(cx, |editor, _| {
            let key = editor.shape_key(style, line_height);
            let cache = std::mem::take(&mut editor.shape_cache);
            (key, editor.decorations.clone(), cache, editor.anchor.take())
        });
        let widgets = self.editor.read(cx).widgets.clone();
        let shaped = cache.layout(
            key.clone(),
            self.editor.read(cx).buffer().text(),
            &decorations,
            window,
        );
        let mut layout = TextLayout::new(bounds, scroll_y, key.clone(), shaped);

        // Widgets not measured yet, and those on screen (an image that
        // loaded since changes their height), are measured; if a height
        // changed, the lines below move.
        let sources = self.widget_sources(&layout, cx);
        let mut measured: Vec<(usize, AnyElement)> = Vec::new();
        let mut changed = false;
        for source in &sources {
            let line = &layout.lines[source.line];
            let on_screen = line.is_within(scroll_y, scroll_y + bounds.size.height);
            if on_screen || cache.widget_height(&source.source).is_none() {
                let (element, height) = measure(&*widgets, source, bounds.size.width, window, cx);
                changed |= cache.set_widget_height(&source.source, height);
                measured.push((source.line, element));
            }
        }
        if changed {
            let shaped = cache.layout(
                key.clone(),
                self.editor.read(cx).buffer().text(),
                &decorations,
                window,
            );
            layout = TextLayout::new(bounds, scroll_y, key.clone(), shaped);
        }

        // Nodes above the cursor may have opened or closed: the cursor's
        // line stays where it was on screen.
        if let Some(anchor) = anchor.filter(|anchor| anchor.is_for(&key)) {
            scroll_y = layout.position_for_offset(anchor.offset).y - anchor.y;
        }
        let cursor_pos = layout.position_for_offset(cursor);
        let cursor_height = layout.row_height_for_offset(cursor);
        if autoscroll {
            if cursor_pos.y < scroll_y {
                scroll_y = cursor_pos.y;
            } else if cursor_pos.y + cursor_height > scroll_y + bounds.size.height {
                scroll_y = cursor_pos.y + cursor_height - bounds.size.height;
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
                layout.range_quads(range, rgba(color), &mut matches);
            }
        }

        let mut selection = Vec::new();
        let mut cursor_quad = None;
        if selected_range.is_empty() {
            cursor_quad = Some(fill(
                Bounds::new(
                    layout.content_to_window(cursor_pos),
                    size(px(2.), cursor_height),
                ),
                rgb(theme::ACCENT),
            ));
        } else {
            layout.range_quads(&selected_range, rgba(theme::SELECTION), &mut selection);
        }

        let mut marks = Vec::new();
        for source in &sources {
            let line = &layout.lines[source.line];
            let range = source.offset..source.offset + source.source.len();
            if line.is_within(scroll_y, scroll_y + bounds.size.height)
                && let Some(color) = self.editor.read(cx).widget_mark(&range)
            {
                let top_left = layout.content_to_window(point(px(0.), line.top));
                let size = size(bounds.size.width, line.height());
                marks.push(fill(Bounds::new(top_left, size), rgba(color)));
            }
        }

        // The widgets on screen after scrolling, where their lines are.
        let mut on_screen = Vec::new();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for source in sources {
                let line = &layout.lines[source.line];
                if !line.is_within(scroll_y, scroll_y + bounds.size.height) {
                    continue;
                }
                let element = match measured.iter().position(|(ix, _)| *ix == source.line) {
                    Some(at) => measured.swap_remove(at).1,
                    None => {
                        // Scrolled into view just now: measured late, so a
                        // changed height only shows on the next frame.
                        let (element, height) =
                            measure(&*widgets, &source, bounds.size.width, window, cx);
                        if cache.set_widget_height(&source.source, height) {
                            window.request_animation_frame();
                        }
                        element
                    }
                };
                let mut element = element;
                element.prepaint_at(
                    layout.content_to_window(point(px(0.), line.top)),
                    window,
                    cx,
                );
                on_screen.push(element);
            }
        });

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
            widgets: on_screen,
            marks,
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

            for line in layout.lines.iter().filter(|line| !line.widget) {
                let origin = layout.content_to_window(point(px(0.), line.top));
                if origin.y + line.height() < bounds.top() || origin.y > bounds.bottom() {
                    continue;
                }
                if line.rule {
                    // Like the preview's rule: a hairline through the row.
                    let y = origin.y + (line.height() / 2.).floor();
                    window.paint_quad(fill(
                        Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                        rgb(theme::BORDER),
                    ));
                }
                line.shaped
                    .paint(origin, line.line_height, TextAlign::Left, None, window, cx)
                    .ok();
            }
            for widget in &mut prepaint.widgets {
                widget.paint(window, cx);
            }
            for mark in prepaint.marks.drain(..) {
                window.paint_quad(mark);
            }

            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
    }
}

/// A widget line of the layout.
struct WidgetSource {
    /// Its display line.
    line: usize,
    language: Language,
    /// Where its source starts in the text.
    offset: usize,
    source: String,
}

impl EditorElement {
    /// The widget lines in `layout`.
    fn widget_sources(&self, layout: &TextLayout, cx: &App) -> Vec<WidgetSource> {
        let editor = self.editor.read(cx);
        let Some(language) = editor.language() else {
            return Vec::new();
        };
        let text = editor.buffer().text();
        layout
            .map
            .lines()
            .iter()
            .enumerate()
            .filter(|(_, line)| line.widget)
            .map(|(ix, line)| WidgetSource {
                line: ix,
                language,
                offset: line.source.start,
                source: text[line.source.clone()].to_string(),
            })
            .collect()
    }
}

/// The widget at `source`, laid out at `width`, and its height. Each
/// widget gets an id of its own, so the element state of its contents
/// (e.g. a link's pressed state) isn't shared with another widget's that
/// has the same ids.
fn measure(
    widgets: &dyn WidgetRenderer,
    source: &WidgetSource,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, Pixels) {
    let widget = Widget {
        language: source.language,
        offset: source.offset,
        source: &source.source,
    };
    let mut element = div()
        .id(("widget", source.line))
        .w_full()
        .child(widgets.render(widget, window, cx))
        .into_any_element();
    let available = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
    let height = element.layout_as_root(available, window, cx).height;
    (element, height)
}
