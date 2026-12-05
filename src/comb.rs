//! The honeycomb screen: paints the cells, tracks hover and reports clicks.
//! Geometry lives in [`crate::honeycomb`].

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, EventEmitter, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder,
    Pixels, Point, Render, Window, canvas, div, prelude::*, px, rgb,
};

use crate::{
    honeycomb::{CELLS, HUB_INDEX, Layout},
    theme,
};

/// Space kept free between the comb and the window edge.
const PADDING: Pixels = px(32.);
/// Outline width of a cell.
const STROKE: Pixels = px(1.5);

pub enum CombEvent {
    /// The center cell was clicked.
    OpenHub,
}

#[derive(Default)]
pub struct Comb {
    /// Where the comb was last painted; mouse positions are mapped back
    /// to cells through this.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Cell under the pointer, highlighted.
    hovered: Option<usize>,
}

impl EventEmitter<CombEvent> for Comb {}

impl Comb {
    /// Forgets the hover, e.g. when the comb is left via a click.
    pub fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.hovered = None;
        cx.notify();
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<usize> {
        Layout::fit(self.bounds.get(), PADDING).hit_test(position)
    }

    fn track_hover(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hovered = self.cell_at(event.position);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn click(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.cell_at(event.position) == Some(HUB_INDEX) {
            cx.emit(CombEvent::OpenHub);
        }
    }
}

impl Render for Comb {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let hovered = self.hovered;

        div()
            .size_full()
            .on_mouse_move(cx.listener(Self::track_hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::click))
            .when(hovered == Some(HUB_INDEX), |this| this.cursor_pointer())
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, (), window, _| {
                        let layout = Layout::fit(b, PADDING);
                        for (i, hex) in CELLS.iter().enumerate() {
                            let corners = layout.corners(hex);
                            let is_hovered = hovered == Some(i);

                            let mut fill = PathBuilder::fill();
                            fill.add_polygon(&corners, true);
                            if let Ok(path) = fill.build() {
                                let color = if is_hovered {
                                    theme::BORDER
                                } else {
                                    theme::SURFACE
                                };
                                window.paint_path(path, rgb(color));
                            }

                            let mut outline = PathBuilder::stroke(STROKE);
                            outline.add_polygon(&corners, true);
                            if let Ok(path) = outline.build() {
                                let color = if is_hovered {
                                    theme::ACCENT
                                } else {
                                    theme::BORDER
                                };
                                window.paint_path(path, rgb(color));
                            }
                        }
                    },
                )
                .size_full(),
            )
    }
}
