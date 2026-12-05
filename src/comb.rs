//! The honeycomb screen: paints the tiles with the summary of the module
//! each one holds and the empty grid fading out around them, tracks hover
//! and reports clicks. Geometry lives in [`crate::honeycomb`].

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, EventEmitter, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Point, Render, Task, Window, canvas, div,
    prelude::*, px, relative, rgb,
};

use crate::{
    honeycomb::{self, Layout, Tile},
    module::{CellSize, Module},
    theme,
};

/// Space kept free between the hub with its satellites and the window
/// edge; the decoration may reach into it.
const PADDING: Pixels = px(24.);
/// Outline width of a tile.
const STROKE: Pixels = px(1.5);
/// Width of the glow around a hovered tile; half of it shows outside.
const GLOW: Pixels = px(10.);
/// Placeholder tiles are drawn at this opacity.
const PLACEHOLDER_OPACITY: f32 = 0.4;
/// How often the summaries are redrawn while nothing else changes, so
/// relative times ("edited 5 min ago") stay right.
const REFRESH: Duration = Duration::from_secs(30);

pub enum CombEvent {
    /// A tile holding a module was clicked.
    Open(Rc<dyn Module>),
}

pub struct Comb {
    /// The tiles and the module in each.
    tiles: Rc<[(Tile, Rc<dyn Module>)]>,
    /// The free grid around the tiles, with its opacity.
    decoration: Rc<[(Tile, f32)]>,
    /// Where the comb was last painted; mouse positions are mapped back
    /// to tiles through this.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Index into `tiles` of the one under the pointer.
    hovered: Option<usize>,
    _refresh: Task<()>,
}

impl EventEmitter<CombEvent> for Comb {}

impl Comb {
    pub fn new(tiles: Vec<(Tile, Rc<dyn Module>)>, cx: &mut Context<Self>) -> Self {
        let occupied: Vec<Tile> = tiles.iter().map(|(tile, _)| *tile).collect();
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            tiles: tiles.into(),
            decoration: honeycomb::decoration(&occupied).into(),
            bounds: Rc::default(),
            hovered: None,
            _refresh: refresh,
        }
    }

    /// Forgets the hover, e.g. when the comb is left via a click.
    pub fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.hovered = None;
        cx.notify();
    }

    /// Index into `tiles` of the one under `position`.
    fn tile_at(&self, position: Point<Pixels>) -> Option<usize> {
        let layout = Layout::fit(self.bounds.get(), PADDING);
        self.tiles
            .iter()
            .position(|(tile, _)| layout.contains(*tile, position))
    }

    fn track_hover(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hovered = self.tile_at(event.position);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn click(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tile_at(event.position) {
            cx.emit(CombEvent::Open(self.tiles[index].1.clone()));
        }
    }
}

/// What a tile of this size is meant to show, given enough room.
fn nominal_size(tile: Tile) -> CellSize {
    if tile.size >= 3 {
        CellSize::Large
    } else {
        CellSize::Medium
    }
}

/// `color` (`0xRRGGBB`) at `opacity`.
fn faded(color: u32, opacity: f32) -> Hsla {
    Hsla::from(rgb(color)).opacity(opacity)
}

/// Lays out each module's summary in the middle of its tile, in as much
/// detail as the tile has room for.
fn layout_summaries(
    tiles: &[(Tile, Rc<dyn Module>)],
    layout: Layout,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let mut summaries = Vec::new();
    for (tile, module) in tiles {
        let room = layout.content_box(*tile);
        // Too small even for the icon: leave the tile blank rather than
        // let the icon spill over its outline.
        let Some(size) = CellSize::fit(nominal_size(*tile), room.size) else {
            continue;
        };
        let mut summary = div()
            .w(room.size.width)
            .h(room.size.height)
            .flex()
            .items_center()
            .justify_center()
            .text_center()
            .line_height(relative(1.25))
            .text_color(rgb(theme::TEXT))
            .when(module.is_placeholder(), |this| {
                this.opacity(PLACEHOLDER_OPACITY)
            })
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

/// Fills (`stroke` = `None`) or outlines `tile`.
fn paint_tile(
    layout: &Layout,
    tile: Tile,
    stroke: Option<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let corners = layout.corners(tile);
    let mut path = match stroke {
        Some(width) => PathBuilder::stroke(width),
        None => PathBuilder::fill(),
    };
    path.add_polygon(&corners, true);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// A tile holding a working module: a little lighter than the background,
/// with a trace of the module's tint, glowing in it when hovered.
fn paint_module_tile(layout: &Layout, tile: Tile, tint: u32, hovered: bool, window: &mut Window) {
    if hovered {
        // The fill painted next covers the inner half.
        paint_tile(layout, tile, Some(GLOW), faded(tint, 0.25), window);
    }
    paint_tile(layout, tile, None, rgb(theme::TILE).into(), window);
    let wash = faded(tint, if hovered { 0.06 } else { 0.015 });
    paint_tile(layout, tile, None, wash, window);
    let outline = rgb(if hovered { tint } else { theme::TILE_BORDER });
    paint_tile(layout, tile, Some(STROKE), outline.into(), window);
}

/// A placeholder's tile: dimmed, grey even when hovered.
fn paint_placeholder_tile(layout: &Layout, tile: Tile, hovered: bool, window: &mut Window) {
    let fill = faded(theme::TILE, PLACEHOLDER_OPACITY);
    paint_tile(layout, tile, None, fill, window);
    let outline = if hovered {
        faded(theme::TEXT_MUTED, 0.6)
    } else {
        faded(theme::TILE_BORDER, PLACEHOLDER_OPACITY)
    };
    paint_tile(layout, tile, Some(STROKE), outline, window);
}

impl Render for Comb {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let hovered = self.hovered;
        let tiles = self.tiles.clone();
        let decoration = self.decoration.clone();
        let for_summaries = self.tiles.clone();

        div()
            .size_full()
            .on_mouse_move(cx.listener(Self::track_hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::click))
            .when(hovered.is_some(), |this| this.cursor_pointer())
            .child(
                canvas(
                    move |b, window, cx| {
                        bounds.set(b);
                        layout_summaries(&for_summaries, Layout::fit(b, PADDING), window, cx)
                    },
                    move |b, mut summaries, window, cx| {
                        let layout = Layout::fit(b, PADDING);
                        window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                            // The grid, outlines only: it carries the shape
                            // but offers nothing to click.
                            for (cell, opacity) in decoration.iter() {
                                if layout.bounds(*cell).intersects(&b) {
                                    let color = faded(theme::TILE_BORDER, *opacity);
                                    paint_tile(&layout, *cell, Some(STROKE), color, window);
                                }
                            }
                            for (i, (tile, module)) in tiles.iter().enumerate() {
                                let is_hovered = hovered == Some(i);
                                if module.is_placeholder() {
                                    paint_placeholder_tile(&layout, *tile, is_hovered, window);
                                } else {
                                    let tint = module.tint();
                                    paint_module_tile(&layout, *tile, tint, is_hovered, window);
                                }
                            }
                        });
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

    use gpui::{Modifiers, SharedString, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{
        honeycomb::{HUB, HUB_UP},
        module::Icon,
        placeholder::Placeholder,
    };

    #[gpui::test]
    fn only_tiles_with_a_module_open(cx: &mut TestAppContext) {
        let (comb, cx) = cx.add_window_view(|_, cx| {
            let module: Rc<dyn Module> = Rc::new(Placeholder::new(
                "Test",
                Icon::Calendar,
                theme::TINT_CALENDAR,
                cx,
            ));
            Comb::new(vec![(HUB, module)], cx)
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

        let center = |tile: Tile, cx: &mut VisualTestContext| {
            comb.read_with(cx, |comb, _| {
                Layout::fit(comb.bounds.get(), PADDING)
                    .content_box(tile)
                    .center()
            })
        };

        // A free place next to the hub is decoration: no hover, no click.
        let empty = center(HUB_UP, cx);
        cx.simulate_mouse_move(empty, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), None);
        cx.simulate_click(empty, Modifiers::none());
        assert!(opened.borrow().is_empty());

        let hub = center(HUB, cx);
        cx.simulate_mouse_move(hub, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), Some(0));
        cx.simulate_click(hub, Modifiers::none());
        assert_eq!(*opened.borrow(), vec![SharedString::from("Test")]);
    }
}
