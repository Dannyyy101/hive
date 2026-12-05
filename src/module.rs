//! What the comb's tiles hold: modules. Each one shows a summary inside its
//! tile and a full view once the tile is clicked.
//!
//! The summary depends on the room its tile has: normally the module's
//! icon and name, in small windows only the icon. [`small`] and [`medium`]
//! draw both the same way for every module.

use gpui::{
    AnyElement, AnyView, App, Pixels, SharedString, Size, Svg, Window, actions, div, prelude::*,
    px, rgb, svg,
};

use crate::{theme, ui_text};

actions!(
    module,
    [
        /// Leaves the open module for the comb.
        BackToComb
    ]
);

/// A self-contained part of Hive living in a tile of the comb.
pub trait Module {
    fn name(&self) -> SharedString;
    fn icon(&self) -> Icon;

    /// The module's own color (`0xRRGGBB`): its icon, its tile's outline
    /// and the glow when hovered.
    fn tint(&self) -> u32;

    /// How the comb draws the tile.
    fn kind(&self) -> TileKind {
        TileKind::Ready
    }

    /// Content of the tile, for the room it has. Called on every frame the
    /// comb is drawn, so it should be cheap.
    fn summary(&self, size: CellSize, cx: &App) -> AnyElement;

    /// The full view, shown in place of the comb after a click. Moves focus
    /// into it. Called again to give focus back (e.g. after the palette), so
    /// it must return the same view every time rather than a fresh one.
    fn open(&self, window: &mut Window, cx: &mut App) -> AnyView;
}

/// How a tile looks in the comb.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileKind {
    /// A working module: filled, outlined in its tint.
    Ready,
    /// A module still to come: dashed outline, grey.
    ComingSoon,
    /// The place to add a module: filled, dashed outline.
    Add,
}

/// Icons, 24 × 24 outlines from Lucide and Tabler, bundled by
/// [`crate::assets`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Notes,
    Calendar,
    GitHub,
    Plus,
}

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::Notes => "icons/notes.svg",
            Icon::Calendar => "icons/calendar.svg",
            Icon::GitHub => "icons/github.svg",
            Icon::Plus => "icons/plus.svg",
        }
    }

    /// The icon as an element, `size` wide and high, drawn in `color`.
    pub fn render(self, size: Pixels, color: u32) -> Svg {
        svg()
            .path(self.path())
            .flex_none()
            .size(size)
            .text_color(rgb(color))
    }
}

/// How much a tile shows; ordered from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CellSize {
    /// Icon, maybe with a badge.
    Small,
    /// Icon and name.
    Medium,
}

impl CellSize {
    /// Room a presentation needs so its text is neither cut off nor
    /// overflowing the tile.
    fn min_room(self) -> Size<Pixels> {
        let (width, height) = match self {
            CellSize::Small => (24., 24.),
            CellSize::Medium => (64., 44.),
        };
        Size::new(px(width), px(height))
    }

    /// The largest presentation that fits into `room`; `None` if not even
    /// the icon does.
    pub fn fit(room: Size<Pixels>) -> Option<CellSize> {
        [CellSize::Medium, CellSize::Small]
            .into_iter()
            .find(|size| {
                let min = size.min_room();
                room.width >= min.width && room.height >= min.height
            })
    }
}

/// Size of the icon in a tile.
const ICON: Pixels = px(22.);

/// The small presentation: the icon in `color`, with `badge` (e.g. a
/// count) at its upper right.
pub fn small(icon: Icon, color: u32, badge: Option<SharedString>) -> AnyElement {
    with_badge(icon.render(ICON, color), color, badge).into_any_element()
}

/// The medium presentation: icon above name, each in its own color. Names
/// are short enough to fit the room [`CellSize::Medium`] guarantees.
pub fn medium(
    icon: Icon,
    icon_color: u32,
    name: SharedString,
    name_color: u32,
    badge: Option<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(with_badge(icon.render(ICON, icon_color), icon_color, badge))
        .child(
            div()
                .text_sm()
                .whitespace_nowrap()
                .text_color(rgb(name_color))
                .child(name),
        )
        .into_any_element()
}

/// `icon` with `badge` in `color` at its upper right.
fn with_badge(icon: Svg, color: u32, badge: Option<SharedString>) -> impl IntoElement {
    div()
        .relative()
        .child(icon)
        .when_some(badge, |this, badge| {
            this.child(
                div()
                    .absolute()
                    .top(px(-6.))
                    .left(px(16.))
                    .px_1()
                    .rounded_full()
                    .bg(rgb(color))
                    .text_color(rgb(theme::BG))
                    .text_xs()
                    .whitespace_nowrap()
                    .child(badge),
            )
        })
}

/// "← Comb" for the header of a module's full view.
pub fn back_button() -> impl IntoElement {
    div()
        .id("back-to-comb")
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_color(rgb(theme::TEXT_MUTED))
        .hover(|style| style.bg(rgb(theme::BORDER)).text_color(rgb(theme::TEXT)))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(BackToComb), cx))
        .child(ui_text::BACK_TO_COMB)
}

/// The bar at the top of a module's full view, starting with
/// [`back_button`].
pub fn header() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(38.))
        .px_2()
        .bg(rgb(theme::SURFACE))
        .border_b_1()
        .border_color(rgb(theme::BORDER))
        .text_sm()
        .child(back_button())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(width: f32, height: f32) -> Size<Pixels> {
        Size::new(px(width), px(height))
    }

    #[test]
    fn shows_less_with_less_room() {
        assert_eq!(CellSize::fit(room(90., 70.)), Some(CellSize::Medium));
        // Wide but too low for the name.
        assert_eq!(CellSize::fit(room(200., 30.)), Some(CellSize::Small));
        assert_eq!(CellSize::fit(room(50., 40.)), Some(CellSize::Small));
        assert_eq!(CellSize::fit(room(10., 10.)), None);
    }
}
