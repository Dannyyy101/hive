//! Tiles without a working module behind them: modules still to come, and
//! the place to add one. Each opens to a page saying what's coming.

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, FocusHandle, Render, SharedString,
    Window, div, prelude::*, px, rgb,
};

use crate::{
    module::{self, Detail, Icon, Module, TileKind},
    theme, ui_text,
};

pub struct Placeholder {
    name: SharedString,
    icon: Icon,
    kind: TileKind,
    page: Entity<Page>,
}

impl Placeholder {
    /// A module that isn't built yet.
    pub fn coming_soon(name: impl Into<SharedString>, icon: Icon, cx: &mut App) -> Self {
        Self::new(
            name.into(),
            icon,
            TileKind::ComingSoon,
            ui_text::PLACEHOLDER_HINT,
            cx,
        )
    }

    /// The "+" tile; choosing what goes where comes with the settings.
    pub fn add_module(cx: &mut App) -> Self {
        Self::new(
            ui_text::ADD_MODULE.into(),
            Icon::Plus,
            TileKind::Add,
            ui_text::ADD_MODULE_HINT,
            cx,
        )
    }

    fn new(
        name: SharedString,
        icon: Icon,
        kind: TileKind,
        hint: &'static str,
        cx: &mut App,
    ) -> Self {
        let page = cx.new(|cx| Page {
            name: name.clone(),
            icon,
            hint,
            focus_handle: cx.focus_handle(),
        });
        Self {
            name,
            icon,
            kind,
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
        theme::TEXT_MUTED
    }

    fn kind(&self) -> TileKind {
        self.kind
    }

    fn summary(&self, detail: Detail, _: &App) -> AnyElement {
        match (self.kind, detail) {
            // "+" says it all.
            (TileKind::Add, _) => module::icon_only(self.icon, theme::TEXT, None),
            (_, Detail::Icon) => module::icon_only(self.icon, theme::TEXT_MUTED, None),
            (_, Detail::IconAndName) => module::icon_and_name(
                self.icon,
                theme::TEXT_MUTED,
                self.name.clone(),
                theme::TEXT_MUTED,
                None,
            ),
        }
    }

    fn view(&self) -> AnyView {
        self.page.clone().into()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.page.read(cx).focus_handle);
    }
}

/// The full view: icon, name and what's coming.
struct Page {
    name: SharedString,
    icon: Icon,
    hint: &'static str,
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
                            .child(self.hint),
                    ),
            )
    }
}
