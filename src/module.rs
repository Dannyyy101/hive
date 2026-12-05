//! What the comb's tiles hold: modules. Each one shows a summary inside its
//! tile and a full view once the tile is clicked.
//!
//! The summary depends on the room its tile has: small tiles show the
//! module's icon (and a badge), medium tiles its icon, name and one value,
//! large ones a small live view. [`small`] and [`medium`] draw the first two
//! the same way for every module.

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

    /// The module's own color (`0xRRGGBB`): its icon, a hint of it in the
    /// tile and the glow when hovered.
    fn tint(&self) -> u32;

    /// Not built yet: the tile is dimmed and the icon grey, so it doesn't
    /// compete with the modules that work.
    fn is_placeholder(&self) -> bool {
        false
    }

    /// Content of the tile, for the room it has. Called on every frame the
    /// comb is drawn, so it should be cheap.
    fn summary(&self, size: CellSize, cx: &App) -> AnyElement;

    /// The full view, shown in place of the comb after a click. Moves focus
    /// into it. Called again to give focus back (e.g. after the palette), so
    /// it must return the same view every time rather than a fresh one.
    fn open(&self, window: &mut Window, cx: &mut App) -> AnyView;
}

/// Icons for modules: Lucide outlines (and the GitHub mark), bundled by
/// [`crate::assets`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Notes,
    Calendar,
    GitHub,
    Settings,
}

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::Notes => "icons/notes.svg",
            Icon::Calendar => "icons/calendar.svg",
            Icon::GitHub => "icons/github.svg",
            Icon::Settings => "icons/settings.svg",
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
    /// Icon, name and one value.
    Medium,
    /// A small live view.
    Large,
}

impl CellSize {
    /// Room a presentation needs so its text is neither cut off nor
    /// overflowing the tile.
    fn min_room(self) -> Size<Pixels> {
        let (width, height) = match self {
            CellSize::Small => (24., 24.),
            CellSize::Medium => (66., 53.),
            CellSize::Large => (180., 140.),
        };
        Size::new(px(width), px(height))
    }

    /// The presentation for a tile meant for `nominal` that has `room`:
    /// `nominal` itself or, in a small window, the largest smaller one that
    /// still fits. `None` if not even the icon does.
    pub fn fit(nominal: CellSize, room: Size<Pixels>) -> Option<CellSize> {
        [CellSize::Large, CellSize::Medium, CellSize::Small]
            .into_iter()
            .filter(|size| *size <= nominal)
            .find(|size| {
                let min = size.min_room();
                room.width >= min.width && room.height >= min.height
            })
    }
}

/// Size of the icon in small and medium tiles.
const ICON: Pixels = px(18.);

/// The small presentation: the icon in `color`, with `badge` (e.g. a
/// count) at its upper right.
pub fn small(icon: Icon, color: u32, badge: Option<SharedString>) -> AnyElement {
    div()
        .relative()
        .child(icon.render(ICON, color))
        .when_some(badge, |this, badge| {
            this.child(
                div()
                    .absolute()
                    .top(px(-6.))
                    .left(px(14.))
                    .px_1()
                    .rounded_full()
                    .bg(rgb(color))
                    .text_color(rgb(theme::BG))
                    .text_xs()
                    .whitespace_nowrap()
                    .child(badge),
            )
        })
        .into_any_element()
}

/// The medium presentation: icon above name above `value`. The name is
/// short enough to fit the room [`CellSize::Medium`] guarantees; the value
/// may come from anywhere, so it is shortened with an ellipsis if needed.
pub fn medium(
    icon: Icon,
    color: u32,
    name: SharedString,
    value: Option<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_0p5()
        .max_w_full()
        .child(icon.render(ICON, color))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .max_w_full()
                .child(div().text_sm().whitespace_nowrap().child(name))
                .when_some(value, |this, value| {
                    this.child(
                        div()
                            .max_w_full()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .truncate()
                            .child(value),
                    )
                }),
        )
        .into_any_element()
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
    fn keeps_the_nominal_size_when_it_fits() {
        let plenty = room(500., 500.);
        for size in [CellSize::Small, CellSize::Medium, CellSize::Large] {
            assert_eq!(CellSize::fit(size, plenty), Some(size));
        }
    }

    #[test]
    fn shrinks_step_by_step_with_the_room() {
        assert_eq!(
            CellSize::fit(CellSize::Large, room(150., 100.)),
            Some(CellSize::Medium)
        );
        // Wide but too low for the live view.
        assert_eq!(
            CellSize::fit(CellSize::Large, room(300., 80.)),
            Some(CellSize::Medium)
        );
        assert_eq!(
            CellSize::fit(CellSize::Large, room(60., 40.)),
            Some(CellSize::Small)
        );
        assert_eq!(CellSize::fit(CellSize::Medium, room(10., 10.)), None);
    }
}
