//! What the comb's cells hold: modules. Each one shows a summary inside its
//! cell and a full view once the cell is clicked.
//!
//! The summary depends on the room its cell has: small cells show the
//! module's icon (and a badge), medium cells its icon, name and one value,
//! large ones a small live view. [`small`] and [`medium`] draw the first two
//! the same way for every module.

use gpui::{
    AnyElement, AnyView, App, Pixels, SharedString, Size, Window, actions, div, prelude::*, px, rgb,
};

use crate::{theme, ui_text};

actions!(
    module,
    [
        /// Leaves the open module for the comb.
        BackToComb
    ]
);

/// A self-contained part of Hive living in a cell of the comb.
pub trait Module {
    fn name(&self) -> SharedString;
    fn icon(&self) -> Icon;

    /// Content of the cell, for the room it has. Called on every frame the
    /// comb is drawn, so it should be cheap.
    fn summary(&self, size: CellSize, _cx: &App) -> AnyElement {
        match size {
            CellSize::Small => small(self.icon(), None),
            CellSize::Medium | CellSize::Large => medium(self.icon(), self.name(), None),
        }
    }

    /// The full view, shown in place of the comb after a click. Moves focus
    /// into it. Called again to give focus back (e.g. after the palette), so
    /// it must return the same view every time rather than a fresh one.
    fn open(&self, window: &mut Window, cx: &mut App) -> AnyView;
}

/// Glyphs standing for modules; text rather than images, so they follow
/// the font size and color like any other text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Notes,
    Calendar,
    GitHub,
    Settings,
}

impl Icon {
    pub fn glyph(self) -> &'static str {
        match self {
            Icon::Notes => "✎",
            Icon::Calendar => "▦",
            Icon::GitHub => "⎇",
            Icon::Settings => "⚙",
        }
    }
}

/// How much a cell shows; ordered from least to most.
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
    /// overflowing the cell.
    fn min_room(self) -> Size<Pixels> {
        let (width, height) = match self {
            CellSize::Small => (20., 20.),
            CellSize::Medium => (88., 60.),
            CellSize::Large => (140., 96.),
        };
        Size::new(px(width), px(height))
    }

    /// The presentation for a cell meant for `nominal` that has `room`:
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

/// The small presentation: the icon, with `badge` (e.g. a count) at its
/// upper right.
pub fn small(icon: Icon, badge: Option<SharedString>) -> AnyElement {
    div()
        .relative()
        .text_color(rgb(theme::TEXT))
        .child(icon.glyph())
        .when_some(badge, |this, badge| {
            this.child(
                div()
                    .absolute()
                    .top(px(-6.))
                    .left(px(12.))
                    .px_1()
                    .rounded_full()
                    .bg(rgb(theme::ACCENT))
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
pub fn medium(icon: Icon, name: SharedString, value: Option<SharedString>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .max_w_full()
        .child(
            div()
                .text_lg()
                .text_color(rgb(theme::TEXT))
                .child(icon.glyph()),
        )
        .child(
            div()
                .text_sm()
                .whitespace_nowrap()
                .text_color(rgb(theme::TEXT))
                .child(name),
        )
        .when_some(value, |this, value| {
            this.child(
                div()
                    .max_w_full()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .truncate()
                    .child(value),
            )
        })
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
            CellSize::fit(CellSize::Large, room(120., 80.)),
            Some(CellSize::Medium)
        );
        // Wide but too low for the live view.
        assert_eq!(
            CellSize::fit(CellSize::Large, room(300., 70.)),
            Some(CellSize::Medium)
        );
        assert_eq!(
            CellSize::fit(CellSize::Large, room(60., 40.)),
            Some(CellSize::Small)
        );
        assert_eq!(CellSize::fit(CellSize::Medium, room(10., 10.)), None);
    }
}
