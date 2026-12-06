//! Typst: the blocks and highlighting [`typst_gpui::live`] finds, as
//! decorations. The source is highlighted in every view. Live, the blocks
//! of the last compiled document are widgets, drawn as their slices of it,
//! and the code that has no output of its own (`#set`, `#let`, comments)
//! is dimmed.

use std::ops::Range;

use typst_gpui::{
    BlockMap,
    live::{self, NodeKind, Tag},
};

use super::decoration::{DecoratedNode, Decorations, Decorator, Style, Syntax};

pub struct Typst<'a> {
    pub live: bool,
    /// The document last compiled for the live editor: its blocks whose
    /// source is still in the text are widgets while live.
    pub blocks: Option<&'a BlockMap>,
}

impl Decorator for Typst<'_> {
    fn decorate(&self, text: &str) -> Decorations {
        let analysis = live::analyze(text);
        let mut nodes: Vec<DecoratedNode> = analysis
            .nodes
            .iter()
            .map(|node| DecoratedNode {
                range: node.range.clone(),
                styles: if self.live && node.kind == NodeKind::Code {
                    vec![(node.range.clone(), Style::Muted)]
                } else {
                    Vec::new()
                },
                ..DecoratedNode::default()
            })
            .collect();
        // Both are sorted by start; every highlight lies inside one node
        // (the top-level space between them has none).
        let mut ix = 0;
        for (range, tag) in analysis.highlights {
            while nodes
                .get(ix)
                .is_some_and(|node| node.range.end < range.start)
            {
                ix += 1;
            }
            let Some(node) = nodes.get_mut(ix) else {
                break;
            };
            if node.range.start <= range.start && range.end <= node.range.end {
                let styles = styles(tag).iter().map(|style| (range.clone(), *style));
                node.styles.extend(styles);
            }
        }
        if let Some(blocks) = self.blocks.filter(|_| self.live) {
            let widgets = blocks
                .matches(text, &analysis.nodes)
                .into_iter()
                .filter_map(|range| whole_lines(text, range))
                .map(|range| DecoratedNode {
                    range,
                    widget: true,
                    ..DecoratedNode::default()
                });
            nodes.extend(widgets);
        }
        Decorations { nodes }
    }
}

/// `range` widened to the lines it is on, if there is only space beside it
/// on them: a widget replaces whole lines.
fn whole_lines(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let start = text[..range.start].rfind('\n').map_or(0, |ix| ix + 1);
    let end = text[range.end..]
        .find('\n')
        .map_or(text.len(), |ix| range.end + ix);
    let beside = |part: &str| part.trim().is_empty();
    (beside(&text[start..range.start]) && beside(&text[range.end..end])).then_some(start..end)
}

/// How source highlighted as `tag` is shown.
fn styles(tag: Tag) -> &'static [Style] {
    use Syntax::*;
    match tag {
        Tag::Heading => &[Style::Bold, Style::Syntax(Markup)],
        Tag::ListMarker => &[Style::Syntax(Markup)],
        Tag::ListTerm | Tag::Strong => &[Style::Bold],
        Tag::Emph => &[Style::Italic],
        Tag::Link => &[Style::Link],
        Tag::Raw => &[Style::Monospace],
        Tag::Escape | Tag::Label | Tag::Ref => &[Style::Syntax(Constant)],
        Tag::MathDelimiter | Tag::MathOperator | Tag::MathGroupingParens => &[Style::Syntax(Math)],
        Tag::Keyword | Tag::Operator => &[Style::Syntax(Keyword)],
        Tag::Function | Tag::Interpolated => &[Style::Syntax(Function)],
        Tag::Number => &[Style::Syntax(Number)],
        Tag::String => &[Style::Syntax(String)],
        Tag::Comment => &[Style::Syntax(Comment)],
        Tag::Error => &[Style::Syntax(Error)],
        Tag::Punctuation => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::display_map::{DisplayMap, TextColor};

    /// Typst as source, not live.
    const SOURCE: Typst = Typst {
        live: false,
        blocks: None,
    };

    /// The colored runs of line `ix` of `text`, as `(shown text, color)`.
    fn colors(text: &str, ix: usize) -> Vec<(String, TextColor)> {
        let decorations = SOURCE.decorate(text);
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let line = &map.lines()[ix];
        let mut at = 0;
        line.runs
            .iter()
            .map(|run| {
                let shown = line.text[at..at + run.len].to_string();
                at += run.len;
                (shown, run.style.color)
            })
            .collect()
    }

    #[test]
    fn code_is_highlighted_and_the_text_stays() {
        let text = "#let x = \"s\" // c";
        let syntax = |s| TextColor::Syntax(s);
        assert_eq!(
            colors(text, 0),
            [
                ("#let".into(), syntax(Syntax::Keyword)),
                (" x ".into(), TextColor::Text),
                ("=".into(), syntax(Syntax::Keyword)),
                (" ".into(), TextColor::Text),
                ("\"s\"".into(), syntax(Syntax::String)),
                (" ".into(), TextColor::Text),
                ("// c".into(), syntax(Syntax::Comment)),
            ]
        );
        let map = DisplayMap::decorated(text, None, &SOURCE.decorate(text), &[]);
        assert_eq!(map.lines()[0].text, text, "nothing is hidden");
    }

    #[test]
    fn the_inner_highlight_wins() {
        // A function called in a heading: the heading's color around it.
        let colors = colors("= A #f()", 0);
        assert_eq!(
            colors[0],
            ("= A ".into(), TextColor::Syntax(Syntax::Markup))
        );
        assert!(
            colors.contains(&("#f".into(), TextColor::Syntax(Syntax::Function))),
            "{colors:?}"
        );
    }

    #[test]
    fn every_block_is_a_node() {
        let text = "#set text(11pt)\n= Title\n\nA paragraph\nof two lines.\n\n- item\n$ x $\n";
        let ranges: Vec<&str> = SOURCE
            .decorate(text)
            .nodes
            .into_iter()
            .map(|node| &text[node.range])
            .collect();
        assert_eq!(
            ranges,
            [
                "#set text(11pt)",
                "= Title",
                "A paragraph\nof two lines.",
                "- item",
                "$ x $"
            ]
        );
    }

    /// The source of the widgets `text` gets live, given the blocks of
    /// `compiled`.
    fn widgets<'a>(text: &'a str, compiled: &str) -> Vec<&'a str> {
        let blocks = BlockMap::compile(compiled, 300.);
        let live = Typst {
            live: true,
            blocks: Some(&*blocks),
        };
        live.decorate(text)
            .nodes
            .into_iter()
            .filter(|node| node.widget)
            .map(|node| &text[node.range])
            .collect()
    }

    #[test]
    fn live_the_blocks_with_a_slice_are_widgets() {
        let text = "#set text(11pt)\n= Title\n\n  A paragraph\nof two lines.\n\n$ x $ // math\n";
        assert_eq!(
            widgets(text, text),
            ["= Title", "  A paragraph\nof two lines."],
            "whole lines; the equation shares its line with a comment"
        );

        let edited = text.replace("Title", "Title!");
        assert_eq!(
            widgets(&edited, text),
            ["  A paragraph\nof two lines."],
            "the heading changed since it was compiled"
        );

        let source = SOURCE.decorate(text);
        assert!(!source.nodes.iter().any(|node| node.widget), "not live");
    }

    #[test]
    fn live_code_without_output_is_dimmed() {
        let text = "#let x = 1\n= A\n";
        let live = Typst {
            live: true,
            blocks: None,
        };
        let map = DisplayMap::decorated(text, None, &live.decorate(text), &[]);
        assert!(
            map.lines()[0]
                .runs
                .iter()
                .all(|run| run.style.color == TextColor::Muted),
            "{:?}",
            map.lines()[0].runs
        );
        assert_eq!(colors(text, 0)[0].1, TextColor::Syntax(Syntax::Keyword));
    }
}
