//! The live editor's view of a document: compiled [inline](crate::world::Inline)
//! (one page as wide as the editor's column), then cut into slices, one per
//! block of the source as [`live::analyze`] finds them. The editor shows a
//! block's slice in place of its lines while the cursor is elsewhere.
//!
//! Built on the compile thread. Every laid out item's span leads to the
//! block it came from; a block's slice is the strip of the page its items
//! cover, cut in the middle of the gaps to the blocks around it. Items of
//! no block (made by show rules, or from other files) go with the block
//! nearest to them. Where blocks aren't laid out in source order (columns,
//! floats, footnotes) they are merged into one, in the worst case all of
//! them.

use std::{
    collections::{BTreeMap, HashMap},
    hash::{BuildHasher, BuildHasherDefault, DefaultHasher},
    ops::Range,
    sync::Arc,
};

use typst::{
    World as _,
    layout::{FrameItem, Point},
    syntax::{LinkedNode, Span, SyntaxKind},
};
use typst_layout::PagedDocument;

use crate::{
    live::{self, NodeKind},
    render::Affine,
    selection::{Rect, bounding_rect, glyph_boxes},
    world::PreviewWorld,
};

/// How far a block may reach up into the one before it and still count
/// as laid out after it, in pt: the boxes of adjacent lines may touch.
const OVERLAP: f32 = 2.;

/// A document compiled inline, cut into one slice per block.
pub struct BlockMap {
    /// The main file's text it was compiled from.
    text: String,
    document: Arc<PagedDocument>,
    /// In source order, never overlapping.
    blocks: Vec<Block>,
    /// Blocks by the hash of their source.
    by_source: HashMap<u64, Vec<usize>>,
    /// Blocks by the hash of their first node's source.
    by_head: HashMap<u64, Vec<usize>>,
}

struct Block {
    /// From the start of its first node to the end of its last.
    range: Range<usize>,
    /// Its first node: blocks laid out out of order are merged into the
    /// one before them.
    head: Range<usize>,
    /// Where it is laid out, at most one piece per page, in page order.
    pieces: Vec<Piece>,
    /// Its characters, for finding the source under the mouse.
    glyphs: Vec<GlyphSource>,
}

/// A horizontal strip of a page.
pub(crate) struct Piece {
    pub page: usize,
    /// In page pt.
    pub top: f32,
    pub bottom: f32,
    /// The page's top-level items that reach into the strip.
    pub items: Vec<usize>,
}

struct GlyphSource {
    page: usize,
    rect: Rect,
    /// The characters it shows.
    source: Range<usize>,
}

fn hash(text: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(text)
}

impl BlockMap {
    /// Cuts `document`, compiled inline from the main file of `world`, into
    /// slices.
    pub(crate) fn new(world: &PreviewWorld, document: Arc<PagedDocument>) -> Self {
        let source = world.source(world.main()).ok();
        let text = source
            .as_ref()
            .map(|source| source.text().to_string())
            .unwrap_or_default();
        let nodes = live::analyze(&text).nodes;

        let mut origins = HashMap::new();
        if let Some(source) = &source {
            index(&LinkedNode::new(source.root()), &mut origins);
        }
        let mut walk = Walk {
            origins,
            nodes: &nodes,
            last: None,
            page: 0,
            found: nodes.iter().map(|_| Found::default()).collect(),
            strays: Vec::new(),
        };
        // The extent of every top-level item, by page.
        let origin = Affine::new(gpui::point(gpui::px(0.), gpui::px(0.)), 1.);
        let items: Vec<Vec<Option<(f32, f32)>>> = document
            .pages()
            .iter()
            .enumerate()
            .map(|(page, p)| {
                walk.page = page;
                p.frame
                    .items()
                    .map(|(pos, item)| walk.item(item, origin.pre_translate(*pos)))
                    .collect()
            })
            .collect();
        let Walk {
            mut found, strays, ..
        } = walk;
        add_strays(&mut found, strays);

        let mut blocks = in_order(&nodes, found);
        cut(&mut blocks);
        for (page, extents) in items.iter().enumerate() {
            let mut pieces: Vec<&mut Piece> = blocks
                .iter_mut()
                .flat_map(|block| block.pieces.iter_mut())
                .filter(|piece| piece.page == page)
                .collect();
            for (ix, extent) in extents.iter().enumerate() {
                let Some((top, bottom)) = *extent else {
                    continue;
                };
                let first = pieces.partition_point(|piece| piece.bottom <= top);
                for piece in pieces[first..]
                    .iter_mut()
                    .take_while(|piece| piece.top < bottom)
                {
                    piece.items.push(ix);
                }
            }
        }

        let (mut by_source, mut by_head) = (HashMap::new(), HashMap::new());
        for (ix, block) in blocks.iter().enumerate() {
            let entry: &mut Vec<usize> = by_source
                .entry(hash(&text[block.range.clone()]))
                .or_default();
            entry.push(ix);
            let entry: &mut Vec<usize> =
                by_head.entry(hash(&text[block.head.clone()])).or_default();
            entry.push(ix);
        }
        Self {
            text,
            document,
            blocks,
            by_source,
            by_head,
        }
    }

    /// `text` compiled inline `width` pt wide, with only the fonts bundled
    /// with Typst, and cut into blocks. Panics if it doesn't compile.
    #[cfg(any(test, feature = "test-support"))]
    pub fn compile(text: &str, width: f64) -> Arc<Self> {
        let mut fonts = typst_kit::fonts::FontStore::new();
        fonts.extend(typst_kit::fonts::embedded());
        let mut world = PreviewWorld::new(".".into(), Arc::new(fonts));
        world.set_inline(Some(crate::world::Inline {
            width,
            foreground: 0xffffff,
        }));
        world
            .set_main("main.typ", text.into())
            .expect("a valid path");
        let outcome = crate::compile::compile(&world);
        assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
        let compiled = outcome.compiled.expect("compiles");
        compiled.blocks.expect("compiled inline")
    }

    /// The main file's text the document was compiled from.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn document(&self) -> &PagedDocument {
        &self.document
    }

    /// The source of `block`.
    pub(crate) fn range(&self, block: usize) -> Range<usize> {
        self.blocks[block].range.clone()
    }

    /// Where the slice of `block` is on the pages.
    pub(crate) fn pieces(&self, block: usize) -> &[Piece] {
        &self.blocks[block].pieces
    }

    /// px per pt for `page` shown `width` px wide.
    pub(crate) fn scale(&self, page: usize, width: f32) -> f32 {
        let page_width = self.document.pages()[page].frame.width().to_pt() as f32;
        if page_width > 0. {
            width / page_width
        } else {
            1.
        }
    }

    /// The height of the slice of `block` shown `width` px wide, in px.
    pub(crate) fn height(&self, block: usize, width: f32) -> f32 {
        self.pieces(block)
            .iter()
            .map(|piece| (piece.bottom - piece.top) * self.scale(piece.page, width))
            .sum()
    }

    /// The block whose source is `source` (ignoring the space around it);
    /// of several, the one closest to `at`.
    pub fn find(&self, source: &str, at: usize) -> Option<usize> {
        let source = source.trim();
        let list = self.by_source.get(&hash(source))?;
        self.nearest(list, at)
            .find(|&ix| self.text[self.blocks[ix].range.clone()] == *source)
    }

    /// The blocks in `list`, which is sorted by start like
    /// [`blocks`](Self::blocks), nearest to `at` first. Lazy: text repeated
    /// many times doesn't make every lookup go through every copy.
    fn nearest<'a>(&'a self, list: &'a [usize], at: usize) -> impl Iterator<Item = usize> + 'a {
        let start = |ix: usize| self.blocks[ix].range.start;
        let split = list.partition_point(|&ix| start(ix) < at);
        let mut before = list[..split].iter().rev().copied().peekable();
        let mut after = list[split..].iter().copied().peekable();
        std::iter::from_fn(move || match (before.peek(), after.peek()) {
            (Some(&b), Some(&a)) if at - start(b) <= start(a) - at => before.next(),
            (_, Some(_)) => after.next(),
            _ => before.next(),
        })
    }

    /// The parts of `text` that have a slice, given its `nodes`: each runs
    /// from the start of a node to the end of a node (several, where
    /// blocks were merged) and has the source of a block. Edited blocks
    /// have none until the text is compiled again.
    pub fn matches(&self, text: &str, nodes: &[live::Node]) -> Vec<Range<usize>> {
        let mut matches = Vec::new();
        let mut ix = 0;
        while let Some(node) = nodes.get(ix) {
            let head = &text[node.range.clone()];
            let list = self.by_head.get(&hash(head)).map_or(&[][..], Vec::as_slice);
            let found = self
                .nearest(list, node.range.start)
                .filter(|&block| self.text[self.blocks[block].head.clone()] == *head)
                .find_map(|block| {
                    let source = &self.text[self.blocks[block].range.clone()];
                    let end = node.range.start + source.len();
                    if text.get(node.range.start..end) != Some(source) {
                        return None;
                    }
                    // The node it ends with.
                    nodes[ix..]
                        .iter()
                        .take_while(|node| node.range.end <= end)
                        .position(|node| node.range.end == end)
                        .map(|last| (end, ix + last))
                });
            match found {
                Some((end, last)) => {
                    matches.push(node.range.start..end);
                    ix = last + 1;
                }
                None => ix += 1,
            }
        }
        matches
    }

    /// Where the character shown at `(x, y)` in the slice of `block` is in
    /// [the source](Self::text): before or after the character closest to
    /// it, whichever side is nearer. `(x, y)` is in px from the slice's top
    /// left corner, the slice shown `width` px wide.
    pub fn offset_at(&self, block: usize, (x, y): (f32, f32), width: f32) -> Option<usize> {
        let block = self.blocks.get(block)?;
        let mut hit = None;
        let mut piece_top = 0.;
        for piece in &block.pieces {
            let scale = self.scale(piece.page, width);
            hit = Some((piece, scale, piece_top));
            piece_top += (piece.bottom - piece.top) * scale;
            if y < piece_top {
                break;
            }
        }
        let (piece, scale, piece_top) = hit?;
        let point = (x / scale, piece.top + (y - piece_top) / scale);
        let score = |glyph: &GlyphSource| {
            let (dx, dy) = glyph.rect.distance(point);
            dy * 8. + dx
        };
        let glyph = block
            .glyphs
            .iter()
            .filter(|glyph| {
                glyph.page == piece.page
                    && block.range.start <= glyph.source.start
                    && glyph.source.end <= block.range.end
            })
            .min_by(|a, b| score(a).total_cmp(&score(b)))?;
        Some(if point.0 < glyph.rect.mid_x() {
            glyph.source.start
        } else {
            glyph.source.end
        })
    }
}

/// What the items of one node cover.
#[derive(Default)]
struct Found {
    /// (top, bottom) by page.
    extents: BTreeMap<usize, (f32, f32)>,
    glyphs: Vec<GlyphSource>,
}

/// The syntax node of the main file an item came from.
#[derive(Clone)]
struct Origin {
    range: Range<usize>,
    /// Text, where a glyph's offset counts characters into it.
    is_text: bool,
}

/// The items of no block: page, top, bottom.
type Stray = (usize, f32, f32);

/// Walks the frames of a page, finding the node each item comes from.
struct Walk<'a> {
    /// The syntax nodes of the main file, by span.
    origins: HashMap<Span, Origin>,
    nodes: &'a [live::Node],
    /// The last span looked up and where it led: consecutive glyphs mostly
    /// share one.
    last: Option<(Span, Option<Origin>)>,
    page: usize,
    /// By node.
    found: Vec<Found>,
    strays: Vec<Stray>,
}

impl Walk<'_> {
    /// Walks `item`, placed by `ts`; returns its extent on the page (top,
    /// bottom).
    fn item(&mut self, item: &FrameItem, ts: Affine) -> Option<(f32, f32)> {
        match item {
            FrameItem::Group(group) => {
                let ts = ts.pre_transform(&group.transform);
                let mut extent = None;
                for (pos, item) in group.frame.items() {
                    extent = union(extent, self.item(item, ts.pre_translate(*pos)));
                }
                extent
            }
            FrameItem::Text(text) => {
                let mut extent = None;
                for (glyph, rect) in glyph_boxes(text, ts) {
                    extent = union(extent, Some((rect.y0, rect.y1)));
                    let source = self.glyph_source(glyph.span, glyph.range().len());
                    self.leaf(rect, source, true);
                }
                extent
            }
            FrameItem::Shape(shape, span) => {
                let bbox = shape.bbox(true);
                let rect = transformed(bbox.min, bbox.max, ts);
                let source = self
                    .lookup(*span)
                    .map(|origin| origin.range.start..origin.range.start);
                self.leaf(rect, source, false);
                Some((rect.y0, rect.y1))
            }
            FrameItem::Image(_, size, span) => {
                let rect = transformed(Point::zero(), size.to_point(), ts);
                let source = self
                    .lookup(*span)
                    .map(|origin| origin.range.start..origin.range.start);
                self.leaf(rect, source, false);
                Some((rect.y0, rect.y1))
            }
            FrameItem::Link(..) | FrameItem::Tag(_) => None,
        }
    }

    /// Adds an item at `rect` from `source` to its node, or to the strays.
    fn leaf(&mut self, rect: Rect, source: Option<Range<usize>>, glyph: bool) {
        let node = source
            .as_ref()
            .and_then(|source| self.node_at(source.start));
        let Some(node) = node else {
            self.strays.push((self.page, rect.y0, rect.y1));
            return;
        };
        let found = &mut self.found[node];
        let extent = found.extents.entry(self.page).or_insert((rect.y0, rect.y1));
        extent.0 = extent.0.min(rect.y0);
        extent.1 = extent.1.max(rect.y1);
        if glyph && let Some(source) = source {
            found.glyphs.push(GlyphSource {
                page: self.page,
                rect,
                source,
            });
        }
    }

    /// The node at `offset` if it produces output.
    fn node_at(&self, offset: usize) -> Option<usize> {
        let ix = self.nodes.partition_point(|node| node.range.end <= offset);
        let node = self.nodes.get(ix)?;
        (node.range.start <= offset && node.kind != NodeKind::Code).then_some(ix)
    }

    /// The source a glyph shows: in text, the characters it stands for;
    /// elsewhere the start of the syntax that made it.
    fn glyph_source(&mut self, (span, offset): (Span, u16), len: usize) -> Option<Range<usize>> {
        let Origin { range, is_text } = self.lookup(span)?;
        if !is_text {
            return Some(range.start..range.start);
        }
        let start = (range.start + usize::from(offset)).min(range.end);
        Some(start..(start + len).min(range.end))
    }

    /// Where in the main file `span` points.
    fn lookup(&mut self, span: Span) -> Option<Origin> {
        if let Some((last, found)) = &self.last
            && *last == span
        {
            return found.clone();
        }
        let found = self.origins.get(&span).cloned();
        self.last = Some((span, found.clone()));
        found
    }
}

/// Adds `node` and the nodes in it to `origins`. Looking spans up in the
/// tree instead goes through all the top-level nodes before the one found.
fn index(node: &LinkedNode, origins: &mut HashMap<Span, Origin>) {
    origins.insert(
        node.span(),
        Origin {
            range: node.range(),
            is_text: matches!(node.kind(), SyntaxKind::Text | SyntaxKind::MathText),
        },
    );
    for child in node.children() {
        index(&child, origins);
    }
}

fn union(a: Option<(f32, f32)>, b: Option<(f32, f32)>) -> Option<(f32, f32)> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
        (a, b) => a.or(b),
    }
}

/// The box around the corners `min` and `max` under `ts`, in pt.
fn transformed(min: Point, max: Point, ts: Affine) -> Rect {
    let (x0, y0) = (min.x.to_pt() as f32, min.y.to_pt() as f32);
    let (x1, y1) = (max.x.to_pt() as f32, max.y.to_pt() as f32);
    bounding_rect([
        ts.apply_pt(x0, y0),
        ts.apply_pt(x1, y0),
        ts.apply_pt(x0, y1),
        ts.apply_pt(x1, y1),
    ])
}

/// Adds each stray item to the node laid out closest to it on its page:
/// of the nodes starting just above or below it, which in a layout in
/// source order are the ones around it.
fn add_strays(found: &mut [Found], strays: Vec<Stray>) {
    // (top, node) by page, sorted by top.
    let mut starts: BTreeMap<usize, Vec<(f32, usize)>> = BTreeMap::new();
    for (node, found) in found.iter().enumerate() {
        for (&page, &(top, _)) in &found.extents {
            starts.entry(page).or_default().push((top, node));
        }
    }
    for starts in starts.values_mut() {
        starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    for (page, top, bottom) in strays {
        let Some(starts) = starts.get(&page) else {
            continue;
        };
        let ix = starts.partition_point(|(start, _)| *start <= top);
        let around = &starts[ix.saturating_sub(2)..(ix + 2).min(starts.len())];
        let distance = |&(_, node): &&(f32, usize)| {
            let (t, b) = found[*node].extents[&page];
            (t - bottom).max(top - b).max(0.)
        };
        let nearest = around
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)));
        if let Some(&(_, node)) = nearest
            && let Some(extent) = found[node].extents.get_mut(&page)
        {
            extent.0 = extent.0.min(top);
            extent.1 = extent.1.max(bottom);
        }
    }
}

/// The blocks of the nodes with output, each laid out after the one
/// before it: a block that isn't is merged into the one before it.
fn in_order(nodes: &[live::Node], found: Vec<Found>) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    for (node, found) in nodes.iter().zip(found) {
        if found.extents.is_empty() {
            continue;
        }
        blocks.push(Block {
            range: node.range.clone(),
            head: node.range.clone(),
            pieces: found
                .extents
                .into_iter()
                .map(|(page, (top, bottom))| Piece {
                    page,
                    top,
                    bottom,
                    items: Vec::new(),
                })
                .collect(),
            glyphs: found.glyphs,
        });
        while let [.., before, last] = blocks.as_slice()
            && !follows(last, before)
        {
            let last = blocks.pop().expect("two blocks");
            blocks.last_mut().expect("two blocks").absorb(last);
        }
    }
    blocks
}

/// Whether `block` is laid out after `before`.
fn follows(block: &Block, before: &Block) -> bool {
    let (Some(start), Some(end)) = (block.pieces.first(), before.pieces.last()) else {
        return true;
    };
    match start.page.cmp(&end.page) {
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => start.top >= end.bottom - OVERLAP,
    }
}

impl Block {
    /// Makes `other`, which comes after it in the source, part of it.
    fn absorb(&mut self, other: Block) {
        self.range.end = other.range.end;
        for piece in other.pieces {
            match self.pieces.iter_mut().find(|p| p.page == piece.page) {
                Some(p) => {
                    p.top = p.top.min(piece.top);
                    p.bottom = p.bottom.max(piece.bottom);
                }
                None => self.pieces.push(piece),
            }
        }
        self.pieces.sort_by_key(|piece| piece.page);
        self.glyphs.extend(other.glyphs);
    }
}

/// Moves the borders between blocks on the same page into the middle of
/// the gap between them, so the slices show the document's spacing.
fn cut(blocks: &mut [Block]) {
    for ix in 1..blocks.len() {
        let (before, after) = blocks.split_at_mut(ix);
        let (Some(end), Some(start)) = (
            before[ix - 1].pieces.last_mut(),
            after[0].pieces.first_mut(),
        ) else {
            continue;
        };
        if end.page == start.page {
            let middle = ((end.bottom + start.top) / 2.)
                .max(end.top)
                .min(start.bottom);
            end.bottom = middle;
            start.top = middle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_map(text: &str, width: f64) -> Arc<BlockMap> {
        BlockMap::compile(text, width)
    }

    /// The source of each block.
    fn sources(map: &BlockMap) -> Vec<&str> {
        map.blocks
            .iter()
            .map(|block| &map.text[block.range.clone()])
            .collect()
    }

    #[test]
    fn headings_paragraphs_equations_and_figures_are_blocks() {
        let map = block_map(
            "#set text(size: 12pt)\n= Title\n\nA paragraph\nof two lines.\n\n$ x^2 + 1 $\n\n#figure(rect(width: 20pt, height: 10pt), caption: [A box]) <box>\n\n== Sub\nSee @box.\n",
            300.,
        );
        assert_eq!(
            sources(&map),
            [
                "= Title",
                "A paragraph\nof two lines.",
                "$ x^2 + 1 $",
                "#figure(rect(width: 20pt, height: 10pt), caption: [A box]) <box>",
                "== Sub",
                "See @box.",
            ],
            "the set rule has no output"
        );
        assert_eq!(map.document.pages().len(), 1);
        assert_eq!(map.scale(0, 600.), 2., "the page is as wide as asked");
        for (ix, block) in map.blocks.iter().enumerate() {
            let [piece] = block.pieces.as_slice() else {
                panic!("one piece each");
            };
            assert!(!piece.items.is_empty(), "block {ix} has something to paint");
            assert!(piece.top < piece.bottom);
            if let Some(next) = map.blocks.get(ix + 1) {
                assert_eq!(piece.bottom, next.pieces[0].top, "cut between them");
            }
        }
    }

    #[test]
    fn what_show_rules_add_goes_with_the_nearest_block() {
        let map = block_map(
            "#show heading: it => block(fill: red, inset: 8pt, it)\n= Title\n\nText\n",
            300.,
        );
        assert_eq!(sources(&map), ["= Title", "Text"]);
        let heading = &map.blocks[0].pieces[0];
        assert!(
            heading.top <= 0.,
            "from the top of the fill: {}",
            heading.top
        );
    }

    #[test]
    fn blocks_laid_out_out_of_order_are_merged() {
        let text = "#lorem(30)\n\n#lorem(30)\n\n#lorem(30)\n";
        assert_eq!(sources(&block_map(text, 300.)).len(), 3);

        let columns = format!("#set page(columns: 2, height: 150pt)\n\n{text}");
        let map = block_map(&columns, 300.);
        assert_eq!(
            sources(&map),
            [text.trim_end()],
            "the second column starts above the end of the first"
        );
        assert_eq!(map.blocks[0].pieces.len(), 2, "on both pages");
    }

    #[test]
    fn a_click_finds_the_character_in_the_source() {
        let text = "= Title\n\nHello world\n";
        let map = block_map(text, 300.);
        let w = text.find('w').unwrap();
        let block = &map.blocks[1];
        let glyph = block
            .glyphs
            .iter()
            .find(|glyph| glyph.source == (w..w + 1))
            .expect("the w");
        // Shown twice as large: 600 px for 300 pt.
        let at = |x: f32| {
            let y = (glyph.rect.y0 + glyph.rect.y1) / 2. - block.pieces[0].top;
            map.offset_at(1, (x * 2., y * 2.), 600.)
        };
        assert_eq!(at(glyph.rect.x0 + 0.5), Some(w), "before it");
        assert_eq!(at(glyph.rect.x1 - 0.5), Some(w + 1), "after it");
        assert_eq!(at(1000.), Some(text.trim_end().len()), "past the end");
    }

    #[test]
    fn blocks_are_found_by_their_source() {
        let map = block_map("Same\n\nOther\n\nSame\n", 300.);
        assert_eq!(map.find("Same", 0), Some(0));
        assert_eq!(map.find("  Same\n", 12), Some(2), "the closer one");
        assert_eq!(map.find("Changed", 0), None);

        // Text was added before and an edit made since: only what is
        // unchanged has a slice.
        let edited = "New\n\nSame\n\nOther!\n\nSame\n";
        let nodes = live::analyze(edited).nodes;
        let matches: Vec<&str> = map
            .matches(edited, &nodes)
            .into_iter()
            .map(|range| &edited[range])
            .collect();
        assert_eq!(matches, ["Same", "Same"]);
    }

    #[test]
    fn copies_are_tried_nearest_first() {
        // Blocks at 0, 3, 6 and 9.
        let map = block_map("A\n\nA\n\nA\n\nA\n", 300.);
        let list = &map.by_source[&hash("A")];
        let starts: Vec<usize> = map
            .nearest(list, 5)
            .map(|ix| map.blocks[ix].range.start)
            .collect();
        assert_eq!(starts, [6, 3, 9, 0]);
        let starts: Vec<usize> = map.nearest(list, 20).collect();
        assert_eq!(starts, [3, 2, 1, 0]);
    }

    #[test]
    fn merged_blocks_match_all_their_nodes() {
        let text =
            "#set page(columns: 2, height: 150pt)\n\n#lorem(30)\n\n#lorem(30)\n\n#lorem(30)\n";
        let map = block_map(text, 300.);
        let nodes = live::analyze(text).nodes;
        let matches: Vec<&str> = map
            .matches(text, &nodes)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(matches, ["#lorem(30)\n\n#lorem(30)\n\n#lorem(30)"]);
    }
}
