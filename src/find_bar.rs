//! The find bar above the editor: a search field, an optional replace
//! field and the search options, opened with Ctrl+F / Ctrl+H.
//!
//! Like the palette, the bar only edits its fields and reports what the
//! user asked for as a [`FindBarEvent`]; the editor searches its text and
//! hands back a [`Status`] to show.
//!
//! The bar is rendered next to the editor's text, not inside it, so the
//! editor's key bindings (arrows, undo, paste, …) don't apply while one of
//! the fields has focus.

use std::ops::Range;

use gpui::{
    App, Bounds, ClickEvent, Context, CursorStyle, Div, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, KeyBinding, MouseButton, Pixels, SharedString, Stateful,
    UTF16Selection, Window, actions, canvas, div, prelude::*, px, rgb, rgba,
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{search::Query, text, theme, ui_text};

actions!(
    find_bar,
    [
        Dismiss,
        Confirm,
        FindPrevious,
        ReplaceAll,
        SwitchField,
        DeleteBack,
        Paste,
        SelectAll,
        DeleteWordBack,
        FocusQuery,
        ToggleReplace,
    ]
);

const KEY_CONTEXT: &str = "FindBar";

/// Opens the bar with the replace field, or toggles that field. `Cmd+H`
/// would be the system-wide "hide app" on macOS, so it's `Cmd+Alt+F`
/// there, as in other editors.
pub const REPLACE_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-alt-f"
} else {
    "ctrl-h"
};

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    // Word-wise deletion is alt on macOS, ctrl elsewhere (as in the editor).
    let word = if cfg!(target_os = "macos") {
        "alt"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("shift-enter", FindPrevious, ctx),
        KeyBinding::new("secondary-alt-enter", ReplaceAll, ctx),
        KeyBinding::new("tab", SwitchField, ctx),
        KeyBinding::new("shift-tab", SwitchField, ctx),
        KeyBinding::new("backspace", DeleteBack, ctx),
        KeyBinding::new("secondary-v", Paste, ctx),
        KeyBinding::new("secondary-a", SelectAll, ctx),
        KeyBinding::new(&format!("{word}-backspace"), DeleteWordBack, ctx),
        KeyBinding::new("secondary-f", FocusQuery, ctx),
        KeyBinding::new(REPLACE_KEY, ToggleReplace, ctx),
    ]);
}

pub enum FindBarEvent {
    /// The query text or an option changed.
    QueryChanged,
    Next,
    Previous,
    /// Replace the selected match.
    Replace,
    ReplaceAll,
    Dismiss,
}

/// What the editor found for the current query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub count: usize,
    /// Index of the match the cursor is on, or else goes to next; `None`
    /// only without matches.
    pub active: Option<usize>,
    /// The query is not a valid regular expression.
    pub invalid: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldId {
    Query,
    Replacement,
}

/// A single-line text field. The cursor always sits at the end; the only
/// selection there is is all of the text.
#[derive(Default)]
struct Field {
    text: String,
    /// Text being composed by an IME; always a suffix of `text`.
    marked: Option<Range<usize>>,
    /// The whole text is selected: typing replaces it, backspace clears it.
    selected: bool,
}

impl Field {
    fn select_all(&mut self) {
        self.marked = None;
        self.selected = !self.text.is_empty();
    }

    /// Removes the selected text, if all of it is selected. Returns
    /// whether there was any.
    fn take_selection(&mut self) -> bool {
        if !std::mem::take(&mut self.selected) {
            return false;
        }
        self.marked = None;
        let had_text = !self.text.is_empty();
        self.text.clear();
        had_text
    }

    /// Replaces the selection or IME composition (if any) with
    /// `new_text`, marking it as the new composition if asked. Only the
    /// first line is taken (the fields are single-line); tabs are kept,
    /// other control characters dropped.
    fn insert(&mut self, new_text: &str, mark: bool) {
        self.take_selection();
        if let Some(marked) = self.marked.take() {
            self.text.truncate(marked.start);
        }
        let line = new_text
            .trim_start_matches(['\n', '\r'])
            .split(['\n', '\r'])
            .next()
            .unwrap_or_default();
        let start = self.text.len();
        self.text
            .extend(line.chars().filter(|&c| c == '\t' || !c.is_control()));
        if mark && self.text.len() > start {
            self.marked = Some(start..self.text.len());
        }
    }

    /// Deletes the selection, or else the last grapheme. Returns whether
    /// anything was deleted.
    fn delete_back(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        self.marked = None;
        let Some((index, _)) = self.text.grapheme_indices(true).next_back() else {
            return false;
        };
        self.text.truncate(index);
        true
    }

    /// Deletes the selection, or else the last word and the whitespace
    /// after it. Returns whether anything was deleted.
    fn delete_word_back(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        self.marked = None;
        let trimmed = self.text.trim_end();
        let start = trimmed
            .split_word_bound_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        if start == self.text.len() {
            return false;
        }
        self.text.truncate(start);
        true
    }
}

pub struct FindBar {
    query_focus: FocusHandle,
    replacement_focus: FocusHandle,
    query: Field,
    replacement: Field,
    case_sensitive: bool,
    regex: bool,
    replace_visible: bool,
    status: Status,
}

impl EventEmitter<FindBarEvent> for FindBar {}

impl FindBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            query_focus: cx.focus_handle(),
            replacement_focus: cx.focus_handle(),
            query: Field::default(),
            replacement: Field::default(),
            case_sensitive: false,
            regex: false,
            replace_visible: false,
            status: Status::default(),
        }
    }

    pub fn query(&self) -> Query {
        Query {
            text: self.query.text.clone(),
            case_sensitive: self.case_sensitive,
            regex: self.regex,
        }
    }

    pub fn replacement(&self) -> &str {
        &self.replacement.text
    }

    /// Searches for exactly `text` (e.g. the editor's selection), escaped
    /// if the query is a regular expression.
    pub fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = if self.regex {
            regex::escape(text)
        } else {
            text.to_string()
        };
        self.query = Field::default();
        self.query.insert(&text, false);
        cx.notify();
    }

    pub fn show_replace(&mut self, cx: &mut Context<Self>) {
        self.replace_visible = true;
        cx.notify();
    }

    /// Focuses the search field with its text selected, so typing starts
    /// a new search.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.select_all();
        window.focus(&self.query_focus);
        cx.notify();
    }

    pub fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            cx.notify();
        }
    }

    fn focused_field(&self, window: &Window) -> FieldId {
        if self.replacement_focus.is_focused(window) {
            FieldId::Replacement
        } else {
            FieldId::Query
        }
    }

    fn field_mut(&mut self, id: FieldId) -> &mut Field {
        match id {
            FieldId::Query => &mut self.query,
            FieldId::Replacement => &mut self.replacement,
        }
    }

    /// Runs `f` on the focused field; a changed query is reported.
    fn edit_field(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Field) -> bool,
    ) {
        let id = self.focused_field(window);
        if f(self.field_mut(id)) {
            if id == FieldId::Query {
                cx.emit(FindBarEvent::QueryChanged);
            }
            cx.notify();
        }
    }

    // --- Actions -------------------------------------------------------------

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::Dismiss);
    }

    /// Enter: next match in the search field, replace in the replace field.
    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(match self.focused_field(window) {
            FieldId::Query => FindBarEvent::Next,
            FieldId::Replacement => FindBarEvent::Replace,
        });
    }

    fn find_previous(&mut self, _: &FindPrevious, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FindBarEvent::Previous);
    }

    fn replace_all(&mut self, _: &ReplaceAll, _: &mut Window, cx: &mut Context<Self>) {
        // The replacement must be visible before it replaces everything.
        if self.replace_visible {
            cx.emit(FindBarEvent::ReplaceAll);
        }
    }

    /// Tab: to the other field, with its text selected.
    fn switch_field(&mut self, _: &SwitchField, window: &mut Window, cx: &mut Context<Self>) {
        if !self.replace_visible {
            return;
        }
        let (field, focus) = match self.focused_field(window) {
            FieldId::Query => (&mut self.replacement, &self.replacement_focus),
            FieldId::Replacement => (&mut self.query, &self.query_focus),
        };
        field.select_all();
        window.focus(focus);
        cx.notify();
    }

    fn delete_back(&mut self, _: &DeleteBack, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_field(window, cx, Field::delete_back);
    }

    fn delete_word_back(
        &mut self,
        _: &DeleteWordBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_field(window, cx, Field::delete_word_back);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.field_mut(self.focused_field(window)).select_all();
        cx.notify();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.edit_field(window, cx, |field| {
                field.insert(&text, false);
                true
            });
        }
    }

    fn focus_query(&mut self, _: &FocusQuery, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
    }

    fn toggle_replace(&mut self, _: &ToggleReplace, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_visible = !self.replace_visible;
        if self.replace_visible {
            self.replacement.select_all();
            window.focus(&self.replacement_focus);
        } else {
            window.focus(&self.query_focus);
        }
        cx.notify();
    }

    pub(crate) fn toggle_option(&mut self, regex: bool, cx: &mut Context<Self>) {
        if regex {
            self.regex = !self.regex;
        } else {
            self.case_sensitive = !self.case_sensitive;
        }
        cx.emit(FindBarEvent::QueryChanged);
        cx.notify();
    }

    // --- Rendering -----------------------------------------------------------

    fn field(&self, id: FieldId, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (field, focus, placeholder) = match id {
            FieldId::Query => (&self.query, &self.query_focus, ui_text::FIND),
            FieldId::Replacement => (
                &self.replacement,
                &self.replacement_focus,
                ui_text::REPLACE_WITH,
            ),
        };
        let focused = focus.is_focused(window);
        let invalid = id == FieldId::Query && self.status.invalid;
        let border = if invalid {
            theme::ERROR
        } else if focused {
            theme::ACCENT
        } else {
            theme::BORDER
        };

        // Registers the bar as the target for typed text (incl. IME) while
        // this field has focus.
        let input_focus = focus.clone();
        let entity = cx.entity();
        let input_target = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                window.handle_input(&input_focus, ElementInputHandler::new(bounds, entity), cx);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        // Text and cursor, or the placeholder. With the trailing spacer and
        // `justify_end`, short text sits at the left, and text longer than
        // the field overflows on the left, keeping its end and the cursor
        // in view.
        let content = div()
            .flex()
            .flex_none()
            .items_center()
            .when(!field.text.is_empty(), |content| {
                content.child(
                    div()
                        .when(field.selected && focused, |text| {
                            text.bg(rgba(theme::SELECTION))
                        })
                        .child(SharedString::from(field.text.clone())),
                )
            })
            .when(focused && !field.selected, |content| {
                content.child(div().w(px(2.)).h(px(16.)).bg(rgb(theme::ACCENT)))
            })
            .when(field.text.is_empty(), |content| {
                content.child(
                    div()
                        .pl_1()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(placeholder),
                )
            });

        let click_focus = focus.clone();
        div()
            .track_focus(focus)
            .relative()
            .flex()
            .items_center()
            .justify_end()
            .w(px(300.))
            .h(px(28.))
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .bg(rgb(theme::BG))
            .border_1()
            .border_color(rgb(border))
            .rounded_md()
            .cursor(CursorStyle::IBeam)
            // A click puts the cursor at the end, dropping the selection.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.field_mut(id).selected = false;
                    window.focus(&click_focus);
                    cx.notify();
                }),
            )
            .child(input_target)
            .child(content)
            .child(div().flex_1())
    }

    fn status_text(&self) -> Option<(String, u32)> {
        if self.status.invalid {
            Some((ui_text::INVALID_REGEX.to_string(), theme::ERROR))
        } else if self.query.text.is_empty() {
            None
        } else if self.status.count == 0 {
            Some((ui_text::NO_RESULTS.to_string(), theme::TEXT_MUTED))
        } else {
            Some((
                ui_text::match_position(self.status.active.unwrap_or(0), self.status.count),
                theme::TEXT_MUTED,
            ))
        }
    }
}

/// A small text button; `on` marks a toggle that is switched on.
fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    tooltip: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let tooltip = tooltip.into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(px(26.))
        .h(px(26.))
        .px_1p5()
        .rounded_md()
        .cursor_pointer()
        .text_color(rgb(if on { theme::ACCENT } else { theme::TEXT_MUTED }))
        .when(on, |button| button.bg(rgb(theme::BORDER)))
        .hover(|button| button.bg(rgb(theme::BORDER)).text_color(rgb(theme::TEXT)))
        .tooltip(move |_, cx| {
            let text = tooltip.clone();
            cx.new(|_| Tooltip(text)).into()
        })
        .child(label.into())
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(theme::SURFACE))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .rounded_md()
            .text_xs()
            .text_color(rgb(theme::TEXT))
            .child(self.0.clone())
    }
}

impl EntityInputHandler for FindBar {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let field = self.field_mut(self.focused_field(window));
        let range = text::range_from_utf16(&field.text, &range_utf16);
        actual_range.replace(text::range_to_utf16(&field.text, &range));
        Some(field.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.field_mut(self.focused_field(window));
        let end = text::offset_to_utf16(&field.text, field.text.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let field = match self.focused_field(window) {
            FieldId::Query => &self.query,
            FieldId::Replacement => &self.replacement,
        };
        field
            .marked
            .as_ref()
            .map(|range| text::range_to_utf16(&field.text, range))
    }

    fn unmark_text(&mut self, window: &mut Window, _: &mut Context<Self>) {
        self.field_mut(self.focused_field(window)).marked = None;
    }

    // Both methods below ignore the range the platform asks to replace:
    // the cursor is always at the end of the field, so text is appended
    // (or replaces the selection or composition). Input sources that
    // replace an earlier range (press-and-hold accents without marked
    // text, text replacements) append instead.

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_field(window, cx, |field| {
            field.insert(new_text, false);
            true
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_field(window, cx, |field| {
            field.insert(new_text, true);
            true
        });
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

impl Render for FindBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status_text();
        let has_matches = self.status.count > 0;
        let replace_label = if self.replace_visible { "▾" } else { "▸" };

        let search_row = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                button(
                    "find-toggle-replace",
                    replace_label,
                    ui_text::toggle_replace(),
                    false,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle_replace(&ToggleReplace, window, cx);
                })),
            )
            .child(self.field(FieldId::Query, window, cx))
            .child(
                button("find-case", "Aa", ui_text::MATCH_CASE, self.case_sensitive).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_option(false, cx)),
                ),
            )
            .child(
                button("find-regex", ".*", ui_text::USE_REGEX, self.regex).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_option(true, cx)),
                ),
            )
            .child(
                div()
                    .min_w(px(84.))
                    .px_1()
                    .text_xs()
                    .when_some(status, |row, (text, color)| {
                        row.text_color(rgb(color)).child(text)
                    }),
            )
            .child(
                button("find-previous", "↑", ui_text::PREVIOUS_MATCH, false).on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindBarEvent::Previous)),
                ),
            )
            .child(
                button("find-next", "↓", ui_text::NEXT_MATCH, false)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindBarEvent::Next))),
            )
            .child(
                button("find-close", "×", ui_text::CLOSE_FIND, false).on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindBarEvent::Dismiss)),
                ),
            );

        let replace_row = self.replace_visible.then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                // Lines the field up with the search field above.
                .child(div().flex_none().w(px(26.)))
                .child(self.field(FieldId::Replacement, window, cx))
                .child(
                    button("find-replace", ui_text::REPLACE, ui_text::REPLACE, false)
                        .when(!has_matches, |button| button.opacity(0.5))
                        .on_click(
                            cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindBarEvent::Replace)),
                        ),
                )
                .child(
                    button(
                        "find-replace-all",
                        ui_text::REPLACE_ALL,
                        ui_text::replace_all_hint(),
                        false,
                    )
                    .when(!has_matches, |button| button.opacity(0.5))
                    .on_click(
                        cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindBarEvent::ReplaceAll)),
                    ),
                )
        });

        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::find_previous))
            .on_action(cx.listener(Self::replace_all))
            .on_action(cx.listener(Self::switch_field))
            .on_action(cx.listener(Self::delete_back))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::delete_word_back))
            .on_action(cx.listener(Self::focus_query))
            .on_action(cx.listener(Self::toggle_replace))
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1p5()
            .bg(rgb(theme::SURFACE))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .text_sm()
            .text_color(rgb(theme::TEXT))
            .child(search_row)
            .children(replace_row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_take_the_first_line_and_keep_tabs() {
        let mut field = Field::default();
        field.insert("a\tb\nc", false);
        assert_eq!(field.text, "a\tb");
        field.text.clear();
        field.insert("\r\nfoo\r\nbar", false);
        assert_eq!(field.text, "foo");
        field.insert("\u{7}x", false);
        assert_eq!(field.text, "foox");
    }

    #[test]
    fn typing_over_a_selected_field_replaces_it() {
        let mut field = Field::default();
        field.insert("foo", false);
        field.select_all();
        field.insert("b", false);
        assert_eq!(field.text, "b");
        field.insert("ar", false);
        assert_eq!(field.text, "bar", "only the first input replaces");

        field.select_all();
        assert!(field.delete_back());
        assert_eq!(field.text, "");
        field.select_all();
        assert!(!field.selected, "nothing to select");

        // An IME composition starts over a selection, too.
        field.insert("old", false);
        field.select_all();
        field.insert("か", true);
        assert_eq!(
            (field.text.as_str(), field.marked.clone()),
            ("か", Some(0..3))
        );
    }

    #[test]
    fn delete_word_back_takes_the_last_word_and_trailing_space() {
        let mut field = Field::default();
        field.insert("foo bär  ", false);
        assert!(field.delete_word_back());
        assert_eq!(field.text, "foo ");
        assert!(field.delete_word_back());
        assert_eq!(field.text, "");
        assert!(!field.delete_word_back());
    }

    #[test]
    fn composition_replaces_itself_and_delete_respects_graphemes() {
        let mut field = Field::default();
        field.insert("x", false);
        field.insert("k", true);
        field.insert("かな", true);
        assert_eq!(
            (field.text.as_str(), field.marked.clone()),
            ("xかな", Some(1..7))
        );
        field.insert("仮名", false);
        assert_eq!((field.text.as_str(), field.marked.clone()), ("x仮名", None));

        field.insert("e\u{301}", false);
        assert!(field.delete_back());
        assert_eq!(field.text, "x仮名");
        field.text.clear();
        assert!(!field.delete_back());
    }
}
