//! The GPUI side: a view that sends text to the compile thread and shows
//! the document (and any errors) that comes back. Pages are painted natively
//! by [`DocumentElement`] via [`render::paint_frame`].
//!
//! For the live editor the document is compiled inline instead and cut
//! into blocks (see [`BlockMap`]); [`Preview::render_slice`] draws one.

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use futures::StreamExt as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, BoxShadow, ClipboardItem, ContentMask, Context,
    Corners, CursorStyle, DispatchPhase, Element, ElementId, Entity, FocusHandle, Focusable,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Render, ScrollWheelEvent, Style, Styled, Task, Window, actions, div, fill, point,
    prelude::*, px, relative, rgb, rgba, size,
};
use typst::{
    layout::{Frame, FrameItem},
    syntax::Span,
    visualize::{Geometry, Paint},
};
use typst_layout::{Page, PagedDocument};

use crate::{
    compile::{Diagnostic, Severity},
    render::{self, Affine, Painter, RenderCaches},
    selection::{LinkTarget, TextIndex},
    service::{CompileService, Event, Update},
    slices::BlockMap,
    world::Inline,
};

actions!(typst_preview, [Copy, SelectAll]);

const KEY_CONTEXT: &str = "TypstPreview";

/// Registers the preview's key bindings (copy, select all); call once at
/// startup.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("secondary-c", Copy, ctx),
        KeyBinding::new("secondary-a", SelectAll, ctx),
    ]);
}

/// Messages listed above the pages; the rest are summarized.
const MAX_DIAGNOSTICS: usize = 5;

/// The column a document is first compiled inline for, in pt, before a
/// slice of it was shown and the column's width is known.
const DEFAULT_COLUMN: f64 = 600.;

/// Typst's default text size, shown as large as the editor's text when
/// compiled inline.
const INLINE_TEXT_SIZE: f32 = 11.;

/// How long the column has to keep its width before the document is
/// compiled for it again.
const RESIZE_DELAY: Duration = Duration::from_millis(200);

/// Space around the pages and between them.
const PADDING: Pixels = px(16.);
const PAGE_GAP: Pixels = px(16.);

/// Colors of the preview chrome, as `0xRRGGBB` (`selection` as
/// `0xRRGGBBAA`). Pages themselves are drawn as Typst renders them. There
/// are deliberately no defaults: the app passes its theme.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub background: u32,
    pub surface: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub error: u32,
    pub warning: u32,
    /// Highlight behind selected text, translucent.
    pub selection: u32,
}

/// The compiler's messages about one text of the main file, which their
/// ranges point into.
#[derive(Debug)]
pub struct Diagnosed {
    /// The main file, relative to the root, `/`-separated.
    pub path: String,
    pub text: String,
    /// Only those with a range in `text`.
    pub diagnostics: Vec<Diagnostic>,
}

enum Status {
    /// Nothing requested yet.
    Idle,
    Compiling,
    Done(Duration),
    Failed,
}

/// Live preview of a Typst document.
///
/// Feed it the document with [`Preview::set_source`] whenever the text
/// changes; compiling happens on a background thread, and the newest result
/// replaces the old one. On errors, the last good document stays visible.
/// Switching to another file clears the view (nothing of the old document
/// lingers) and restores that file's last scroll position.
pub struct Preview {
    service: CompileService,
    colors: Colors,
    document: Option<Arc<PagedDocument>>,
    /// Fonts and rasters, kept across paints; shared with the element.
    caches: Rc<RefCell<RenderCaches>>,
    /// Distance scrolled down; clamped to the content on each prepaint.
    scroll_y: Pixels,
    focus_handle: FocusHandle,
    /// Glyph boxes and text of `document`, for selecting.
    text: Rc<TextIndex>,
    /// Selection as (anchor, head) carets into `text`.
    selection: Option<(usize, usize)>,
    /// A mouse drag is extending the selection.
    selecting: bool,
    /// Link the mouse went down on; followed if released on it without
    /// selecting text.
    pressed_link: Option<LinkTarget>,
    /// Internal link to scroll to on the next layout: page index and y (pt).
    jump_to: Option<(usize, f32)>,
    diagnostics: Vec<Diagnostic>,
    /// The last compile's messages with a place in the main file.
    diagnosed: Option<Arc<Diagnosed>>,
    status: Status,
    /// Last path and text sent, for recompiling when files on disk change.
    source: Option<(String, String)>,
    /// Compiling for the live editor: blocks instead of pages.
    inline: bool,
    /// The width of the live editor's column in pt, at the zoom where
    /// Typst's text is as large as the editor's; `None` until a slice was
    /// shown.
    column: Option<f64>,
    /// Waits for the column to keep its width.
    resize: Option<Task<()>>,
    /// The last document compiled inline, cut into blocks.
    blocks: Option<Arc<BlockMap>>,
    /// Where each previously shown file was scrolled to.
    scroll_positions: HashMap<String, Pixels>,
    /// First generation sent for the current file; older results belong to
    /// another document and are dropped.
    current_from: u64,
    /// Generation of the last update sent / the last result received.
    sent: u64,
    received: u64,
    _events: Task<()>,
}

impl Preview {
    /// Starts a compile thread for documents under `root`; imports and
    /// images are resolved relative to it.
    pub fn new(root: PathBuf, colors: Colors, cx: &mut Context<Self>) -> Self {
        let (events_tx, mut events) = futures::channel::mpsc::unbounded();
        let service = CompileService::spawn(root, events_tx);

        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.apply(event, cx)).is_err() {
                    break;
                }
            }
        });

        Self {
            service,
            colors,
            document: None,
            caches: Rc::default(),
            scroll_y: px(0.),
            focus_handle: cx.focus_handle(),
            text: Rc::default(),
            selection: None,
            selecting: false,
            pressed_link: None,
            jump_to: None,
            diagnostics: Vec::new(),
            diagnosed: None,
            status: Status::Idle,
            source: None,
            inline: false,
            column: None,
            resize: None,
            blocks: None,
            scroll_positions: HashMap::new(),
            current_from: 0,
            sent: 0,
            received: 0,
            _events: task,
        }
    }

    /// Compiles `text` as the file `path` (relative to the root,
    /// `/`-separated).
    pub fn set_source(&mut self, path: &str, text: &str, cx: &mut Context<Self>) {
        let previous = self.source.as_ref().map(|(path, _)| path.as_str());
        if previous != Some(path) {
            if let Some(previous) = previous {
                self.scroll_positions
                    .insert(previous.to_string(), self.scroll_y);
            }
            self.scroll_y = self.scroll_positions.get(path).copied().unwrap_or_default();
            self.forget_document();
        }
        self.source = Some((path.to_string(), text.to_string()));
        self.send(cx);
    }

    /// Drops everything shown of the current document, and the results
    /// still on their way.
    fn forget_document(&mut self) {
        self.document = None;
        self.blocks = None;
        self.text = Rc::default();
        self.selection = None;
        self.selecting = false;
        self.pressed_link = None;
        self.jump_to = None;
        self.diagnostics.clear();
        self.diagnosed = None;
        self.current_from = self.sent + 1;
    }

    /// Compiles for the live editor from now on (see
    /// [`Preview::render_slice`]) instead of showing pages, or back.
    pub fn set_inline(&mut self, inline: bool, cx: &mut Context<Self>) {
        if self.inline == inline {
            return;
        }
        self.inline = inline;
        self.forget_document();
        if self.source.is_some() {
            self.send(cx);
        } else {
            cx.notify();
        }
    }

    /// The last compile's messages with a place in the main file, and the
    /// text they are about.
    pub fn diagnosed(&self) -> Option<Arc<Diagnosed>> {
        self.diagnosed.clone()
    }

    /// The last document compiled inline, cut into blocks; `None` while
    /// not compiling inline or before the first compile succeeded.
    pub fn blocks(&self) -> Option<Arc<BlockMap>> {
        self.blocks.clone()
    }

    /// Shows `blocks` as if they were compiled inline.
    #[cfg(any(test, feature = "test-support"))]
    pub fn show_blocks(&mut self, blocks: Arc<BlockMap>, cx: &mut Context<Self>) {
        self.inline = true;
        self.blocks = Some(blocks);
        cx.notify();
    }

    /// The slice of the block with the source `source` (ignoring the space
    /// around it), starting at `offset` in the text, from the last document
    /// compiled inline: drawn as wide as it is laid out. `None` if no block
    /// has that source, e.g. because it changed since.
    pub fn render_slice(
        &self,
        source: &str,
        offset: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let blocks = self.blocks.clone()?;
        let block = blocks.find(source, offset)?;
        Some(
            SliceElement {
                preview: cx.entity(),
                blocks,
                block,
                caches: self.caches.clone(),
            }
            .into_any_element(),
        )
    }

    /// Where in `source` the character is that the slice drawn for it (see
    /// [`Preview::render_slice`]) shows at `position`, relative to the
    /// slice's top left, the slice being `width` wide: before or after the
    /// character closest to it, whichever side is nearer.
    pub fn slice_offset(
        &self,
        source: &str,
        offset: usize,
        position: gpui::Point<Pixels>,
        width: Pixels,
    ) -> Option<usize> {
        let blocks = self.blocks.as_ref()?;
        let block = blocks.find(source, offset)?;
        let position = (f32::from(position.x), f32::from(position.y));
        let at = blocks.offset_at(block, position, f32::from(width))?;
        // The block's source follows the space `source` starts with.
        let space = source.len() - source.trim_start().len();
        Some(space + at - blocks.range(block).start)
    }

    /// The live editor's column is `width` pt wide (at the zoom where
    /// Typst's text is as large as the editor's): once it keeps that width,
    /// the document is compiled for it.
    fn set_column(&mut self, width: f64, cx: &mut Context<Self>) {
        let first = self.column.is_none();
        let current = self.column.unwrap_or(DEFAULT_COLUMN);
        self.column = Some(width);
        if !self.inline || (current - width).abs() < 1. {
            return;
        }
        // Slices are scaled to the column meanwhile.
        self.resize = Some(cx.spawn(async move |this, cx| {
            if !first {
                cx.background_executor().timer(RESIZE_DELAY).await;
            }
            this.update(cx, |this, cx| this.send(cx)).ok();
        }));
    }

    /// Compiles the current source again, e.g. because an imported file or
    /// an image changed on disk. The world re-reads everything but the main
    /// file's text.
    pub fn recompile(&mut self, cx: &mut Context<Self>) {
        if self.source.is_some() {
            self.send(cx);
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let Some((path, text)) = &self.source else {
            return;
        };
        self.sent += 1;
        self.service.update(Update {
            generation: self.sent,
            path: path.clone(),
            text: text.clone(),
            inline: self.inline.then(|| Inline {
                width: self.column.unwrap_or(DEFAULT_COLUMN),
                foreground: self.colors.text,
            }),
        });
        self.status = Status::Compiling;
        cx.notify();
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        let generation = match &event {
            Event::Compiled { generation, .. } | Event::Rejected { generation, .. } => *generation,
        };
        if generation < self.current_from {
            return;
        }
        match event {
            Event::Compiled {
                generation,
                outcome,
            } => {
                self.received = generation;
                if let Some(compiled) = outcome.compiled {
                    if let Some(blocks) = compiled.blocks {
                        self.blocks = Some(blocks);
                        // Rasters of slices not shown since the last
                        // compile are dropped.
                        self.caches.borrow_mut().rasters.evict_unused(cx);
                    } else {
                        // Carets refer to the old glyphs; start over. The
                        // scroll position stays while typing.
                        self.text = Rc::new(compiled.text);
                        self.selection = None;
                        self.selecting = false;
                        self.document = Some(compiled.document);
                    }
                }
                let failed = outcome
                    .diagnostics
                    .iter()
                    .any(|d| d.severity == Severity::Error);
                self.diagnosed = self.source.as_ref().map(|(path, _)| {
                    Arc::new(Diagnosed {
                        path: path.clone(),
                        text: outcome.source,
                        diagnostics: outcome
                            .diagnostics
                            .iter()
                            .filter(|d| d.range.is_some())
                            .cloned()
                            .collect(),
                    })
                });
                self.diagnostics = outcome.diagnostics;
                self.status = if failed {
                    Status::Failed
                } else {
                    Status::Done(outcome.duration)
                };
            }
            Event::Rejected { generation, error } => {
                self.received = generation;
                self.diagnostics = vec![Diagnostic {
                    severity: Severity::Error,
                    message: error,
                    location: None,
                    range: None,
                }];
                self.diagnosed = None;
                self.status = Status::Failed;
            }
        }
        // Newer text is already on its way.
        if self.received < self.sent {
            self.status = Status::Compiling;
        }
        cx.notify();
    }

    fn selected_carets(&self) -> Option<std::ops::Range<usize>> {
        let (anchor, head) = self.selection?;
        (anchor != head).then(|| anchor.min(head)..anchor.max(head))
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(carets) = self.selected_carets() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text.text(carets)));
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = Some((0, self.text.carets() - 1));
        cx.notify();
    }

    /// Starts a selection at `caret`; double-click selects the word,
    /// shift-click extends the current selection.
    fn press(&mut self, caret: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.selection = match (event.click_count, self.selection) {
            (2.., _) => {
                let word = self.text.word_at(caret);
                Some((word.start, word.end))
            }
            _ if event.modifiers.shift => self.selection.map(|(anchor, _)| (anchor, caret)),
            _ => Some((caret, caret)),
        }
        .or(Some((caret, caret)));
        self.selecting = event.click_count < 2;
        cx.notify();
    }

    /// Mouse released over `link` (if any): follows it when it's the link
    /// the press started on and no text got selected on the way.
    fn release(&mut self, link: Option<&LinkTarget>, cx: &mut Context<Self>) {
        self.selecting = false;
        let pressed = self.pressed_link.take();
        if self.selected_carets().is_some() || pressed.as_ref() != link {
            return;
        }
        match pressed {
            Some(LinkTarget::Url(url)) => {
                // Only hand ordinary web/mail links to the system; a document
                // shouldn't be able to launch arbitrary URL handlers.
                let lower = url.to_ascii_lowercase();
                if ["https://", "http://", "mailto:"]
                    .iter()
                    .any(|scheme| lower.starts_with(scheme))
                {
                    cx.open_url(&url);
                }
            }
            Some(LinkTarget::Page { page, y }) => {
                self.jump_to = Some((page, y));
                cx.notify();
            }
            None => {}
        }
    }

    fn drag(&mut self, caret: usize, cx: &mut Context<Self>) {
        if let Some((anchor, head)) = self.selection
            && head != caret
        {
            self.selection = Some((anchor, caret));
            cx.notify();
        }
    }

    fn status_line(&self) -> impl IntoElement + use<> {
        let colors = self.colors;
        let errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warnings = self.diagnostics.len() - errors;

        let (text, color) = match self.status {
            Status::Idle => ("Vorschau".to_string(), colors.muted),
            Status::Compiling => ("Kompiliere …".to_string(), colors.muted),
            Status::Failed => (count(errors, "Fehler", "Fehler"), colors.error),
            Status::Done(duration) if warnings > 0 => (
                format!(
                    "{} · {}",
                    count(warnings, "Warnung", "Warnungen"),
                    format_duration(duration)
                ),
                colors.warning,
            ),
            Status::Done(duration) => (format_duration(duration), colors.muted),
        };

        div()
            .flex()
            .items_center()
            .h(px(38.))
            .px_4()
            .bg(rgb(colors.surface))
            .border_b_1()
            .border_color(rgb(colors.border))
            .text_xs()
            .text_color(rgb(color))
            .child(text)
    }

    fn diagnostic_list(&self) -> impl IntoElement + use<> {
        let colors = self.colors;
        let hidden = self.diagnostics.len().saturating_sub(MAX_DIAGNOSTICS);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .bg(rgb(colors.surface))
            .border_b_1()
            .border_color(rgb(colors.border))
            .text_xs()
            .children(self.diagnostics.iter().take(MAX_DIAGNOSTICS).map(|d| {
                let color = match d.severity {
                    Severity::Error => colors.error,
                    Severity::Warning => colors.warning,
                };
                div()
                    .flex()
                    .flex_col()
                    .when_some(d.location.clone(), |item, location| {
                        item.child(div().text_color(rgb(colors.muted)).child(location))
                    })
                    .child(div().text_color(rgb(color)).child(d.message.clone()))
            }))
            .when(hidden > 0, |list| {
                list.child(
                    div()
                        .text_color(rgb(colors.muted))
                        .child(format!("… und {hidden} weitere")),
                )
            })
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.colors;

        let body: AnyElement = match &self.document {
            Some(document) => DocumentElement {
                preview: cx.entity(),
                document: document.clone(),
                caches: self.caches.clone(),
                text: self.text.clone(),
                selection_color: colors.selection,
                selection: self.selected_carets(),
            }
            .into_any_element(),
            None => div()
                .p_4()
                .text_sm()
                .text_color(rgb(colors.muted))
                .child(match self.status {
                    Status::Compiling => "Kompiliere …",
                    _ => "Noch keine Seiten.",
                })
                .into_any_element(),
        };

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(colors.background))
            .text_color(rgb(colors.text))
            .child(self.status_line())
            .when(!self.diagnostics.is_empty(), |preview| {
                preview.child(self.diagnostic_list())
            })
            .child(body)
    }
}

// --- Element --------------------------------------------------------------------

/// Paints the pages of a document, scaled to the available width, stacked
/// vertically and scrolled with the mouse wheel.
struct DocumentElement {
    preview: Entity<Preview>,
    document: Arc<PagedDocument>,
    caches: Rc<RefCell<RenderCaches>>,
    text: Rc<TextIndex>,
    selection_color: u32,
    /// Selected carets, highlighted on top of the pages.
    selection: Option<std::ops::Range<usize>>,
}

/// Maps window positions to pages: where the page rects of the current
/// paint ended up on screen.
#[derive(Clone)]
struct PageMap {
    /// Page rects in window coordinates.
    pages: Vec<Bounds<Pixels>>,
    /// px per pt.
    scale: f32,
}

impl PageMap {
    /// The page under (or vertically closest to) `position`, and the
    /// position in that page's pt.
    fn locate(&self, position: gpui::Point<Pixels>) -> Option<(usize, (f32, f32))> {
        let distance = |rect: &Bounds<Pixels>| {
            f32::from(
                (rect.top() - position.y)
                    .max(position.y - rect.bottom())
                    .max(px(0.)),
            )
        };
        let (page, rect) = self
            .pages
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))?;
        let local = position - rect.origin;
        Some((
            page,
            (
                f32::from(local.x) / self.scale,
                f32::from(local.y) / self.scale,
            ),
        ))
    }
}

struct DocumentLayout {
    hitbox: Hitbox,
    /// px per pt.
    scale: f32,
    scroll_y: Pixels,
    /// One rect per page, relative to the content's top-left corner.
    pages: Vec<Bounds<Pixels>>,
}

/// Fits the pages into `width`: the widest page fills it (minus padding),
/// narrower ones are centered. Returns the scale, the page rects relative
/// to the content's top-left and the content's height.
fn layout_pages(pages: &[Page], width: Pixels) -> (f32, Vec<Bounds<Pixels>>, Pixels) {
    let widest = pages
        .iter()
        .map(|page| page.frame.size().x.to_pt() as f32)
        .fold(0., f32::max);
    let available = (width - PADDING * 2.).max(px(1.));
    let scale = if widest > 0. {
        f32::from(available) / widest
    } else {
        1.
    };

    let mut top = PADDING;
    let rects = pages
        .iter()
        .map(|page| {
            let page_size = page.frame.size();
            let page_size = size(
                render::to_px(page_size.x, scale),
                render::to_px(page_size.y, scale),
            );
            let origin = point(PADDING + (available - page_size.width) / 2., top);
            top += page_size.height + PAGE_GAP;
            Bounds::new(origin, page_size)
        })
        .collect::<Vec<_>>();
    let height = if rects.is_empty() {
        PADDING * 2.
    } else {
        top - PAGE_GAP + PADDING
    };
    (scale, rects, height)
}

/// What to paint behind a page's content. Solid fills become a quad; other
/// paints (gradients, tilings) are painted like a full-page shape on white.
fn page_background(page: &Page) -> (Hsla, Option<Paint>) {
    match page.fill_or_white() {
        Some(Paint::Solid(color)) => {
            let c = color.to_rgb();
            let rgba = gpui::Rgba {
                r: c.red,
                g: c.green,
                b: c.blue,
                a: c.alpha,
            };
            (rgba.into(), None)
        }
        // Transparent pages would vanish against the dark background.
        None => (gpui::white(), None),
        Some(paint) => (gpui::white(), Some(paint)),
    }
}

impl IntoElement for DocumentElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for DocumentElement {
    type RequestLayoutState = ();
    type PrepaintState = DocumentLayout;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // Everything below the status line and the diagnostics.
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.flex_grow = 1.;
        style.flex_shrink = 1.;
        style.min_size.height = px(0.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (scale, pages, height) = layout_pages(self.document.pages(), bounds.size.width);

        let max_scroll = (height - bounds.size.height).max(px(0.));
        let preview = self.preview.read(cx);
        let wanted = match preview.jump_to {
            // Target a bit below the top edge, like a browser anchor.
            Some((page, y)) => pages.get(page).map_or(preview.scroll_y, |rect| {
                rect.top() + px(y * scale) - PADDING
            }),
            None => preview.scroll_y,
        };
        let jumped = preview.jump_to.is_some();
        let scroll_y = wanted.max(px(0.)).min(max_scroll);
        if scroll_y != preview.scroll_y || jumped {
            self.preview.update(cx, |preview, _| {
                preview.scroll_y = scroll_y;
                preview.jump_to = None;
            });
        }

        DocumentLayout {
            hitbox: window.insert_hitbox(bounds, HitboxBehavior::Normal),
            scale,
            scroll_y,
            pages,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        layout: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let offset = point(bounds.left(), bounds.top() - layout.scroll_y);
        let page_map = PageMap {
            pages: layout
                .pages
                .iter()
                .map(|rect| Bounds::new(rect.origin + offset, rect.size))
                .collect(),
            scale: layout.scale,
        };
        self.handle_mouse(&layout.hitbox, &page_map, window);

        let preview = self.preview.clone();
        let hitbox = layout.hitbox.clone();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                // Clamped to the content on the next prepaint.
                let delta = event.delta.pixel_delta(window.line_height()).y;
                preview.update(cx, |preview, cx| {
                    preview.scroll_y -= delta;
                    cx.notify();
                });
            }
        });

        let shadow = BoxShadow {
            color: gpui::black().opacity(0.4),
            offset: point(px(0.), px(2.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
        };
        // Shadows reach a little beyond the page.
        let margin = px(16.);
        let scale = layout.scale;
        let highlights = self
            .selection
            .clone()
            .map(|carets| self.text.highlights(carets))
            .unwrap_or_default();
        let mut caches = self.caches.borrow_mut();

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (index, (page, rect)) in self.document.pages().iter().zip(&layout.pages).enumerate()
            {
                let rect = Bounds::new(rect.origin + offset, rect.size);
                if rect.bottom() + margin < bounds.top() || rect.top() - margin > bounds.bottom() {
                    continue;
                }

                window.paint_shadows(rect, Corners::default(), std::slice::from_ref(&shadow));
                let (background, paint) = page_background(page);
                window.paint_quad(fill(rect, background));

                window.with_content_mask(Some(ContentMask { bounds: rect }), |window| {
                    let mut painter = Painter {
                        window,
                        cx: &mut *cx,
                        caches: &mut caches,
                    };
                    let ts = Affine::new(rect.origin, scale);
                    if let Some(paint) = paint {
                        // A full-page shape behind the content.
                        let size = page.frame.size();
                        let mut background = Frame::soft(size);
                        background.push(
                            typst::layout::Point::zero(),
                            FrameItem::Shape(Geometry::Rect(size).filled(paint), Span::detached()),
                        );
                        render::paint_frame(&background, ts, &mut painter);
                    }
                    render::paint_frame(&page.frame, ts, &mut painter);
                });

                for (_, r) in highlights.iter().filter(|(p, _)| *p == index) {
                    let highlight = Bounds::from_corners(
                        rect.origin + point(px(r.x0 * scale), px(r.y0 * scale)),
                        rect.origin + point(px(r.x1 * scale), px(r.y1 * scale)),
                    );
                    window.paint_quad(fill(highlight, rgba(self.selection_color)));
                }
            }
        });

        caches.rasters.evict_unused(cx);
    }
}

impl DocumentElement {
    /// Mouse selection and links: press starts a selection (and focuses
    /// the preview, so copying works), drag extends, release ends it or
    /// follows the link pressed on. The cursor shows what a click does.
    fn handle_mouse(&self, hitbox: &Hitbox, page_map: &PageMap, window: &mut Window) {
        if hitbox.is_hovered(window)
            && let Some((page, p)) = page_map.locate(window.mouse_position())
        {
            if self.text.link_at(page, p).is_some() {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            } else if self.text.hits_text(page, p) {
                window.set_cursor_style(CursorStyle::IBeam, hitbox);
            }
        }

        let (preview, text, map, hitbox) = (
            self.preview.clone(),
            self.text.clone(),
            page_map.clone(),
            hitbox.clone(),
        );
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let focus = preview.read(cx).focus_handle.clone();
            window.focus(&focus);
            let Some((page, p)) = map.locate(event.position) else {
                return;
            };
            let link = text.link_at(page, p).cloned();
            let caret = text.caret_at(page, p);
            preview.update(cx, |preview, cx| {
                preview.pressed_link = link;
                if let Some(caret) = caret {
                    preview.press(caret, event, cx);
                }
            });
        });

        let (preview, text, map) = (self.preview.clone(), self.text.clone(), page_map.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble
                || event.pressed_button != Some(MouseButton::Left)
                || !preview.read(cx).selecting
            {
                return;
            }
            if let Some((page, p)) = map.locate(event.position)
                && let Some(caret) = text.caret_at(page, p)
            {
                preview.update(cx, |preview, cx| preview.drag(caret, cx));
            }
        });

        let (preview, text, map) = (self.preview.clone(), self.text.clone(), page_map.clone());
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let state = preview.read(cx);
            if !state.selecting && state.pressed_link.is_none() {
                return;
            }
            let link = map
                .locate(event.position)
                .and_then(|(page, p)| text.link_at(page, p).cloned());
            preview.update(cx, |preview, cx| preview.release(link.as_ref(), cx));
        });
    }
}

/// One block's slice of a document compiled inline: its strip of the page,
/// scaled to the width it is laid out at.
struct SliceElement {
    preview: Entity<Preview>,
    blocks: Arc<BlockMap>,
    block: usize,
    caches: Rc<RefCell<RenderCaches>>,
}

impl IntoElement for SliceElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SliceElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let (blocks, block) = (self.blocks.clone(), self.block);
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            size(width, px(blocks.height(block, f32::from(width))))
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // The column in pt, where Typst's text is as large as the text
        // around the slice.
        let text_size = window.text_style().font_size.to_pixels(window.rem_size());
        let column = f32::from(bounds.size.width) * INLINE_TEXT_SIZE / f32::from(text_size);
        self.preview
            .update(cx, |preview, cx| preview.set_column(column.into(), cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let width = f32::from(bounds.size.width);
        let mut caches = self.caches.borrow_mut();
        let mut top = bounds.top();
        for piece in self.blocks.pieces(self.block) {
            let page = &self.blocks.document().pages()[piece.page];
            let scale = self.blocks.scale(piece.page, width);
            let height = px((piece.bottom - piece.top) * scale);
            let strip = Bounds::new(point(bounds.left(), top), size(bounds.size.width, height));
            top = strip.bottom();
            window.with_content_mask(Some(ContentMask { bounds: strip }), |window| {
                // Compiled inline, pages are transparent unless the
                // document fills them.
                if let Some(Paint::Solid(color)) = page.fill_or_transparent() {
                    window.paint_quad(fill(strip, render::text::to_hsla(&color)));
                }
                let mut painter = Painter {
                    window,
                    cx: &mut *cx,
                    caches: &mut caches,
                };
                let origin = point(strip.left(), strip.top() - px(piece.top * scale));
                render::paint_items(
                    &page.frame,
                    &piece.items,
                    Affine::new(origin, scale),
                    &mut painter,
                );
            });
        }
    }
}

impl Focusable for Preview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn format_duration(duration: Duration) -> String {
    format!("{} ms", duration.as_millis())
}
