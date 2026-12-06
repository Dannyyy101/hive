//! Typst: the blocks and highlighting [`typst_gpui::live`] finds, as
//! decorations. There are no markers to hide yet, so Typst looks the same
//! in every view: highlighted source.

use typst_gpui::live::{self, Tag};

use super::decoration::{DecoratedNode, Decorations, Decorator, Style, Syntax};

pub struct Typst;

impl Decorator for Typst {
    fn decorate(&self, text: &str) -> Decorations {
        let analysis = live::analyze(text);
        let mut nodes: Vec<DecoratedNode> = analysis
            .nodes
            .into_iter()
            .map(|node| DecoratedNode {
                range: node.range,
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
        Decorations { nodes }
    }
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

    /// The colored runs of line `ix` of `text`, as `(shown text, color)`.
    fn colors(text: &str, ix: usize) -> Vec<(String, TextColor)> {
        let decorations = Typst.decorate(text);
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
        let map = DisplayMap::decorated(text, None, &Typst.decorate(text), &[]);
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
        let ranges: Vec<&str> = Typst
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
}
