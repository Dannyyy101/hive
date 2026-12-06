//! The GPUI view: parses the text it is given on a background thread and
//! shows the result as one scrolling column.

use std::{collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, Context, EventEmitter, ListAlignment, ListOffset, ListState, Render, Task, Window,
    div, list, prelude::*, px, rgb,
};

use crate::{
    document::{self, Block, Document},
    links::{self, Target, WikiIndex},
    render::{BlockRenderer, OnLink},
};

/// Space around the column and the widest it gets: long lines are hard to
/// read.
const PADDING: f32 = 24.;
const MAX_WIDTH: f32 = 760.;
/// Space below each top-level block, and extra space above headings. An
/// item's size depends only on its own block, never on its position:
/// the list keeps the sizes of items whose block didn't change.
const SPACING: f32 = 12.;
const ABOVE_HEADING: f32 = 12.;

/// Colors as `0xRRGGBB`. There are deliberately no defaults: the app
/// passes its theme.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub background: u32,
    /// Behind code blocks and table headers.
    pub surface: u32,
    pub border: u32,
    pub text: u32,
    /// Quotes, list markers, hints.
    pub muted: u32,
    pub link: u32,
    /// Behind inline code.
    pub code: u32,
}

/// What the app is asked to do when a link is clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewEvent {
    /// Open the file at this path, relative to the root.
    OpenFile(String),
    /// Create the note at this path, relative to the root, and open it: a
    /// wiki link to a note that doesn't exist yet was clicked.
    CreateNote(String),
}

/// Live preview of a Markdown document.
///
/// Feed it the text with [`Preview::set_source`] whenever it changes, and
/// the workspace's files with [`Preview::set_files`] so wiki links find
/// their notes. Parsing happens in the background; the newest result
/// replaces the old one, redrawing only the blocks that changed. Switching
/// to another file restores that file's last scroll position.
pub struct Preview {
    root: PathBuf,
    colors: Colors,
    document: Arc<Document>,
    /// One item per top-level block, so only visible blocks are built.
    list: ListState,
    index: Arc<WikiIndex>,
    /// Path and text last given.
    source: Option<(String, Arc<str>)>,
    /// Where each previously shown file was scrolled to.
    scroll_positions: HashMap<String, ListOffset>,
    /// After switching files, the next result replaces the list (instead
    /// of patching it) and scrolls here.
    reset_to: Option<ListOffset>,
    parsing: Option<Task<()>>,
    indexing: Option<Task<()>>,
    /// The workspace's files have arrived at least once; before that,
    /// every wiki link looks like a note that doesn't exist yet.
    indexed: bool,
    /// A wiki link to follow once the index is ready.
    pending_link: Option<crate::live::Link>,
}

impl EventEmitter<PreviewEvent> for Preview {}

impl Preview {
    /// Images and links are resolved within `root`.
    pub fn new(root: PathBuf, colors: Colors) -> Self {
        Self {
            root,
            colors,
            document: Arc::default(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            index: Arc::default(),
            source: None,
            scroll_positions: HashMap::new(),
            reset_to: None,
            parsing: None,
            indexing: None,
            indexed: false,
            pending_link: None,
        }
    }

    /// Shows `text` as the file `path` (relative to the root,
    /// `/`-separated).
    pub fn set_source(&mut self, path: &str, text: &str, cx: &mut Context<Self>) {
        let previous = self.source.as_ref().map(|(path, _)| path.as_str());
        if previous != Some(path) {
            if let Some(previous) = previous {
                self.scroll_positions
                    .insert(previous.to_string(), self.list.logical_scroll_top());
            }
            // Nothing of the old file lingers.
            self.document = Arc::default();
            self.list.reset(0);
            self.reset_to = Some(self.scroll_positions.get(path).copied().unwrap_or_default());
        }
        self.source = Some((path.to_string(), text.into()));
        self.parse(cx);
    }

    /// The workspace's files (relative to the root, `/`-separated), for
    /// resolving wiki links. Call again when files are added or removed.
    pub fn set_files(&mut self, files: Vec<String>, cx: &mut Context<Self>) {
        self.indexing = Some(cx.spawn(async move |this, cx| {
            let index = cx
                .background_spawn(async move { WikiIndex::new(files) })
                .await;
            this.update(cx, |this, cx| {
                this.index = Arc::new(index);
                this.indexing = None;
                this.indexed = true;
                this.parse(cx);
                if let Some(link) = this.pending_link.take() {
                    this.follow_link(&link, cx);
                }
            })
            .ok();
        }));
    }

    /// Whether a parse is under way.
    pub fn is_parsing(&self) -> bool {
        self.parsing.is_some()
    }

    fn parse(&mut self, cx: &mut Context<Self>) {
        let Some((path, text)) = self.source.clone() else {
            return;
        };
        let index = self.index.clone();
        // Replacing the task drops the previous one: an outdated result
        // never arrives.
        self.parsing = Some(cx.spawn(async move |this, cx| {
            let document = cx
                .background_spawn(async move { document::parse(&text, &path, &index) })
                .await;
            this.update(cx, |this, cx| this.show(document, cx)).ok();
        }));
    }

    fn show(&mut self, document: Document, cx: &mut Context<Self>) {
        self.parsing = None;
        match self.reset_to.take() {
            Some(offset) => {
                self.list.reset(document.blocks.len());
                self.list.scroll_to(offset);
            }
            None => {
                let (start, old_end, new_end) =
                    changed_range(&self.document.blocks, &document.blocks);
                if start < old_end || start < new_end {
                    self.list.splice(start..old_end, new_end - start);
                }
            }
        }
        self.document = Arc::new(document);
        cx.notify();
    }

    /// Follows `link` as if it was clicked in the preview: resolved
    /// against the current file and the workspace's notes. For links
    /// clicked elsewhere, e.g. in an editor showing the same text, where
    /// links to existing and missing notes look the same: a wiki link
    /// waits until the index is ready, so it never creates a duplicate of
    /// a note that just hasn't been indexed yet.
    pub fn follow_link(&mut self, link: &crate::live::Link, cx: &mut Context<Self>) {
        if link.wiki && (!self.indexed || self.indexing.is_some()) {
            self.pending_link = Some(link.clone());
            return;
        }
        let current = self.source.as_ref().map_or("", |(path, _)| path.as_str());
        let target = if link.wiki {
            links::resolve_wiki(&link.dest, current, &self.index)
        } else {
            links::resolve_url(&link.dest, current)
        };
        self.follow(&target, cx);
    }

    /// Draws `source`, a part of the current document (a table, a code
    /// block, a paragraph with images), as the preview draws it, for an
    /// editor showing the document live. Links in it are followed on
    /// Cmd/Ctrl+click only: a plain click is the editor's.
    pub fn render_block(
        &mut self,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = self.source.as_ref().map_or("", |(path, _)| path.as_str());
        let document = document::parse(source, path, &self.index);
        let this = cx.weak_entity();
        let on_link: OnLink = Rc::new(move |target, window, cx| {
            if window.modifiers().secondary() {
                this.update(cx, |this, cx| this.follow(target, cx)).ok();
            }
        });
        let colors = self.colors;
        let font = window.text_style().font();
        let mut renderer = BlockRenderer::new(colors, &self.root, font, on_link);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SPACING))
            .children(
                document
                    .blocks
                    .iter()
                    .map(|block| renderer.block(block, rgb(colors.text).into(), 0)),
            )
            .into_any_element()
    }

    /// Follows a clicked link.
    fn follow(&mut self, target: &Target, cx: &mut Context<Self>) {
        match target {
            Target::Web(url) => cx.open_url(url),
            Target::File(path) => cx.emit(PreviewEvent::OpenFile(path.clone())),
            Target::NewNote(path) => cx.emit(PreviewEvent::CreateNote(path.clone())),
            Target::Heading(anchor) => {
                let heading = self.document.blocks.iter().position(
                    |block| matches!(block, Block::Heading { anchor: a, .. } if a == anchor),
                );
                if let Some(item_ix) = heading {
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                }
            }
            Target::None => {}
        }
    }
}

/// The blocks that differ between `old` and `new`, as `(start, old_end,
/// new_end)`: everything before `start` and from the ends on is equal.
/// Typing changes one block, so the list re-measures just that one.
fn changed_range(old: &[Block], new: &[Block]) -> (usize, usize, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start, old.len() - suffix, new.len() - suffix)
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.colors;
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(colors.background))
            .text_color(rgb(colors.text))
            .text_size(px(15.))
            .line_height(px(24.));

        if self.document.blocks.is_empty() {
            return root.child(
                div()
                    .p(px(PADDING))
                    .text_sm()
                    .text_color(rgb(colors.muted))
                    .when(!self.is_parsing(), |hint| {
                        hint.child("Nothing to preview yet.")
                    }),
            );
        }

        let this = cx.weak_entity();
        let on_link: OnLink = Rc::new(move |target, _, cx| {
            this.update(cx, |this, cx| this.follow(target, cx)).ok();
        });
        let document = self.document.clone();
        let root_path = self.root.clone();
        root.child(
            list(self.list.clone(), move |ix, window, _| {
                let Some(block) = document.blocks.get(ix) else {
                    return div().into_any_element();
                };
                let font = window.text_style().font();
                let mut renderer = BlockRenderer::new(colors, &root_path, font, on_link.clone());
                let element = renderer.block(block, rgb(colors.text).into(), 0);
                div()
                    .id(ix)
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(PADDING))
                    .when(matches!(block, Block::Heading { .. }), |item| {
                        item.pt(px(ABOVE_HEADING))
                    })
                    .pb(px(SPACING))
                    .child(div().w_full().max_w(px(MAX_WIDTH)).child(element))
                    .into_any_element()
            })
            .flex_1()
            .size_full()
            .pt(px(PADDING))
            .pb(px(PADDING - SPACING)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(markdown: &str) -> Vec<Block> {
        document::parse(markdown, "a.md", &WikiIndex::default()).blocks
    }

    #[test]
    fn changed_range_covers_only_edits() {
        let old = blocks("a\n\nb\n\nc");
        assert_eq!(changed_range(&old, &old), (3, 3, 3));
        assert_eq!(changed_range(&old, &blocks("a\n\nB\n\nc")), (1, 2, 2));
        assert_eq!(changed_range(&old, &blocks("a\n\nb\n\nx\n\nc")), (2, 2, 3));
        assert_eq!(changed_range(&old, &blocks("a\n\nc")), (1, 2, 1));
        assert_eq!(changed_range(&old, &[]), (0, 3, 0));
        // Repeated blocks don't make start and end overlap.
        let same = blocks("a\n\na");
        assert_eq!(changed_range(&same, &blocks("a\n\na\n\na")), (2, 2, 3));
    }

    #[gpui::test]
    fn parses_in_the_background(cx: &mut gpui::TestAppContext) {
        let colors = Colors {
            background: 0,
            surface: 0,
            border: 0,
            text: 0,
            muted: 0,
            link: 0,
            code: 0,
        };
        let preview = cx.new(|_| Preview::new(PathBuf::from("/root"), colors));
        preview.update(cx, |preview, cx| {
            preview.set_files(vec!["notes/Other.md".into()], cx);
            preview.set_source("a.md", "# Title\n\n[[Other]]", cx);
        });
        cx.run_until_parked();
        preview.update(cx, |preview, cx| {
            assert!(!preview.is_parsing());
            assert_eq!(preview.document.blocks.len(), 2);
            assert_eq!(preview.list.item_count(), 2);
            // The index arrived after the first parse; the link was
            // resolved again with it.
            let Block::Paragraph(inline) = &preview.document.blocks[1] else {
                panic!()
            };
            let document::Piece::Text(text) = &inline.pieces[0] else {
                panic!()
            };
            assert_eq!(text.links, vec![Target::File("notes/Other.md".into())]);

            // Editing one block patches the list.
            preview.set_source("a.md", "# Title\n\nchanged\n\nmore", cx);
        });
        cx.run_until_parked();
        preview.read_with(cx, |preview, _| {
            assert_eq!(preview.list.item_count(), 3);
        });

        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|cx| {
            let events = events.clone();
            cx.subscribe(&preview, move |_, event: &PreviewEvent, _| {
                events.borrow_mut().push(event.clone())
            })
            .detach();
        });
        preview.update(cx, |preview, cx| {
            preview.follow(&Target::NewNote("New.md".into()), cx);
            preview.follow(&Target::File("b.md".into()), cx);
            preview.follow(&Target::None, cx);
            // Links from the editor resolve like clicked ones.
            let link = |dest: &str, wiki| crate::live::Link {
                dest: dest.into(),
                wiki,
            };
            preview.follow_link(&link("Other", true), cx);
            preview.follow_link(&link("Missing", true), cx);
            preview.follow_link(&link("c.md", false), cx);
        });
        assert_eq!(
            *events.borrow(),
            vec![
                PreviewEvent::CreateNote("New.md".into()),
                PreviewEvent::OpenFile("b.md".into()),
                PreviewEvent::OpenFile("notes/Other.md".into()),
                PreviewEvent::CreateNote("Missing.md".into()),
                PreviewEvent::OpenFile("c.md".into()),
            ]
        );
    }

    #[gpui::test]
    fn a_wiki_link_waits_for_the_index(cx: &mut gpui::TestAppContext) {
        let colors = Colors {
            background: 0,
            surface: 0,
            border: 0,
            text: 0,
            muted: 0,
            link: 0,
            code: 0,
        };
        let preview = cx.new(|_| Preview::new(PathBuf::from("/root"), colors));
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|cx| {
            let events = events.clone();
            cx.subscribe(&preview, move |_, event: &PreviewEvent, _| {
                events.borrow_mut().push(event.clone())
            })
            .detach();
        });
        preview.update(cx, |preview, cx| {
            preview.set_source("a.md", "[[Other]]", cx);
            let link = crate::live::Link {
                dest: "Other".into(),
                wiki: true,
            };
            preview.follow_link(&link, cx);
        });
        assert!(
            events.borrow().is_empty(),
            "no note created before the index"
        );
        preview.update(cx, |preview, cx| {
            preview.set_files(vec!["notes/Other.md".into()], cx)
        });
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [PreviewEvent::OpenFile("notes/Other.md".into())]
        );
    }

    /// Everything the preview draws, in one document: lays it out and
    /// paints it in a test window, all blocks at once.
    #[gpui::test]
    fn draws_every_kind_of_block(cx: &mut gpui::TestAppContext) {
        const SAMPLE: &str = "# Title\n\n*a* **b** ~~c~~ `d` [web](https://x.org) [[Note]] \
            [[Missing]] [up](#title)\n\n- one\n  - two\n1. three\n- [ ] four\n- [x] five\n\n\
            > quote\n> > deeper\n\n```rust\nfn x() {}\n```\n\n| a | b |\n|:-:|--:|\n| 1 |\n\n\
            ---\n\n<div>html</div>\n\ntext ![alt](img/a.png) more ![[b.png|80]] ![x](https://x.org/a.png)\n\n\
            ###### small\n";
        let colors = Colors {
            background: 0x000000,
            surface: 0x111111,
            border: 0x222222,
            text: 0xffffff,
            muted: 0x888888,
            link: 0xffaa00,
            code: 0x333333,
        };
        let (preview, cx) =
            cx.add_window_view(|_, _| Preview::new(PathBuf::from("/nowhere"), colors));
        preview.update(cx, |preview, cx| {
            preview.set_files(vec!["Note.md".into(), "b.png".into()], cx);
            preview.set_source("a.md", SAMPLE, cx);
        });
        cx.run_until_parked();
        let blocks = preview.read_with(cx, |preview, _| preview.document.blocks.len());
        assert_eq!(blocks, 12);

        let view = gpui::AnyView::from(preview.clone());
        cx.draw(
            gpui::point(px(0.), px(0.)),
            gpui::size(px(800.), px(5000.)),
            |_, _| view,
        );
        cx.run_until_parked();
        preview.read_with(cx, |preview, _| {
            let last = preview.list.bounds_for_item(blocks - 1);
            assert!(last.is_some(), "every block was laid out");
        });
    }
}
