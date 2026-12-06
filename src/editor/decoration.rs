//! Decorations: how a language wants its source shown in the editor.
//!
//! A [`Decorator`] turns the buffer's text into [nodes](DecoratedNode),
//! each with styles (always applied) and syntax markers (hidden or
//! replaced while the node is closed). A node is open while the selection
//! touches its range, endpoints included; then its markers show as dimmed
//! source. Moving the cursor only changes which nodes are open; nothing is
//! parsed again.
//!
//! A closed node can also be shown as a widget instead of its lines (a
//! table, a code block, an image), drawn by a [`WidgetRenderer`].

use std::ops::Range;

use gpui::{AnyElement, App, Pixels, Point, Window};

/// Draws closed widget nodes (a table, a code block, a paragraph with
/// images) as the elements shown in place of their lines.
pub trait WidgetRenderer {
    /// The element shown for `widget`. Called every frame for the widgets
    /// on screen; its height is measured with the editor's width.
    fn render(&self, widget: Widget, window: &mut Window, cx: &mut App) -> AnyElement;

    /// Where in `widget.source` the source of what the widget shows at
    /// `position` is (relative to its top left, the widget laid out
    /// `width` wide): a click there puts the cursor there. `None` if it
    /// can't tell; the click then lands at the widget's start.
    fn offset_at(
        &self,
        _widget: Widget,
        _position: Point<Pixels>,
        _width: Pixels,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }
}

/// A closed widget node, to be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widget<'a> {
    pub language: Language,
    /// Where its lines start in the text.
    pub offset: usize,
    /// Its lines.
    pub source: &'a str,
}

/// The languages the editor decorates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Markdown,
    Typst,
}

/// Turns a language's source into decorations. Runs on every edit, so it
/// must be fast.
pub trait Decorator {
    fn decorate(&self, text: &str) -> Decorations;
}

/// Everything a [`Decorator`] found in a text.
#[derive(Debug, Default)]
pub struct Decorations {
    pub nodes: Vec<DecoratedNode>,
}

/// One element of the text: a heading, a list item, `**bold**`, a link.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DecoratedNode {
    /// The selection touching this range opens the node.
    pub range: Range<usize>,
    /// Applied whether the node is open or not.
    pub styles: Vec<(Range<usize>, Style)>,
    /// Never spanning a line break, and never overlapping another node's.
    pub markers: Vec<Marker>,
    /// Where the node leads when followed (Cmd/Ctrl+click).
    pub link: Option<Link>,
    /// While closed, the node's lines are shown as one widget. Its range
    /// then covers whole lines, and it is never nested in another widget.
    pub widget: bool,
    /// A box drawn by one of the markers that toggles when clicked.
    pub checkbox: Option<Checkbox>,
}

/// A task's checkbox: a click on it while its node is closed replaces
/// `range` (the marker showing the box) with `toggled`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkbox {
    pub range: Range<usize>,
    pub toggled: &'static str,
}

/// Where a link leads, as written in the source; the app resolves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub dest: String,
    pub kind: LinkKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// A URL or path, as in `[text](url)`.
    Url,
    /// A note name, as in `[[Note]]`.
    Wiki,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub range: Range<usize>,
    /// What is shown while the node is closed: `Some("")` hides the
    /// marker, `None` keeps the source. Markers are always dimmed.
    pub shown_as: Option<String>,
}

/// A way of styling a range of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Strikethrough,
    Monospace,
    /// Inline code: monospace on a background.
    Code,
    Muted,
    /// Link color, underlined.
    Link,
    /// Every line the range touches is a heading of this level (1 to 6),
    /// shown larger.
    Heading(u8),
    /// While the node is closed, every line the range touches is drawn as
    /// a horizontal rule (a thematic break, `---`).
    Rule,
    /// Syntax highlighting: drawn in the color for this kind of syntax.
    /// Where highlights nest, the inner one wins.
    Syntax(Syntax),
    /// What the compiler complains about: a wavy underline.
    Problem(Problem),
}

/// A compiler message about a range of the text. Where they overlap, the
/// error wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Problem {
    Error,
    Warning,
}

/// What a highlighted range of source is, for its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Syntax {
    /// Headings, list markers.
    Markup,
    Keyword,
    Function,
    String,
    Number,
    /// Escapes, shorthands, labels and references.
    Constant,
    Math,
    Comment,
    Error,
}

impl Decorations {
    /// The nodes the selection touches, endpoints included, as sorted
    /// indices into [`Self::nodes`].
    pub fn open_nodes(&self, selection: &Range<usize>) -> Vec<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                node.range.start <= selection.end && selection.start <= node.range.end
            })
            .map(|(ix, _)| ix)
            .collect()
    }

    /// The innermost link shown at `offset`.
    pub fn link_at(&self, offset: usize) -> Option<&Link> {
        self.nodes
            .iter()
            .filter(|node| node.range.start < offset && offset < node.range.end)
            .filter_map(|node| Some((node.range.len(), node.link.as_ref()?)))
            .min_by_key(|(len, _)| *len)
            .map(|(_, link)| link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(range: Range<usize>) -> DecoratedNode {
        DecoratedNode {
            range,
            ..DecoratedNode::default()
        }
    }

    #[test]
    fn a_node_is_open_while_the_selection_touches_it() {
        let decorations = Decorations {
            nodes: vec![node(2..5), node(8..10)],
        };
        assert_eq!(decorations.open_nodes(&(0..0)), Vec::<usize>::new());
        assert_eq!(decorations.open_nodes(&(2..2)), [0], "at the start");
        assert_eq!(decorations.open_nodes(&(5..5)), [0], "at the end");
        assert_eq!(decorations.open_nodes(&(6..7)), Vec::<usize>::new());
        assert_eq!(
            decorations.open_nodes(&(4..8)),
            [0, 1],
            "a selection across both"
        );
    }

    #[test]
    fn the_innermost_link_wins() {
        let link = |dest: &str| Link {
            dest: dest.into(),
            kind: LinkKind::Url,
        };
        let decorations = Decorations {
            nodes: vec![
                DecoratedNode {
                    link: Some(link("outer")),
                    ..node(0..20)
                },
                DecoratedNode {
                    link: Some(link("inner")),
                    ..node(5..10)
                },
            ],
        };
        assert_eq!(
            decorations.link_at(7).map(|l| l.dest.as_str()),
            Some("inner")
        );
        assert_eq!(
            decorations.link_at(12).map(|l| l.dest.as_str()),
            Some("outer")
        );
        assert_eq!(decorations.link_at(0), None, "not on its first marker");
    }
}
