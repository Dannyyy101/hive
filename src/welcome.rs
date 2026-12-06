//! The first screen when Hive starts without a folder to work in: asks for
//! one, then turns into the regular Hive window.

use gpui::{
    App, ClickEvent, Context, FocusHandle, KeyBinding, PathPromptOptions, Render, SharedString,
    Task, Window, actions, div, prelude::*, px, rgb,
};

use crate::{app::Hive, module::Icon, theme, ui_text, workspace};

actions!(welcome, [ChooseFolder]);

const KEY_CONTEXT: &str = "Welcome";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", ChooseFolder, Some(KEY_CONTEXT))]);
}

pub struct Welcome {
    focus_handle: FocusHandle,
    /// The open folder dialog; a second click doesn't open another.
    choosing: Option<Task<()>>,
    /// Why the folder dialog couldn't be shown.
    error: Option<SharedString>,
}

impl Welcome {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);
        Self {
            focus_handle,
            choosing: None,
            error: None,
        }
    }

    fn choose_folder(&mut self, _: &ChooseFolder, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing.is_some() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(ui_text::OPEN_FOLDER.into()),
        });
        self.choosing = Some(cx.spawn_in(window, async move |this, cx| {
            let root = match chosen.await {
                Ok(Ok(paths)) => paths.and_then(|mut paths| paths.pop()),
                // No folder dialog on this system (Linux without the desktop
                // portal).
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(ui_text::folder_dialog_failed(error).into());
                        cx.notify();
                    });
                    None
                }
                Err(_) => None,
            };
            let Some(root) = root else {
                // Cancelled: stay here and let the user try again.
                let _ = this.update(cx, |this, _| this.choosing = None);
                return;
            };
            workspace::remember_root(&root);
            let _ = cx.update(|window, cx| {
                window.replace_root(cx, |window, cx| Hive::new(root, window, cx));
            });
        }));
    }
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::choose_folder))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::TEXT))
            .child(Icon::Notes.render(px(48.), theme::ACCENT))
            .child(div().text_xl().child(ui_text::WELCOME_TITLE))
            .child(
                div()
                    .max_w(px(360.))
                    .text_sm()
                    .text_center()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(ui_text::WELCOME_HINT),
            )
            .child(
                div()
                    .id("choose-folder")
                    .mt_3()
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(theme::ACCENT))
                    .text_color(rgb(theme::BG))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.85))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.choose_folder(&ChooseFolder, window, cx)
                    }))
                    .child(ui_text::CHOOSE_FOLDER),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .max_w(px(420.))
                        .text_xs()
                        .text_center()
                        .text_color(rgb(theme::ERROR))
                        .child(error),
                )
            })
    }
}
