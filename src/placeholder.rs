//! Stand-in for a module that doesn't exist yet: it has a cell, a name and
//! an icon, and opens to a page saying it is coming.

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, FocusHandle, Render, SharedString,
    Window, div, prelude::*, rgb,
};

use crate::{
    module::{self, CellSize, Icon, Module},
    theme, ui_text,
};

pub struct Placeholder {
    name: SharedString,
    icon: Icon,
    page: Entity<Page>,
}

impl Placeholder {
    pub fn new(name: impl Into<SharedString>, icon: Icon, cx: &mut App) -> Self {
        let name = name.into();
        let page = cx.new(|cx| Page {
            name: name.clone(),
            icon,
            focus_handle: cx.focus_handle(),
        });
        Self { name, icon, page }
    }
}

impl Module for Placeholder {
    fn name(&self) -> SharedString {
        self.name.clone()
    }

    fn icon(&self) -> Icon {
        self.icon
    }

    fn summary(&self, size: CellSize, _: &App) -> AnyElement {
        match size {
            CellSize::Small => module::small(self.icon, None),
            CellSize::Medium | CellSize::Large => module::medium(
                self.icon,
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
                    .child(div().text_3xl().child(self.icon.glyph()))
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
