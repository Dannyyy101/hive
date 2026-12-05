//! What the comb's tiles hold: modules. Each one shows a summary inside its
//! tile and a full view once the tile is clicked.
//!
//! The summary depends on the room its tile has: normally the module's
//! icon and name, in small windows only the icon. [`icon_only`] and
//! [`icon_and_name`] draw both the same way for every module.

use gpui::{
    AnyElement, AnyView, App, Pixels, Rems, SharedString, Size, Svg, Window, actions, div,
    prelude::*, px, rgb, size, svg,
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

    /// Content of the tile, in as much `detail` as it has room for. Called
    /// on every frame the comb is drawn, so it should be cheap.
    fn summary(&self, detail: Detail, cx: &App) -> AnyElement;

    /// The full view, shown in place of the comb after a click.
    fn view(&self) -> AnyView;

    /// Moves focus into [`Module::view`]: when it is opened, and again when
    /// something on top of it (the palette) closes.
    fn focus(&self, window: &mut Window, cx: &mut App);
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

/// How much a tile shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    /// Icon, maybe with a badge.
    Icon,
    /// Icon and name below it.
    IconAndName,
}

/// Size of the icon in a tile.
const ICON: Pixels = px(22.);
/// Between icon and name.
const ICON_GAP: Pixels = px(4.);
/// Font size of the name in a tile.
pub const NAME_SIZE: Rems = Rems(0.875);
/// Line height in tiles, relative to the font size.
pub const LINE_HEIGHT: f32 = 1.25;

impl Detail {
    /// The most detail that fits into `room` without cutting text off or
    /// spilling over the tile: the name, `name_width` wide at
    /// `name_size`, below the icon if there's room for both, else the icon
    /// alone; `None` if not even that fits.
    pub fn fit(room: Size<Pixels>, name_width: Pixels, name_size: Pixels) -> Option<Detail> {
        let fits = |need: Size<Pixels>| room.width >= need.width && room.height >= need.height;
        let with_name = size(
            name_width.max(ICON),
            ICON + ICON_GAP + name_size * LINE_HEIGHT,
        );
        if fits(with_name) {
            Some(Detail::IconAndName)
        } else if fits(size(ICON, ICON)) {
            Some(Detail::Icon)
        } else {
            None
        }
    }
}

/// [`Detail::Icon`]: the icon in `color`, with `badge` (e.g. a count) at
/// its upper right.
pub fn icon_only(icon: Icon, color: u32, badge: Option<SharedString>) -> AnyElement {
    with_badge(icon.render(ICON, color), color, badge).into_any_element()
}

/// [`Detail::IconAndName`]: icon above name, each in its own color.
pub fn icon_and_name(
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
        .gap(ICON_GAP)
        .child(with_badge(icon.render(ICON, icon_color), icon_color, badge))
        .child(
            div()
                .text_size(NAME_SIZE)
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
    fn shows_the_name_only_where_it_fits() {
        let fit = |w, h, name| Detail::fit(room(w, h), px(name), px(14.));
        assert_eq!(fit(90., 70., 60.), Some(Detail::IconAndName));
        // A longer name (or a translation) needs more width.
        assert_eq!(fit(90., 70., 120.), Some(Detail::Icon));
        // Wide but too low for the name.
        assert_eq!(fit(200., 30., 60.), Some(Detail::Icon));
        assert_eq!(fit(10., 10., 60.), None);
    }
}
