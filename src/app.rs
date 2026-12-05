//! The root view: the honeycomb as entry point, the modules its cells lead
//! to, and the command palette on top of everything.

use std::{path::PathBuf, rc::Rc};

use gpui::{
    AnyView, App, ClickEvent, Context, Entity, FocusHandle, Focusable as _, KeyBinding,
    MouseButton, PromptButton, PromptLevel, Render, SharedString, Subscription, Task, Window,
    actions, div, prelude::*, px, rgb,
};

use crate::{
    comb::{Comb, CombEvent},
    honeycomb::{HUB, HUB_DOWN, HUB_DOWN_LEFT, HUB_DOWN_RIGHT, Tile},
    module::{BackToComb, Icon, Module},
    notes::{Notes, NotesEvent},
    palette::{Mode, Palette, PaletteEvent},
    placeholder::Placeholder,
    project::RelPath,
    theme, ui_text,
};

actions!(hive, [FindFile, ShowCommands, Save]);

const KEY_CONTEXT: &str = "Hive";

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("secondary-p", FindFile, ctx),
        KeyBinding::new("secondary-shift-p", ShowCommands, ctx),
        KeyBinding::new("secondary-s", Save, ctx),
        // Modules with an Escape of their own (the editor) send
        // `BackToComb` themselves once they have nothing left to close.
        KeyBinding::new("escape", BackToComb, ctx),
    ]);
}

enum Screen {
    Comb,
    /// A module's full view.
    Module {
        module: Rc<dyn Module>,
        view: AnyView,
    },
}

/// The window's root view: decides which screen is shown, moves focus
/// between them and hands palette requests to the notes.
pub struct Hive {
    focus_handle: FocusHandle,
    screen: Screen,
    comb: Entity<Comb>,
    /// The module in the hub. Besides being a module it handles the
    /// palette's file operations, saving and the unsaved-changes check.
    notes: Entity<Notes>,
    /// The open palette and our subscription to it.
    palette: Option<(Entity<Palette>, Subscription)>,
    /// Feedback for the last file operation (errors, confirmations).
    notice: Option<SharedString>,
    /// The "save before quitting?" dialog while it is open.
    close_prompt: Option<Task<()>>,
    /// The user decided how to quit; closing must not ask again.
    close_confirmed: bool,
    _subscriptions: Vec<Subscription>,
}

impl Hive {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let notes = cx.new(|cx| Notes::new(root, window, cx));

        // Which module lives in which tile; settings (#16) will make this
        // configurable. Modules still to come stay below the hub, out of
        // the way, until they work.
        let modules: Vec<(Tile, Rc<dyn Module>)> = vec![
            (HUB, Rc::new(notes.clone())),
            (
                HUB_DOWN_LEFT,
                Rc::new(Placeholder::new(
                    ui_text::GITHUB,
                    Icon::GitHub,
                    theme::TINT_GITHUB,
                    cx,
                )),
            ),
            (
                HUB_DOWN,
                Rc::new(Placeholder::new(
                    ui_text::SETTINGS,
                    Icon::Settings,
                    theme::TINT_SETTINGS,
                    cx,
                )),
            ),
            (
                HUB_DOWN_RIGHT,
                Rc::new(Placeholder::new(
                    ui_text::CALENDAR,
                    Icon::Calendar,
                    theme::TINT_CALENDAR,
                    cx,
                )),
            ),
        ];
        let comb = cx.new(|cx| Comb::new(modules, cx));

        let subscriptions = vec![
            cx.subscribe_in(&comb, window, |this, _, event, window, cx| match event {
                CombEvent::Open(module) => this.open_module(module.clone(), window, cx),
            }),
            cx.subscribe_in(&notes, window, Self::on_notes_event),
            // The comb's live view of the notes follows their changes.
            cx.observe(&notes, |_, _, cx| cx.notify()),
        ];

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);

        // Closing the window ends Hive; unsaved text must not vanish
        // silently.
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.should_close(window, cx))
                .unwrap_or(true)
        });

        let notice = notes
            .update(cx, |notes, cx| notes.watch(cx))
            .map(SharedString::from);

        Self {
            focus_handle,
            screen: Screen::Comb,
            comb,
            notes,
            palette: None,
            notice,
            close_prompt: None,
            close_confirmed: false,
            _subscriptions: subscriptions,
        }
    }

    fn back_to_comb(&mut self, _: &BackToComb, window: &mut Window, cx: &mut Context<Self>) {
        self.show_comb(window, cx);
    }

    fn show_comb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Comb;
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn open_module(&mut self, module: Rc<dyn Module>, window: &mut Window, cx: &mut Context<Self>) {
        let view = module.open(window, cx);
        self.screen = Screen::Module { module, view };
        self.comb.update(cx, |comb, cx| comb.clear_hover(cx));
        cx.notify();
    }

    fn on_notes_event(
        &mut self,
        notes: &Entity<Notes>,
        event: &NotesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NotesEvent::Show => self.open_module(Rc::new(notes.clone()), window, cx),
            NotesEvent::Notice(message) => self.notify_user(message.clone(), cx),
            NotesEvent::AskSavePath => self.open_palette(Mode::SaveAs, window, cx),
        }
    }

    fn notify_user(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
    }

    // --- Palette -----------------------------------------------------------

    fn find_file(&mut self, _: &FindFile, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Mode::Files, window, cx);
    }

    fn show_commands(&mut self, _: &ShowCommands, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Mode::Commands, window, cx);
    }

    fn open_palette(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.notes.read(cx).root().to_path_buf();
        let palette = cx.new(|cx| Palette::new(mode, root, cx));
        let subscription = cx.subscribe_in(&palette, window, Self::on_palette_event);
        window.focus(&palette.focus_handle(cx));
        self.palette = Some((palette, subscription));
        self.notice = None;
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        match &mut self.screen {
            Screen::Comb => window.focus(&self.focus_handle),
            Screen::Module { module, view } => *view = module.open(window, cx),
        }
        cx.notify();
    }

    fn on_palette_event(
        &mut self,
        _: &Entity<Palette>,
        event: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Every event ends the palette; actions below may then move focus
        // on (e.g. into the editor).
        self.close_palette(window, cx);
        if let PaletteEvent::Save = event {
            return self.notes.update(cx, |notes, cx| notes.save_file(cx));
        }
        let (PaletteEvent::Open(path)
        | PaletteEvent::Create(path)
        | PaletteEvent::SaveAs(path)
        | PaletteEvent::Delete(path)) = event
        else {
            return;
        };
        let path = match RelPath::new(path) {
            Ok(path) => path,
            Err(error) => return self.notify_user(error.to_string(), cx),
        };
        self.notes.update(cx, |notes, cx| match event {
            PaletteEvent::Open(_) => notes.open_file(&path, cx),
            PaletteEvent::Create(_) => notes.create_file(&path, cx),
            PaletteEvent::SaveAs(_) => notes.save_as(path, cx),
            PaletteEvent::Delete(_) => notes.delete_file(&path, cx),
            PaletteEvent::Save | PaletteEvent::Dismiss => {}
        });
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        self.notes.update(cx, |notes, cx| notes.save_file(cx));
    }

    // --- Quitting ------------------------------------------------------------

    /// Lets the window close only if nothing is unsaved; otherwise asks
    /// and closes later, depending on the answer.
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_confirmed {
            return true;
        }
        let unsaved = self.notes.read(cx).unsaved_documents(cx);
        if unsaved.is_empty() {
            return true;
        }
        if self.close_prompt.is_none() {
            let answer = window.prompt(
                PromptLevel::Warning,
                &ui_text::quit_question(unsaved.len()),
                Some(&unsaved.join("\n")),
                &[
                    PromptButton::ok(ui_text::QUIT_SAVE),
                    PromptButton::new(ui_text::QUIT_DISCARD),
                    PromptButton::cancel(ui_text::QUIT_CANCEL),
                ],
                cx,
            );
            self.close_prompt = Some(cx.spawn_in(window, async move |this, cx| {
                let choice = answer.await.ok();
                this.update_in(cx, |this, window, cx| {
                    this.close_prompt = None;
                    this.close_answered(choice, window, cx);
                })
                .ok();
            }));
        }
        false
    }

    /// `choice` indexes the dialog's buttons: save, discard, cancel.
    fn close_answered(
        &mut self,
        choice: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let close = match choice {
            Some(0) => self.notes.update(cx, |notes, cx| notes.save_all(cx)),
            Some(1) => true,
            _ => false,
        };
        if close {
            self.close_confirmed = true;
            window.remove_window();
        }
    }

    // --- Rendering ---------------------------------------------------------
}

impl Render for Hive {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = match &self.screen {
            Screen::Comb => self.comb.clone().into_any_element(),
            Screen::Module { view, .. } => view.clone().into_any_element(),
        };
        let palette = self.palette.as_ref().map(|(palette, _)| palette.clone());

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::find_file))
            .on_action(cx.listener(Self::show_commands))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::back_to_comb))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::TEXT))
            .child(div().flex_1().min_h_0().child(screen))
            .when_some(self.notice.clone(), |root, notice| {
                root.child(
                    div()
                        .id("notice")
                        .px_4()
                        .py_1p5()
                        .bg(rgb(theme::SURFACE))
                        .border_t_1()
                        .border_color(rgb(theme::BORDER))
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        }))
                        .child(notice),
                )
            })
            .when_some(palette, |root, palette| {
                // Backdrop: swallows the mouse for what's underneath and
                // dismisses the palette when clicked.
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .flex()
                        .justify_center()
                        .items_start()
                        .pt(px(64.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                        )
                        .child(palette),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{editor, find_bar, palette};

    fn hive(cx: &mut TestAppContext) -> (Entity<Hive>, &mut VisualTestContext) {
        cx.update(|cx| {
            editor::bind_keys(cx);
            palette::bind_keys(cx);
            find_bar::bind_keys(cx);
            bind_keys(cx);
        });
        let root = std::env::temp_dir().join(format!("hive-app-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (hive, cx) = cx.add_window_view(move |window, cx| Hive::new(root, window, cx));
        cx.run_until_parked();
        (hive, cx)
    }

    fn on_comb(hive: &Entity<Hive>, cx: &mut VisualTestContext) -> bool {
        hive.read_with(cx, |hive, _| matches!(hive.screen, Screen::Comb))
    }

    #[gpui::test]
    fn escape_leaves_a_placeholder_for_the_comb(cx: &mut TestAppContext) {
        let (hive, cx) = hive(cx);
        hive.update_in(cx, |hive, window, cx| {
            let module = Rc::new(Placeholder::new("Test", Icon::Calendar, 0, cx));
            hive.open_module(module, window, cx);
        });
        cx.run_until_parked();
        assert!(!on_comb(&hive, cx));

        cx.simulate_keystrokes("escape");
        assert!(on_comb(&hive, cx));
    }

    #[gpui::test]
    fn notes_keep_their_text_when_left_with_escape(cx: &mut TestAppContext) {
        let (hive, cx) = hive(cx);
        hive.update_in(cx, |hive, window, cx| {
            let notes = Rc::new(hive.notes.clone());
            hive.open_module(notes, window, cx);
        });
        cx.run_until_parked();

        cx.simulate_input("hello");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(on_comb(&hive, cx));

        let unsaved = hive.read_with(cx, |hive, cx| hive.notes.read(cx).unsaved_documents(cx));
        assert_eq!(unsaved, vec![ui_text::UNTITLED.to_string()]);
    }
}
