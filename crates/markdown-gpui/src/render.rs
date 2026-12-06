//! Draws [`Block`]s as GPUI elements: one call per top-level block, so the
//! preview's list only builds what is on screen.

use std::{
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use gpui::{
    AnyElement, App, Font, FontStyle, FontWeight, Hsla, InteractiveText, IntoElement,
    ParentElement, SharedString, StrikethroughStyle, StyledImage as _, StyledText, TextRun,
    UnderlineStyle, Window, div, img, prelude::*, px, relative, rgb,
};

use crate::{
    Colors,
    document::{Align, Block, Image, Inline, ListItem, Piece, Text},
    links::{ImageSource, Target},
};

/// Monospaced font for code; one that ships with each platform.
#[cfg(target_os = "macos")]
pub const MONO: &str = "Menlo";
#[cfg(target_os = "windows")]
pub const MONO: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const MONO: &str = "DejaVu Sans Mono";

/// Space between the blocks inside a quote or list item.
const GAP: f32 = 8.;
/// Width of the column list markers sit in.
const MARKER_WIDTH: f32 = 22.;

/// Called with the target of a clicked link.
pub type OnLink = Rc<dyn Fn(&Target, &mut Window, &mut App)>;

pub struct BlockRenderer<'a> {
    pub colors: Colors,
    /// The workspace root, for loading images.
    pub root: &'a Path,
    /// The font text starts from before marks change it.
    pub font: Font,
    pub on_link: OnLink,
    /// Ids for interactive text, unique within the top-level block.
    next_id: usize,
}

impl<'a> BlockRenderer<'a> {
    pub fn new(colors: Colors, root: &'a Path, font: Font, on_link: OnLink) -> Self {
        Self {
            colors,
            root,
            font,
            on_link,
            next_id: 0,
        }
    }

    /// Font size of a heading of `level`.
    pub fn heading_size(level: u8) -> f32 {
        match level {
            1 => 26.,
            2 => 22.,
            3 => 18.,
            4 => 16.,
            5 => 15.,
            _ => 14.,
        }
    }

    pub fn block(&mut self, block: &Block, color: Hsla, depth: usize) -> AnyElement {
        let colors = self.colors;
        match block {
            Block::Heading { level, content, .. } => {
                let color = if *level == 6 {
                    rgb(colors.muted).into()
                } else {
                    color
                };
                div()
                    .text_size(px(Self::heading_size(*level)))
                    .line_height(relative(1.3))
                    .when(*level <= 2, |heading| {
                        heading.pb_1().border_b_1().border_color(rgb(colors.border))
                    })
                    .child(self.inline(content, color, true))
                    .into_any_element()
            }
            Block::Paragraph(content) => self.inline(content, color, false),
            Block::Code { code, .. } => div()
                .w_full()
                .px_4()
                .py_3()
                .rounded_md()
                .bg(rgb(colors.surface))
                .border_1()
                .border_color(rgb(colors.border))
                .font_family(MONO)
                .text_size(px(13.))
                .line_height(px(20.))
                .child(code.clone())
                .into_any_element(),
            Block::Html(html) => div()
                .font_family(MONO)
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(rgb(colors.muted))
                .child(html.clone())
                .into_any_element(),
            Block::Quote(blocks) => {
                let muted = rgb(colors.muted).into();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .pl_4()
                    .border_l_2()
                    .border_color(rgb(colors.border))
                    .children(blocks.iter().map(|block| self.block(block, muted, depth)))
                    .into_any_element()
            }
            Block::List { start, items } => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(items.iter().enumerate().map(|(index, item)| {
                    let number = start.map(|start| start + index as u64);
                    self.list_item(item, number, color, depth)
                }))
                .into_any_element(),
            Block::Table {
                alignments,
                head,
                rows,
            } => self.table(alignments, head, rows, color),
            Block::Rule => div()
                .w_full()
                .my_2()
                .h(px(1.))
                .bg(rgb(colors.border))
                .into_any_element(),
        }
    }

    fn list_item(
        &mut self,
        item: &ListItem,
        number: Option<u64>,
        color: Hsla,
        depth: usize,
    ) -> AnyElement {
        let colors = self.colors;
        let marker = match (item.task, number) {
            (Some(done), _) => checkbox(colors, done),
            (None, Some(number)) => div()
                .text_color(rgb(colors.muted))
                .child(format!("{number}."))
                .into_any_element(),
            (None, None) => div()
                .text_color(rgb(colors.muted))
                .child(["•", "◦", "▪"][depth % 3])
                .into_any_element(),
        };
        div()
            .flex()
            .child(
                div()
                    .flex_none()
                    .w(px(MARKER_WIDTH))
                    .mr_1()
                    .flex()
                    .justify_end()
                    .child(marker),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .children(
                        item.blocks
                            .iter()
                            .map(|block| self.block(block, color, depth + 1)),
                    ),
            )
            .into_any_element()
    }

    fn table(
        &mut self,
        alignments: &[Align],
        head: &[Inline],
        rows: &[Vec<Inline>],
        color: Hsla,
    ) -> AnyElement {
        let colors = self.colors;
        let columns = alignments.len().max(head.len());
        let row = |renderer: &mut Self, cells: &[Inline], header: bool, last: bool| {
            div()
                .flex()
                .w_full()
                .when(header, |row| row.bg(rgb(colors.surface)))
                .when(!last, |row| {
                    row.border_b_1().border_color(rgb(colors.border))
                })
                .children((0..columns).map(|column| {
                    let cell = div()
                        .flex_1()
                        .min_w_0()
                        .px_3()
                        .py_1()
                        .when(column > 0, |cell| {
                            cell.border_l_1().border_color(rgb(colors.border))
                        });
                    let cell = match alignments.get(column) {
                        Some(Align::Center) => cell.text_center(),
                        Some(Align::Right) => cell.text_right(),
                        _ => cell,
                    };
                    match cells.get(column) {
                        Some(content) => cell.child(renderer.inline(content, color, header)),
                        None => cell,
                    }
                }))
        };
        let head = row(self, head, true, rows.is_empty());
        let body: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(index, cells)| row(self, cells, false, index + 1 == rows.len()))
            .collect();
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(colors.border))
            .child(head)
            .children(body)
            .into_any_element()
    }

    fn inline(&mut self, inline: &Inline, color: Hsla, bold: bool) -> AnyElement {
        if let [Piece::Text(text)] = &inline.pieces[..] {
            return self.text(text, color, bold);
        }
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(GAP))
            .children(inline.pieces.iter().map(|piece| match piece {
                Piece::Text(text) => self.text(text, color, bold),
                Piece::Image(image) => self.image(image),
            }))
            .into_any_element()
    }

    fn text(&mut self, text: &Text, color: Hsla, bold: bool) -> AnyElement {
        let colors = self.colors;
        let runs = text
            .runs
            .iter()
            .map(|run| {
                let mut font = self.font.clone();
                if run.marks.strong || bold {
                    font.weight = FontWeight::BOLD;
                }
                if run.marks.emphasis {
                    font.style = FontStyle::Italic;
                }
                if run.marks.code {
                    font.family = MONO.into();
                }
                let link = run.link.and_then(|index| text.links.get(index));
                let color: Hsla = match link {
                    None => color,
                    Some(Target::None) => rgb(colors.muted).into(),
                    // Not written yet: dimmer, like Obsidian does.
                    Some(Target::NewNote(_)) => Hsla::from(rgb(colors.link)).opacity(0.6),
                    Some(_) => rgb(colors.link).into(),
                };
                TextRun {
                    len: run.len,
                    font,
                    color,
                    background_color: run.marks.code.then(|| rgb(colors.code).into()),
                    underline: link.map(|_| UnderlineStyle {
                        thickness: px(1.),
                        color: Some(color.opacity(0.5)),
                        wavy: false,
                    }),
                    strikethrough: run.marks.strikethrough.then_some(StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(color),
                    }),
                }
            })
            .collect();
        let styled = StyledText::new(text.text.clone()).with_runs(runs);

        let (ranges, targets): (Vec<_>, Vec<_>) = text
            .link_ranges()
            .into_iter()
            .filter_map(|(range, link)| Some((range, text.links.get(link)?.clone())))
            .unzip();
        if ranges.is_empty() {
            return styled.into_any_element();
        }
        self.next_id += 1;
        let on_link = self.on_link.clone();
        InteractiveText::new(self.next_id, styled)
            .on_click(ranges, move |index, window, cx| {
                if let Some(target) = targets.get(index) {
                    on_link(target, window, cx);
                }
            })
            .into_any_element()
    }

    fn image(&mut self, image: &Image) -> AnyElement {
        let colors = self.colors;
        let label = |shown: &str| -> SharedString {
            if image.alt.is_empty() {
                shown.to_string().into()
            } else {
                image.alt.clone().into()
            }
        };
        match &image.source {
            ImageSource::File(path) => {
                let Some(full) = inside(self.root, path) else {
                    return image_placeholder(colors, format!("Image not found: {}", label(path)));
                };
                let text = format!("Image not found: {}", label(path));
                img(full)
                    .max_w_full()
                    .when_some(image.width, |img, width| img.w(px(width)))
                    .with_fallback(move || image_placeholder(colors, text.clone()))
                    .into_any_element()
            }
            // Not loaded: opening a document shouldn't contact arbitrary
            // hosts (tracking pixels, leaking the reader's address). A
            // click opens the picture in the browser instead.
            ImageSource::Web(url) => {
                self.next_id += 1;
                let target = Target::Web(url.clone());
                let on_link = self.on_link.clone();
                div()
                    .id(self.next_id)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| on_link(&target, window, cx))
                    .child(image_placeholder(
                        colors,
                        format!("Remote image (click to open): {}", label(url)),
                    ))
                    .into_any_element()
            }
            ImageSource::Missing(name) => {
                image_placeholder(colors, format!("Image not found: {}", label(name)))
            }
        }
    }
}

/// `path` (root-relative, `/`-separated) under `root`, if it can't name
/// anything outside: a drive prefix or absolute path would replace `root`
/// when joined.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then(|| root.join(relative))
}

fn image_placeholder(colors: Colors, text: String) -> AnyElement {
    div()
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(colors.border))
        .text_sm()
        .text_color(rgb(colors.muted))
        .child(text)
        .into_any_element()
}

fn checkbox(colors: Colors, done: bool) -> AnyElement {
    div()
        .mt(px(5.))
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .when(done, |checkbox| {
            checkbox
                .bg(rgb(colors.link))
                .border_color(rgb(colors.link))
                .text_color(rgb(colors.background))
                .text_size(px(11.))
                .line_height(px(11.))
                .child("✓")
        })
        .when(!done, |checkbox| checkbox.border_color(rgb(colors.muted)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_stay_inside_the_root() {
        let root = Path::new("/root");
        assert_eq!(inside(root, "a/b.png"), Some(root.join("a/b.png")));
        assert_eq!(inside(root, "../b.png"), None);
        assert_eq!(inside(root, "/etc/b.png"), None);
        if cfg!(windows) {
            assert_eq!(inside(root, "C:/b.png"), None);
            assert_eq!(inside(root, "C:b.png"), None);
        }
    }
}
