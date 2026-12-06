//! A parsed Markdown document: blocks of styled text, ready to be drawn.
//!
//! Built from `pulldown-cmark` events with every link and image already
//! resolved ([`crate::links`]), so drawing needs no lookups. Free of GPUI
//! and `Send`, so parsing runs on a background thread.

use std::ops::Range;

use pulldown_cmark::{
    Alignment, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd,
};

use crate::links::{self, ImageSource, Target, WikiIndex};

/// CommonMark plus GitHub's tables, task lists and strikethrough, and
/// Obsidian's wiki links.
pub(crate) const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_WIKILINKS);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading {
        /// 1 to 6.
        level: u8,
        content: Inline,
        /// For `#anchor` links, see [`links::slug`].
        anchor: String,
    },
    Paragraph(Inline),
    Code {
        language: Option<String>,
        code: String,
    },
    Quote(Vec<Block>),
    List {
        /// Number of the first item; `None` for bullets.
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Table {
        alignments: Vec<Align>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
    /// Raw HTML, shown as source.
    Html(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    /// `Some(done)` for task list items.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The content of a paragraph, heading or table cell: runs of text,
/// interrupted where an image sits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub pieces: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text(Text),
    Image(Image),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub text: String,
    /// Cover `text` without gaps, in order.
    pub runs: Vec<Run>,
    /// Targets of the links in `text`, referenced by [`Run::link`].
    pub links: Vec<Target>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// Length in bytes.
    pub len: usize,
    pub marks: Marks,
    /// Index into [`Text::links`].
    pub link: Option<usize>,
}

/// Inline styles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub source: ImageSource,
    pub alt: String,
    /// Width asked for in an embed (`![[a.png|300]]`), in pixels.
    pub width: Option<f32>,
}

impl Text {
    /// Byte ranges of the runs that are links, with each one's index into
    /// [`Text::links`].
    pub fn link_ranges(&self) -> Vec<(Range<usize>, usize)> {
        let mut start = 0;
        self.runs
            .iter()
            .filter_map(|run| {
                let range = start..start + run.len;
                start = range.end;
                run.link.map(|link| (range, link))
            })
            .collect()
    }

    fn push(&mut self, text: &str, marks: Marks, link: Option<usize>) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match self.runs.last_mut() {
            Some(last) if last.marks == marks && last.link == link => last.len += text.len(),
            _ => self.runs.push(Run {
                len: text.len(),
                marks,
                link,
            }),
        }
    }
}

impl Inline {
    /// The text without styles or images, e.g. for a heading's anchor.
    pub fn plain_text(&self) -> String {
        self.pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Text(text) => Some(text.text.as_str()),
                Piece::Image(_) => None,
            })
            .collect()
    }
}

/// Parses `markdown`, the text of the file at `path` (relative to the
/// workspace root, `/`-separated). Links and images are resolved against
/// that path and `index`.
pub fn parse(markdown: &str, path: &str, index: &WikiIndex) -> Document {
    let events: Vec<Event> = Parser::new_ext(markdown, OPTIONS).collect();
    let mut parser = BlockParser {
        events,
        next: 0,
        path,
        index,
    };
    Document {
        blocks: parser.blocks(None),
    }
}

struct BlockParser<'a> {
    events: Vec<Event<'a>>,
    next: usize,
    path: &'a str,
    index: &'a WikiIndex,
}

impl<'a> BlockParser<'a> {
    fn peek(&self) -> Option<&Event<'a>> {
        self.events.get(self.next)
    }

    fn advance(&mut self) -> Option<Event<'a>> {
        let event = self.events.get(self.next).cloned();
        self.next += 1;
        event
    }

    /// Blocks up to and including `End(end)`, or to the end of the input.
    fn blocks(&mut self, end: Option<TagEnd>) -> Vec<Block> {
        let mut blocks = Vec::new();
        while let Some(event) = self.peek() {
            match event {
                Event::End(tag) if Some(*tag) == end => {
                    self.next += 1;
                    break;
                }
                // Text straight inside a container: a tight list item.
                event if is_inline(event) => {
                    let content = self.inline(None);
                    if !content.pieces.is_empty() {
                        blocks.push(Block::Paragraph(content));
                    }
                }
                _ => {
                    let event = self.advance().expect("peeked");
                    blocks.extend(self.block(event));
                }
            }
        }
        blocks
    }

    /// The block `event` starts.
    fn block(&mut self, event: Event<'a>) -> Option<Block> {
        let block = match event {
            Event::Start(Tag::Paragraph) => Block::Paragraph(self.inline(Some(TagEnd::Paragraph))),
            Event::Start(Tag::Heading { level, .. }) => {
                let content = self.inline(Some(TagEnd::Heading(level)));
                Block::Heading {
                    level: heading_level(level),
                    anchor: links::slug(&content.plain_text()),
                    content,
                }
            }
            Event::Start(tag @ Tag::BlockQuote(_)) => Block::Quote(self.blocks(Some(tag.to_end()))),
            Event::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().map(str::to_string)
                    }
                    CodeBlockKind::Indented => None,
                };
                let mut code = self.raw_text(TagEnd::CodeBlock);
                if code.ends_with('\n') {
                    code.pop();
                }
                Block::Code { language, code }
            }
            Event::Start(Tag::HtmlBlock) => {
                let mut html = self.raw_text(TagEnd::HtmlBlock);
                html.truncate(html.trim_end().len());
                Block::Html(html)
            }
            Event::Start(Tag::List(start)) => {
                let mut items = Vec::new();
                while let Some(event) = self.advance() {
                    match event {
                        Event::Start(Tag::Item) => items.push(self.list_item()),
                        Event::End(TagEnd::List(_)) => break,
                        _ => {}
                    }
                }
                Block::List { start, items }
            }
            Event::Start(Tag::Table(alignments)) => self.table(alignments),
            Event::Rule => Block::Rule,
            // Anything else (footnotes, metadata, …) isn't enabled; skip
            // its content.
            Event::Start(tag) => {
                self.skip(tag.to_end());
                return None;
            }
            _ => return None,
        };
        Some(block)
    }

    fn list_item(&mut self) -> ListItem {
        // The marker opens the item, or its first paragraph in loose lists.
        let task = match (self.peek(), self.events.get(self.next + 1)) {
            (Some(Event::TaskListMarker(done)), _) => {
                let done = *done;
                self.next += 1;
                Some(done)
            }
            (Some(Event::Start(Tag::Paragraph)), Some(Event::TaskListMarker(done))) => {
                let done = *done;
                // Blanked rather than removed: removing is linear in the
                // document's length.
                self.events[self.next + 1] = Event::Text(CowStr::Borrowed(""));
                Some(done)
            }
            _ => None,
        };
        ListItem {
            task,
            blocks: self.blocks(Some(TagEnd::Item)),
        }
    }

    fn table(&mut self, alignments: Vec<Alignment>) -> Block {
        let mut head = Vec::new();
        let mut rows = Vec::new();
        let mut row = Vec::new();
        while let Some(event) = self.advance() {
            match event {
                Event::Start(Tag::TableCell) => row.push(self.inline(Some(TagEnd::TableCell))),
                Event::End(TagEnd::TableHead) => head = std::mem::take(&mut row),
                Event::End(TagEnd::TableRow) => rows.push(std::mem::take(&mut row)),
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        Block::Table {
            alignments: alignments
                .into_iter()
                .map(|alignment| match alignment {
                    Alignment::Center => Align::Center,
                    Alignment::Right => Align::Right,
                    Alignment::Left | Alignment::None => Align::Left,
                })
                .collect(),
            head,
            rows,
        }
    }

    /// The text inside a code or HTML block.
    fn raw_text(&mut self, end: TagEnd) -> String {
        let mut text = String::new();
        while let Some(event) = self.advance() {
            match event {
                Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) | Event::Code(t) => {
                    text.push_str(&t)
                }
                Event::End(tag) if tag == end => break,
                _ => {}
            }
        }
        text
    }

    fn skip(&mut self, end: TagEnd) {
        let mut depth = 0;
        while let Some(event) = self.advance() {
            match event {
                Event::Start(tag) if tag.to_end() == end => depth += 1,
                Event::End(tag) if tag == end => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
    }

    /// Inline content up to and including `End(end)`; with `None`, up to
    /// the next event that isn't inline (left unconsumed).
    fn inline(&mut self, end: Option<TagEnd>) -> Inline {
        let mut builder = InlineBuilder::default();
        while let Some(event) = self.peek() {
            match (event, end) {
                (Event::End(tag), Some(end)) if *tag == end => {
                    self.next += 1;
                    break;
                }
                (event, None) if !is_inline(event) => break,
                _ => {
                    let event = self.advance().expect("peeked");
                    builder.event(event, self.path, self.index);
                }
            }
        }
        builder.finish()
    }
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

/// Whether `event` belongs inside a paragraph rather than starting or
/// ending a block.
fn is_inline(event: &Event) -> bool {
    match event {
        Event::Text(_)
        | Event::Code(_)
        | Event::InlineHtml(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::TaskListMarker(_)
        | Event::InlineMath(_)
        | Event::FootnoteReference(_) => true,
        Event::Start(tag) => is_inline_tag(&tag.to_end()),
        Event::End(tag) => is_inline_tag(tag),
        _ => false,
    }
}

fn is_inline_tag(tag: &TagEnd) -> bool {
    matches!(
        tag,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image
            | TagEnd::Superscript
            | TagEnd::Subscript
    )
}

/// Collects the inline events of one paragraph (heading, cell) into
/// [`Inline`].
#[derive(Default)]
struct InlineBuilder {
    pieces: Vec<Piece>,
    text: Text,
    strong: u32,
    emphasis: u32,
    strikethrough: u32,
    /// Index of the link being collected into `text`.
    link: Option<usize>,
    /// Image being collected: its alt text goes here instead of `text`.
    image: Option<PendingImage>,
}

struct PendingImage {
    source: ImageSource,
    alt: String,
    /// A wiki embed; its `|300` suffix is a width, not alt text.
    wiki: bool,
    /// An embed of a note rather than a picture: shown as a link to it.
    note: Option<Target>,
}

impl InlineBuilder {
    fn marks(&self) -> Marks {
        Marks {
            strong: self.strong > 0,
            emphasis: self.emphasis > 0,
            strikethrough: self.strikethrough > 0,
            code: false,
        }
    }

    fn push(&mut self, text: &str, code: bool) {
        if let Some(image) = &mut self.image {
            image.alt.push_str(text);
            return;
        }
        let marks = Marks {
            code,
            ..self.marks()
        };
        self.text.push(text, marks, self.link);
    }

    fn event(&mut self, event: Event, path: &str, index: &WikiIndex) {
        match event {
            Event::Text(text) | Event::InlineHtml(text) | Event::InlineMath(text) => {
                self.push(&text, false)
            }
            Event::Code(code) => self.push(&code, true),
            // A single newline breaks the line, as in Obsidian (whose
            // "strict line breaks" are off by default), rather than
            // becoming a space as in CommonMark.
            Event::SoftBreak => self.push("\n", false),
            Event::HardBreak => self.push("\n", false),
            Event::FootnoteReference(name) => self.push(&format!("[^{name}]"), false),
            Event::Start(Tag::Strong) => self.strong += 1,
            Event::End(TagEnd::Strong) => self.strong = self.strong.saturating_sub(1),
            Event::Start(Tag::Emphasis) => self.emphasis += 1,
            Event::End(TagEnd::Emphasis) => self.emphasis = self.emphasis.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => self.strikethrough += 1,
            Event::End(TagEnd::Strikethrough) => {
                self.strikethrough = self.strikethrough.saturating_sub(1)
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                let target = match link_type {
                    LinkType::WikiLink { .. } => links::resolve_wiki(&dest_url, path, index),
                    _ => links::resolve_url(&dest_url, path),
                };
                self.text.links.push(target);
                self.link = Some(self.text.links.len() - 1);
            }
            Event::End(TagEnd::Link) => self.link = None,
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                ..
            }) if self.image.is_none() => {
                let wiki = matches!(link_type, LinkType::WikiLink { .. });
                let (source, note) = if !wiki {
                    (links::resolve_image(&dest_url, path), None)
                } else if links::is_image_name(&dest_url) {
                    (links::resolve_wiki_image(&dest_url, path, index), None)
                } else {
                    let target = links::resolve_wiki(&dest_url, path, index);
                    (ImageSource::Missing(dest_url.to_string()), Some(target))
                };
                self.image = Some(PendingImage {
                    source,
                    alt: String::new(),
                    wiki,
                    note,
                });
            }
            Event::End(TagEnd::Image) => {
                if let Some(image) = self.image.take() {
                    self.finish_image(image);
                }
            }
            _ => {}
        }
    }

    fn finish_image(&mut self, image: PendingImage) {
        if let Some(target) = image.note {
            // `![[Note]]` embeds a whole note; until that's supported it is
            // a link to it.
            self.text.links.push(target);
            let link = Some(self.text.links.len() - 1);
            self.text.push(&image.alt, self.marks(), link);
            return;
        }
        // `![[a.png|300]]` and `![[a.png|300x200]]` set a width.
        let width = image
            .wiki
            .then(|| image.alt.split('x').next()?.trim().parse::<f32>().ok())
            .flatten();
        let alt = if width.is_some() {
            String::new()
        } else {
            image.alt
        };
        self.flush_text();
        self.pieces.push(Piece::Image(Image {
            source: image.source,
            alt,
            width,
        }));
    }

    fn flush_text(&mut self) {
        let text = std::mem::take(&mut self.text);
        // Whitespace between images is no paragraph of its own.
        if !text.text.trim().is_empty() {
            self.pieces.push(Piece::Text(text));
        }
    }

    fn finish(mut self) -> Inline {
        if let Some(image) = self.image.take() {
            self.finish_image(image);
        }
        self.flush_text();
        Inline {
            pieces: self.pieces,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(markdown: &str) -> Vec<Block> {
        let index = WikiIndex::new(["notes/Other.md".to_string(), "img/a.png".to_string()]);
        parse(markdown, "notes/this.md", &index).blocks
    }

    fn text_of(inline: &Inline) -> &Text {
        match &inline.pieces[..] {
            [Piece::Text(text)] => text,
            pieces => panic!("expected one text piece, got {pieces:?}"),
        }
    }

    fn paragraph(block: &Block) -> &Text {
        match block {
            Block::Paragraph(inline) => text_of(inline),
            block => panic!("expected a paragraph, got {block:?}"),
        }
    }

    #[test]
    fn headings_and_paragraphs() {
        let blocks = doc("# Hello *World*\n\nOne\ntwo  \nthree\n\n---\n");
        let Block::Heading {
            level,
            content,
            anchor,
        } = &blocks[0]
        else {
            panic!("{blocks:?}")
        };
        assert_eq!(*level, 1);
        assert_eq!(content.plain_text(), "Hello World");
        assert_eq!(anchor, "hello-world");
        assert_eq!(paragraph(&blocks[1]).text, "One\ntwo\nthree");
        assert_eq!(blocks[2], Block::Rule);
    }

    #[test]
    fn inline_styles() {
        let blocks = doc("a **b *c*** ~~d~~ `e`");
        let text = paragraph(&blocks[0]);
        assert_eq!(text.text, "a b c d e");
        let marks: Vec<(usize, Marks)> = text.runs.iter().map(|r| (r.len, r.marks)).collect();
        let strong = Marks {
            strong: true,
            ..Marks::default()
        };
        assert_eq!(
            marks,
            vec![
                (2, Marks::default()),
                (2, strong),
                (
                    1,
                    Marks {
                        emphasis: true,
                        ..strong
                    }
                ),
                (1, Marks::default()),
                (
                    1,
                    Marks {
                        strikethrough: true,
                        ..Marks::default()
                    }
                ),
                (1, Marks::default()),
                (
                    1,
                    Marks {
                        code: true,
                        ..Marks::default()
                    }
                ),
            ]
        );
    }

    #[test]
    fn links_resolve_against_the_file() {
        let blocks = doc("[a](../b.md) [**web**](https://x.org) [[Other]] [[Missing|label]]");
        let text = paragraph(&blocks[0]);
        assert_eq!(text.text, "a web Other label");
        assert_eq!(
            text.links,
            vec![
                Target::File("b.md".into()),
                Target::Web("https://x.org".into()),
                Target::File("notes/Other.md".into()),
                Target::NewNote("notes/Missing.md".into()),
            ]
        );
        let ranges = text.link_ranges();
        assert_eq!(ranges[0], (0..1, 0));
        assert_eq!(ranges[1], (2..5, 1));
        assert_eq!(&text.text[ranges[3].0.clone()], "label");
    }

    #[test]
    fn images_split_text() {
        let blocks = doc("Before ![alt *text*](../img/a.png) after\n\n![[a.png|300]]");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!()
        };
        assert_eq!(inline.pieces.len(), 3);
        assert_eq!(
            inline.pieces[1],
            Piece::Image(Image {
                source: ImageSource::File("img/a.png".into()),
                alt: "alt text".into(),
                width: None,
            })
        );
        let Block::Paragraph(embed) = &blocks[1] else {
            panic!()
        };
        assert_eq!(
            embed.pieces,
            vec![Piece::Image(Image {
                source: ImageSource::File("img/a.png".into()),
                alt: String::new(),
                width: Some(300.),
            })]
        );
    }

    #[test]
    fn note_embeds_become_links() {
        let blocks = doc("![[Other]]");
        let text = paragraph(&blocks[0]);
        assert_eq!(text.text, "Other");
        assert_eq!(text.links, vec![Target::File("notes/Other.md".into())]);
    }

    #[test]
    fn lists() {
        let blocks = doc("- [ ] open\n- [x] done\n  - nested\n\n3. three\n4. four\n");
        let Block::List { start, items } = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(*start, None);
        assert_eq!(items[0].task, Some(false));
        assert_eq!(paragraph(&items[0].blocks[0]).text, "open");
        assert_eq!(items[1].task, Some(true));
        assert!(matches!(items[1].blocks[1], Block::List { .. }));
        let Block::List { start, items } = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(*start, Some(3));
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn loose_task_lists() {
        let blocks = doc("- [x] one\n\n- [ ] two\n");
        let Block::List { items, .. } = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(items[0].task, Some(true));
        assert_eq!(paragraph(&items[0].blocks[0]).text, "one");
        assert_eq!(items[1].task, Some(false));
    }

    #[test]
    fn code_quotes_tables_html() {
        let blocks = doc(
            "```rust ignore\nfn x() {}\n```\n\n> quoted\n> > deeper\n\n| a | b |\n|:-|-:|\n| 1 | 2 |\n\n<div>x</div>\n",
        );
        assert_eq!(
            blocks[0],
            Block::Code {
                language: Some("rust".into()),
                code: "fn x() {}".into()
            }
        );
        let Block::Quote(inner) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(paragraph(&inner[0]).text, "quoted");
        assert!(matches!(inner[1], Block::Quote(_)));
        let Block::Table {
            alignments,
            head,
            rows,
        } = &blocks[2]
        else {
            panic!("{blocks:?}")
        };
        assert_eq!(alignments, &[Align::Left, Align::Right]);
        assert_eq!(head.len(), 2);
        assert_eq!(text_of(&rows[0][1]).text, "2");
        assert_eq!(blocks[3], Block::Html("<div>x</div>".into()));
    }
}
