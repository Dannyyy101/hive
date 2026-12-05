//! The honeycomb screen: paints the cells with the summary of the module
//! each one holds, tracks hover and reports clicks. Geometry lives in
//! [`crate::honeycomb`].

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, EventEmitter, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, Point, Render, Window, canvas, div, prelude::*, px,
    relative, rgb, rgba,
};

use crate::{
    honeycomb::{CELLS, Hex, Layout},
    module::{CellSize, Module},
    theme,
};

/// Space kept free between the comb and the window edge.
const PADDING: Pixels = px(32.);
/// Outline width of a cell.
const STROKE: Pixels = px(1.5);

pub enum CombEvent {
    /// A cell holding a module was clicked.
    Open(Rc<dyn Module>),
}

pub struct Comb {
    /// The module in each of [`CELLS`]; empty cells are inactive.
    modules: Vec<Option<Rc<dyn Module>>>,
    /// Where the comb was last painted; mouse positions are mapped back
    /// to cells through this.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Cell under the pointer, highlighted; only ever one with a module.
    hovered: Option<usize>,
}

impl EventEmitter<CombEvent> for Comb {}

impl Comb {
    /// `modules` pairs indices into [`CELLS`] with the module living there.
    pub fn new(modules: impl IntoIterator<Item = (usize, Rc<dyn Module>)>) -> Self {
        let mut cells = vec![None; CELLS.len()];
        for (cell, module) in modules {
            cells[cell] = Some(module);
        }
        Self {
            modules: cells,
            bounds: Rc::default(),
            hovered: None,
        }
    }

    /// Forgets the hover, e.g. when the comb is left via a click.
    pub fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.hovered = None;
        cx.notify();
    }

    /// The cell under `position`, if it holds a module.
    fn module_at(&self, position: Point<Pixels>) -> Option<usize> {
        Layout::fit(self.bounds.get(), PADDING)
            .hit_test(position)
            .filter(|&cell| self.modules[cell].is_some())
    }

    fn track_hover(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hovered = self.module_at(event.position);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn click(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(cell) = self.module_at(event.position)
            && let Some(module) = self.modules[cell].clone()
        {
            cx.emit(CombEvent::Open(module));
        }
    }
}

/// What a cell of this size is meant to show, given enough room.
fn nominal_size(hex: &Hex) -> CellSize {
    if hex.radius >= 1.5 {
        CellSize::Large
    } else if hex.radius >= 1.0 {
        CellSize::Medium
    } else {
        CellSize::Small
    }
}

/// Lays out each module's summary in the middle of its cell, in as much
/// detail as the cell has room for.
fn layout_summaries(
    modules: &[Option<Rc<dyn Module>>],
    layout: Layout,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let mut summaries = Vec::new();
    for (hex, module) in CELLS.iter().zip(modules) {
        let Some(module) = module else { continue };
        let room = layout.content_box(hex);
        // Too small even for the icon: leave the cell blank rather than
        // let the icon spill over its outline.
        let Some(size) = CellSize::fit(nominal_size(hex), room.size) else {
            continue;
        };
        let mut summary = div()
            .w(room.size.width)
            .h(room.size.height)
            .flex()
            .items_center()
            .justify_center()
            .line_height(relative(1.25))
            .text_color(rgb(theme::TEXT))
            .child(module.summary(size, cx))
            .into_any_element();
        summary.prepaint_as_root(
            room.origin,
            room.size.map(AvailableSpace::Definite),
            window,
            cx,
        );
        summaries.push(summary);
    }
    summaries
}

impl Render for Comb {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let hovered = self.hovered;
        let modules = self.modules.clone();
        let active: Vec<bool> = self.modules.iter().map(Option::is_some).collect();

        div()
            .size_full()
            .on_mouse_move(cx.listener(Self::track_hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::click))
            .when(hovered.is_some(), |this| this.cursor_pointer())
            .child(
                canvas(
                    move |b, window, cx| {
                        bounds.set(b);
                        layout_summaries(&modules, Layout::fit(b, PADDING), window, cx)
                    },
                    move |b, mut summaries, window, cx| {
                        let layout = Layout::fit(b, PADDING);
                        for (i, hex) in CELLS.iter().enumerate() {
                            let corners = layout.corners(hex);
                            let (fill, outline) = if !active[i] {
                                (rgba(theme::EMPTY_CELL), rgba(theme::EMPTY_CELL_BORDER))
                            } else if hovered == Some(i) {
                                (rgb(theme::BORDER), rgb(theme::ACCENT))
                            } else {
                                (rgb(theme::SURFACE), rgb(theme::BORDER))
                            };

                            let mut path = PathBuilder::fill();
                            path.add_polygon(&corners, true);
                            if let Ok(path) = path.build() {
                                window.paint_path(path, fill);
                            }

                            let mut path = PathBuilder::stroke(STROKE);
                            path.add_polygon(&corners, true);
                            if let Ok(path) = path.build() {
                                window.paint_path(path, outline);
                            }
                        }
                        for summary in &mut summaries {
                            summary.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Modifiers, SharedString, TestAppContext};

    use super::*;
    use crate::{honeycomb::HUB_INDEX, module::Icon, placeholder::Placeholder};

    #[gpui::test]
    fn only_cells_with_a_module_open(cx: &mut TestAppContext) {
        let (comb, cx) = cx.add_window_view(|_, cx| {
            let module: Rc<dyn Module> = Rc::new(Placeholder::new("Test", Icon::Calendar, cx));
            Comb::new([(HUB_INDEX, module)])
        });
        let opened = Rc::new(RefCell::new(Vec::new()));
        let events = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&comb, move |_, event, _| {
                let CombEvent::Open(module) = event;
                events.borrow_mut().push(module.name());
            })
            .detach();
        });
        cx.run_until_parked();

        let center = |cell: usize, cx: &mut gpui::VisualTestContext| {
            comb.read_with(cx, |comb, _| {
                Layout::fit(comb.bounds.get(), PADDING)
                    .content_box(&CELLS[cell])
                    .center()
            })
        };

        let empty = center(1, cx);
        cx.simulate_click(empty, Modifiers::none());
        assert!(opened.borrow().is_empty(), "empty cells are inactive");
        cx.simulate_mouse_move(empty, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), None);

        let hub = center(HUB_INDEX, cx);
        cx.simulate_mouse_move(hub, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), Some(HUB_INDEX));
        cx.simulate_click(hub, Modifiers::none());
        assert_eq!(*opened.borrow(), vec![SharedString::from("Test")]);
    }
}
