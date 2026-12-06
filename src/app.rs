//! The root view: the honeycomb as entry point, the modules its cells lead
//! to, and the command palette on top of everything.

use std::{path::PathBuf, rc::Rc};

use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, Focusable as _, KeyBinding, MouseButton,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb,
};

use crate::{
    comb::{Comb, CombEvent},
    honeycomb::{CENTER, DOWN, Tile, UP_LEFT, UP_RIGHT},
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
    Module(Rc<dyn Module>),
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
    /// The same notes as the module in the comb's center.
    notes_module: Rc<dyn Module>,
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
        let notes_module: Rc<dyn Module> = Rc::new(notes.clone());

        // Which module lives in which tile; settings (#16) will make this
        // configurable.
        let modules: Vec<(Tile, Rc<dyn Module>)> = vec![
            (CENTER, notes_module.clone()),
            (
                UP_LEFT,
                Rc::new(Placeholder::coming_soon(ui_text::GITHUB, Icon::GitHub, cx)),
            ),
            (
                UP_RIGHT,
                Rc::new(Placeholder::coming_soon(
                    ui_text::CALENDAR,
                    Icon::Calendar,
                    cx,
                )),
            ),
            (DOWN, Rc::new(Placeholder::add_module(cx))),
        ];
        let comb = cx.new(|_| Comb::new(modules));

        let subscriptions = vec![
            cx.subscribe_in(&comb, window, |this, _, event, window, cx| match event {
                CombEvent::Open(module) => this.open_module(module.clone(), window, cx),
            }),
            cx.subscribe_in(&notes, window, Self::on_notes_event),
            // The badge of unsaved files in the comb follows the notes (the
            // comb reads them while painting, which GPUI doesn't track).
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
            notes_module,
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
        module.focus(window, cx);
        self.screen = Screen::Module(module);
        self.comb.update(cx, |comb, cx| comb.clear_hover(cx));
        cx.notify();
    }

    fn on_notes_event(
        &mut self,
        _: &Entity<Notes>,
        event: &NotesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NotesEvent::Show => self.open_module(self.notes_module.clone(), window, cx),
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
        let notes = self.notes.read(cx);
        let (root, view) = (notes.root().to_path_buf(), notes.view(cx));
        let palette = cx.new(|cx| Palette::new(mode, root, view, cx));
        let subscription = cx.subscribe_in(&palette, window, Self::on_palette_event);
        window.focus(&palette.focus_handle(cx));
        self.palette = Some((palette, subscription));
        self.notice = None;
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        match &self.screen {
            Screen::Comb => window.focus(&self.focus_handle),
            Screen::Module(module) => module.focus(window, cx),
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
        match *event {
            PaletteEvent::Save => return self.notes.update(cx, |notes, cx| notes.save_file(cx)),
            PaletteEvent::View(mode) => {
                return self.notes.update(cx, |notes, cx| notes.set_view(mode, cx));
            }
            _ => {}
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
            PaletteEvent::Save | PaletteEvent::View(_) | PaletteEvent::Dismiss => {}
        });
    }

    /// Saves the open note, from the comb or the notes; on another
    /// module's screen there is nothing of the notes to save.
    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Module(module) = &self.screen
            && !Rc::ptr_eq(module, &self.notes_module)
        {
            return;
        }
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
            Screen::Module(module) => module.view().into_any_element(),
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
    use tempfile::TempDir;

    use super::*;
    use crate::{editor, find_bar, palette};

    /// Hive on a fresh, empty workspace folder, which lives (and is
    /// watched) as long as the returned `TempDir`.
    fn hive(cx: &mut TestAppContext) -> (TempDir, Entity<Hive>, &mut VisualTestContext) {
        cx.update(|cx| {
            editor::bind_keys(cx);
            palette::bind_keys(cx);
            find_bar::bind_keys(cx);
            bind_keys(cx);
        });
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        let (hive, cx) = cx.add_window_view(move |window, cx| Hive::new(path, window, cx));
        cx.run_until_parked();
        (root, hive, cx)
    }

    fn on_comb(hive: &Entity<Hive>, cx: &mut VisualTestContext) -> bool {
        hive.read_with(cx, |hive, _| matches!(hive.screen, Screen::Comb))
    }

    fn open(hive: &Entity<Hive>, module: Rc<dyn Module>, cx: &mut VisualTestContext) {
        hive.update_in(cx, |hive, window, cx| hive.open_module(module, window, cx));
        cx.run_until_parked();
    }

    fn open_notes(hive: &Entity<Hive>, cx: &mut VisualTestContext) {
        let notes = hive.read_with(cx, |hive, _| hive.notes_module.clone());
        open(hive, notes, cx);
    }

    fn open_placeholder(hive: &Entity<Hive>, cx: &mut VisualTestContext) {
        let placeholder = cx.update(|_, cx| Placeholder::coming_soon("Test", Icon::Calendar, cx));
        open(hive, Rc::new(placeholder), cx);
    }

    fn palette_open(hive: &Entity<Hive>, cx: &mut VisualTestContext) -> bool {
        hive.read_with(cx, |hive, _| hive.palette.is_some())
    }

    #[gpui::test]
    fn escape_leaves_a_placeholder_for_the_comb(cx: &mut TestAppContext) {
        let (_root, hive, cx) = hive(cx);
        open_placeholder(&hive, cx);
        assert!(!on_comb(&hive, cx));

        cx.simulate_keystrokes("escape");
        assert!(on_comb(&hive, cx));
    }

    #[gpui::test]
    fn notes_keep_their_text_when_left_with_escape(cx: &mut TestAppContext) {
        let (_root, hive, cx) = hive(cx);
        open_notes(&hive, cx);

        cx.simulate_input("hello");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(on_comb(&hive, cx));

        let unsaved = hive.read_with(cx, |hive, cx| hive.notes.read(cx).unsaved_documents(cx));
        assert_eq!(unsaved, vec![ui_text::UNTITLED.to_string()]);
    }

    #[gpui::test]
    fn save_belongs_to_the_notes_not_other_modules(cx: &mut TestAppContext) {
        let (_root, hive, cx) = hive(cx);
        open_notes(&hive, cx);
        cx.simulate_input("hello");

        // Another module on screen: the untitled note is none of its
        // business, so no "save as" pops up over it.
        open_placeholder(&hive, cx);
        cx.simulate_keystrokes("secondary-s");
        cx.run_until_parked();
        assert!(!palette_open(&hive, cx));

        // In the notes, saving the untitled text asks for a path.
        open_notes(&hive, cx);
        cx.simulate_keystrokes("secondary-s");
        cx.run_until_parked();
        assert!(palette_open(&hive, cx));
    }
}
