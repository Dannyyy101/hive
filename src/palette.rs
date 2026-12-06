//! The command palette: a search field over a list, opened with
//! Ctrl+P (files) or Ctrl+Shift+P (commands).
//!
//! The palette only decides *what* the user wants and reports it as a
//! [`PaletteEvent`]; the root view does the actual file work.

use std::{ops::Range, path::PathBuf};

use gpui::{
    App, Bounds, ClickEvent, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyBinding, MouseButton, Pixels, SharedString, Task, UTF16Selection,
    Window, actions, canvas, div, prelude::*, px, rgb,
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{
    notes::ViewMode,
    text, theme, ui_text,
    workspace::{self, FuzzyQuery},
};

actions!(
    palette,
    [Dismiss, Confirm, SelectPrevious, SelectNext, DeleteBack]
);

const KEY_CONTEXT: &str = "Palette";

/// Rows shown at once; the list scrolls to keep the selection inside.
const VISIBLE_ROWS: usize = 12;

const SHORTCUT_PREFIX: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("up", SelectPrevious, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("backspace", DeleteBack, ctx),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Create,
    Delete,
    Save,
    View(ViewMode),
}

impl Command {
    const ALL: [Command; 6] = [
        Command::Create,
        Command::Delete,
        Command::Save,
        Command::View(ViewMode::Live),
        Command::View(ViewMode::Source),
        Command::View(ViewMode::Split),
    ];

    fn label(self) -> &'static str {
        match self {
            Command::Create => ui_text::CMD_CREATE,
            Command::Delete => ui_text::CMD_DELETE,
            Command::Save => ui_text::CMD_SAVE,
            Command::View(ViewMode::Source) => ui_text::CMD_VIEW_SOURCE,
            Command::View(ViewMode::Live) => ui_text::CMD_VIEW_LIVE,
            Command::View(ViewMode::Split) => ui_text::CMD_VIEW_SPLIT,
        }
    }

    fn shortcut(self) -> Option<String> {
        match self {
            Command::Save => Some(format!("{SHORTCUT_PREFIX}S")),
            _ => None,
        }
    }
}

/// What the palette is currently asking for.
#[derive(Clone, PartialEq, Eq)]
pub enum Mode {
    /// Search a file to open.
    Files,
    /// Search a command to run.
    Commands,
    /// Type the path of a new file.
    CreateFile,
    /// Type the path to save an untitled buffer to.
    SaveAs,
    /// Search a file to delete.
    PickDelete,
    /// Last chance before deleting the given file.
    ConfirmDelete(String),
}

pub enum PaletteEvent {
    Dismiss,
    Open(String),
    Create(String),
    SaveAs(String),
    Save,
    Delete(String),
    /// Show the open file's language this way.
    View(ViewMode),
}

enum Item {
    /// Index into the palette's file list.
    File(usize),
    Command(Command),
}

pub struct Palette {
    focus_handle: FocusHandle,
    root: PathBuf,
    mode: Mode,
    /// Workspace files, listed in the background the first time a file
    /// list is needed; `None` until then.
    files: Option<Vec<String>>,
    /// The running listing, if any.
    loading: Option<Task<()>>,
    /// The search field. The cursor always sits at its end.
    query: String,
    /// Text being composed by an IME; always a suffix of `query`.
    marked: Option<Range<usize>>,
    items: Vec<Item>,
    selected: usize,
    /// First visible row.
    scroll: usize,
    /// The view the open file is shown in; `None` if it has no views to
    /// choose from, and then there are no view commands.
    view: Option<ViewMode>,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Focusable for Palette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Palette {
    pub fn new(mode: Mode, root: PathBuf, view: Option<ViewMode>, cx: &mut Context<Self>) -> Self {
        let mut palette = Self {
            focus_handle: cx.focus_handle(),
            root,
            mode: Mode::Files,
            files: None,
            loading: None,
            query: String::new(),
            marked: None,
            items: Vec::new(),
            selected: 0,
            scroll: 0,
            view,
        };
        palette.set_mode(mode, cx);
        palette
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if matches!(mode, Mode::Files | Mode::PickDelete)
            && self.files.is_none()
            && self.loading.is_none()
        {
            self.load_files(cx);
        }
        self.mode = mode;
        self.query.clear();
        self.marked = None;
        self.update_items(cx);
    }

    /// Lists the workspace off the UI thread; big trees take a while.
    fn load_files(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let listing = cx.background_spawn(async move { workspace::list_files(&root) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let files = listing.await;
            this.update(cx, |this, cx| {
                this.files = Some(files);
                this.loading = None;
                this.update_items(cx);
            })
            .ok();
        }));
    }

    fn update_items(&mut self, cx: &mut Context<Self>) {
        self.items = match self.mode {
            Mode::Files | Mode::PickDelete => {
                let files = self.files.as_deref().unwrap_or_default();
                workspace::fuzzy_filter(files, &self.query)
                    .into_iter()
                    .map(Item::File)
                    .collect()
            }
            Mode::Commands => {
                let query = FuzzyQuery::new(&self.query);
                let mut commands: Vec<(i64, Command)> = Command::ALL
                    .into_iter()
                    .filter(|c| self.view.is_some() || !matches!(c, Command::View(_)))
                    .filter_map(|c| query.score(c.label()).map(|s| (s, c)))
                    .collect();
                // Keep the declared order unless the query says otherwise.
                if !self.query.trim().is_empty() {
                    commands.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
                }
                commands
                    .into_iter()
                    .map(|(_, c)| Item::Command(c))
                    .collect()
            }
            Mode::CreateFile | Mode::SaveAs | Mode::ConfirmDelete(_) => Vec::new(),
        };
        self.selected = 0;
        self.scroll = 0;
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        self.selected = index.min(self.items.len() - 1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + VISIBLE_ROWS {
            self.scroll = self.selected + 1 - VISIBLE_ROWS;
        }
        cx.notify();
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PaletteEvent::Dismiss);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.items.len().max(1);
        self.select((self.selected + len - 1) % len, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.items.len().max(1);
        self.select((self.selected + 1) % len, cx);
    }

    fn delete_back(&mut self, _: &DeleteBack, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((index, _)) = self.query.grapheme_indices(true).next_back() {
            self.query.truncate(index);
            self.marked = None;
            self.update_items(cx);
        }
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        self.confirm_selected(cx);
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        let query = self.query.trim().to_string();
        match self.mode.clone() {
            Mode::Files | Mode::PickDelete | Mode::Commands => {
                let Some(item) = self.items.get(self.selected) else {
                    return;
                };
                match (item, &self.mode) {
                    (&Item::File(index), Mode::PickDelete) => {
                        let path = self.file(index).to_string();
                        self.set_mode(Mode::ConfirmDelete(path), cx);
                    }
                    (&Item::File(index), _) => {
                        cx.emit(PaletteEvent::Open(self.file(index).to_string()));
                    }
                    (Item::Command(Command::Create), _) => self.set_mode(Mode::CreateFile, cx),
                    (Item::Command(Command::Delete), _) => self.set_mode(Mode::PickDelete, cx),
                    (Item::Command(Command::Save), _) => cx.emit(PaletteEvent::Save),
                    (&Item::Command(Command::View(mode)), _) => {
                        cx.emit(PaletteEvent::View(mode));
                    }
                }
            }
            Mode::CreateFile if !query.is_empty() => cx.emit(PaletteEvent::Create(query)),
            Mode::SaveAs if !query.is_empty() => cx.emit(PaletteEvent::SaveAs(query)),
            Mode::ConfirmDelete(path) => cx.emit(PaletteEvent::Delete(path)),
            Mode::CreateFile | Mode::SaveAs => {}
        }
    }

    /// What is shown beside `command`: its shortcut, or that it is the
    /// view already shown.
    fn hint(&self, command: Command) -> Option<String> {
        match command {
            Command::View(mode) if Some(mode) == self.view => Some(ui_text::CURRENT_VIEW.into()),
            _ => command.shortcut(),
        }
    }

    fn file(&self, index: usize) -> &str {
        self.files
            .as_ref()
            .and_then(|files| files.get(index))
            .map_or("", String::as_str)
    }

    fn placeholder(&self) -> &'static str {
        match self.mode {
            Mode::Files => ui_text::FIND_FILE,
            Mode::Commands => ui_text::FIND_COMMAND,
            Mode::CreateFile => ui_text::NEW_FILE_PATH,
            Mode::SaveAs => ui_text::SAVE_AS_PATH,
            Mode::PickDelete => ui_text::FIND_FILE_TO_DELETE,
            Mode::ConfirmDelete(_) => "",
        }
    }

    /// Explanation shown under the field in modes without a list.
    fn message(&self) -> Option<String> {
        match &self.mode {
            Mode::CreateFile => Some(ui_text::create_hint(&self.root)),
            Mode::SaveAs => Some(ui_text::save_as_hint(&self.root)),
            Mode::ConfirmDelete(path) => Some(ui_text::confirm_delete(path)),
            Mode::Files | Mode::PickDelete if self.loading.is_some() => {
                Some(ui_text::LOADING_FILES.to_string())
            }
            _ => None,
        }
    }

    fn accepts_input(&self) -> bool {
        !matches!(self.mode, Mode::ConfirmDelete(_))
    }

    fn input_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focus_handle = self.focus_handle.clone();
        let entity = cx.entity();
        // Registers the palette as the target for typed text (incl. IME).
        let input_target = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                window.handle_input(&focus_handle, ElementInputHandler::new(bounds, entity), cx);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        div()
            .relative()
            .flex()
            .items_center()
            .h(px(42.))
            .px_3()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(input_target)
            .when(!self.query.is_empty(), |row| {
                row.child(div().child(SharedString::from(self.query.clone())))
            })
            .when(self.accepts_input(), |row| {
                row.child(div().w(px(2.)).h(px(18.)).bg(rgb(theme::ACCENT)))
            })
            .when(self.query.is_empty(), |row| {
                row.child(
                    div()
                        .pl_1()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(self.placeholder()),
                )
            })
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (label, detail, hint) = match self.items[index] {
            Item::File(file) => {
                let path = self.file(file);
                match path.rsplit_once('/') {
                    Some((dir, name)) => (name.to_string(), Some(dir.to_string()), None),
                    None => (path.to_string(), None, None),
                }
            }
            Item::Command(command) => (command.label().to_string(), None, self.hint(command)),
        };

        div()
            .id(("palette-row", index))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .when(index == self.selected, |row| row.bg(rgb(theme::BORDER)))
            .hover(|row| row.bg(rgb(theme::BORDER)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.selected = index;
                this.confirm_selected(cx);
            }))
            .child(label)
            .when_some(detail, |row, detail| {
                row.child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(detail),
                )
            })
            .when_some(hint, |row, hint| {
                row.child(
                    div()
                        .ml_auto()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(hint),
                )
            })
    }
}

impl EntityInputHandler for Palette {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = text::range_from_utf16(&self.query, &range_utf16);
        actual_range.replace(text::range_to_utf16(&self.query, &range));
        Some(self.query[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = text::offset_to_utf16(&self.query, self.query.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|range| text::range_to_utf16(&self.query, range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_input() {
            return;
        }
        if let Some(marked) = self.marked.take() {
            self.query.truncate(marked.start);
        }
        self.query
            .extend(new_text.chars().filter(|c| !c.is_control()));
        self.update_items(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_input() {
            return;
        }
        if let Some(marked) = self.marked.take() {
            self.query.truncate(marked.start);
        }
        let start = self.query.len();
        self.query
            .extend(new_text.chars().filter(|c| !c.is_control()));
        self.marked = (self.query.len() > start).then_some(start..self.query.len());
        self.update_items(cx);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_list = matches!(self.mode, Mode::Files | Mode::Commands | Mode::PickDelete);
        let visible = self.scroll..(self.scroll + VISIBLE_ROWS).min(self.items.len());
        let rows: Vec<_> = visible.map(|index| self.row(index, cx)).collect();

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::delete_back))
            // Clicks inside must not reach the backdrop, which dismisses.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .w(px(580.))
            .bg(rgb(theme::SURFACE))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .text_sm()
            .text_color(rgb(theme::TEXT))
            .child(self.input_row(cx))
            .when_some(self.message(), |palette, message| {
                palette.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(message),
                )
            })
            .when(has_list, |palette| {
                palette.child(div().flex().flex_col().py_1().children(rows).when(
                    self.items.is_empty() && self.loading.is_none(),
                    |list| {
                        list.child(
                            div()
                                .px_3()
                                .py_1p5()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(ui_text::NO_MATCHES),
                        )
                    },
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    /// The commands the palette offers with the open file shown as `view`,
    /// as `(label, hint)`.
    fn commands(view: Option<ViewMode>, cx: &mut TestAppContext) -> Vec<(String, Option<String>)> {
        let palette = cx.new(|cx| Palette::new(Mode::Commands, PathBuf::new(), view, cx));
        palette.read_with(cx, |palette, _| {
            palette
                .items
                .iter()
                .map(|item| match item {
                    &Item::Command(command) => (command.label().to_string(), palette.hint(command)),
                    Item::File(_) => unreachable!("no files among the commands"),
                })
                .collect()
        })
    }

    #[gpui::test]
    fn view_commands_only_for_files_with_views(cx: &mut TestAppContext) {
        let labels = |view, cx: &mut _| -> Vec<String> {
            commands(view, cx)
                .into_iter()
                .map(|(label, _)| label)
                .collect()
        };
        assert_eq!(
            labels(None, cx),
            [ui_text::CMD_CREATE, ui_text::CMD_DELETE, ui_text::CMD_SAVE]
        );
        assert_eq!(labels(Some(ViewMode::Source), cx).len(), Command::ALL.len());
    }

    #[gpui::test]
    fn the_current_view_is_marked(cx: &mut TestAppContext) {
        let current: Vec<String> = commands(Some(ViewMode::Split), cx)
            .into_iter()
            .filter(|(_, hint)| hint.as_deref() == Some(ui_text::CURRENT_VIEW))
            .map(|(label, _)| label)
            .collect();
        assert_eq!(current, [ui_text::CMD_VIEW_SPLIT]);
    }
}
