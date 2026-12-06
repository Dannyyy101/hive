//! Live Markdown: the nodes [`markdown_gpui::live`] finds, as decorations.

use markdown_gpui::live::{self, NodeKind};

use std::ops::Range;

use super::decoration::{
    Checkbox, DecoratedNode, Decorations, Decorator, Link, LinkKind, Marker, Style,
};

pub struct Markdown;

impl Decorator for Markdown {
    fn decorate(&self, text: &str) -> Decorations {
        let nodes = live::parse(text)
            .into_iter()
            .map(|node| {
                let range = node.range.clone();
                let styles = styles(&node.kind)
                    .iter()
                    .map(|style| match style {
                        // Only the heading's own lines, not the line break
                        // after it.
                        Style::Heading(_) | Style::Rule => (node.open_range.clone(), *style),
                        _ => (range.clone(), *style),
                    })
                    .collect();
                DecoratedNode {
                    // A widget replaces whole lines, and the cursor anywhere
                    // on them opens it (an indented code block's indent).
                    range: if node.widget {
                        whole_lines(text, node.open_range)
                    } else {
                        node.open_range
                    },
                    widget: node.widget,
                    checkbox: node.checkbox.map(|checkbox| Checkbox {
                        toggled: checkbox.toggled(),
                        range: checkbox.range,
                    }),
                    styles,
                    markers: node
                        .markers
                        .into_iter()
                        .map(|marker| Marker {
                            range: marker.range,
                            shown_as: marker.shown_as,
                        })
                        .collect(),
                    link: match node.kind {
                        NodeKind::Link(link) => Some(Link {
                            dest: link.dest,
                            kind: if link.wiki {
                                LinkKind::Wiki
                            } else {
                                LinkKind::Url
                            },
                        }),
                        _ => None,
                    },
                }
            })
            .collect();
        Decorations { nodes }
    }
}

/// `range` widened to the start and end of the lines it touches.
fn whole_lines(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text[..range.start].rfind('\n').map_or(0, |ix| ix + 1);
    let end = text[range.end..]
        .find('\n')
        .map_or(text.len(), |ix| range.end + ix);
    start..end
}

/// How a node of `kind` is shown, markers aside.
fn styles(kind: &NodeKind) -> &'static [Style] {
    match kind {
        NodeKind::Heading(1) => &[Style::Heading(1)],
        NodeKind::Heading(2) => &[Style::Heading(2)],
        NodeKind::Heading(3) => &[Style::Heading(3)],
        NodeKind::Heading(4) => &[Style::Heading(4)],
        NodeKind::Heading(5) => &[Style::Heading(5)],
        NodeKind::Heading(_) => &[Style::Heading(6)],
        NodeKind::Strong => &[Style::Bold],
        NodeKind::Emphasis => &[Style::Italic],
        NodeKind::Strikethrough => &[Style::Strikethrough],
        NodeKind::Code => &[Style::Code],
        NodeKind::Link(_) => &[Style::Link],
        NodeKind::Image => &[Style::Muted, Style::Italic],
        // Monospace keeps a table's columns lined up.
        NodeKind::CodeBlock | NodeKind::Table => &[Style::Monospace],
        NodeKind::Html => &[Style::Muted],
        NodeKind::Rule => &[Style::Rule],
        NodeKind::Paragraph | NodeKind::ListItem | NodeKind::Quote => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::display_map::DisplayMap;

    /// What a closed document shows, line by line.
    fn shown(text: &str) -> Vec<String> {
        let decorations = Markdown.decorate(text);
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        map.lines().iter().map(|line| line.text.clone()).collect()
    }

    #[test]
    fn closed_nodes_are_shown_rendered() {
        let text = "# Title\n\nSome **bold**, *em*, `code` and [a link](x.md).\n\n- one\n- [[Note|two]]\n\n> quoted\n";
        assert_eq!(
            shown(text),
            [
                "Title",
                "",
                "Some bold, em, code and a link.",
                "",
                "• one",
                "• two",
                "",
                "│ quoted",
                ""
            ]
        );
    }

    #[test]
    fn every_line_of_a_quote_has_its_bar() {
        assert_eq!(shown("> one\n> two"), ["│ one", "│ two"]);
        assert_eq!(shown("> - a\n> - b"), ["│ • a", "│ • b"]);
        assert_eq!(shown("> > a\n> > b"), ["│ │ a", "│ │ b"]);
        assert_eq!(
            shown("> lazy\ncontinuation"),
            ["│ lazy", "continuation"],
            "a lazy line has no `>` to show as a bar"
        );
    }

    #[test]
    fn the_node_under_the_cursor_shows_its_source() {
        let text = "Some **bold** text";
        let decorations = Markdown.decorate(text);
        let open = decorations.open_nodes(&(7..7));
        let map = DisplayMap::decorated(text, None, &decorations, &open);
        assert_eq!(map.lines()[0].text, text);
    }

    #[test]
    fn links_carry_their_destination() {
        let decorations = Markdown.decorate("see [[Note|it]] here");
        let link = decorations.link_at(12).expect("on the label");
        assert_eq!((link.dest.as_str(), link.kind), ("Note", LinkKind::Wiki));
    }

    #[test]
    fn a_closed_thematic_break_is_drawn_as_a_rule() {
        let text = "a\n\n---\n\nb";
        let decorations = Markdown.decorate(text);
        let lines = |open: &[usize]| -> Vec<(String, bool)> {
            DisplayMap::decorated(text, None, &decorations, open)
                .lines()
                .iter()
                .map(|line| (line.text.clone(), line.rule))
                .collect()
        };
        assert_eq!(lines(&[])[2], (String::new(), true));
        let open = decorations.open_nodes(&(5..5));
        assert_eq!(
            lines(&open)[2],
            ("---".to_string(), false),
            "the cursor on it"
        );
    }

    #[test]
    fn headings_are_larger_only_on_their_own_lines() {
        let text = "## Title\nbody";
        let decorations = Markdown.decorate(text);
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let levels: Vec<_> = map.lines().iter().map(|line| line.heading).collect();
        assert_eq!(levels, [Some(2), None]);
    }

    #[test]
    fn tables_code_and_images_are_widgets_on_whole_lines() {
        let text = "a\n\n    code\n\n| x |\n|---|\n\n![i](a.png)\n";
        let decorations = Markdown.decorate(text);
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        let widgets: Vec<_> = map
            .lines()
            .iter()
            .filter(|line| line.widget)
            .map(|line| &text[line.source.clone()])
            .collect();
        assert_eq!(widgets, ["    code", "| x |\n|---|", "![i](a.png)"]);

        let open = decorations.open_nodes(&(3..3));
        let map = DisplayMap::decorated(text, None, &decorations, &open);
        assert!(
            !map.lines()[2].widget,
            "the cursor in the indent opens the code block"
        );
    }

    #[test]
    fn a_task_shows_a_box_that_toggles() {
        let text = "- [ ] task";
        let decorations = Markdown.decorate(text);
        let map = DisplayMap::decorated(text, None, &decorations, &[]);
        assert_eq!(map.lines()[0].text, "☐ task");
        let checkbox = decorations
            .nodes
            .iter()
            .find_map(|node| node.checkbox.clone())
            .expect("a checkbox");
        assert_eq!((checkbox.range, checkbox.toggled), (2..5, "[x]"));
    }
}
