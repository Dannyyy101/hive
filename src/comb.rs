//! The honeycomb screen: paints the tiles with the summary of the module
//! each one holds and the empty grid fading out around them, tracks hover
//! and reports clicks. Geometry lives in [`crate::honeycomb`].

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, EventEmitter, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Point, Render, Window, canvas, div,
    prelude::*, px, relative, rgb,
};

use crate::{
    honeycomb::{self, Layout, Tile},
    module::{self, Detail, Module, TileKind},
    theme,
};

/// Space kept free between the two rings around the center and the
/// window edge; the decoration may reach into it.
const PADDING: Pixels = px(8.);
/// Outline width of a tile.
const STROKE: Pixels = px(1.5);
/// Dash and gap of the dashed outlines.
const DASH: [Pixels; 2] = [px(6.), px(5.)];
/// Width of the glow around a hovered tile; half of it shows outside.
const GLOW: Pixels = px(10.);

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
}

impl EventEmitter<CombEvent> for Comb {}

impl Comb {
    pub fn new(tiles: Vec<(Tile, Rc<dyn Module>)>) -> Self {
        let occupied: Vec<Tile> = tiles.iter().map(|(tile, _)| *tile).collect();
        Self {
            tiles: tiles.into(),
            decoration: honeycomb::decoration(&occupied).into(),
            bounds: Rc::default(),
            hovered: None,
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
    let name_size = module::NAME_SIZE.to_pixels(window.rem_size());
    let mut summaries = Vec::new();
    for (tile, module) in tiles {
        let room = layout.content_box(*tile);
        // Too small even for the icon: leave the tile blank rather than
        // let the icon spill over its outline.
        let name = module.name();
        let run = window.text_style().to_run(name.len());
        let name_width = window
            .text_system()
            .shape_line(name, name_size, &[run], None)
            .width;
        let Some(detail) = Detail::fit(room.size, name_width, name_size) else {
            continue;
        };
        let mut summary = div()
            .w(room.size.width)
            .h(room.size.height)
            .flex()
            .items_center()
            .justify_center()
            .text_center()
            .line_height(relative(module::LINE_HEIGHT))
            .text_color(rgb(theme::TEXT))
            .child(module.summary(detail, cx))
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

/// How to paint a tile's shape.
enum Brush {
    Fill,
    Stroke(Pixels),
    Dashed,
}

fn paint_tile(layout: &Layout, tile: Tile, brush: Brush, color: Hsla, window: &mut Window) {
    let mut path = match brush {
        Brush::Fill => PathBuilder::fill(),
        Brush::Stroke(width) => PathBuilder::stroke(width),
        Brush::Dashed => PathBuilder::stroke(STROKE).dash_array(&DASH),
    };
    path.add_polygon(&layout.corners(tile), true);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// A tile holding `module`, brighter when `hovered`.
fn paint_module_tile(
    layout: &Layout,
    tile: Tile,
    module: &dyn Module,
    hovered: bool,
    window: &mut Window,
) {
    match module.kind() {
        // Filled, outlined in the module's tint; glowing in it on hover.
        TileKind::Ready => {
            let tint = module.tint();
            if hovered {
                // The fill painted next covers the inner half.
                paint_tile(layout, tile, Brush::Stroke(GLOW), faded(tint, 0.25), window);
            }
            paint_tile(layout, tile, Brush::Fill, rgb(theme::TILE).into(), window);
            let outline = faded(tint, if hovered { 1.0 } else { 0.55 });
            paint_tile(layout, tile, Brush::Stroke(STROKE), outline, window);
        }
        // Only a dashed outline: there, but not yet usable.
        TileKind::ComingSoon => {
            let outline = faded(theme::TEXT_MUTED, if hovered { 0.7 } else { 0.4 });
            paint_tile(layout, tile, Brush::Dashed, outline, window);
        }
        // Filled like a working tile, dashed like a free one.
        TileKind::Add => {
            paint_tile(layout, tile, Brush::Fill, rgb(theme::TILE).into(), window);
            let outline = faded(theme::TEXT_MUTED, if hovered { 0.8 } else { 0.45 });
            paint_tile(layout, tile, Brush::Dashed, outline, window);
        }
    }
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
                                    let brush = Brush::Stroke(STROKE);
                                    paint_tile(&layout, *cell, brush, color, window);
                                }
                            }
                            for (i, (tile, module)) in tiles.iter().enumerate() {
                                let is_hovered = hovered == Some(i);
                                paint_module_tile(&layout, *tile, &**module, is_hovered, window);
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
    use crate::{honeycomb::CENTER, module::Icon, placeholder::Placeholder};

    #[gpui::test]
    fn only_tiles_with_a_module_open(cx: &mut TestAppContext) {
        let (comb, cx) = cx.add_window_view(|_, cx| {
            let module: Rc<dyn Module> =
                Rc::new(Placeholder::coming_soon("Test", Icon::Calendar, cx));
            Comb::new(vec![(CENTER, module)])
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

        // A free place next to it is decoration: no hover, no click.
        let empty = center(Tile::new(0, -1), cx);
        cx.simulate_mouse_move(empty, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), None);
        cx.simulate_click(empty, Modifiers::none());
        assert!(opened.borrow().is_empty());

        let hub = center(CENTER, cx);
        cx.simulate_mouse_move(hub, None, Modifiers::none());
        assert_eq!(comb.read_with(cx, |comb, _| comb.hovered), Some(0));
        cx.simulate_click(hub, Modifiers::none());
        assert_eq!(*opened.borrow(), vec![SharedString::from("Test")]);
    }
}
