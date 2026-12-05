//! The root view: the honeycomb as entry point, the screens its cells lead
//! to, and the command palette on top of everything.

use std::path::PathBuf;

use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, Focusable as _, KeyBinding, MouseButton,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Task, Window, actions, div,
    prelude::*, px, rgb,
};

use typst_gpui::Preview;

use crate::{
    comb::{Comb, CombEvent},
    editor::{Editor, EditorEvent},
    palette::{Mode, Palette, PaletteEvent},
    project::{DiskChange, Document, FileError, Project, RelPath, SaveMode},
    theme, ui_text,
    watcher::Watcher,
};

actions!(hive, [FindFile, ShowCommands, Save]);

const KEY_CONTEXT: &str = "Hive";

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("secondary-p", FindFile, ctx),
        KeyBinding::new("secondary-shift-p", ShowCommands, ctx),
        KeyBinding::new("secondary-s", Save, ctx),
    ]);
}

enum Screen {
    Comb,
    Editor,
}

/// The window's root view: decides which screen is shown, moves focus
/// between them and turns palette requests into [`Project`] operations.
pub struct Hive {
    focus_handle: FocusHandle,
    /// The workspace folder and the documents not currently on screen.
    project: Project,
    screen: Screen,
    comb: Entity<Comb>,
    /// Kept alive while on the comb, so the text survives navigating away.
    editor: Entity<Editor>,
    /// Compiled view of the open file, shown beside the editor for `.typ`
    /// files.
    preview: Entity<Preview>,
    /// File and editor revision the preview was last given, so it only
    /// recompiles on actual edits.
    previewed: Option<(RelPath, u64)>,
    /// The open palette and our subscription to it.
    palette: Option<(Entity<Palette>, Subscription)>,
    /// Feedback for the last file operation (errors, confirmations).
    notice: Option<SharedString>,
    /// File whose next save may overwrite changes made outside of Hive:
    /// the user was warned once and saved again.
    confirm_overwrite: Option<RelPath>,
    /// The "save before quitting?" dialog while it is open.
    close_prompt: Option<Task<()>>,
    /// The user decided how to quit; closing must not ask again.
    close_confirmed: bool,
    /// Reports changes on disk; `None` if watching failed.
    _watcher: Option<Watcher>,
    _subscriptions: Vec<Subscription>,
}

impl Hive {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let comb = cx.new(|_| Comb::default());
        let editor = cx.new(|cx| Editor::new(window, cx));
        let preview = cx.new(|cx| Preview::new(root.clone(), theme::preview_colors(), cx));
        let subscriptions = vec![
            cx.subscribe_in(&comb, window, |this, _, event, window, cx| match event {
                CombEvent::OpenHub => this.show_editor(window, cx),
            }),
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
                EditorEvent::Close => this.show_comb(window, cx),
            }),
            // The header shows the file name and unsaved state; the preview
            // follows the text.
            cx.observe(&editor, |this, _, cx| {
                this.sync_preview(cx);
                cx.notify();
            }),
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

        let (watcher, notice) = match Watcher::new(root.clone(), cx, Self::on_disk_changes) {
            Ok(watcher) => (Some(watcher), None),
            Err(error) => (None, Some(ui_text::watch_failed(error).into())),
        };

        Self {
            focus_handle,
            project: Project::new(root),
            screen: Screen::Comb,
            comb,
            editor,
            preview,
            previewed: None,
            palette: None,
            notice,
            confirm_overwrite: None,
            close_prompt: None,
            close_confirmed: false,
            _watcher: watcher,
            _subscriptions: subscriptions,
        }
    }

    /// Hands the editor's text to the preview if it's a Typst file that
    /// changed since last time.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let document = self.editor.read(cx).document();
        let Some(path) = document.path.as_ref().filter(|path| path.is_typst()) else {
            return;
        };
        let key = (path.clone(), document.buffer.revision());
        if self.previewed.as_ref() == Some(&key) {
            return;
        }
        let text = document.buffer.text().to_string();
        self.preview.update(cx, |preview, cx| {
            preview.set_source(key.0.as_str(), &text, cx)
        });
        self.previewed = Some(key);
    }

    fn show_comb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Comb;
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn show_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Editor;
        self.comb.update(cx, |comb, cx| comb.clear_hover(cx));
        window.focus(&self.editor.focus_handle(cx));
        cx.notify();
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
        let root = self.project.root().to_path_buf();
        let palette = cx.new(|cx| Palette::new(mode, root, cx));
        let subscription = cx.subscribe_in(&palette, window, Self::on_palette_event);
        window.focus(&palette.focus_handle(cx));
        self.palette = Some((palette, subscription));
        self.notice = None;
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        match self.screen {
            Screen::Comb => window.focus(&self.focus_handle),
            Screen::Editor => window.focus(&self.editor.focus_handle(cx)),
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
            return self.save_file(window, cx);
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
        match event {
            PaletteEvent::Open(_) => self.open_file(&path, window, cx),
            PaletteEvent::Create(_) => self.create_file(&path, window, cx),
            PaletteEvent::SaveAs(_) => {
                self.write_document(path, SaveMode::New, cx);
            }
            PaletteEvent::Delete(_) => self.delete_file(&path, cx),
            PaletteEvent::Save | PaletteEvent::Dismiss => {}
        }
    }

    // --- Documents ---------------------------------------------------------

    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        self.save_file(window, cx);
    }

    /// Unsaved untitled text can't be set aside like a file (nothing would
    /// lead back to it), so it blocks switching to another document.
    fn untitled_blocks_switch(&mut self, cx: &mut Context<Self>) -> bool {
        let document = self.editor.read(cx).document();
        let blocked = document.path.is_none() && document.buffer.is_dirty();
        if blocked {
            self.notify_user(ui_text::UNTITLED_BLOCKS_SWITCH, cx);
        }
        blocked
    }

    /// Puts `document` into the editor; the one it replaces is parked in
    /// the project with any unsaved changes.
    fn show_document(&mut self, document: Document, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self
            .editor
            .update(cx, |editor, cx| editor.replace_document(document, cx));
        self.project.park(previous);
        self.confirm_overwrite = None;
        self.show_editor(window, cx);
    }

    fn open_file(&mut self, path: &RelPath, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).document().path.as_ref() == Some(path) {
            return self.show_editor(window, cx);
        }
        if self.untitled_blocks_switch(cx) {
            return;
        }
        match self.project.open(path) {
            Ok(document) => self.show_document(document, window, cx),
            Err(error) => self.notify_user(error.to_string(), cx),
        }
    }

    fn create_file(&mut self, path: &RelPath, window: &mut Window, cx: &mut Context<Self>) {
        if self.untitled_blocks_switch(cx) {
            return;
        }
        match self.project.create(path) {
            Ok(document) => self.show_document(document, window, cx),
            Err(FileError::AlreadyExists(_)) => {
                self.notify_user(ui_text::exists_opened(path), cx);
                self.open_file(path, window, cx);
            }
            Err(error) => self.notify_user(error.to_string(), cx),
        }
    }

    fn save_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.editor.read(cx).document().path.clone() {
            Some(path) => {
                self.write_document(path.clone(), self.save_mode(&path), cx);
            }
            // Untitled: ask where to put it.
            None => self.open_palette(Mode::SaveAs, window, cx),
        }
    }

    /// Overwrite only after the user was warned about changes on disk.
    fn save_mode(&self, path: &RelPath) -> SaveMode {
        if self.confirm_overwrite.as_ref() == Some(path) {
            SaveMode::Overwrite
        } else {
            SaveMode::Update
        }
    }

    /// Writes the editor's document to `path`, as far as `mode` allows.
    /// Returns whether it was written.
    fn write_document(&mut self, path: RelPath, mode: SaveMode, cx: &mut Context<Self>) -> bool {
        let document = self.editor.read(cx).document();
        match self.project.save(&path, document, mode) {
            Ok(version) => {
                self.confirm_overwrite = None;
                self.notify_user(ui_text::saved(&path), cx);
                self.editor
                    .update(cx, |editor, cx| editor.mark_saved(path, version, cx));
                return true;
            }
            Err(FileError::AlreadyExists(_)) => {
                self.notify_user(ui_text::exists_not_overwritten(&path), cx);
            }
            Err(error @ FileError::ChangedOnDisk(_)) => {
                // Warned once; the next save goes through.
                self.confirm_overwrite = Some(path);
                self.notify_user(error.to_string(), cx);
            }
            Err(error) => self.notify_user(error.to_string(), cx),
        }
        false
    }

    // --- Quitting ------------------------------------------------------------

    /// Files with unsaved changes: the open one (also untitled) and parked
    /// ones.
    fn unsaved_documents(&self, cx: &App) -> Vec<String> {
        let open = self.editor.read(cx).document();
        let mut names: Vec<String> = self
            .project
            .unsaved()
            .into_iter()
            .map(RelPath::to_string)
            .collect();
        if open.buffer.is_dirty() {
            let name = open
                .path
                .as_ref()
                .map_or_else(|| ui_text::UNTITLED.to_string(), RelPath::to_string);
            names.insert(0, name);
        }
        names
    }

    /// Lets the window close only if nothing is unsaved; otherwise asks
    /// and closes later, depending on the answer.
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_confirmed {
            return true;
        }
        let unsaved = self.unsaved_documents(cx);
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
            Some(0) => self.save_all(window, cx),
            Some(1) => true,
            _ => false,
        };
        if close {
            self.close_confirmed = true;
            window.remove_window();
        }
    }

    /// Saves the open document and all parked ones. Stops (returning
    /// `false`) where saving needs the user: untitled text needs a name,
    /// files changed outside of Hive need an explicit overwrite.
    fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.editor.read(cx).document();
        if open.buffer.is_dirty() {
            match open.path.clone() {
                None => {
                    self.open_palette(Mode::SaveAs, window, cx);
                    self.notify_user(ui_text::UNTITLED_BEFORE_QUIT, cx);
                    return false;
                }
                Some(path) => {
                    if !self.write_document(path.clone(), self.save_mode(&path), cx) {
                        return false;
                    }
                }
            }
        }
        if let Some(error) = self.project.save_parked().into_iter().next() {
            let message = match error {
                FileError::ChangedOnDisk(path) => ui_text::quit_blocked_by_external_change(path),
                error => error.to_string(),
            };
            self.notify_user(message, cx);
            return false;
        }
        true
    }

    // --- Changes on disk -----------------------------------------------------

    /// Reacts to files changed outside of Hive: the open document reloads
    /// (or warns, if it has unsaved changes), parked clean buffers are
    /// dropped so they're read again, and the preview recompiles because
    /// an import or image may have changed.
    fn on_disk_changes(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let open = self.editor.read(cx).document().path.clone();
        let mut others_changed = false;
        let paths: Vec<RelPath> = paths
            .iter()
            .filter_map(|path| self.project.relative(path))
            .collect();
        for path in paths {
            if open.as_ref() == Some(&path) {
                self.check_open_document(cx);
            } else {
                self.project.forget_if_clean(&path);
                others_changed = true;
            }
        }
        if others_changed && open.as_ref().is_some_and(RelPath::is_typst) {
            self.preview.update(cx, |preview, cx| preview.recompile(cx));
        }
    }

    fn check_open_document(&mut self, cx: &mut Context<Self>) {
        let document = self.editor.read(cx).document();
        let Some(path) = document.path.clone() else {
            return;
        };
        match self.project.check_disk(document) {
            Ok(DiskChange::Unchanged(version)) => {
                self.editor
                    .update(cx, |editor, _| editor.set_disk_version(version));
            }
            Ok(DiskChange::Reload(fresh)) => {
                self.editor
                    .update(cx, |editor, cx| editor.reload_document(fresh, cx));
                self.notify_user(ui_text::reloaded(&path), cx);
            }
            Ok(DiskChange::Conflict) => self.notify_user(ui_text::conflict_on_disk(&path), cx),
            Ok(DiskChange::Removed) => self.notify_user(ui_text::removed_on_disk(&path), cx),
            Err(error) => self.notify_user(error.to_string(), cx),
        }
    }

    fn delete_file(&mut self, path: &RelPath, cx: &mut Context<Self>) {
        if let Err(error) = self.project.delete(path) {
            return self.notify_user(error.to_string(), cx);
        }
        if self.editor.read(cx).document().path.as_ref() == Some(path) {
            // Dropped, not parked: the file is gone.
            self.editor.update(cx, |editor, cx| {
                editor.replace_document(Document::default(), cx);
            });
        }
        self.notify_user(ui_text::deleted(path), cx);
    }

    // --- Rendering ---------------------------------------------------------

    fn editor_screen(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let back = div()
            .id("back-to-comb")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(theme::TEXT_MUTED))
            .hover(|style| style.bg(rgb(theme::BORDER)).text_color(rgb(theme::TEXT)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.show_comb(window, cx)))
            .child(ui_text::BACK_TO_COMB);

        let document = self.editor.read(cx).document();
        let title = document
            .path
            .as_ref()
            .map_or_else(|| ui_text::UNTITLED.to_string(), RelPath::to_string);
        let dirty = document.buffer.is_dirty();
        let show_preview = document.path.as_ref().is_some_and(RelPath::is_typst);
        // Files with changes that were switched away from.
        let unsaved_elsewhere = self.project.unsaved().len();

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(38.))
                    .px_2()
                    .bg(rgb(theme::SURFACE))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .text_sm()
                    .child(back)
                    .child(div().text_color(rgb(theme::TEXT_MUTED)).child(title))
                    .when(dirty, |header| {
                        header.child(div().size_2().rounded_full().bg(rgb(theme::ACCENT)))
                    })
                    .when(unsaved_elsewhere > 0, |header| {
                        header.child(
                            div()
                                .ml_auto()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(ui_text::unsaved_elsewhere(unsaved_elsewhere)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_w_0().child(self.editor.clone()))
                    .when(show_preview, |body| {
                        body.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .border_l_1()
                                .border_color(rgb(theme::BORDER))
                                .child(self.preview.clone()),
                        )
                    }),
            )
    }
}

impl Render for Hive {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = match self.screen {
            Screen::Comb => self.comb.clone().into_any_element(),
            Screen::Editor => self.editor_screen(cx).into_any_element(),
        };
        let palette = self.palette.as_ref().map(|(palette, _)| palette.clone());

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::find_file))
            .on_action(cx.listener(Self::show_commands))
            .on_action(cx.listener(Self::save))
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
