//! Typst as nodes over its source text, for editing it live: the top-level
//! markup split into blocks (paragraphs, headings, list items, display
//! equations, raw blocks, embedded `#figure(...)` and the like), plus the
//! syntax highlighting of the whole text.
//!
//! Unlike Markdown there are no inline nodes: Typst lays a paragraph out
//! as a whole (justification, show rules), so it is shown rendered or as
//! source as a whole too. Free of GPUI and fast enough to run on every
//! keystroke.

use std::ops::Range;

use typst::syntax::{LinkedNode, SyntaxKind, SyntaxNode, ast};

/// What the highlighting found a range of the source to be.
pub use typst::syntax::Tag;

/// A Typst source, split into nodes and highlighted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Analysis {
    /// In order, never overlapping.
    pub nodes: Vec<Node>,
    /// Ranges of the source with what they are, outer ranges before the
    /// ones nested in them (a heading, then the `*strong*` in it).
    pub highlights: Vec<(Range<usize>, Tag)>,
}

/// One block of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeKind,
    /// The block in the source, without the space around it.
    pub range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// Text and inline elements up to a blank line or the next block.
    Paragraph,
    /// 1 and up.
    Heading(usize),
    /// `- item`, with the items nested in it.
    ListItem,
    /// `+ item`.
    EnumItem,
    /// `/ Term: description`.
    TermItem,
    /// `$ x $`, an equation on its own lines.
    Equation,
    /// A raw block: ` ```lang … ``` `.
    Raw,
    /// An expression on lines of its own, such as `#figure(...)`.
    Embed,
    /// Produces no output: `#set`, `#show`, `#let`, `#import` and comments,
    /// on lines of their own.
    Code,
}

/// The nodes and highlighting of `text`.
pub fn analyze(text: &str) -> Analysis {
    let root = typst::syntax::parse(text);
    let mut highlights = Vec::new();
    highlight(&LinkedNode::new(&root), &mut highlights);
    Analysis {
        nodes: nodes(text, &root),
        highlights,
    }
}

fn highlight(node: &LinkedNode, highlights: &mut Vec<(Range<usize>, Tag)>) {
    if let Some(tag) = typst::syntax::highlight(node) {
        highlights.push((node.range(), tag));
    }
    for child in node.children() {
        highlight(&child, highlights);
    }
}

/// Splits the top-level markup of `root` (parsed from `text`) into nodes.
fn nodes(text: &str, root: &SyntaxNode) -> Vec<Node> {
    let mut builder = Builder {
        text,
        nodes: Vec::new(),
        paragraph: None,
    };
    let children: Vec<(Range<usize>, &SyntaxNode)> = {
        let mut at = 0;
        root.children()
            .map(|child| {
                let range = at..at + child.len();
                at = range.end;
                (range, child)
            })
            .collect()
    };
    let mut ix = 0;
    while ix < children.len() {
        let (range, child) = &children[ix];
        ix += 1;
        match child.kind() {
            SyntaxKind::Parbreak => builder.end_paragraph(),
            SyntaxKind::Space => {}
            SyntaxKind::Heading => {
                let depth = child
                    .cast::<ast::Heading>()
                    .map_or(1, |heading| heading.depth().get());
                builder.block(NodeKind::Heading(depth), range.clone());
            }
            SyntaxKind::ListItem => builder.block(NodeKind::ListItem, range.clone()),
            SyntaxKind::EnumItem => builder.block(NodeKind::EnumItem, range.clone()),
            SyntaxKind::TermItem => builder.block(NodeKind::TermItem, range.clone()),
            SyntaxKind::Equation
                if child
                    .cast::<ast::Equation>()
                    .is_some_and(|equation| equation.block()) =>
            {
                builder.block(NodeKind::Equation, range.clone());
            }
            SyntaxKind::Raw if child.cast::<ast::Raw>().is_some_and(|raw| raw.block()) => {
                builder.block(NodeKind::Raw, range.clone());
            }
            // `#` and the expression after it are one item.
            SyntaxKind::Hash => {
                let Some((expression, node)) = children.get(ix) else {
                    builder.inline(range.clone());
                    continue;
                };
                ix += 1;
                let range = range.start..expression.end;
                let kind = if matches!(
                    node.kind(),
                    SyntaxKind::SetRule
                        | SyntaxKind::ShowRule
                        | SyntaxKind::LetBinding
                        | SyntaxKind::ModuleImport
                ) {
                    NodeKind::Code
                } else {
                    NodeKind::Embed
                };
                builder.alone_or_inline(kind, range);
            }
            SyntaxKind::LineComment | SyntaxKind::BlockComment => {
                builder.alone_or_inline(NodeKind::Code, range.clone());
            }
            // A label right after a block, on its line, belongs to it.
            SyntaxKind::Label if builder.paragraph.is_none() => match builder.nodes.last_mut() {
                Some(node) if !text[node.range.end..range.start].contains('\n') => {
                    node.range.end = range.end;
                }
                _ => builder.inline(range.clone()),
            },
            _ => builder.inline(range.clone()),
        }
    }
    builder.end_paragraph();
    builder.nodes
}

struct Builder<'a> {
    text: &'a str,
    nodes: Vec<Node>,
    /// The paragraph being collected, from its first to its last item.
    paragraph: Option<Range<usize>>,
}

impl Builder<'_> {
    /// Ends the paragraph, if any, and adds a block after it.
    fn block(&mut self, kind: NodeKind, range: Range<usize>) {
        self.end_paragraph();
        self.nodes.push(Node { kind, range });
    }

    /// An item of a paragraph.
    fn inline(&mut self, range: Range<usize>) {
        let paragraph = self.paragraph.get_or_insert(range.clone());
        paragraph.end = range.end;
    }

    /// A block of `kind` if `range` is alone on its lines, or else part of
    /// the paragraph around it (`text #emph[a] text`).
    fn alone_or_inline(&mut self, kind: NodeKind, range: Range<usize>) {
        let before = &self.text[..range.start];
        let line_start = before.rfind('\n').map_or(0, |ix| ix + 1);
        let after = &self.text[range.end..];
        let line_end = after.find('\n').unwrap_or(after.len());
        let alone = before[line_start..].trim().is_empty() && {
            let rest = after[..line_end].trim();
            // A label or comment may follow on the line.
            rest.is_empty() || rest.starts_with('<') || rest.starts_with("//")
        };
        if alone {
            self.block(kind, range);
        } else {
            self.inline(range);
        }
    }

    fn end_paragraph(&mut self) {
        if let Some(range) = self.paragraph.take() {
            self.nodes.push(Node {
                kind: NodeKind::Paragraph,
                range,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nodes of `text` as `(kind, source)`.
    fn nodes(text: &str) -> Vec<(NodeKind, &str)> {
        analyze(text)
            .nodes
            .into_iter()
            .map(|node| (node.kind, &text[node.range]))
            .collect()
    }

    use NodeKind::*;

    #[test]
    fn paragraphs_end_at_blank_lines_and_blocks() {
        assert_eq!(
            nodes("one\nstill one\n\ntwo *b* $x$.\n= Head\nthree\n"),
            [
                (Paragraph, "one\nstill one"),
                (Paragraph, "two *b* $x$."),
                (Heading(1), "= Head"),
                (Paragraph, "three"),
            ]
        );
        assert_eq!(nodes("=== Deep\n"), [(Heading(3), "=== Deep")]);
        assert_eq!(nodes(""), []);
        assert_eq!(nodes("\n\n  \n"), []);
    }

    #[test]
    fn each_list_item_is_a_node_with_its_nested_items() {
        assert_eq!(
            nodes("- one\n  - nested\n- two\n+ en\n/ Term: desc\n"),
            [
                (ListItem, "- one\n  - nested"),
                (ListItem, "- two"),
                (EnumItem, "+ en"),
                (TermItem, "/ Term: desc"),
            ]
        );
    }

    #[test]
    fn display_equations_and_raw_blocks_are_blocks_inline_ones_are_not() {
        assert_eq!(
            nodes("a $x$ b\n$ y = 1 $\n```rust\nfn x() {}\n```\nc `d` e"),
            [
                (Paragraph, "a $x$ b"),
                (Equation, "$ y = 1 $"),
                (Raw, "```rust\nfn x() {}\n```"),
                (Paragraph, "c `d` e"),
            ]
        );
    }

    #[test]
    fn rules_bindings_and_comments_on_their_own_lines_are_code() {
        assert_eq!(
            nodes(
                "#set page(width: 10cm)\n#show heading: it => it\n#let x = 1\n#import \"a.typ\": b\n// note\n/* block */\ntext\n"
            ),
            [
                (Code, "#set page(width: 10cm)"),
                (Code, "#show heading: it => it"),
                (Code, "#let x = 1"),
                (Code, "#import \"a.typ\": b"),
                (Code, "// note"),
                (Code, "/* block */"),
                (Paragraph, "text"),
            ]
        );
    }

    #[test]
    fn expressions_alone_on_their_lines_are_embeds() {
        let text = "#figure(\n  [a],\n  caption: [b],\n) <fig>\n\nSee #emph[this] and @fig.\n#table(columns: 2)[a][b]\n";
        assert_eq!(
            nodes(text),
            [
                (Embed, "#figure(\n  [a],\n  caption: [b],\n) <fig>"),
                (Paragraph, "See #emph[this] and @fig."),
                (Embed, "#table(columns: 2)[a][b]"),
            ]
        );
    }

    #[test]
    fn blank_lines_in_nested_content_dont_split_its_node() {
        assert_eq!(
            nodes("#block[\n  one\n\n  two\n]\n- item\n\n  more of it\n"),
            [
                (Embed, "#block[\n  one\n\n  two\n]"),
                (ListItem, "- item\n\n  more of it"),
            ]
        );
    }

    #[test]
    fn highlights_cover_markup_code_math_and_comments() {
        let text = "= *A*\n#let x = \"s\" // c\n$a^1$";
        let tags: Vec<(&str, Tag)> = analyze(text)
            .highlights
            .into_iter()
            .map(|(range, tag)| (&text[range], tag))
            .collect();
        for expected in [
            ("= *A*", Tag::Heading),
            ("*A*", Tag::Strong),
            ("let", Tag::Keyword),
            ("\"s\"", Tag::String),
            ("// c", Tag::Comment),
            ("$", Tag::MathDelimiter),
            ("^", Tag::MathOperator),
        ] {
            assert!(tags.contains(&expected), "{expected:?} in {tags:?}");
        }
        let heading = tags.iter().position(|t| t.1 == Tag::Heading);
        let strong = tags.iter().position(|t| t.1 == Tag::Strong);
        assert!(heading < strong, "outer before nested");
    }
}
