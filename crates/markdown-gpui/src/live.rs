//! Markdown as nodes over its source text, for editing it live: every
//! element (heading, list item, `**bold**`, link, …) is a [`Node`] with its
//! source range and the syntax markers inside it (`**`, `# `, `](url)`).
//!
//! An editor shows the document rendered and the markers of a node only
//! while the cursor is in it. Free of GPUI and fast enough to run on every
//! keystroke.
//!
//! Markers are derived generically: a node's range minus the ranges of its
//! children (nested nodes and text). `**a**` (0..5) with text 2..3 has the
//! markers 0..2 and 3..5; the same rule finds `# `, `- `, `> `, code fences
//! and `[`, `](url)`.

use std::ops::Range;

use pulldown_cmark::{Event, HeadingLevel, LinkType, Parser, Tag, TagEnd};

use crate::document::OPTIONS;

/// One element of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeKind,
    /// The whole element in the source.
    pub range: Range<usize>,
    /// The part of the source whose selection opens the node (shows its
    /// markers): `range` without trailing line breaks, and for a list item
    /// without its nested lists, so the cursor in a nested item or on the
    /// next line doesn't open it too.
    pub open_range: Range<usize>,
    /// Syntax inside `range`, in order and never spanning a line break.
    pub markers: Vec<Marker>,
    /// A top-level table, code block or paragraph with an image: an editor
    /// can show it drawn, as a widget in place of its lines, while it is
    /// closed.
    pub widget: bool,
    /// For a task list item: its `[ ]` or `[x]`.
    pub checkbox: Option<Checkbox>,
}

/// The `[ ]` or `[x]` of a task list item. Its marker shows it as a box
/// while the item is closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkbox {
    pub range: Range<usize>,
    pub checked: bool,
}

impl Checkbox {
    /// What the source becomes when the box is clicked.
    pub fn toggled(&self) -> &'static str {
        if self.checked { "[ ]" } else { "[x]" }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// 1 to 6.
    Heading(u8),
    Paragraph,
    ListItem,
    /// The `> ` markers of one block inside a quote, so a quote opens one
    /// paragraph at a time.
    Quote,
    CodeBlock,
    Table,
    Rule,
    Html,
    Strong,
    Emphasis,
    Strikethrough,
    Code,
    Link(Link),
    Image,
}

/// Where a link leads, as written; resolving it is up to the caller (see
/// [`crate::Preview::follow_link`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub dest: String,
    /// A `[[wiki link]]` rather than `[text](url)`.
    pub wiki: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub range: Range<usize>,
    /// What to show while the node is closed: `Some("")` hides the marker,
    /// `Some("• ")` replaces a bullet, `None` keeps it visible (a code
    /// fence or a table's pipes, which can't sensibly disappear).
    pub shown_as: Option<String>,
}

/// The nodes of `text`, in the order their elements end.
pub fn parse(text: &str) -> Vec<Node> {
    let mut builder = Builder {
        text,
        open: Vec::new(),
        nodes: Vec::new(),
    };
    for (event, range) in Parser::new_ext(text, OPTIONS).into_offset_iter() {
        builder.event(event, range);
    }
    builder.nodes
}

/// An element whose end hasn't been seen yet.
struct Frame {
    kind: NodeKind,
    range: Range<usize>,
    /// Ranges of the content: nested elements and text, in order.
    children: Vec<Child>,
    /// Where the nodes inside this element start in [`Builder::nodes`].
    first_node: usize,
    /// For a quote: how many quotes it is nested in.
    depth: usize,
    /// For a task list item: its checkbox.
    checkbox: Option<Checkbox>,
}

#[derive(Clone)]
struct Child {
    range: Range<usize>,
    /// A block-level element (paragraph, list, nested quote, …).
    block: bool,
    /// A nested list.
    list: bool,
}

struct Builder<'a> {
    text: &'a str,
    open: Vec<Frame>,
    nodes: Vec<Node>,
}

impl Builder<'_> {
    fn event(&mut self, event: Event, range: Range<usize>) {
        match event {
            Event::Start(tag) => match kind_of(&tag) {
                Some(kind) => {
                    let depth = self
                        .open
                        .iter()
                        .filter(|f| f.kind == NodeKind::Quote)
                        .count();
                    self.open.push(Frame {
                        kind,
                        range,
                        children: Vec::new(),
                        first_node: self.nodes.len(),
                        depth,
                        checkbox: None,
                    });
                }
                // Lists and table rows and cells are no nodes of their own:
                // what they contain counts as content of the element around
                // them. Lists are block content of their item, though.
                None if matches!(tag, Tag::List(_)) => self.push_child(Child {
                    range,
                    block: true,
                    list: true,
                }),
                None => {}
            },
            Event::End(end) => {
                if kind_of_end(end)
                    && let Some(frame) = self.open.pop()
                {
                    self.close(frame);
                }
            }
            Event::Code(_) => {
                self.child(range.clone(), false);
                self.code_span(range);
            }
            Event::Rule => self.nodes.push(Node {
                kind: NodeKind::Rule,
                open_range: trim_end(self.text, range.clone()),
                markers: markers(self.text, &range, &[], &NodeKind::Rule),
                range,
                widget: false,
                checkbox: None,
            }),
            // Content of the paragraph or item it's in, but the item's
            // checkbox: shown as a box by the item.
            Event::TaskListMarker(checked) => {
                self.child(range.clone(), false);
                if let Some(item) = self
                    .open
                    .iter_mut()
                    .rev()
                    .find(|frame| frame.kind == NodeKind::ListItem)
                {
                    item.checkbox = Some(Checkbox { range, checked });
                }
            }
            // Text, breaks, inline HTML, task list markers: content.
            _ => self.child(range, false),
        }
    }

    fn child(&mut self, range: Range<usize>, block: bool) {
        self.push_child(Child {
            range,
            block,
            list: false,
        });
    }

    fn push_child(&mut self, child: Child) {
        if let Some(parent) = self.open.last_mut() {
            parent.children.push(child);
        }
    }

    fn close(&mut self, frame: Frame) {
        let block = is_block(&frame.kind);
        self.child(frame.range.clone(), block);
        let content: Vec<Range<usize>> = frame.children.iter().map(|c| c.range.clone()).collect();
        let mut markers = markers(self.text, &frame.range, &content, &frame.kind);
        if let Some(checkbox) = &frame.checkbox {
            add_checkbox(&mut markers, checkbox);
        }
        // Only at the top level: a widget replaces whole lines, which a
        // nested block shares with its list's or quote's markers.
        let widget = self.open.is_empty()
            && match frame.kind {
                NodeKind::CodeBlock | NodeKind::Table => true,
                NodeKind::Paragraph => self.nodes[frame.first_node..]
                    .iter()
                    .any(|node| node.kind == NodeKind::Image),
                _ => false,
            };
        // A list item opens only on its own lines, not on a nested list's.
        let own_end = match frame.kind {
            NodeKind::ListItem => frame
                .children
                .iter()
                .find(|child| child.list)
                .map_or(frame.range.end, |list| list.range.start),
            _ => frame.range.end,
        };
        let open_range = trim_end(self.text, frame.range.start..own_end);
        if frame.kind == NodeKind::Quote {
            self.close_quote(frame);
            return;
        }
        self.nodes.push(Node {
            kind: frame.kind,
            range: frame.range,
            open_range,
            markers,
            widget,
            checkbox: frame.checkbox,
        });
    }

    /// A quote's markers are the `>` prefixes of all its lines. From the
    /// second line on they lie inside its paragraphs, lists or nested
    /// blocks, which would otherwise hide them or leave them to no node;
    /// they are taken out of those and given to the quote.
    fn close_quote(&mut self, frame: Frame) {
        let prefixes = quote_prefixes(self.text, &frame.range, frame.depth);
        for node in &mut self.nodes[frame.first_node..] {
            node.markers = without(self.text, std::mem::take(&mut node.markers), &prefixes);
        }
        let markers = prefixes
            .into_iter()
            .map(|range| Marker {
                shown_as: shown_as(self.text, &range, &NodeKind::Quote, false),
                range,
            })
            .collect();
        self.split_quote(frame, markers);
    }

    /// Gives each block inside a quote a node with the `> ` markers on its
    /// lines, so the cursor in one paragraph doesn't open the others.
    /// Markers outside all blocks (a lone `>` line) stay with the quote.
    fn split_quote(&mut self, frame: Frame, markers: Vec<Marker>) {
        let mut rest = Vec::new();
        let mut per_block: Vec<(Range<usize>, Vec<Marker>)> = frame
            .children
            .iter()
            .filter(|child| child.block)
            .map(|child| {
                let start = line_start(self.text, child.range.start);
                (start..child.range.end, Vec::new())
            })
            .collect();
        for marker in markers {
            match per_block
                .iter_mut()
                .find(|(span, _)| span.start <= marker.range.start && marker.range.end <= span.end)
            {
                Some((_, own)) => own.push(marker),
                None => rest.push(marker),
            }
        }
        for (span, markers) in per_block {
            if !markers.is_empty() {
                self.nodes.push(Node {
                    kind: NodeKind::Quote,
                    open_range: trim_end(self.text, span.clone()),
                    range: span,
                    markers,
                    widget: false,
                    checkbox: None,
                });
            }
        }
        self.nodes.push(Node {
            kind: NodeKind::Quote,
            open_range: trim_end(self.text, frame.range.clone()),
            range: frame.range,
            markers: rest,
            widget: false,
            checkbox: None,
        });
    }

    /// `` `code` ``: the backticks around it are the markers.
    fn code_span(&mut self, range: Range<usize>) {
        let source = &self.text[range.clone()];
        let ticks = source.len() - source.trim_start_matches('`').len();
        let closing = source.len() - source.trim_end_matches('`').len();
        let hidden = |range: Range<usize>| Marker {
            range,
            shown_as: Some(String::new()),
        };
        self.nodes.push(Node {
            kind: NodeKind::Code,
            open_range: range.clone(),
            markers: vec![
                hidden(range.start..range.start + ticks),
                hidden(range.end - closing..range.end),
            ],
            range,
            widget: false,
            checkbox: None,
        });
    }
}

/// The node kind a tag opens; `None` for tags that are no node.
fn kind_of(tag: &Tag) -> Option<NodeKind> {
    Some(match tag {
        Tag::Heading { level, .. } => NodeKind::Heading(heading_level(*level)),
        Tag::Paragraph => NodeKind::Paragraph,
        Tag::Item => NodeKind::ListItem,
        Tag::BlockQuote(_) => NodeKind::Quote,
        Tag::CodeBlock(_) => NodeKind::CodeBlock,
        Tag::HtmlBlock => NodeKind::Html,
        Tag::Table(_) => NodeKind::Table,
        Tag::Strong => NodeKind::Strong,
        Tag::Emphasis => NodeKind::Emphasis,
        Tag::Strikethrough => NodeKind::Strikethrough,
        Tag::Link {
            link_type,
            dest_url,
            ..
        } => NodeKind::Link(Link {
            dest: dest_url.to_string(),
            wiki: matches!(link_type, LinkType::WikiLink { .. }),
        }),
        Tag::Image { .. } => NodeKind::Image,
        _ => return None,
    })
}

/// Whether `end` closes a tag [`kind_of`] makes a node of.
fn kind_of_end(end: TagEnd) -> bool {
    matches!(
        end,
        TagEnd::Heading(_)
            | TagEnd::Paragraph
            | TagEnd::Item
            | TagEnd::BlockQuote(_)
            | TagEnd::CodeBlock
            | TagEnd::HtmlBlock
            | TagEnd::Table
            | TagEnd::Strong
            | TagEnd::Emphasis
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image
    )
}

fn is_block(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Heading(_)
            | NodeKind::Paragraph
            | NodeKind::ListItem
            | NodeKind::Quote
            | NodeKind::CodeBlock
            | NodeKind::Table
            | NodeKind::Rule
            | NodeKind::Html
    )
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// The markers of a node of `kind` at `range` whose content is `content`
/// (sorted ranges inside `range`): what's left of `range` without the
/// content, split at line breaks, without pure whitespace (indentation and
/// the line breaks themselves stay visible).
fn markers(
    text: &str,
    range: &Range<usize>,
    content: &[Range<usize>],
    kind: &NodeKind,
) -> Vec<Marker> {
    let mut gaps = Vec::new();
    let mut at = range.start;
    for child in content {
        if child.start > at {
            gaps.push(at..child.start);
        }
        at = at.max(child.end);
    }
    if at < range.end {
        gaps.push(at..range.end);
    }

    let mut markers = Vec::new();
    for gap in gaps {
        let mut start = gap.start;
        for piece in text[gap.clone()].split_inclusive('\n') {
            let end = start + piece.len();
            let piece_range = start..end - usize::from(piece.ends_with('\n'));
            start = end;
            if text[piece_range.clone()].trim().is_empty() {
                continue;
            }
            let is_first = markers.is_empty() && piece_range.start == range.start;
            markers.push(Marker {
                shown_as: shown_as(text, &piece_range, kind, is_first),
                range: piece_range,
            });
        }
    }
    markers
}

/// Shows a task item's `checkbox` as a box among its `markers`, in place
/// of the bullet: `- [ ] a` reads `☐ a`. A number stays.
fn add_checkbox(markers: &mut Vec<Marker>, checkbox: &Checkbox) {
    if let Some(bullet) = markers
        .first_mut()
        .filter(|marker| marker.shown_as.as_deref() == Some("• "))
    {
        bullet.shown_as = Some(String::new());
    }
    let shown_as = if checkbox.checked { "☑" } else { "☐" };
    let at = markers.partition_point(|marker| marker.range.start < checkbox.range.start);
    markers.insert(
        at,
        Marker {
            range: checkbox.range.clone(),
            shown_as: Some(shown_as.into()),
        },
    );
}

/// What a marker shows while its node is closed (see [`Marker::shown_as`]).
fn shown_as(text: &str, marker: &Range<usize>, kind: &NodeKind, is_first: bool) -> Option<String> {
    let source = &text[marker.clone()];
    // A thematic break is hidden; an editor draws it as a line instead.
    if *kind == NodeKind::Rule {
        return Some(String::new());
    }
    // Alone on its line (a code fence, a setext underline, a lone `>`):
    // hiding it would leave an empty line.
    let line = &text[line_start(text, marker.start)..line_end(text, marker.end)];
    if line.trim() == source.trim() {
        return None;
    }
    match kind {
        NodeKind::CodeBlock | NodeKind::Table | NodeKind::Html => None,
        NodeKind::ListItem if is_first => {
            let bullet = source.trim_end();
            if matches!(bullet, "-" | "*" | "+") {
                Some("• ".into())
            } else {
                // Numbers stay as they are.
                None
            }
        }
        NodeKind::Quote => Some("│ ".into()),
        _ => Some(String::new()),
    }
}

/// The `>` prefixes (each with one space after it, if there is one) of a
/// quote at `range` nested in `depth` other quotes: on its first line the
/// one it starts with, on the others the one after `depth` outer
/// prefixes. Lazy continuation lines have none.
fn quote_prefixes(text: &str, range: &Range<usize>, depth: usize) -> Vec<Range<usize>> {
    let mut prefixes = Vec::new();
    let mut line = range.start;
    while line < range.end {
        let end = line_end(text, line);
        let prefix = if line == range.start {
            quote_prefix(text, line, end)
        } else {
            (0..depth)
                .try_fold(line, |at, _| Some(quote_prefix(text, at, end)?.end))
                .and_then(|at| quote_prefix(text, at, end))
        };
        prefixes.extend(prefix);
        line = end + 1;
    }
    prefixes
}

/// The `>` at `at` (after spaces or tabs) and one space after it, within
/// the line ending at `end`.
fn quote_prefix(text: &str, at: usize, end: usize) -> Option<Range<usize>> {
    let rest = &text[at..end];
    let start = at + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
    if !text[start..end].starts_with('>') {
        return None;
    }
    let space = usize::from(text[start + 1..end].starts_with(' '));
    Some(start..start + 1 + space)
}

/// `markers` with the parts inside `cuts` taken out; what's left keeps
/// its marker's `shown_as`, unless it's only whitespace.
fn without(text: &str, markers: Vec<Marker>, cuts: &[Range<usize>]) -> Vec<Marker> {
    let mut left = Vec::new();
    for marker in markers {
        let mut pieces = vec![marker.range.clone()];
        for cut in cuts {
            pieces = pieces
                .into_iter()
                .flat_map(|piece| {
                    let before = piece.start..cut.start.clamp(piece.start, piece.end);
                    let after = cut.end.clamp(piece.start, piece.end)..piece.end;
                    [before, after]
                })
                .filter(|piece| !text[piece.clone()].trim().is_empty())
                .collect();
        }
        left.extend(pieces.into_iter().map(|range| Marker {
            range,
            shown_as: marker.shown_as.clone(),
        }));
    }
    left
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |ix| ix + 1)
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset..]
        .find('\n')
        .map_or(text.len(), |ix| offset + ix)
}

/// `range` without trailing whitespace and line breaks.
fn trim_end(text: &str, range: Range<usize>) -> Range<usize> {
    let trimmed = text[range.clone()].trim_end();
    range.start..range.start + trimmed.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A marker as `(source, shown as)`.
    type Shown<'a> = (&'a str, Option<&'a str>);

    /// The nodes of `text` as `(kind, source of the node, markers as
    /// (source, shown as))`, ordered by start.
    fn nodes(text: &str) -> Vec<(NodeKind, &str, Vec<Shown<'_>>)> {
        let mut nodes = parse(text);
        nodes.sort_by_key(|node| (node.range.start, std::cmp::Reverse(node.range.end)));
        nodes
            .into_iter()
            .map(|node| {
                let markers = node
                    .markers
                    .iter()
                    // Leaked to compare against literals; tests only.
                    .map(|m| {
                        (
                            &text[m.range.clone()],
                            m.shown_as.clone().map(|s| &*s.leak()),
                        )
                    })
                    .collect();
                (node.kind, &text[node.open_range], markers)
            })
            .collect()
    }

    fn node(text: &str, kind: NodeKind) -> (&str, Vec<Shown<'_>>) {
        nodes(text)
            .into_iter()
            .find(|(k, _, _)| *k == kind)
            .map(|(_, source, markers)| (source, markers))
            .unwrap_or_else(|| panic!("no {kind:?} in {text:?}"))
    }

    const HIDDEN: Option<&str> = Some("");

    #[test]
    fn inline_markers_are_the_range_minus_the_content() {
        assert_eq!(
            node("a **b** c", NodeKind::Strong),
            ("**b**", vec![("**", HIDDEN), ("**", HIDDEN)])
        );
        assert_eq!(
            node("_a_", NodeKind::Emphasis),
            ("_a_", vec![("_", HIDDEN), ("_", HIDDEN)])
        );
        assert_eq!(
            node("~~a~~", NodeKind::Strikethrough).1,
            vec![("~~", HIDDEN), ("~~", HIDDEN)]
        );
        assert_eq!(
            node("x `` a`b `` y", NodeKind::Code),
            ("`` a`b ``", vec![("``", HIDDEN), ("``", HIDDEN)])
        );
    }

    #[test]
    fn nested_inline_nodes_keep_their_own_markers() {
        let text = "**a *b* c**";
        assert_eq!(
            node(text, NodeKind::Strong).1,
            vec![("**", HIDDEN), ("**", HIDDEN)]
        );
        assert_eq!(
            node(text, NodeKind::Emphasis),
            ("*b*", vec![("*", HIDDEN), ("*", HIDDEN)])
        );
    }

    #[test]
    fn links_show_only_their_text() {
        let link = |dest: &str, wiki| {
            NodeKind::Link(Link {
                dest: dest.into(),
                wiki,
            })
        };
        assert_eq!(
            node("[text](a.md \"title\")", link("a.md", false)).1,
            vec![("[", HIDDEN), ("](a.md \"title\")", HIDDEN)]
        );
        assert_eq!(
            node("[[Note|label]]", link("Note", true)).1,
            vec![("[[Note|", HIDDEN), ("]]", HIDDEN)]
        );
        assert_eq!(
            node("[[Note]]", link("Note", true)).1,
            vec![("[[", HIDDEN), ("]]", HIDDEN)]
        );
        assert_eq!(
            node("![alt](a.png)", NodeKind::Image).1,
            vec![("![", HIDDEN), ("](a.png)", HIDDEN)]
        );
    }

    #[test]
    fn headings_hide_their_hashes_but_not_an_underline() {
        assert_eq!(
            node("## Title ##\nnext", NodeKind::Heading(2)),
            ("## Title ##", vec![("## ", HIDDEN), (" ##", HIDDEN)])
        );
        assert_eq!(
            node("Title\n===\n", NodeKind::Heading(1)),
            ("Title\n===", vec![("===", None)])
        );
    }

    #[test]
    fn bullets_become_dots_and_numbers_stay() {
        assert_eq!(
            node("- a\n- b\n", NodeKind::ListItem),
            ("- a", vec![("- ", Some("• "))])
        );
        assert_eq!(
            node("3. a\n", NodeKind::ListItem),
            ("3. a", vec![("3. ", None)])
        );
    }

    #[test]
    fn a_task_shows_a_box_instead_of_its_bullet() {
        assert_eq!(
            node("- [ ] task\n", NodeKind::ListItem).1,
            vec![("- ", HIDDEN), ("[ ]", Some("☐"))]
        );
        assert_eq!(
            node("2. [x] done\n", NodeKind::ListItem).1,
            vec![("2. ", None), ("[x]", Some("☑"))]
        );
        let text = "- [ ] a\n\n- [X] b\n";
        let boxes: Vec<_> = parse(text)
            .into_iter()
            .filter_map(|node| node.checkbox)
            .map(|checkbox| (&text[checkbox.range.clone()], checkbox.toggled()))
            .collect();
        assert_eq!(
            boxes,
            [("[ ]", "[x]"), ("[X]", "[ ]")],
            "also in loose lists"
        );
    }

    /// The source of the nodes shown as widgets.
    fn widgets(text: &str) -> Vec<&str> {
        let mut nodes = parse(text);
        nodes.sort_by_key(|node| node.range.start);
        nodes
            .into_iter()
            .filter(|node| node.widget)
            .map(|node| &text[node.open_range])
            .collect()
    }

    #[test]
    fn top_level_tables_code_and_images_are_widgets() {
        let text = "a\n\n```\ncode\n```\n\n| a |\n|---|\n| 1 |\n\n![x](a.png)\n\n\
            text ![y](b.png) more\n\n    indented\n";
        assert_eq!(
            widgets(text),
            [
                "```\ncode\n```",
                "| a |\n|---|\n| 1 |",
                "![x](a.png)",
                "text ![y](b.png) more",
                "indented"
            ]
        );
    }

    #[test]
    fn nested_blocks_are_no_widgets() {
        assert!(widgets("- ```\n  code\n  ```\n").is_empty());
        assert!(widgets("> ![x](a.png)\n").is_empty());
        assert!(widgets("# ![x](a.png)\n").is_empty(), "a heading isn't one");
    }

    #[test]
    fn a_list_item_opens_only_on_its_own_lines() {
        let text = "- outer\n  - inner\n- next\n";
        let items: Vec<_> = nodes(text)
            .into_iter()
            .filter(|(kind, _, _)| *kind == NodeKind::ListItem)
            .map(|(_, source, _)| source)
            .collect();
        assert_eq!(items, ["- outer", "- inner", "- next"]);
    }

    #[test]
    fn a_quote_opens_one_paragraph_at_a_time() {
        let text = "> one\n> more\n>\n> two\n";
        let quotes: Vec<_> = nodes(text)
            .into_iter()
            .filter(|(kind, _, _)| *kind == NodeKind::Quote)
            .map(|(_, source, markers)| (source, markers))
            .collect();
        let bar = Some("│ ");
        assert_eq!(
            quotes,
            [
                // The whole quote keeps the lone `>`, which stays visible.
                ("> one\n> more\n>\n> two", vec![(">", None)]),
                ("> one\n> more", vec![("> ", bar), ("> ", bar)]),
                ("> two", vec![("> ", bar)]),
            ]
        );
        // The continuation line's `> ` lies inside the paragraph but
        // belongs to the quote.
        assert_eq!(node(text, NodeKind::Paragraph), ("one\n> more", vec![]));
    }

    #[test]
    fn code_fences_and_tables_stay_visible() {
        assert_eq!(
            node("```rust\nfn x() {}\n```\n", NodeKind::CodeBlock).1,
            vec![("```rust", None), ("```", None)]
        );
        let table = node("| a | b |\n|---|---|\n| 1 | 2 |\n", NodeKind::Table).1;
        assert!(table.iter().all(|(_, shown)| shown.is_none()), "{table:?}");
    }

    #[test]
    fn a_thematic_break_is_hidden_but_a_setext_underline_is_not() {
        assert_eq!(
            node("a\n\n---\n", NodeKind::Rule),
            ("---", vec![("---", HIDDEN)])
        );
        assert_eq!(
            node("a\n---\n", NodeKind::Heading(2)).1,
            vec![("---", None)]
        );
    }

    #[test]
    fn markers_never_span_a_line_break() {
        let text = "> a\n> b\n\n- x\n  y\n\n```\nc\n```\n";
        for node in parse(text) {
            for marker in node.markers {
                assert!(!text[marker.range].contains('\n'));
            }
        }
    }

    #[test]
    fn markers_of_different_nodes_never_overlap() {
        let text = "# **a** [b](c)\n\n> - *x* `y`\n> - [[z|w]]\n\n1. ~~q~~\n";
        let mut all: Vec<Range<usize>> = parse(text)
            .into_iter()
            .flat_map(|node| node.markers)
            .map(|marker| marker.range)
            .collect();
        all.sort_by_key(|range| range.start);
        for pair in all.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{pair:?}");
        }
    }
}
