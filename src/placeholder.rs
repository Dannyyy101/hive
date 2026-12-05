//! Stand-in for a module that doesn't exist yet: it has a tile, a name and
//! an icon, and opens to a page saying it is coming. The comb dims it.

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, FocusHandle, Render, SharedString,
    Window, div, prelude::*, px, rgb,
};

use crate::{
    module::{self, CellSize, Icon, Module},
    theme, ui_text,
};

pub struct Placeholder {
    name: SharedString,
    icon: Icon,
    /// The color the module will have once it's built.
    tint: u32,
    page: Entity<Page>,
}

impl Placeholder {
    pub fn new(name: impl Into<SharedString>, icon: Icon, tint: u32, cx: &mut App) -> Self {
        let name = name.into();
        let page = cx.new(|cx| Page {
            name: name.clone(),
            icon,
            focus_handle: cx.focus_handle(),
        });
        Self {
            name,
            icon,
            tint,
            page,
        }
    }
}

impl Module for Placeholder {
    fn name(&self) -> SharedString {
        self.name.clone()
    }

    fn icon(&self) -> Icon {
        self.icon
    }

    fn tint(&self) -> u32 {
        self.tint
    }

    fn is_placeholder(&self) -> bool {
        true
    }

    fn summary(&self, size: CellSize, _: &App) -> AnyElement {
        match size {
            CellSize::Small => module::small(self.icon, theme::TEXT_MUTED, None),
            CellSize::Medium | CellSize::Large => module::medium(
                self.icon,
                theme::TEXT_MUTED,
                self.name.clone(),
                Some(ui_text::COMING_SOON.into()),
            ),
        }
    }

    fn open(&self, window: &mut Window, cx: &mut App) -> AnyView {
        window.focus(&self.page.read(cx).focus_handle);
        self.page.clone().into()
    }
}

/// The full view: icon, name and a note that the module is coming.
struct Page {
    name: SharedString,
    icon: Icon,
    focus_handle: FocusHandle,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .child(
                module::header().child(
                    div()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(self.name.clone()),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(self.icon.render(px(40.), theme::TEXT_MUTED))
                    .child(div().text_xl().child(self.name.clone()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(ui_text::PLACEHOLDER_HINT),
                    ),
            )
    }
}
