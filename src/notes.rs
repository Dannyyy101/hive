//! The notes module in the hub: the editor with the Typst preview beside
//! it, and the documents of the workspace folder behind them.
//!
//! The window around it ([`crate::app::Hive`]) owns the palette and the
//! notice bar; this module asks for them through [`NotesEvent`].

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, Focusable as _, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgb,
};

use typst_gpui::Preview;

use crate::{
    editor::{Editor, EditorEvent},
    module::{self, BackToComb, CellSize, Icon, Module},
    project::{DiskChange, Document, FileError, Project, RelPath, SaveMode},
    theme, ui_text,
    watcher::Watcher,
};

/// Lines of the open document the live view in the hub shows.
const PREVIEW_LINES: usize = 3;

pub enum NotesEvent {
    /// Notes should be on screen, e.g. because a file was opened.
    Show,
    /// Feedback for the user (errors, confirmations).
    Notice(SharedString),
    /// The open text is untitled and has to be saved: ask for a path and
    /// hand it to [`Notes::save_as`].
    AskSavePath,
}

pub struct Notes {
    /// The workspace folder and the documents not currently on screen.
    project: Project,
    /// Kept alive while on the comb, so the text survives navigating away.
    editor: Entity<Editor>,
    /// Compiled view of the open file, shown beside the editor for `.typ`
    /// files.
    preview: Entity<Preview>,
    /// File and editor revision the preview was last given, so it only
    /// recompiles on actual edits.
    previewed: Option<(RelPath, u64)>,
    /// File whose next save may overwrite changes made outside of Hive:
    /// the user was warned once and saved again.
    confirm_overwrite: Option<RelPath>,
    /// Document and revision the editor showed last time we looked, to
    /// tell edits from switching documents.
    seen: Option<(Option<RelPath>, u64)>,
    /// When the open document's text last changed, for the live view.
    edited: Option<SystemTime>,
    /// Reports changes on disk; `None` until [`Notes::watch`] succeeded.
    watcher: Option<Watcher>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NotesEvent> for Notes {}

impl Notes {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| Editor::new(window, cx));
        let preview = cx.new(|cx| Preview::new(root.clone(), theme::preview_colors(), cx));
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, |_, _, event, window, cx| match event {
                EditorEvent::Close => window.dispatch_action(Box::new(BackToComb), cx),
            }),
            // The header shows the file name and unsaved state; the preview
            // follows the text.
            cx.observe(&editor, |this, _, cx| {
                this.track_edits(cx);
                this.sync_preview(cx);
                cx.notify();
            }),
        ];
        Self {
            project: Project::new(root),
            editor,
            preview,
            previewed: None,
            confirm_overwrite: None,
            seen: None,
            edited: None,
            watcher: None,
            _subscriptions: subscriptions,
        }
    }

    /// Starts noticing changes made on disk; returns why that failed.
    pub fn watch(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let root = self.project.root().to_path_buf();
        match Watcher::new(root, cx, Self::on_disk_changes) {
            Ok(watcher) => {
                self.watcher = Some(watcher);
                None
            }
            Err(error) => Some(ui_text::watch_failed(error)),
        }
    }

    pub fn root(&self) -> &Path {
        self.project.root()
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

    fn notify_user(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        cx.emit(NotesEvent::Notice(message.into()));
    }

    // --- Documents ---------------------------------------------------------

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
    fn show_document(&mut self, document: Document, cx: &mut Context<Self>) {
        let previous = self
            .editor
            .update(cx, |editor, cx| editor.replace_document(document, cx));
        self.project.park(previous);
        self.confirm_overwrite = None;
        cx.emit(NotesEvent::Show);
    }

    pub fn open_file(&mut self, path: &RelPath, cx: &mut Context<Self>) {
        if self.editor.read(cx).document().path.as_ref() == Some(path) {
            return cx.emit(NotesEvent::Show);
        }
        if self.untitled_blocks_switch(cx) {
            return;
        }
        match self.project.open(path) {
            Ok(document) => self.show_document(document, cx),
            Err(error) => self.notify_user(error.to_string(), cx),
        }
    }

    pub fn create_file(&mut self, path: &RelPath, cx: &mut Context<Self>) {
        if self.untitled_blocks_switch(cx) {
            return;
        }
        match self.project.create(path) {
            Ok(document) => self.show_document(document, cx),
            Err(FileError::AlreadyExists(_)) => {
                self.notify_user(ui_text::exists_opened(path), cx);
                self.open_file(path, cx);
            }
            Err(error) => self.notify_user(error.to_string(), cx),
        }
    }

    pub fn save_file(&mut self, cx: &mut Context<Self>) {
        match self.editor.read(cx).document().path.clone() {
            Some(path) => {
                self.write_document(path.clone(), self.save_mode(&path), cx);
            }
            None => cx.emit(NotesEvent::AskSavePath),
        }
    }

    pub fn save_as(&mut self, path: RelPath, cx: &mut Context<Self>) {
        self.write_document(path, SaveMode::New, cx);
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

    pub fn delete_file(&mut self, path: &RelPath, cx: &mut Context<Self>) {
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

    // --- Quitting ------------------------------------------------------------

    /// Files with unsaved changes: the open one (also untitled) and parked
    /// ones.
    pub fn unsaved_documents(&self, cx: &App) -> Vec<String> {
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

    /// Saves the open document and all parked ones. Stops (returning
    /// `false`) where saving needs the user: untitled text needs a name,
    /// files changed outside of Hive need an explicit overwrite.
    pub fn save_all(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.editor.read(cx).document();
        if open.buffer.is_dirty() {
            match open.path.clone() {
                None => {
                    cx.emit(NotesEvent::AskSavePath);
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

    // --- Summary in the comb -------------------------------------------------

    /// Notes when the open document's text changed: right now if it was
    /// edited, otherwise when its file was last written.
    fn track_edits(&mut self, cx: &mut Context<Self>) {
        let document = self.editor.read(cx).document();
        let seen = (document.path.clone(), document.buffer.revision());
        match &self.seen {
            Some((path, revision)) if *path == seen.0 => {
                if *revision != seen.1 {
                    self.edited = Some(SystemTime::now());
                }
            }
            // Another document.
            _ => self.edited = document.disk_version,
        }
        self.seen = Some(seen);
    }

    /// Name of the open document, without folders.
    fn title(&self, cx: &App) -> String {
        let document = self.editor.read(cx).document();
        document.path.as_ref().map_or_else(
            || ui_text::UNTITLED.to_string(),
            |path| {
                let path = path.as_str();
                path.rsplit('/').next().unwrap_or(path).to_string()
            },
        )
    }

    /// The live view for the hub: the open note's name, when it was last
    /// edited and its first lines, centered like everything in the comb.
    fn live_view(&self, cx: &App) -> AnyElement {
        let document = self.editor.read(cx).document();
        let icon = Icon::Notes.render(px(28.), theme::TINT_NOTES);
        if document.path.is_none() && document.buffer.text().is_empty() {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(icon)
                .child(div().text_base().child(ui_text::NOTES))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(ui_text::open_note_hint()),
                )
                .into_any_element();
        }

        let dirty = document.buffer.is_dirty();
        let lines: Vec<String> = document
            .buffer
            .text()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(PREVIEW_LINES)
            .map(str::to_string)
            .collect();
        let mut status: Vec<String> = Vec::new();
        if let Some(elapsed) = self.edited.and_then(|time| time.elapsed().ok()) {
            status.push(ui_text::edited_ago(elapsed));
        }
        let unsaved = self.unsaved_documents(cx).len();
        if unsaved > 0 {
            status.push(ui_text::unsaved_count(unsaved));
        }

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .w_full()
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .max_w_full()
                            .child(div().min_w_0().text_base().truncate().child(self.title(cx)))
                            .when(dirty, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .size_1p5()
                                        .rounded_full()
                                        .bg(rgb(theme::TINT_NOTES)),
                                )
                            }),
                    )
                    .when(!status.is_empty(), |this| {
                        this.child(
                            div()
                                .max_w_full()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .truncate()
                                .child(status.join(" · ")),
                        )
                    }),
            )
            .when(!lines.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .w_full()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .opacity(0.75)
                        .children(
                            lines
                                .into_iter()
                                .map(|line| div().max_w_full().truncate().child(line)),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Module for Entity<Notes> {
    fn name(&self) -> SharedString {
        ui_text::NOTES.into()
    }

    fn icon(&self) -> Icon {
        Icon::Notes
    }

    fn tint(&self) -> u32 {
        theme::TINT_NOTES
    }

    fn summary(&self, size: CellSize, cx: &App) -> AnyElement {
        let notes = self.read(cx);
        match size {
            CellSize::Small => {
                let unsaved = notes.unsaved_documents(cx).len();
                let badge = (unsaved > 0).then(|| unsaved.to_string().into());
                module::small(self.icon(), self.tint(), badge)
            }
            CellSize::Medium => module::medium(
                self.icon(),
                self.tint(),
                self.name(),
                Some(notes.title(cx).into()),
            ),
            CellSize::Large => notes.live_view(cx),
        }
    }

    fn open(&self, window: &mut Window, cx: &mut App) -> AnyView {
        window.focus(&self.read(cx).editor.focus_handle(cx));
        self.clone().into()
    }
}

impl Render for Notes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                module::header()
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
