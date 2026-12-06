//! The notes module in the hub: the editor, live or with a preview beside
//! it (Typst for `.typ`, Markdown for `.md`), and the documents of the
//! workspace folder behind them.
//!
//! The window around it ([`crate::app::Hive`]) owns the palette and the
//! notice bar; this module asks for them through [`NotesEvent`].

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, Focusable as _, Pixels, Point, Render,
    SharedString, Subscription, Task, WeakEntity, Window, div, prelude::*, rgb,
};

use markdown_gpui::{Preview as MarkdownPreview, PreviewEvent};
use typst_gpui::Preview;

use crate::{
    editor::{Editor, EditorEvent, Language, Link, LinkKind, Widget, WidgetRenderer},
    module::{self, BackToComb, Detail, Icon, Module},
    project::{DiskChange, Document, FileError, Project, RelPath, SaveMode},
    theme, ui_text,
    watcher::Watcher,
    workspace,
};

pub enum NotesEvent {
    /// Notes should be on screen, e.g. because a file was opened.
    Show,
    /// Feedback for the user (errors, confirmations).
    Notice(SharedString),
    /// The open text is untitled and has to be saved: ask for a path and
    /// hand it to [`Notes::save_as`].
    AskSavePath,
}

/// How a file is shown, chosen per language in the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    /// The plain text.
    Source,
    /// Rendered in the editor; what the cursor is in shows its source.
    Live,
    /// The plain text beside a preview.
    Split,
}

pub struct Notes {
    /// The workspace folder and the documents not currently on screen.
    project: Project,
    /// Kept alive while on the comb, so the text survives navigating away.
    editor: Entity<Editor>,
    /// Compiled view of the open file, shown beside the editor for `.typ`
    /// files in the split view. In the live view it compiles for the
    /// editor instead, which shows the blocks.
    preview: Entity<Preview>,
    /// Rendered view of the open file, shown beside the editor for `.md`
    /// files in the split view. It also draws the live editor's widgets.
    markdown: Entity<MarkdownPreview>,
    markdown_view: ViewMode,
    /// Split until editing Typst live has proven itself.
    typst_view: ViewMode,
    /// File and editor revision a preview was last given, so it only
    /// updates on actual edits.
    previewed: Option<(RelPath, u64)>,
    /// The Markdown preview's list of files (for wiki links) may be out of
    /// date: files came or went since it was made.
    files_stale: bool,
    /// The files last handed to the Markdown preview; `None` before the
    /// first listing.
    known_files: Option<BTreeSet<String>>,
    /// Listing the workspace's files for the Markdown preview.
    listing: Option<Task<()>>,
    /// A link Cmd/Ctrl+clicked in the editor while the files were being
    /// listed, followed once the preview has them.
    pending_link: Option<markdown_gpui::live::Link>,
    /// File whose next save may overwrite changes made outside of Hive:
    /// the user was warned once and saved again.
    confirm_overwrite: Option<RelPath>,
    /// Reports changes on disk; `None` until [`Notes::watch`] succeeded.
    watcher: Option<Watcher>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NotesEvent> for Notes {}

impl Notes {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preview = cx.new(|cx| Preview::new(root.clone(), theme::preview_colors(), cx));
        let markdown = cx.new(|_| MarkdownPreview::new(root.clone(), theme::markdown_colors()));
        let widgets = Rc::new(Widgets {
            markdown: markdown.downgrade(),
            typst: preview.downgrade(),
        });
        let editor = cx.new(|cx| Editor::new(widgets, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
                EditorEvent::Close => window.dispatch_action(Box::new(BackToComb), cx),
                EditorEvent::FollowLink(link) => this.follow_link(link, cx),
            }),
            // The header shows the file name and unsaved state; the view
            // follows the file's language, the preview the text.
            cx.observe(&editor, |this, _, cx| {
                this.sync_view(cx);
                this.sync_preview(cx);
                cx.notify();
            }),
            // Blocks compiled for the live editor are shown as they come,
            // and errors are underlined in the file they are about.
            cx.observe(&preview, |this, preview, cx| {
                let preview = preview.read(cx);
                let blocks = preview.blocks();
                let open = this.editor.read(cx).document().path.as_ref();
                let diagnosed = preview
                    .diagnosed()
                    .filter(|diagnosed| open.is_some_and(|path| path.as_str() == diagnosed.path));
                this.editor.update(cx, |editor, cx| {
                    editor.set_typst_blocks(blocks, cx);
                    editor.set_diagnostics(diagnosed, cx);
                });
            }),
            // Links in Markdown lead to other files, or create the note a
            // wiki link names.
            cx.subscribe(&markdown, |this, _, event, cx| {
                let (PreviewEvent::OpenFile(path) | PreviewEvent::CreateNote(path)) = event;
                let path = match RelPath::new(path) {
                    Ok(path) => path,
                    Err(error) => return this.notify_user(error.to_string(), cx),
                };
                match event {
                    PreviewEvent::OpenFile(_) => this.open_file(&path, cx),
                    PreviewEvent::CreateNote(_) => this.create_file(&path, cx),
                }
            }),
        ];
        Self {
            project: Project::new(root),
            editor,
            preview,
            markdown,
            markdown_view: ViewMode::Live,
            typst_view: ViewMode::Split,
            previewed: None,
            files_stale: true,
            known_files: None,
            listing: None,
            pending_link: None,
            confirm_overwrite: None,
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

    /// The view chosen for the open file's language; `None` for files
    /// without a rendered form.
    pub fn view(&self, cx: &App) -> Option<ViewMode> {
        let path = self.editor.read(cx).document().path.as_ref()?;
        if path.is_markdown() {
            Some(self.markdown_view)
        } else if path.is_typst() {
            Some(self.typst_view)
        } else {
            None
        }
    }

    /// Shows files of the open file's language as `mode` from now on.
    pub fn set_view(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let path = self.editor.read(cx).document().path.clone();
        match path {
            Some(path) if path.is_markdown() => self.markdown_view = mode,
            Some(path) if path.is_typst() => self.typst_view = mode,
            _ => return self.notify_user(ui_text::NO_VIEWS, cx),
        }
        self.sync_view(cx);
        cx.notify();
    }

    /// The editor shows the text rendered only in the live view, where
    /// Typst is compiled for the editor instead of the preview.
    fn sync_view(&mut self, cx: &mut Context<Self>) {
        let live = self.view(cx) == Some(ViewMode::Live);
        self.editor
            .update(cx, |editor, cx| editor.set_live(live, cx));
        let typst = self
            .editor
            .read(cx)
            .document()
            .path
            .as_ref()
            .is_some_and(RelPath::is_typst);
        // The preview keeps the last Typst file while others are open.
        if typst {
            self.preview
                .update(cx, |preview, cx| preview.set_inline(live, cx));
        }
    }

    /// Hands the editor's text to the matching preview if it's a Typst or
    /// Markdown file that changed since last time.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let document = self.editor.read(cx).document();
        let Some(path) = document
            .path
            .as_ref()
            .filter(|path| path.is_typst() || path.is_markdown())
        else {
            return;
        };
        let key = (path.clone(), document.buffer.revision());
        if self.previewed.as_ref() == Some(&key) {
            return;
        }
        let text = document.buffer.text().to_string();
        if key.0.is_typst() {
            self.preview.update(cx, |preview, cx| {
                preview.set_source(key.0.as_str(), &text, cx)
            });
        } else {
            self.markdown.update(cx, |preview, cx| {
                preview.set_source(key.0.as_str(), &text, cx)
            });
            if self.files_stale {
                self.list_files(cx);
            }
        }
        self.previewed = Some(key);
    }

    /// Hands the workspace's files to the Markdown preview, listed in the
    /// background, so wiki links find their notes.
    fn list_files(&mut self, cx: &mut Context<Self>) {
        self.files_stale = false;
        let root = self.project.root().to_path_buf();
        self.listing = Some(cx.spawn(async move |this, cx| {
            let (files, set) = cx
                .background_spawn(async move {
                    let files = workspace::list_files(&root);
                    let set: BTreeSet<String> = files.iter().cloned().collect();
                    (files, set)
                })
                .await;
            this.update(cx, |this, cx| {
                this.listing = None;
                // Unchanged files would only re-parse the document.
                if this.known_files.as_ref() != Some(&set) {
                    this.known_files = Some(set);
                    this.markdown
                        .update(cx, |preview, cx| preview.set_files(files, cx));
                }
                if let Some(link) = this.pending_link.take() {
                    this.markdown
                        .update(cx, |preview, cx| preview.follow_link(&link, cx));
                }
            })
            .ok();
        }));
    }

    /// Follows a link clicked in the editor, resolved like a click in the
    /// Markdown preview, which knows the workspace's notes. While the
    /// files are being listed it waits for them, so a wiki link to a note
    /// that was just added doesn't create a duplicate.
    fn follow_link(&mut self, link: &Link, cx: &mut Context<Self>) {
        let link = markdown_gpui::live::Link {
            dest: link.dest.clone(),
            wiki: link.kind == LinkKind::Wiki,
        };
        if self.listing.is_some() {
            self.pending_link = Some(link);
            return;
        }
        self.markdown
            .update(cx, |preview, cx| preview.follow_link(&link, cx));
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

    /// Number of [`Notes::unsaved_documents`], without collecting names.
    pub fn unsaved_count(&self, cx: &App) -> usize {
        let open_dirty = self.editor.read(cx).document().buffer.is_dirty();
        self.project.unsaved_count() + usize::from(open_dirty)
    }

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
    /// an import or image may have changed. If files came or went, wiki
    /// links are looked up again.
    fn on_disk_changes(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let open = self.editor.read(cx).document().path.clone();
        let mut others_changed = false;
        let paths: Vec<RelPath> = paths
            .iter()
            .filter_map(|path| self.project.relative(path))
            .collect();
        if paths.iter().any(|path| self.came_or_went(path)) {
            self.files_stale = true;
            if open.as_ref().is_some_and(RelPath::is_markdown) {
                self.list_files(cx);
            }
        }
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

    fn came_or_went(&self, path: &RelPath) -> bool {
        self.known_files
            .as_ref()
            .is_none_or(|known| came_or_went(known, path.as_str(), &self.project.absolute(path)))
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

    fn summary(&self, detail: Detail, cx: &App) -> AnyElement {
        let unsaved = self.read(cx).unsaved_count(cx);
        let badge = (unsaved > 0).then(|| unsaved.to_string().into());
        match detail {
            Detail::Icon => module::icon_only(self.icon(), self.tint(), badge),
            Detail::IconAndName => {
                module::icon_and_name(self.icon(), self.tint(), self.name(), theme::TEXT, badge)
            }
        }
    }

    fn view(&self) -> AnyView {
        self.clone().into()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.read(cx).editor.focus_handle(cx));
    }
}

/// Draws the editor's widgets like the previews draw their blocks: links
/// and images are resolved the same way.
struct Widgets {
    markdown: WeakEntity<MarkdownPreview>,
    typst: WeakEntity<Preview>,
}

impl WidgetRenderer for Widgets {
    fn render(&self, widget: Widget, window: &mut Window, cx: &mut App) -> AnyElement {
        let element = match widget.language {
            Language::Markdown => self
                .markdown
                .update(cx, |preview, cx| {
                    preview.render_block(widget.source, window, cx)
                })
                .ok(),
            Language::Typst => self
                .typst
                .update(cx, |preview, cx| {
                    preview.render_slice(widget.source, widget.offset, cx)
                })
                .ok()
                .flatten(),
        };
        // A Typst block's source is the one of a slice when it becomes a
        // widget; without one, it shows as text.
        element.unwrap_or_else(|| {
            div()
                .text_color(rgb(theme::TEXT_MUTED))
                .child(widget.source.to_string())
                .into_any_element()
        })
    }

    fn offset_at(
        &self,
        widget: Widget,
        position: Point<Pixels>,
        width: Pixels,
        cx: &mut App,
    ) -> Option<usize> {
        match widget.language {
            // A click on a table or an image opens it at its start.
            Language::Markdown => None,
            Language::Typst => self
                .typst
                .read_with(cx, |preview, _| {
                    preview.slice_offset(widget.source, widget.offset, position, width)
                })
                .ok()
                .flatten(),
        }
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
        let preview: Option<AnyView> = match (&document.path, self.view(cx)) {
            (Some(path), Some(ViewMode::Split)) if path.is_typst() => {
                Some(self.preview.clone().into())
            }
            (Some(path), Some(ViewMode::Split)) if path.is_markdown() => {
                Some(self.markdown.clone().into())
            }
            _ => None,
        };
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
                    .when_some(preview, |body, preview| {
                        body.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .border_l_1()
                                .border_color(rgb(theme::BORDER))
                                .child(preview),
                        )
                    }),
            )
    }
}

/// Whether a change at `path` (whose location on disk is `full`) may have
/// added or removed files, given the `known` ones: a file appeared or
/// vanished, or it is a folder (created, removed, renamed). Edits to
/// existing files don't change the list.
fn came_or_went(known: &BTreeSet<String>, path: &str, full: &Path) -> bool {
    if full.is_dir() {
        return true;
    }
    let folder = format!("{path}/");
    let was_folder = known
        .range(folder.clone()..)
        .next()
        .is_some_and(|file| file.starts_with(&folder));
    was_folder || known.contains(path) != full.is_file()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[gpui::test]
    fn each_language_keeps_its_own_view(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        for name in ["a.md", "b.typ", "c.txt"] {
            fs::write(root.path().join(name), "").unwrap();
        }
        let path = |name: &str| RelPath::new(name).unwrap();
        let root_path = root.path().to_path_buf();
        let (notes, cx) = cx.add_window_view(|window, cx| Notes::new(root_path, window, cx));
        let state = |notes: &Entity<Notes>, cx: &mut gpui::VisualTestContext| {
            notes.read_with(cx, |notes, cx| {
                (notes.view(cx), notes.editor.read(cx).is_live())
            })
        };

        notes.update(cx, |notes, cx| notes.open_file(&path("a.md"), cx));
        assert_eq!(state(&notes, cx), (Some(ViewMode::Live), true));
        notes.update(cx, |notes, cx| notes.set_view(ViewMode::Split, cx));
        assert_eq!(state(&notes, cx), (Some(ViewMode::Split), false));

        notes.update(cx, |notes, cx| notes.open_file(&path("b.typ"), cx));
        assert_eq!(state(&notes, cx), (Some(ViewMode::Split), false));
        notes.update(cx, |notes, cx| notes.set_view(ViewMode::Source, cx));
        notes.update(cx, |notes, cx| notes.open_file(&path("a.md"), cx));
        assert_eq!(
            state(&notes, cx),
            (Some(ViewMode::Split), false),
            "Markdown's stayed"
        );

        notes.update(cx, |notes, cx| notes.open_file(&path("c.txt"), cx));
        notes.update(cx, |notes, cx| notes.set_view(ViewMode::Live, cx));
        assert_eq!(state(&notes, cx), (None, false), "text has no views");
    }

    #[test]
    fn only_added_or_removed_files_change_the_list() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("a.md"), "").unwrap();
        fs::write(root.join("new.md"), "").unwrap();
        let known: BTreeSet<String> = ["a.md", "gone.md", "old/b.md"].map(String::from).into();
        let check = |path: &str| came_or_went(&known, path, &root.join(path));

        assert!(!check("a.md"), "edited");
        assert!(check("new.md"), "created");
        assert!(check("gone.md"), "removed");
        assert!(check("dir"), "folder created or renamed to");
        assert!(check("old"), "folder removed or renamed from");
        assert!(!check("never.md"), "came and went between listings");
    }
}
