# Live editor: cost on large files

What the editor does on every keystroke, and how long it takes for large
files. Measured by the ignored test `keystroke_cost` in `src/editor/mod.rs`:

```sh
cargo test --release --bin hive -- --ignored --nocapture keystroke_cost
```

## Per keystroke

Every edit re-decorates the whole text and rebuilds the display map from it;
nothing is incremental.

- **Decorate:** parse the text (pulldown-cmark for Markdown,
  `typst_gpui::live::analyze` for Typst) into block nodes with their styles.
  Live Typst also matches the blocks of the last compiled document against
  the text (`BlockMap::matches`) to find the widgets.
- **Display map:** lay the decorated text out into display lines: hidden
  markup, styled runs and widget lines.

## Background compile (Typst live only)

The live Typst view compiles the document on a background thread, which
skips to the newest text whenever it is done with a compile, and cuts it
into one slice per block (`BlockMap::new`).
Until that is done, the editor shows the slices of the last compile for the
blocks that haven't changed, and the source for the rest.

## Numbers

Apple M5, release build. The files repeat a short block with headings,
paragraphs, inline markup, lists, a table and a code block (Markdown) or
math and a figure (Typst), so they have ~4 blocks per KB.

| File | Decorate | Display map |
| --- | ---: | ---: |
| Markdown, 100 KB | 2.6 ms | 1.4 ms |
| Markdown, 500 KB | 11.1 ms | 7.6 ms |
| Typst source, 100 KB | 4.8 ms | 1.2 ms |
| Typst source, 500 KB | 25.6 ms | 6.2 ms |
| Typst live, 100 KB | 5.2 ms | 0.5 ms |
| Typst live, 500 KB | 27.5 ms | 2.5 ms |

| Typst file | Compile and cut into blocks (background) |
| --- | ---: |
| 100 KB | 182 ms |
| 500 KB | 918 ms |

The display map is cheaper live because a widget line is one line, however
much source it stands for.

## Conclusions

- Notes up to ~100 KB stay well inside a frame (16 ms at 60 Hz) per
  keystroke. That covers nearly all notes, so the editor stays
  non-incremental for now.
- At 500 KB a keystroke costs ~20–30 ms: typing still works, but frames
  drop. Incremental parsing (re-decorating only the blocks around an edit)
  is the fix once files that large matter.
- Matching compiled blocks against the text tries the copies of a repeated
  block nearest first, so repeated text doesn't make it quadratic: before
  that, live Typst at 500 KB took 550 ms per keystroke.
- A compile of a large Typst file takes about a second. It runs in the
  background, so typing is not blocked, but slices of changed blocks show up
  that much later.
