//! The GPUI element that lays out and paints the editor's text.

use std::rc::Rc;

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, Style, TextAlign, Window, fill,
    point, px, relative, rgb, rgba, size,
};

use super::{
    Editor,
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
        let (key, decorations, mut cache) = self.editor.update(cx, |editor, _| {
            let key = editor.shape_key(style, line_height);
            let cache = std::mem::take(&mut editor.shape_cache);
            (key, editor.decorations.clone(), cache)
        });
        let shaped = cache.layout(
            key.clone(),
            self.editor.read(cx).buffer().text(),
            &decorations,
            window,
        );
        let mut layout = TextLayout::new(bounds, scroll_y, key, shaped);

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

            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
    }
}
