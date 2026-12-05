//! The root view: the honeycomb as entry point, the screens its cells lead
//! to, and the command palette on top of everything.

use std::{cell::Cell, fs, path::PathBuf, rc::Rc};

use gpui::{
    App, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable as _, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Render, SharedString, Subscription,
    Window, actions, canvas, div, prelude::*, px, rgb,
};

use typst_gpui::Preview;

use crate::{
    editor::{Editor, EditorEvent},
    honeycomb::{CELLS, HUB_INDEX, Layout},
    palette::{Mode, Palette, PaletteEvent},
    theme, workspace,
};

actions!(hive, [FindFile, ShowCommands, Save]);

const KEY_CONTEXT: &str = "Hive";

/// Space kept free between the comb and the window edge.
const PADDING: Pixels = px(32.);
/// Outline width of a cell.
const STROKE: Pixels = px(1.5);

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

/// The window's root view: everything on screen is built from here.
pub struct Hive {
    focus_handle: FocusHandle,
    /// Folder whose files the palette finds, creates and deletes.
    root: PathBuf,
    screen: Screen,
    /// Kept alive while on the comb, so the text survives navigating away.
    editor: Entity<Editor>,
    /// Compiled view of the open file, shown beside the editor for `.typ`
    /// files.
    preview: Entity<Preview>,
    /// File and editor revision the preview was last given, so it only
    /// recompiles on actual edits.
    previewed: Option<(String, u64)>,
    /// The open palette and our subscription to it.
    palette: Option<(Entity<Palette>, Subscription)>,
    /// Feedback for the last file operation (errors, confirmations).
    notice: Option<SharedString>,
    /// Where the comb was last painted; mouse positions are mapped back
    /// to cells through this.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Cell under the pointer, highlighted.
    hovered: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Hive {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(Editor::new);
        let preview = cx.new(|cx| Preview::new(root.clone(), preview_colors(), cx));
        let subscriptions = vec![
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

        Self {
            focus_handle,
            root,
            screen: Screen::Comb,
            editor,
            preview,
            previewed: None,
            palette: None,
            notice: None,
            bounds: Rc::default(),
            hovered: None,
            _subscriptions: subscriptions,
        }
    }

    /// Hands the editor's text to the preview if it's a Typst file that
    /// changed since last time.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let Some(path) = editor.path().filter(|path| is_typst(path)) else {
            return;
        };
        let key = (path.to_string(), editor.revision());
        if self.previewed.as_ref() == Some(&key) {
            return;
        }
        let text = editor.text().to_string();
        self.preview
            .update(cx, |preview, cx| preview.set_source(&key.0, &text, cx));
        self.previewed = Some(key);
    }

    fn show_comb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Comb;
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn show_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Editor;
        self.hovered = None;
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
        let root = self.root.clone();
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
        match event {
            PaletteEvent::Dismiss => {}
            PaletteEvent::Open(path) => self.open_file(path, window, cx),
            PaletteEvent::Create(path) => self.create_file(path, window, cx),
            PaletteEvent::Save => self.save_file(window, cx),
            PaletteEvent::SaveAs(path) => self.save_as(path, cx),
            PaletteEvent::Delete(path) => self.delete_file(path, cx),
        }
    }

    // --- File operations ---------------------------------------------------

    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        self.save_file(window, cx);
    }

    /// Makes sure switching away from the current buffer loses nothing:
    /// files are saved, unsaved untitled text blocks the switch.
    fn can_leave_buffer(&mut self, cx: &mut Context<Self>) -> bool {
        let editor = self.editor.read(cx);
        if !editor.is_dirty() {
            return true;
        }
        match editor.path().map(str::to_string) {
            Some(path) => self.write_buffer(&path, cx).is_ok(),
            None => {
                self.notify_user(
                    "Der unbenannte Text ist nicht gespeichert – erst speichern (Strg+S).",
                    cx,
                );
                false
            }
        }
    }

    /// Writes the editor's text to `path`, reporting failures to the user.
    fn write_buffer(&mut self, path: &str, cx: &mut Context<Self>) -> Result<(), ()> {
        let result = workspace::resolve(&self.root, path).and_then(|full| {
            fs::write(&full, self.editor.read(cx).text()).map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => {
                let path = path.to_string();
                self.editor
                    .update(cx, |editor, cx| editor.mark_saved(path, cx));
                Ok(())
            }
            Err(error) => {
                self.notify_user(
                    format!("Speichern von „{path}“ fehlgeschlagen: {error}"),
                    cx,
                );
                Err(())
            }
        }
    }

    fn open_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).path() == Some(path) {
            self.show_editor(window, cx);
            return;
        }
        if !self.can_leave_buffer(cx) {
            return;
        }
        let content = workspace::resolve(&self.root, path)
            .and_then(|full| fs::read_to_string(full).map_err(|e| e.to_string()));
        match content {
            Ok(content) => {
                let path = path.to_string();
                self.editor
                    .update(cx, |editor, cx| editor.load(Some(path), content, cx));
                self.show_editor(window, cx);
            }
            Err(error) => {
                self.notify_user(format!("„{path}“ lässt sich nicht öffnen: {error}"), cx)
            }
        }
    }

    fn create_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let full = match workspace::resolve(&self.root, path) {
            Ok(full) => full,
            Err(error) => return self.notify_user(error, cx),
        };
        if full.exists() {
            self.notify_user(format!("„{path}“ gibt es schon – geöffnet."), cx);
            return self.open_file(path, window, cx);
        }
        if !self.can_leave_buffer(cx) {
            return;
        }
        let created = full
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::File::create_new(&full).map(drop));
        match created {
            Ok(()) => {
                let path = path.to_string();
                self.editor
                    .update(cx, |editor, cx| editor.load(Some(path), String::new(), cx));
                self.show_editor(window, cx);
            }
            Err(error) => {
                self.notify_user(format!("„{path}“ lässt sich nicht anlegen: {error}"), cx)
            }
        }
    }

    fn save_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.editor.read(cx).path().map(str::to_string) {
            Some(path) => {
                if self.write_buffer(&path, cx).is_ok() {
                    self.notify_user(format!("„{path}“ gespeichert."), cx);
                }
            }
            // Untitled: ask where to put it.
            None => self.open_palette(Mode::SaveAs, window, cx),
        }
    }

    fn save_as(&mut self, path: &str, cx: &mut Context<Self>) {
        match workspace::resolve(&self.root, path) {
            Ok(full) if full.exists() => {
                self.notify_user(format!("„{path}“ gibt es schon – nicht überschrieben."), cx)
            }
            Ok(full) => {
                if let Some(parent) = full.parent()
                    && let Err(error) = fs::create_dir_all(parent)
                {
                    return self.notify_user(format!("Ordner fehlt: {error}"), cx);
                }
                if self.write_buffer(path, cx).is_ok() {
                    self.notify_user(format!("„{path}“ gespeichert."), cx);
                }
            }
            Err(error) => self.notify_user(error, cx),
        }
    }

    fn delete_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let result = workspace::resolve(&self.root, path)
            .and_then(|full| fs::remove_file(full).map_err(|e| e.to_string()));
        match result {
            Ok(()) => {
                if self.editor.read(cx).path() == Some(path) {
                    self.editor
                        .update(cx, |editor, cx| editor.load(None, String::new(), cx));
                }
                self.notify_user(format!("„{path}“ gelöscht."), cx);
            }
            Err(error) => {
                self.notify_user(format!("„{path}“ lässt sich nicht löschen: {error}"), cx)
            }
        }
    }

    // --- Comb --------------------------------------------------------------

    fn cell_at(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        Layout::fit(self.bounds.get(), PADDING).hit_test(position)
    }

    fn track_hover(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hovered = self.cell_at(event.position);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn click_cell(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.cell_at(event.position) == Some(HUB_INDEX) {
            self.show_editor(window, cx);
        }
    }

    // --- Rendering ---------------------------------------------------------

    fn comb(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let hovered = self.hovered;

        div()
            .size_full()
            .on_mouse_move(cx.listener(Self::track_hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::click_cell))
            .when(hovered == Some(HUB_INDEX), |this| this.cursor_pointer())
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, (), window, _| {
                        let layout = Layout::fit(b, PADDING);
                        for (i, hex) in CELLS.iter().enumerate() {
                            let corners = layout.corners(hex);
                            let is_hovered = hovered == Some(i);

                            let mut fill = PathBuilder::fill();
                            fill.add_polygon(&corners, true);
                            if let Ok(path) = fill.build() {
                                let color = if is_hovered {
                                    theme::BORDER
                                } else {
                                    theme::SURFACE
                                };
                                window.paint_path(path, rgb(color));
                            }

                            let mut outline = PathBuilder::stroke(STROKE);
                            outline.add_polygon(&corners, true);
                            if let Ok(path) = outline.build() {
                                let color = if is_hovered {
                                    theme::ACCENT
                                } else {
                                    theme::BORDER
                                };
                                window.paint_path(path, rgb(color));
                            }
                        }
                    },
                )
                .size_full(),
            )
    }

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
            .child("← Waben");

        let editor = self.editor.read(cx);
        let title = editor.path().unwrap_or("Ohne Titel").to_string();
        let dirty = editor.is_dirty();
        let show_preview = editor.path().is_some_and(is_typst);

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

fn is_typst(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("typ"))
}

fn preview_colors() -> typst_gpui::Colors {
    typst_gpui::Colors {
        background: theme::BG,
        surface: theme::SURFACE,
        border: theme::BORDER,
        text: theme::TEXT,
        muted: theme::TEXT_MUTED,
        error: theme::ERROR,
        warning: theme::ACCENT,
    }
}

impl Render for Hive {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = match self.screen {
            Screen::Comb => self.comb(cx).into_any_element(),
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
